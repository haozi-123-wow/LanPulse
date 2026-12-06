import { after, before, describe, it } from 'node:test';
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import type { AddressInfo } from 'node:net';
import type { FastifyInstance } from 'fastify';
import { buildApp } from '../../src/app.js';
import {
  TestWsClient,
  generateDeviceKeys,
  newNonce,
  registerDevice,
  signedRequest,
  testConfig,
  type DeviceKeyPair,
} from '../helpers.js';

const DEPLOY_SECRET = process.env.DEPLOY_SECRET ?? 'dev-deploy-secret-please-change-0123456789';

let app: FastifyInstance;
let baseUrl: string;
let wsUrl: string;
let keysA: DeviceKeyPair;
let keysB: DeviceKeyPair;
let keysC: DeviceKeyPair;
const A = 'dev-a-0001';
const B = 'dev-b-0001';
const C = 'dev-c-0001';

async function deviceCount(): Promise<number> {
  const [rows] = (await app.db.query('SELECT COUNT(*) AS c FROM devices')) as [
    Array<{ c: number }>,
    unknown,
  ];
  return Number(rows[0]!.c);
}

function envelope(
  overrides: Partial<{
    id: string;
    type: string;
    from: string;
    to: string;
    ts: number;
    ttl_ms: number;
    payload: Record<string, unknown>;
  }> = {},
): Record<string, unknown> {
  return {
    id: crypto.randomUUID(),
    type: 'file_offer',
    from: A,
    to: B,
    ts: Date.now(),
    ttl_ms: 5_000,
    payload: { file_name: 'demo.txt', size: 3 },
    ...overrides,
  };
}

describe('Phase 1 验收（T1–T8）', () => {
  before(async () => {
    const config = testConfig({ wsAuthTimeoutMs: 2_000, wsHeartbeatIntervalMs: 30_000 });
    app = await buildApp({ config, logger: false });
    await app.listen({ port: 0, host: '127.0.0.1' });
    const address = app.server.address() as AddressInfo;
    baseUrl = `http://127.0.0.1:${address.port}`;
    wsUrl = `ws://127.0.0.1:${address.port}/ws`;
    await app.db.query('TRUNCATE TABLE devices');
    await app.db.query('TRUNCATE TABLE meta');
    keysA = generateDeviceKeys();
    keysB = generateDeviceKeys();
    keysC = generateDeviceKeys();
  });

  after(async () => {
    await app?.close();
  });

  it('T1 错误部署密钥返回 401，且不写入数据库', async () => {
    const result = await registerDevice({
      baseUrl,
      deploySecret: 'wrong-secret',
      deviceId: A,
      name: '设备 A',
      keys: keysA,
    });
    assert.equal(result.status, 401);
    assert.equal(result.json.ok, false);
    assert.equal(result.json.error.code, 'INVALID_DEPLOY_SECRET');
    assert.equal(await deviceCount(), 0);
  });

  it('T2 两台设备注册后名册版本递增且互相可见', async () => {
    const regA = await registerDevice({
      baseUrl,
      deploySecret: DEPLOY_SECRET,
      deviceId: A,
      name: '设备 A',
      keys: keysA,
    });
    assert.equal(regA.status, 201);
    assert.equal(regA.json.data.device_id, A);
    assert.equal(regA.json.data.roster_version, 1);

    const regB = await registerDevice({
      baseUrl,
      deploySecret: DEPLOY_SECRET,
      deviceId: B,
      name: '设备 B',
      platform: 'android',
      keys: keysB,
    });
    assert.equal(regB.status, 201);
    assert.equal(regB.json.data.roster_version, 2);

    const list = await signedRequest(baseUrl, {
      path: '/api/v1/devices?since_version=0',
      deviceId: A,
      keys: keysA,
    });
    assert.equal(list.status, 200);
    assert.equal(list.json.data.roster_version, 2);
    assert.equal(list.json.data.changed, true);
    const ids = list.json.data.devices.map((d: { device_id: string }) => d.device_id).sort();
    assert.deepEqual(ids, [A, B]);
    // pubkey 对外可见，group_id 不下发
    const a = list.json.data.devices.find((d: any) => d.device_id === A);
    assert.equal(a.pubkey, keysA.pubkey);
    assert.equal('group_id' in a, false);

    // 登录：本机私钥签名取回自己的分组，无需 deploy_secret
    const self = await signedRequest(baseUrl, {
      path: '/api/v1/devices/me',
      deviceId: A,
      keys: keysA,
    });
    assert.equal(self.status, 200);
    assert.equal(self.json.data.device.device_id, A);
    assert.equal(self.json.data.device.group_id, 'default');
    assert.equal(self.json.data.roster_version, 2);

    // 已是最新版本时不重复下发设备明细
    const again = await signedRequest(baseUrl, {
      path: '/api/v1/devices?since_version=2',
      deviceId: A,
      keys: keysA,
    });
    assert.equal(again.json.data.changed, false);
    assert.equal(again.json.data.devices, undefined);
  });

  it('T3 重放 nonce 返回 401 NONCE_REPLAYED', async () => {
    const nonce = newNonce();
    const first = await signedRequest(baseUrl, {
      path: '/api/v1/devices?since_version=0',
      deviceId: A,
      keys: keysA,
      nonce,
    });
    assert.equal(first.status, 200);
    const second = await signedRequest(baseUrl, {
      path: '/api/v1/devices?since_version=0',
      deviceId: A,
      keys: keysA,
      nonce,
    });
    assert.equal(second.status, 401);
    assert.equal(second.json.error.code, 'NONCE_REPLAYED');
  });

  it('T4 时间戳超出窗口返回 401 TIMESTAMP_EXPIRED', async () => {
    const stale = Date.now() - 120_000 - 10_000;
    const result = await signedRequest(baseUrl, {
      path: '/api/v1/devices?since_version=0',
      deviceId: A,
      keys: keysA,
      timestamp: stale,
    });
    assert.equal(result.status, 401);
    assert.equal(result.json.error.code, 'TIMESTAMP_EXPIRED');
  });

  it('T5 篡改请求体返回 401 INVALID_SIGNATURE', async () => {
    const body = JSON.stringify({
      cert_fp: 'a'.repeat(64),
      lan_endpoints: [{ ip: '192.168.1.10', port: 40100 }],
    });
    const result = await signedRequest(baseUrl, {
      method: 'PUT',
      path: '/api/v1/devices/me/endpoints',
      rawBody: `${body} `,
      signBody: body,
      deviceId: A,
      keys: keysA,
    });
    assert.equal(result.status, 401);
    assert.equal(result.json.error.code, 'INVALID_SIGNATURE');
  });

  it('T6 WSS：A↔B 投递成功，过期 TTL 消息被丢弃，离线返回 PEER_OFFLINE', async () => {
    // C 在吊销前注册（供 T8 使用），使名册版本到 3
    const regC = await registerDevice({
      baseUrl,
      deploySecret: DEPLOY_SECRET,
      deviceId: C,
      name: '设备 C（保持离线）',
      platform: 'android',
      keys: keysC,
    });
    assert.equal(regC.status, 201);
    assert.equal(regC.json.data.roster_version, 3);

    const wsA = await TestWsClient.connect(wsUrl);
    const wsB = await TestWsClient.connect(wsUrl);
    try {
      const authA = await wsA.authenticate(A, keysA, 3);
      assert.equal(authA.type, 'auth_ok');
      assert.equal(authA.roster_version, 3);
      assert.deepEqual(authA.online_device_ids, [A]);

      const authB = await wsB.authenticate(B, keysB, 3);
      assert.equal(authB.type, 'auth_ok');
      assert.deepEqual(authB.online_device_ids.sort(), [A, B].sort());

      // 在线状态广播
      const presence = await wsA.waitFor(
        (m) => m.type === 'presence_update' && m.device_id === B && m.online === true,
      );
      assert.equal(presence.online, true);

      // 正常投递
      const good = envelope();
      wsA.send(good);
      const received = await wsB.waitFor((m) => m.id === good.id);
      assert.equal(received.type, 'file_offer');
      assert.equal(received.from, A);
      assert.equal(received.to, B);
      assert.deepEqual(received.payload, { file_name: 'demo.txt', size: 3 });

      // 过期消息：ts 已超过 ttl
      const expired = envelope({ ts: Date.now() - 5_000, ttl_ms: 1_000 });
      wsA.send(expired);
      await wsB.expectNone((m) => m.id === expired.id, 400);
      // 发送方不应收到投递错误
      await wsA.expectNone((m) => m.type === 'delivery_error' && m.ref_id === expired.id, 100);

      // B 断开后投递 → PEER_OFFLINE
      wsB.close();
      await wsA.waitFor((m) => m.type === 'presence_update' && m.device_id === B && m.online === false);
      const offline = envelope();
      wsA.send(offline);
      const err = await wsA.waitFor((m) => m.type === 'delivery_error' && m.ref_id === offline.id);
      assert.equal(err.reason, 'PEER_OFFLINE');
    } finally {
      wsA.close();
      wsB.close();
    }
  });

  it('T7 吊销在线设备 B：收到 device_revoked + 4003，后续请求 403，重连被拒', async () => {
    const wsA = await TestWsClient.connect(wsUrl);
    const wsB = await TestWsClient.connect(wsUrl);
    let wsB2: TestWsClient | null = null;
    try {
      await wsA.authenticate(A, keysA, 3);
      const authB = await wsB.authenticate(B, keysB, 3);
      assert.equal(authB.type, 'auth_ok');

      const revoked = await signedRequest(baseUrl, {
        method: 'POST',
        path: `/api/v1/devices/${B}/revoke`,
        deviceId: A,
        keys: keysA,
      });
      assert.equal(revoked.status, 200);
      assert.equal(revoked.json.data.status, 'revoked');
      assert.equal(revoked.json.data.roster_version, 4);

      // B 先收到通知帧，再被 4003 关闭
      const notice = await wsB.waitFor((m) => m.type === 'device_revoked');
      assert.equal(notice.payload.device_id, B);
      const closed = await wsB.closed;
      assert.equal(closed.code, 4003);

      // A 也收到组内广播
      const broadcast = await wsA.waitFor(
        (m) => m.type === 'device_revoked' && m.device_id === B,
      );
      assert.equal(broadcast.roster_version, 4);

      // B 后续 HTTP 请求 403
      const after = await signedRequest(baseUrl, {
        path: '/api/v1/devices?since_version=0',
        deviceId: B,
        keys: keysB,
      });
      assert.equal(after.status, 403);
      assert.equal(after.json.error.code, 'DEVICE_REVOKED');

      // B 重连：鉴权阶段即被 4003 拒绝，客户端据此停止重连
      wsB2 = await TestWsClient.connect(wsUrl);
      const authB2 = await wsB2.authenticate(B, keysB, 4).catch(() => null);
      if (authB2) {
        assert.equal(authB2.type, 'auth_error');
      }
      const closed2 = await wsB2.closed;
      assert.equal(closed2.code, 4003);
    } finally {
      wsA.close();
      wsB.close();
      wsB2?.close();
    }
  });

  it('T8 离线的 C 用旧名册版本鉴权，收到 roster_sync', async () => {
    const wsC = await TestWsClient.connect(wsUrl);
    try {
      // C 记录的版本是注册时的 3；B 已被吊销，服务端版本为 4
      const authC = await wsC.authenticate(C, keysC, 3);
      assert.equal(authC.type, 'auth_ok');
      assert.equal(authC.roster_version, 4);
      const sync = await wsC.waitFor((m) => m.type === 'roster_sync');
      assert.equal(sync.to, C);
      assert.equal(sync.payload.roster_version, 4);
      const bInRoster = sync.payload.devices.find((d: any) => d.device_id === B);
      assert.ok(bInRoster);
      assert.equal(bInRoster.status, 'revoked');
      // 离线设备不会出现在在线列表
      assert.deepEqual(sync.payload.online_device_ids, [C]);
    } finally {
      wsC.close();
    }
  });

  it('T9 心跳超时被服务端断开时，同组设备收到离线广播', async () => {
    const heartbeatApp = await buildApp({
      config: testConfig({
        wsHeartbeatTimeoutMs: 400,
        wsHeartbeatIntervalMs: 400,
      }),
      logger: false,
    });
    await heartbeatApp.listen({ port: 0, host: '127.0.0.1' });
    const address = heartbeatApp.server.address() as AddressInfo;
    const hbBaseUrl = `http://127.0.0.1:${address.port}`;
    const hbWsUrl = `ws://127.0.0.1:${address.port}/ws`;
    const keysD = generateDeviceKeys();
    const keysE = generateDeviceKeys();
    const D = 'dev-d-heartbeat';
    const E = 'dev-e-heartbeat';
    let wsD: TestWsClient | undefined;
    let wsE: TestWsClient | undefined;
    try {
      const registrations: Array<[string, DeviceKeyPair, string]> = [
        [D, keysD, '心跳-D'],
        [E, keysE, '心跳-E'],
      ];
      for (const [deviceId, keys, name] of registrations) {
        const registered = await registerDevice({
          baseUrl: hbBaseUrl,
          deploySecret: DEPLOY_SECRET,
          deviceId,
          name,
          keys,
        });
        assert.equal(registered.status, 201);
      }

      wsD = await TestWsClient.connect(hbWsUrl);
      const authD = await wsD.authenticate(D, keysD, 0);
      assert.equal(authD.type, 'auth_ok');

      const eClient = await TestWsClient.connect(hbWsUrl);
      wsE = eClient;
      const authE = await eClient.authenticate(E, keysE, 0);
      assert.equal(authE.type, 'auth_ok');

      // D 静默不发心跳；E 持续 ping 保持在线。
      const pinger = setInterval(
        () => eClient.send({ type: 'ping', ts: Date.now() }),
        150,
      );
      let offline: any;
      try {
        offline = await eClient.waitFor(
          (m) =>
            m.type === 'presence_update' &&
            m.device_id === D &&
            m.online === false,
          8_000,
        );
      } finally {
        clearInterval(pinger);
      }
      assert.equal(offline.online, false);
    } finally {
      wsD?.close();
      wsE?.close();
      await heartbeatApp.close();
    }
  });
});
