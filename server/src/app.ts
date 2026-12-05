import Fastify, { type FastifyInstance } from 'fastify';
import { loadConfig, type AppConfig } from './config.js';
import { ApiError, errorBody } from './errors.js';
import { createPool } from './db/pool.js';
import { NonceCache } from './auth/nonce.js';
import { HttpAuthenticator } from './auth/http.js';
import { WsHub } from './ws/hub.js';
import { healthRoutes } from './routes/health.js';
import { deviceRoutes } from './routes/devices.js';

export interface BuildAppOptions {
  /** 覆盖环境变量配置（测试用） */
  config?: AppConfig;
  logger?: boolean | object;
}

export async function buildApp(options: BuildAppOptions = {}): Promise<FastifyInstance> {
  const config = options.config ?? loadConfig();

  const app = Fastify({
    logger:
      options.logger === false
        ? false
        : {
            level: config.logLevel,
            ...(typeof options.logger === 'object' ? options.logger : {}),
          },
    // 保留原始请求体用于签名校验（见下方 content type parser）
    bodyLimit: 2 * 1024 * 1024,
    disableRequestLogging: false,
  });

  const db = createPool(config.mysql);
  const nonces = new NonceCache(config.auth.nonceTtlMs);
  const hub = new WsHub({ config, db, nonces, log: app.log });
  const httpAuth = new HttpAuthenticator({ config, db, nonces });

  app.decorate('config', config);
  app.decorate('db', db);
  app.decorate('nonces', nonces);
  app.decorate('hub', hub);
  app.decorate('httpAuth', httpAuth);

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
  await app.register(deviceRoutes, { prefix: '/api/v1' });

  hub.attach(app.server);

  app.addHook('onClose', async () => {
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
