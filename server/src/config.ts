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

export interface AppConfig {
  host: string;
  port: number;
  logLevel: string;
  deploySecret: string;
  defaultGroupId: string;
  mysql: MysqlConfig;
  auth: AuthConfig;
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
    auth: {
      timeWindowMs: intEnv(env, 'AUTH_TIME_WINDOW_MS', 120_000),
      nonceTtlMs: intEnv(env, 'NONCE_TTL_MS', 300_000),
      wsAuthTimeoutMs: intEnv(env, 'WS_AUTH_TIMEOUT_MS', 5_000),
      wsHeartbeatIntervalMs: intEnv(env, 'WS_HEARTBEAT_INTERVAL_MS', 30_000),
      wsHeartbeatTimeoutMs: intEnv(env, 'WS_HEARTBEAT_TIMEOUT_MS', 90_000),
    },
  };
}
