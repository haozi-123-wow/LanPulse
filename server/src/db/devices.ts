import type { Pool, PoolConnection, RowDataPacket } from 'mysql2/promise';
import { ApiError } from '../errors.js';
import type { DeviceRow, LanEndpoint, Queryable } from './types.js';

function metaKey(groupId: string): string {
  return `roster_version:${groupId}`;
}

function asRows(rows: unknown): RowDataPacket[] {
  return rows as RowDataPacket[];
}

export async function findDevice(conn: Queryable, deviceId: string): Promise<DeviceRow | null> {
  const [rows] = await conn.query('SELECT * FROM `devices` WHERE `device_id` = ? LIMIT 1', [
    deviceId,
  ]);
  const list = asRows(rows);
  return (list[0] as DeviceRow | undefined) ?? null;
}

export async function listGroupDevices(conn: Queryable, groupId: string): Promise<DeviceRow[]> {
  const [rows] = await conn.query(
    'SELECT * FROM `devices` WHERE `group_id` = ? ORDER BY `created_at` ASC',
    [groupId],
  );
  return asRows(rows) as unknown as DeviceRow[];
}

export async function getRosterVersion(conn: Queryable, groupId: string): Promise<number> {
  const [rows] = await conn.query(
    'SELECT CAST(`meta_value` AS UNSIGNED) AS `v` FROM `meta` WHERE `meta_key` = ? LIMIT 1',
    [metaKey(groupId)],
  );
  const first = asRows(rows)[0] as { v?: number | string } | undefined;
  return first?.v === undefined ? 0 : Number(first.v);
}

/**
 * 事务内原子递增 roster_version。
 * SQL 与 docs/PHASE1_DESIGN.md §3.2 保持一致（MySQL 5.7 兼容）。
 */
export async function bumpRosterVersion(
  conn: Queryable,
  groupId: string,
  now: number,
): Promise<number> {
  const key = metaKey(groupId);
  await conn.query(
    'INSERT INTO `meta` (`meta_key`, `meta_value`, `updated_at`) VALUES (?, ?, ?) ' +
      'ON DUPLICATE KEY UPDATE ' +
      '`meta_value` = CAST(CAST(`meta_value` AS UNSIGNED) + 1 AS CHAR), ' +
      '`updated_at` = VALUES(`updated_at`)',
    [key, '1', now],
  );
  const version = await getRosterVersion(conn, groupId);
  if (!Number.isSafeInteger(version) || version <= 0) {
    throw new ApiError('INTERNAL_ERROR', 'roster_version 递增失败');
  }
  return version;
}

export async function setRosterVersion(
  conn: Queryable,
  groupId: string,
  version: number,
  now: number,
): Promise<void> {
  await conn.query(
    'INSERT INTO `meta` (`meta_key`, `meta_value`, `updated_at`) VALUES (?, ?, ?) ' +
      'ON DUPLICATE KEY UPDATE `meta_value` = VALUES(`meta_value`), `updated_at` = VALUES(`updated_at`)',
    [metaKey(groupId), String(version), now],
  );
}

export interface RegisterDeviceInput {
  deviceId: string;
  groupId: string;
  name: string;
  platform: string;
  pubkey: string;
  certFp: string | null;
  capabilities: string[];
  now: number;
}

export async function registerDevice(
  pool: Pool,
  input: RegisterDeviceInput,
): Promise<{ device: DeviceRow; rosterVersion: number }> {
  const conn = await pool.getConnection();
  try {
    await conn.beginTransaction();
    const existing = await findDeviceForUpdate(conn, input.deviceId);
    if (existing) {
      throw new ApiError('DEVICE_ALREADY_EXISTS', `设备 ${input.deviceId} 已存在`);
    }
    await conn.query(
      'INSERT INTO `devices` ' +
        '(`device_id`,`group_id`,`name`,`platform`,`pubkey`,`cert_fp`,`capabilities`,`lan_endpoints`,' +
        '`status`,`created_at`,`last_seen_at`,`revoked_at`,`revoked_by`) ' +
        "VALUES (?,?,?,?,?,?,?,NULL,'active',?,?,NULL,NULL)",
      [
        input.deviceId,
        input.groupId,
        input.name,
        input.platform,
        input.pubkey,
        input.certFp,
        JSON.stringify(input.capabilities),
        input.now,
        input.now,
      ],
    );
    const rosterVersion = await bumpRosterVersion(conn, input.groupId, input.now);
    const device = await findDevice(conn, input.deviceId);
    if (!device) throw new ApiError('INTERNAL_ERROR', '注册后读取设备失败');
    await conn.commit();
    return { device, rosterVersion };
  } catch (err) {
    await conn.rollback().catch(() => undefined);
    if (isDuplicateKey(err)) {
      throw new ApiError('DEVICE_ALREADY_EXISTS', `设备 ${input.deviceId} 已存在`);
    }
    throw err;
  } finally {
    conn.release();
  }
}

async function findDeviceForUpdate(
  conn: PoolConnection,
  deviceId: string,
): Promise<DeviceRow | null> {
  const [rows] = await conn.query(
    'SELECT * FROM `devices` WHERE `device_id` = ? LIMIT 1 FOR UPDATE',
    [deviceId],
  );
  const list = asRows(rows);
  return (list[0] as DeviceRow | undefined) ?? null;
}

function isDuplicateKey(err: unknown): boolean {
  return (
    typeof err === 'object' &&
    err !== null &&
    (err as { code?: string }).code === 'ER_DUP_ENTRY'
  );
}

export interface RevokeResult {
  device: DeviceRow;
  rosterVersion: number;
  changed: boolean;
}

export async function revokeDevice(
  pool: Pool,
  targetDeviceId: string,
  callerDeviceId: string,
  now: number,
): Promise<RevokeResult> {
  const conn = await pool.getConnection();
  try {
    await conn.beginTransaction();
    const target = await findDeviceForUpdate(conn, targetDeviceId);
    if (!target) throw new ApiError('NOT_FOUND', '目标设备不存在');
    const caller = await findDevice(conn, callerDeviceId);
    if (!caller) throw new ApiError('DEVICE_NOT_FOUND', '操作者不存在');
    if (caller.group_id !== target.group_id) {
      throw new ApiError('FORBIDDEN', '不能跨组吊销设备');
    }
    if (target.status === 'revoked') {
      const rosterVersion = await getRosterVersion(conn, target.group_id);
      await conn.commit();
      return { device: target, rosterVersion, changed: false };
    }
    const [result] = await conn.query(
      "UPDATE `devices` SET `status` = 'revoked', `revoked_at` = ?, `revoked_by` = ? " +
        "WHERE `device_id` = ? AND `status` = 'active'",
      [now, callerDeviceId, targetDeviceId],
    );
    const affected = (result as { affectedRows?: number }).affectedRows ?? 0;
    if (affected === 0) {
      // 并发下已被其他请求吊销：幂等处理
      const rosterVersion = await getRosterVersion(conn, target.group_id);
      await conn.commit();
      return { device: { ...target, status: 'revoked' }, rosterVersion, changed: false };
    }
    const rosterVersion = await bumpRosterVersion(conn, target.group_id, now);
    const updated = (await findDevice(conn, targetDeviceId)) ?? target;
    await conn.commit();
    return { device: updated, rosterVersion, changed: true };
  } catch (err) {
    await conn.rollback().catch(() => undefined);
    throw err;
  } finally {
    conn.release();
  }
}

export async function touchLastSeen(
  conn: Queryable,
  deviceId: string,
  now: number,
): Promise<void> {
  await conn.query('UPDATE `devices` SET `last_seen_at` = ? WHERE `device_id` = ?', [
    now,
    deviceId,
  ]);
}

export async function updateEndpoints(
  conn: Queryable,
  deviceId: string,
  certFp: string | null,
  endpoints: LanEndpoint[] | null,
  now: number,
): Promise<void> {
  await conn.query(
    'UPDATE `devices` SET `cert_fp` = COALESCE(?, `cert_fp`), `lan_endpoints` = ?, `last_seen_at` = ? ' +
      'WHERE `device_id` = ?',
    [certFp, endpoints === null ? null : JSON.stringify(endpoints), now, deviceId],
  );
}
