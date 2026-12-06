import net from 'node:net';
import { randomUUID } from 'node:crypto';
import type { FastifyPluginAsync, FastifyRequest } from 'fastify';
import { ApiError } from '../errors.js';
import {
  buildRegisterSigningString,
  isValidNonce,
  publicKeyFromRawBase64,
  timingSafeEqualString,
  verifyEd25519,
} from '../auth/canonical.js';
import {
  bumpRosterVersion,
  findDevice,
  getRosterVersion,
  registerDevice,
  revokeDevice,
  updateEndpoints,
} from '../db/devices.js';
import type { LanEndpoint } from '../db/types.js';

const PLATFORMS = new Set(['android', 'linux', 'windows']);
const CERT_FP_RE = /^[0-9a-f]{64}$/;
const DEVICE_ID_RE = /^[A-Za-z0-9._:-]{1,64}$/;
const MAX_CAPABILITIES = 32;
const MAX_NAME_LEN = 128;
const MAX_ENDPOINTS = 8;

function fail(message: string): never {
  throw new ApiError('BAD_REQUEST', message);
}

function asRecord(value: unknown): Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    fail('请求体必须是 JSON 对象');
  }
  return value as Record<string, unknown>;
}

function str(body: Record<string, unknown>, key: string, max: number): string {
  const value = body[key];
  if (typeof value !== 'string' || value.length === 0 || value.length > max) {
    fail(`${key} 缺失或长度非法`);
  }
  return value;
}

function optStr(body: Record<string, unknown>, key: string, max: number): string | null {
  const value = body[key];
  if (value === undefined || value === null) return null;
  if (typeof value !== 'string' || value.length === 0 || value.length > max) {
    fail(`${key} 格式非法`);
  }
  return value;
}

function positiveInt(body: Record<string, unknown>, key: string): number {
  const value = body[key];
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value <= 0) {
    fail(`${key} 缺失或不是正整数`);
  }
  return value;
}

function stringArray(body: Record<string, unknown>, key: string, maxItems: number): string[] {
  const value = body[key];
  if (value === undefined || value === null) return [];
  if (!Array.isArray(value)) fail(`${key} 必须是字符串数组`);
  if (value.length > maxItems) fail(`${key} 超过上限 ${maxItems}`);
  const seen = new Set<string>();
  for (const item of value) {
    if (typeof item !== 'string' || item.length === 0 || item.length > 64) {
      fail(`${key} 含非法元素`);
    }
    seen.add(item);
  }
  return [...seen];
}

function parseEndpoints(body: Record<string, unknown>, key: string): LanEndpoint[] | null {
  const value = body[key];
  if (value === undefined || value === null) return null;
  if (!Array.isArray(value)) fail(`${key} 必须是数组`);
  if (value.length > MAX_ENDPOINTS) fail(`${key} 超过上限 ${MAX_ENDPOINTS}`);
  const endpoints: LanEndpoint[] = [];
  for (const item of value) {
    const record = asRecord(item);
    const ip = record.ip;
    const port = record.port;
    if (typeof ip !== 'string' || net.isIP(ip) === 0) fail(`${key} 含非法 ip`);
    if (ip === '127.0.0.1' || ip === '::1' || ip === '0.0.0.0') fail(`${key} 不允许回环地址`);
    if (typeof port !== 'number' || !Number.isInteger(port) || port < 1 || port > 65_535) {
      fail(`${key} 含非法 port`);
    }
    endpoints.push({ ip, port });
  }
  return endpoints;
}

function requireDevice(req: FastifyRequest) {
  if (!req.device) throw new ApiError('DEVICE_NOT_FOUND', '未鉴权请求');
  return req.device;
}

export const deviceRoutes: FastifyPluginAsync = async (app) => {
  const auth = app.httpAuth.handler;

  // ------------------------------------------------------------------ 注册（免签名，校验 deploy_secret + 私钥持有证明）
  app.post('/devices/register', async (req, reply) => {
    const body = asRecord(req.body);

    // 1. 常量时间比较部署密钥（放在最前，避免向错误密钥泄露字段校验信息）
    const secret = typeof body.deploy_secret === 'string' ? body.deploy_secret : '';
    if (!timingSafeEqualString(secret, app.config.deploySecret)) {
      throw new ApiError('INVALID_DEPLOY_SECRET', '部署密钥错误');
    }

    // 2. 字段校验
    const deviceId = str(body, 'device_id', 64);
    if (!DEVICE_ID_RE.test(deviceId)) fail('device_id 格式非法');
    const name = str(body, 'name', MAX_NAME_LEN);
    const platform = str(body, 'platform', 16);
    if (!PLATFORMS.has(platform)) fail(`platform 必须是 ${[...PLATFORMS].join(' / ')}`);
    const pubkey = str(body, 'pubkey', 128);
    if (!publicKeyFromRawBase64(pubkey)) fail('pubkey 必须是 Raw 32B Ed25519 公钥的标准 Base64');
    const certFp = optStr(body, 'cert_fp', 128);
    if (certFp !== null && !CERT_FP_RE.test(certFp)) fail('cert_fp 必须是 64 位小写 hex');
    const capabilities = stringArray(body, 'capabilities', MAX_CAPABILITIES);
    if (capabilities.length === 0) fail('capabilities 不能为空');
    const timestamp = positiveInt(body, 'timestamp');
    const nonce = str(body, 'nonce', 64);
    if (!isValidNonce(nonce)) fail('nonce 必须是 32 位小写 hex');
    const proofSignature = str(body, 'proof_signature', 256);

    // 3. 时间窗
    const now = Date.now();
    if (Math.abs(now - timestamp) > app.config.auth.timeWindowMs) {
      throw new ApiError('TIMESTAMP_EXPIRED', '注册请求时间戳超出允许窗口');
    }

    // 4. 防重放
    if (app.nonces.has(deviceId, nonce, now)) {
      throw new ApiError('NONCE_REPLAYED', '该 nonce 已被使用');
    }

    // 5. 私钥持有证明：REGISTER\n{device_id}\n{pubkey}\n{timestamp}\n{nonce}
    const proofString = buildRegisterSigningString({
      deviceId,
      pubkey,
      timestamp: String(timestamp),
      nonce,
    });
    if (!verifyEd25519(pubkey, proofString, proofSignature)) {
      throw new ApiError('INVALID_SIGNATURE', '注册自签名无效');
    }

    // 6. 事务写入 + 递增 roster_version
    const { device, rosterVersion } = await registerDevice(app.db, {
      deviceId,
      groupId: app.config.defaultGroupId,
      name,
      platform,
      pubkey,
      certFp,
      capabilities,
      now,
    });
    app.nonces.add(deviceId, nonce, now);

    // 7. 通知同组在线设备
    try {
      await app.hub.broadcastRosterSync(device.group_id, device.device_id);
    } catch (err) {
      req.log.warn({ err }, '注册后广播 roster_sync 失败');
    }

    return reply.status(201).send({
      ok: true,
      data: {
        device_id: device.device_id,
        group_id: device.group_id,
        roster_version: rosterVersion,
      },
    });
  });

  // ------------------------------------------------------------------ 名册
  app.get('/devices', { preHandler: auth }, async (req) => {
    const caller = requireDevice(req);
    const rawSince = (req.query as { since_version?: string } | undefined)?.since_version;
    const sinceVersion = rawSince === undefined ? 0 : Number(rawSince);
    if (!Number.isSafeInteger(sinceVersion) || sinceVersion < 0) {
      fail('since_version 必须是非负整数');
    }

    const snapshot = await app.hub.loadRoster(caller.group_id);
    if (snapshot.rosterVersion <= sinceVersion) {
      return {
        ok: true,
        data: {
          roster_version: snapshot.rosterVersion,
          changed: false,
          online_device_ids: snapshot.onlineDeviceIds,
        },
      };
    }

    return {
      ok: true,
      data: {
        roster_version: snapshot.rosterVersion,
        changed: true,
        online_device_ids: snapshot.onlineDeviceIds,
        devices: snapshot.devices.map((device) => ({
          device_id: device.device_id,
          name: device.name,
          platform: device.platform,
          pubkey: device.pubkey,
          cert_fp: device.cert_fp,
          capabilities: device.capabilities,
          lan_endpoints: device.lan_endpoints,
          status: device.status,
          last_seen_at: device.last_seen_at,
        })),
      },
    };
  });

  // ------------------------------------------------------------------ 登录
  // 已有设备换机器/重装后，用本地私钥签名即可取回自己的分组和名册版本。
  app.get('/devices/me', { preHandler: auth }, async (req) => {
    const caller = requireDevice(req);
    const device = await findDevice(app.db, caller.device_id);
    if (!device || device.status !== 'active') {
      throw new ApiError('DEVICE_NOT_FOUND', '设备不存在或已被吊销');
    }
    const rosterVersion = await getRosterVersion(app.db, device.group_id);
    return {
      ok: true,
      data: {
        roster_version: rosterVersion,
        device: {
          device_id: device.device_id,
          group_id: device.group_id,
          name: device.name,
          platform: device.platform,
          pubkey: device.pubkey,
          cert_fp: device.cert_fp,
          capabilities: device.capabilities,
          lan_endpoints: device.lan_endpoints,
          status: device.status,
          last_seen_at: device.last_seen_at,
        },
      },
    };
  });

  // ------------------------------------------------------------------ 吊销
  app.post<{ Params: { id: string } }>(
    '/devices/:id/revoke',
    { preHandler: auth },
    async (req) => {
      const caller = requireDevice(req);
      const targetId = req.params.id;
      if (!DEVICE_ID_RE.test(targetId)) fail('目标 device_id 格式非法');
      if (targetId === caller.device_id) {
        throw new ApiError('FORBIDDEN', '不能吊销当前操作的设备自身');
      }

      const result = await revokeDevice(app.db, targetId, caller.device_id, Date.now());
      if (result.changed) {
        app.hub.kickRevoked(result.device.device_id, result.device.group_id, result.rosterVersion);
      }

      return {
        ok: true,
        data: {
          device_id: result.device.device_id,
          status: 'revoked',
          roster_version: result.rosterVersion,
        },
      };
    },
  );

  // ------------------------------------------------------------------ 内网候选地址上报
  app.put('/devices/me/endpoints', { preHandler: auth }, async (req) => {
    const caller = requireDevice(req);
    const body = asRecord(req.body);
    const certFp = optStr(body, 'cert_fp', 128);
    if (certFp !== null && !CERT_FP_RE.test(certFp)) fail('cert_fp 必须是 64 位小写 hex');
    const endpoints = parseEndpoints(body, 'lan_endpoints');
    const now = Date.now();

    await updateEndpoints(app.db, caller.device_id, certFp, endpoints, now);
    // 端点变更后递增名册版本并推送快照，确保后连接/离线的设备也能拿到最新端点。
    await bumpRosterVersion(app.db, caller.group_id, now);
    await app.hub.broadcastRosterSync(caller.group_id);

    app.hub.broadcastToGroup(caller.group_id, caller.device_id, {
      id: randomMessageId(),
      type: 'lan_endpoints_update',
      from: caller.device_id,
      to: '',
      ts: now,
      ttl_ms: 60_000,
      payload: {
        device_id: caller.device_id,
        cert_fp: certFp ?? caller.cert_fp,
        lan_endpoints: endpoints,
      },
    });

    return {
      ok: true,
      data: {
        device_id: caller.device_id,
        cert_fp: certFp ?? caller.cert_fp,
        lan_endpoints: endpoints,
      },
    };
  });
};

function randomMessageId(): string {
  return randomUUID();
}
