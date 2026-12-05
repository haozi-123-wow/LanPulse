import type { Pool } from 'mysql2/promise';
import { ApiError } from '../errors.js';

const REQUIRED_TABLES: Record<string, string[]> = {
  meta: ['meta_key', 'meta_value', 'updated_at'],
  devices: [
    'device_id',
    'group_id',
    'name',
    'platform',
    'pubkey',
    'cert_fp',
    'capabilities',
    'lan_endpoints',
    'status',
    'created_at',
    'last_seen_at',
    'revoked_at',
    'revoked_by',
  ],
  transfer_tasks: [
    'task_id',
    'group_id',
    'from_device_id',
    'to_device_id',
    'file_name',
    'file_size',
    'file_sha256',
    'cos_key',
    'upload_mode',
    'cos_upload_id',
    'chunk_size',
    'total_parts',
    'status',
    'created_at',
    'expires_at',
  ],
};

/**
 * 启动自检：确认数据库可连接、3 张表与关键列齐全。
 * 失败抛出 ApiError('DB_UNAVAILABLE')，由 index.ts 打印可操作的修复提示。
 */
export async function assertSchema(pool: Pool): Promise<void> {
  let rows: Array<{ TABLE_NAME: string; COLUMN_NAME: string }>;
  try {
    const [result] = await pool.query(
      'SELECT `TABLE_NAME`, `COLUMN_NAME` FROM `information_schema`.`COLUMNS` ' +
        'WHERE `TABLE_SCHEMA` = DATABASE() AND `TABLE_NAME` IN (?, ?, ?)',
      Object.keys(REQUIRED_TABLES),
    );
    rows = result as Array<{ TABLE_NAME: string; COLUMN_NAME: string }>;
  } catch (err) {
    throw new ApiError(
      'DB_UNAVAILABLE',
      `数据库连接或自检失败：${(err as Error).message}。请检查 MYSQL_* 配置并执行 npm run migrate`,
    );
  }

  const present = new Map<string, Set<string>>();
  for (const row of rows) {
    const table = String(row.TABLE_NAME);
    const column = String(row.COLUMN_NAME);
    if (!present.has(table)) present.set(table, new Set());
    present.get(table)!.add(column);
  }

  const missing: string[] = [];
  for (const [table, columns] of Object.entries(REQUIRED_TABLES)) {
    const found = present.get(table);
    if (!found) {
      missing.push(`${table}（整表缺失）`);
      continue;
    }
    const lost = columns.filter((column) => !found.has(column));
    if (lost.length > 0) missing.push(`${table}.${lost.join(',')}`);
  }

  if (missing.length > 0) {
    throw new ApiError(
      'DB_UNAVAILABLE',
      `数据库结构不完整（缺少 ${missing.join('；')}）。请执行 npm run migrate 建表`,
    );
  }
}
