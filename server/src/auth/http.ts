import type { FastifyRequest } from 'fastify';
import type { AppConfig } from '../config.js';
import type { NonceCache } from './nonce.js';
import type { Pool } from 'mysql2/promise';
import { ApiError } from '../errors.js';
import { findDevice, touchLastSeen } from '../db/devices.js';
import type { DeviceRow } from '../db/types.js';
import {
  buildHttpSigningString,
  isValidNonce,
  isValidTimestamp,
  verifyEd25519,
} from './canonical.js';

const DEVICE_ID_RE = /^[A-Za-z0-9._:-]{1,64}$/;
const BASE64_RE = /^[A-Za-z0-9+/]+={0,2}$/;

function headerValue(req: FastifyRequest, name: string): string | undefined {
  const raw = req.headers[name];
  if (Array.isArray(raw)) return raw[0];
  return raw;
}

/**
 * HTTP Ed25519 验签 + 时间戳窗口 + nonce 防重放。
 * 严格按 docs/PHASE1_DESIGN.md §4.4 的顺序执行。
 */
export class HttpAuthenticator {
  private readonly config: AppConfig;
  private readonly db: Pool;
  private readonly nonces: NonceCache;
  private readonly lastSeenWrites = new Map<string, number>();
  private readonly lastSeenThrottleMs: number;

  constructor(options: {
    config: AppConfig;
    db: Pool;
    nonces: NonceCache;
    lastSeenThrottleMs?: number;
  }) {
    this.config = options.config;
    this.db = options.db;
    this.nonces = options.nonces;
    this.lastSeenThrottleMs = options.lastSeenThrottleMs ?? 60_000;
  }

  /** 供 Fastify preHandler 使用：验签通过后返回设备记录 */
  handler = async (req: FastifyRequest): Promise<void> => {
    req.device = await this.authenticate(req);
  };

  async authenticate(req: FastifyRequest): Promise<DeviceRow> {
    // 1. 字段完整性 + 格式
    const deviceId = headerValue(req, 'x-device-id');
    const timestamp = headerValue(req, 'x-timestamp');
    const nonce = headerValue(req, 'x-nonce');
    const signature = headerValue(req, 'x-signature');

    if (!deviceId || !DEVICE_ID_RE.test(deviceId)) {
      throw new ApiError('BAD_REQUEST', 'X-Device-Id 缺失或格式非法');
    }
    if (!isValidTimestamp(timestamp)) {
      throw new ApiError('BAD_REQUEST', 'X-Timestamp 缺失或不是合法的 Unix 毫秒时间戳');
    }
    if (!isValidNonce(nonce)) {
      throw new ApiError('BAD_REQUEST', 'X-Nonce 缺失或不是 32 位小写 hex');
    }
    if (!signature || !BASE64_RE.test(signature)) {
      throw new ApiError('BAD_REQUEST', 'X-Signature 缺失或不是 Base64');
    }

    // 2. 时间窗
    const now = Date.now();
    if (Math.abs(now - Number(timestamp)) > this.config.auth.timeWindowMs) {
      throw new ApiError('TIMESTAMP_EXPIRED', `请求时间戳超出 ±${this.config.auth.timeWindowMs}ms 窗口`);
    }

    // 3. 设备存在性 + 状态
    const device = await findDevice(this.db, deviceId);
    if (!device) throw new ApiError('DEVICE_NOT_FOUND', `设备 ${deviceId} 未注册`);
    if (device.status !== 'active') {
      throw new ApiError('DEVICE_REVOKED', 'Device has been revoked');
    }

    // 4. nonce 重放
    if (this.nonces.has(deviceId, nonce, now)) {
      throw new ApiError('NONCE_REPLAYED', '该 nonce 已被使用');
    }

    // 5. 验签
    const signingString = buildHttpSigningString({
      method: req.method,
      pathAndQuery: req.raw.url ?? req.url,
      timestamp,
      nonce,
      body: req.rawBody ?? Buffer.alloc(0),
    });
    if (!verifyEd25519(device.pubkey, signingString, signature)) {
      throw new ApiError('INVALID_SIGNATURE', 'Ed25519 签名无效');
    }

    // 6. 记录 nonce + 节流更新 last_seen_at
    this.nonces.add(deviceId, nonce, now);
    await this.touchLastSeenThrottled(deviceId, now);
    return device;
  }

  private async touchLastSeenThrottled(deviceId: string, now: number): Promise<void> {
    const last = this.lastSeenWrites.get(deviceId) ?? 0;
    if (now - last < this.lastSeenThrottleMs) return;
    this.lastSeenWrites.set(deviceId, now);
    try {
      await touchLastSeen(this.db, deviceId, now);
    } catch {
      // last_seen_at 只用于展示，写失败不影响鉴权结果
      this.lastSeenWrites.delete(deviceId);
    }
  }
}
