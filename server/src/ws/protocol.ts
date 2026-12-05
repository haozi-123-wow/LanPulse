/** WSS 协议帧定义（docs/PHASE1_DESIGN.md §5.3） */

export const WS_CLOSE = {
  AUTH_TIMEOUT: 4001,
  AUTH_FAILED: 4002,
  REVOKED: 4003,
  REPLACED: 4004,
} as const;

export interface ClientAuthFrame {
  type: 'auth';
  device_id: string;
  timestamp: number;
  nonce: string;
  roster_version: number;
  signature: string;
}

export interface ClientPingFrame {
  type: 'ping';
  ts?: number;
}

export interface Envelope {
  id: string;
  type: string;
  from: string;
  to: string;
  ts: number;
  ttl_ms: number;
  payload: unknown;
}

export interface ServerFrame {
  type: string;
  [key: string]: unknown;
}

export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}
