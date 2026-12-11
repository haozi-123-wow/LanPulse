import 'dotenv/config';

export interface MysqlConfig {
  host: string;
  port: number;
  user: string;
  password: string;
  database: string;
  poolLimit: number;
}

export interface AuthConfig {
  /** HTTP 时间戳允许偏移（毫秒） */
  timeWindowMs: number;
  /** nonce 防重放缓存存活时间（毫秒） */
  nonceTtlMs: number;
  /** WSS 建连后必须完成鉴权的时限（毫秒） */
  wsAuthTimeoutMs: number;
  /** 服务端心跳巡检间隔（毫秒） */
  wsHeartbeatIntervalMs: number;
  /** 超过该时长未收到任何消息即断开（毫秒） */
  wsHeartbeatTimeoutMs: number;
}

export interface CosConfig {
  /** 'cos' 使用腾讯云 SDK；'mock' 使用内存对象存储（本地/测试） */
  provider: 'cos' | 'mock';
  secretId: string;
  secretKey: string;
  bucket: string;
  region: string;
  /** 开启 COS SSE-COS（AES256） */
  sseAes256: boolean;
  /** mock 模式下预签名 URL 的基地址（测试在 listen 后注入） */
  mockBaseUrl: string;
  /**
   * 可选：下载走自定义 CDN 域名（如 https://cdn.example.com）。
   * 上传仍直连 COS 源站；下载只替换预签名 URL 的域名，保留路径与签名参数。
   */
  downloadDomain: string;
}

export interface TransferConfig {
  /** 单文件大小上限（字节） */
  maxFileSize: number;
  /** 单传 / 分片阈值（字节） */
  multipartThreshold: number;
  /** 分片大小（字节） */
  chunkSize: number;
  /** 预签名 URL 有效期（秒） */
  signExpiresSec: number;
  /** 任务记录保留时长（毫秒） */
  taskTtlMs: number;
  /** 群发附件保留时长上限（小时） */
  maxBroadcastTtlHours: number;
  /** 过期任务清理间隔（毫秒），0 表示不启动后台清理 */
  cleanupIntervalMs: number;
}

export interface AppConfig {
  host: string;
  port: number;
  logLevel: string;
  deploySecret: string;
  defaultGroupId: string;
  mysql: MysqlConfig;
  auth: AuthConfig;
  cos: CosConfig;
  transfer: TransferConfig;
}

function intEnv(env: NodeJS.ProcessEnv, key: string, fallback: number): number {
  const raw = env[key];
  if (raw === undefined || raw.trim() === '') return fallback;
  const value = Number(raw);
  if (!Number.isSafeInteger(value) || value < 0) {
    throw new Error(`环境变量 ${key} 必须是非负整数，当前值：${raw}`);
  }
  return value;
}

function urlEnv(env: NodeJS.ProcessEnv, key: string): string {
  const raw = env[key]?.trim();
  if (!raw) return '';
  let parsed: URL;
  try {
    parsed = new URL(raw);
  } catch {
    throw new Error(`环境变量 ${key} 必须是合法 URL，当前值：${raw}`);
  }
  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
    throw new Error(`环境变量 ${key} 只支持 http/https，当前值：${raw}`);
  }
  return raw.replace(/\/+$/, '');
}

function requireEnv(env: NodeJS.ProcessEnv, key: string): string {
  const value = env[key];
  if (value === undefined || value.trim() === '') {
    throw new Error(`缺少必需的环境变量 ${key}（参考 server/.env.example）`);
  }
  return value;
}

export function loadConfig(env: NodeJS.ProcessEnv = process.env): AppConfig {
  const deploySecret = requireEnv(env, 'DEPLOY_SECRET');
  if (deploySecret === 'change-me-to-a-long-random-secret' && env.NODE_ENV === 'production') {
    throw new Error('生产环境禁止使用默认 DEPLOY_SECRET，请设置高强度随机串');
  }

  return {
    host: env.HOST?.trim() || '0.0.0.0',
    port: intEnv(env, 'PORT', 8787),
    logLevel: env.LOG_LEVEL?.trim() || 'info',
    deploySecret,
    defaultGroupId: env.DEFAULT_GROUP_ID?.trim() || 'default',
    mysql: {
      host: env.MYSQL_HOST?.trim() || '127.0.0.1',
      port: intEnv(env, 'MYSQL_PORT', 3306),
      user: requireEnv(env, 'MYSQL_USER'),
      password: env.MYSQL_PASSWORD ?? '',
      database: env.MYSQL_DATABASE?.trim() || 'lanpulse',
      poolLimit: intEnv(env, 'MYSQL_POOL_LIMIT', 10),
    },
    cos: {
      provider: resolveCosProvider(env),
      secretId: env.COS_SECRET_ID?.trim() ?? '',
      secretKey: env.COS_SECRET_KEY?.trim() ?? '',
      bucket: env.COS_BUCKET?.trim() ?? '',
      region: env.COS_REGION?.trim() || 'ap-guangzhou',
      sseAes256: boolEnv(env, 'COS_SSE_AES256', true),
      mockBaseUrl: env.COS_MOCK_BASE_URL?.trim() ?? '',
      downloadDomain: urlEnv(env, 'COS_DOWNLOAD_DOMAIN'),
    },
    transfer: {
      maxFileSize: intEnv(env, 'TRANSFER_MAX_FILE_SIZE', 2 * 1024 * 1024 * 1024),
      multipartThreshold: intEnv(env, 'TRANSFER_MULTIPART_THRESHOLD', 16 * 1024 * 1024),
      chunkSize: intEnv(env, 'TRANSFER_CHUNK_SIZE', 8 * 1024 * 1024),
      signExpiresSec: intEnv(env, 'TRANSFER_SIGN_EXPIRES_SEC', 900),
      taskTtlMs: intEnv(env, 'TRANSFER_TASK_TTL_MS', 72 * 3600 * 1000),
      maxBroadcastTtlHours: intEnv(env, 'TRANSFER_MAX_BROADCAST_TTL_HOURS', 720),
      cleanupIntervalMs: intEnv(env, 'TRANSFER_CLEANUP_INTERVAL_MS', 60_000),
    },
    auth: {
      timeWindowMs: intEnv(env, 'AUTH_TIME_WINDOW_MS', 120_000),
      nonceTtlMs: intEnv(env, 'NONCE_TTL_MS', 300_000),
      wsAuthTimeoutMs: intEnv(env, 'WS_AUTH_TIMEOUT_MS', 5_000),
      wsHeartbeatIntervalMs: intEnv(env, 'WS_HEARTBEAT_INTERVAL_MS', 30_000),
      wsHeartbeatTimeoutMs: intEnv(env, 'WS_HEARTBEAT_TIMEOUT_MS', 90_000),
    },
  };
}

function boolEnv(env: NodeJS.ProcessEnv, key: string, fallback: boolean): boolean {
  const raw = env[key];
  if (raw === undefined || raw.trim() === '') return fallback;
  return ['1', 'true', 'yes', 'on'].includes(raw.trim().toLowerCase());
}

/**
 * 未显式指定时：配置了 COS 凭证就使用真实 COS，否则退回内存 Mock，
 * 保证本地开发无需云端凭证也能跑通全链路。
 */
function resolveCosProvider(env: NodeJS.ProcessEnv): 'cos' | 'mock' {
  const explicit = env.COS_PROVIDER?.trim().toLowerCase();
  if (explicit === 'cos' || explicit === 'mock') return explicit;
  if (explicit !== undefined && explicit !== '') {
    throw new Error(`COS_PROVIDER 只能是 cos 或 mock，当前值：${explicit}`);
  }
  return env.COS_SECRET_ID?.trim() && env.COS_SECRET_KEY?.trim() ? 'cos' : 'mock';
}

/** 真实 COS 模式下的必填项校验（延迟到建服务器时，便于 mock 测试） */
export function assertCosConfig(config: AppConfig): void {
  if (config.cos.provider !== 'cos') return;
  for (const [key, value] of [
    ['COS_SECRET_ID', config.cos.secretId],
    ['COS_SECRET_KEY', config.cos.secretKey],
    ['COS_BUCKET', config.cos.bucket],
    ['COS_REGION', config.cos.region],
  ] as const) {
    if (!value) throw new Error(`COS_PROVIDER=cos 时缺少环境变量 ${key}`);
  }
}
