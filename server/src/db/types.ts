import type { Pool, PoolConnection } from 'mysql2/promise';

export interface LanEndpoint {
  ip: string;
  port: number;
}

export interface DeviceRow {
  device_id: string;
  group_id: string;
  name: string;
  platform: string;
  pubkey: string;
  cert_fp: string | null;
  capabilities: unknown;
  lan_endpoints: unknown;
  status: 'active' | 'revoked' | string;
  created_at: number;
  last_seen_at: number;
  revoked_at: number | null;
  revoked_by: string | null;
}

/** 对外（HTTP 响应 / 名册帧）输出的设备结构 */
export interface DeviceView {
  device_id: string;
  group_id: string;
  name: string;
  platform: string;
  pubkey: string;
  cert_fp: string | null;
  capabilities: unknown[];
  lan_endpoints: LanEndpoint[] | null;
  status: string;
  last_seen_at: number;
}

export type Queryable = Pool | PoolConnection;

/** MySQL JSON 列在 mysql2 中可能是字符串也可能是已解析对象，统一处理 */
export function parseJsonColumn<T>(value: unknown, fallback: T): T {
  if (value === null || value === undefined) return fallback;
  if (typeof value === 'string') {
    try {
      return JSON.parse(value) as T;
    } catch {
      return fallback;
    }
  }
  return value as T;
}

export function toDeviceView(row: DeviceRow): DeviceView {
  return {
    device_id: row.device_id,
    group_id: row.group_id,
    name: row.name,
    platform: row.platform,
    pubkey: row.pubkey,
    cert_fp: row.cert_fp,
    capabilities: parseJsonColumn<unknown[]>(row.capabilities, []),
    lan_endpoints: parseJsonColumn<LanEndpoint[] | null>(row.lan_endpoints, null),
    status: row.status,
    last_seen_at: Number(row.last_seen_at),
  };
}
