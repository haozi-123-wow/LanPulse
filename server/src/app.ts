import Fastify, { type FastifyInstance } from 'fastify';
import { assertCosConfig, loadConfig, type AppConfig } from './config.js';
import { ApiError, errorBody } from './errors.js';
import { createPool } from './db/pool.js';
import { NonceCache } from './auth/nonce.js';
import { HttpAuthenticator } from './auth/http.js';
import { WsHub } from './ws/hub.js';
import { healthRoutes } from './routes/health.js';
import { deviceRoutes } from './routes/devices.js';
import { transferRoutes } from './routes/transfers.js';
import { mockCosRoutes } from './routes/mock-cos.js';
import { messageRoutes } from './routes/messages.js';
import { cleanupExpiredTasks } from './transfer/cleanup.js';
import { createCosProvider } from './cos/index.js';
import { MockCosProvider } from './cos/mock.js';
import type { CosProvider } from './cos/types.js';

export interface BuildAppOptions {
  /** 覆盖环境变量配置（测试用） */
  config?: AppConfig;
  logger?: boolean | object;
  /** 测试可注入 Mock COS（默认按配置创建） */
  cosProvider?: CosProvider;
}

export async function buildApp(options: BuildAppOptions = {}): Promise<FastifyInstance> {
  const config = options.config ?? loadConfig();
  assertCosConfig(config);

  const app = Fastify({
    logger:
      options.logger === false
        ? false
        : {
            level: config.logLevel,
            ...(typeof options.logger === 'object' ? options.logger : {}),
          },
    // 保留原始请求体用于签名校验（见下方 content type parser）。
    // Mock COS 会通过同一进程接收分片/单文件 PUT，需要覆盖 16MB 单传上限。
    bodyLimit: Math.max(2 * 1024 * 1024, config.transfer.multipartThreshold + 1024 * 1024),
    disableRequestLogging: false,
  });

  const db = createPool(config.mysql);
  const nonces = new NonceCache(config.auth.nonceTtlMs);
  const hub = new WsHub({ config, db, nonces, log: app.log });
  const httpAuth = new HttpAuthenticator({ config, db, nonces });
  const cosProvider = options.cosProvider ?? createCosProvider(config);

  app.decorate('config', config);
  app.decorate('db', db);
  app.decorate('nonces', nonces);
  app.decorate('hub', hub);
  app.decorate('httpAuth', httpAuth);
  app.decorate('cosProvider', cosProvider);

  // Fastify 默认 JSON 解析会丢弃原始字节；这里保存 rawBody 再自行 JSON.parse，
  // 避免键序/空格变化导致 SHA-256 与客户端签名不一致。
  app.addContentTypeParser(
    'application/json',
    { parseAs: 'buffer' },
    (req, body, done) => {
      const raw = body as Buffer;
      req.rawBody = raw;
      if (raw.length === 0) {
        done(null, {});
        return;
      }
      try {
        done(null, JSON.parse(raw.toString('utf8')));
      } catch (err) {
        const error = new ApiError('BAD_REQUEST', `请求体不是合法 JSON：${(err as Error).message}`);
        done(error as unknown as Error, undefined);
      }
    },
  );

  app.setErrorHandler((err, req, reply) => {
    if (err instanceof ApiError) {
      if (err.statusCode >= 500) req.log.error({ err }, '请求处理失败');
      void reply.status(err.statusCode).send(errorBody(err.code, err.message));
      return;
    }
    const statusCode = (err as { statusCode?: number }).statusCode ?? 500;
    if (statusCode >= 400 && statusCode < 500) {
      void reply.status(400).send(errorBody('BAD_REQUEST', (err as Error).message));
      return;
    }
    if (isMysqlError(err)) {
      req.log.error({ err }, '数据库错误');
      void reply.status(503).send(errorBody('DB_UNAVAILABLE', '数据库暂不可用'));
      return;
    }
    req.log.error({ err }, '未捕获异常');
    void reply.status(500).send(errorBody('INTERNAL_ERROR', 'Internal server error'));
  });

  app.setNotFoundHandler((req, reply) => {
    void reply.status(404).send(errorBody('NOT_FOUND', `路由不存在：${req.method} ${req.url}`));
  });

  await app.register(healthRoutes);
  // Mock 预签名 URL 指向本进程；客户端 PUT/GET 的是任意二进制，不做 JSON 解析。
  app.addContentTypeParser(
    ['application/octet-stream'],
    { parseAs: 'buffer' },
    (_req, body, done) => done(null, body),
  );
  await app.register(deviceRoutes, { prefix: '/api/v1' });
  await app.register(transferRoutes, { prefix: '/api/v1' });
  await app.register(messageRoutes, { prefix: '/api/v1' });
  if (cosProvider instanceof MockCosProvider) {
    await app.register(mockCosRoutes, { provider: cosProvider });
  }

  hub.attach(app.server);

  // 群发附件必须等 TTL 到期统一清理；定时器 unref，测试进程不会被挂住。
  let cleanupTimer: NodeJS.Timeout | null = null;
  if (config.transfer.cleanupIntervalMs > 0) {
    cleanupTimer = setInterval(() => {
      void cleanupExpiredTasks(
        db,
        cosProvider,
        Date.now(),
        100,
        app.log,
      ).catch((err) => app.log.warn({ err }, '过期任务清理轮询失败'));
    }, config.transfer.cleanupIntervalMs);
    cleanupTimer.unref();
  }

  app.addHook('onClose', async () => {
    if (cleanupTimer) clearInterval(cleanupTimer);
    nonces.dispose();
    await hub.close();
    await db.end();
  });

  return app;
}

function isMysqlError(err: unknown): boolean {
  const code = (err as { code?: unknown } | null)?.code;
  return typeof code === 'string' && (code.startsWith('ER_') || code.startsWith('PROTOCOL_'));
}
