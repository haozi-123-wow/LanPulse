import mysql from 'mysql2/promise';
import type { MysqlConfig } from '../config.js';

export function createPool(config: MysqlConfig): mysql.Pool {
  return mysql.createPool({
    host: config.host,
    port: config.port,
    user: config.user,
    password: config.password,
    database: config.database,
    connectionLimit: config.poolLimit,
    waitForConnections: true,
    charset: 'utf8mb4_unicode_ci',
    timezone: 'Z',
    supportBigNumbers: true,
    bigNumberStrings: false,
    // 统一以字符串形式取回 JSON 列，避免驱动版本差异导致类型漂移
    jsonStrings: true,
  });
}
