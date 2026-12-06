import { after, before, describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { createHash, randomBytes } from 'node:crypto';
import type { FastifyInstance } from 'fastify';
import type { AddressInfo } from 'node:net';
import { buildApp } from '../../src/app.js';
import { MockCosProvider } from '../../src/cos/mock.js';
import {
  TestWsClient,
  generateDeviceKeys,
  registerDevice,
  signedRequest,
  testConfig,
  type DeviceKeyPair,
} from '../helpers.js';

const DEPLOY_SECRET =
  process.env.DEPLOY_SECRET ?? 'dev-deploy-secret-please-change-0123456789';

function sha256Hex(data: Buffer): string {
  return createHash('sha256').update(data).digest('hex');
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

describe('Phase 2 COS 中转', () => {
  let app: FastifyInstance;
  let provider: MockCosProvider;
  let baseUrl: string;
  let wsUrl: string;

  const keysA = generateDeviceKeys();
  const keysB = generateDeviceKeys();
  const keysC = generateDeviceKeys();
  const A = 'dev-p2-a';
  const B = 'dev-p2-b';
  const C = 'dev-p2-c';
  let wsA: TestWsClient;
  let wsB: TestWsClient;

  before(async () => {
    provider = new MockCosProvider('http://127.0.0.1:1');
    app = await buildApp({ config: testConfig(), logger: false, cosProvider: provider });
    await app.listen({ port: 0, host: '127.0.0.1' });
    const address = app.server.address() as AddressInfo;
    baseUrl = `http://127.0.0.1:${address.port}`;
    wsUrl = `ws://127.0.0.1:${address.port}/ws`;
    provider.baseUrl = baseUrl;

    await app.db.query('DELETE FROM `transfer_tasks`');
    await app.db.query('DELETE FROM `devices`');
    await app.db.query('DELETE FROM `meta`');

    for (const [deviceId, keys, name] of [
      [A, keysA, '发送方 A'],
      [B, keysB, '接收方 B'],
      [C, keysC, '旁观者 C'],
    ] as Array<[string, DeviceKeyPair, string]>) {
      const registered = await registerDevice({
        baseUrl,
        deploySecret: DEPLOY_SECRET,
        deviceId,
        name,
        keys,
      });
      assert.equal(registered.status, 201);
    }

    wsA = await TestWsClient.connect(wsUrl);
    const authA = await wsA.authenticate(A, keysA, 0);
    assert.equal(authA.type, 'auth_ok');
    wsB = await TestWsClient.connect(wsUrl);
    const authB = await wsB.authenticate(B, keysB, 0);
    assert.equal(authB.type, 'auth_ok');
  });

  after(async () => {
    wsA?.close();
    wsB?.close();
    await app.close();
  });

  async function initUpload(options: {
    toDeviceId: string;
    fileName: string;
    size: number;
    sha: string;
    keys?: DeviceKeyPair;
  }): Promise<any> {
    const res = await signedRequest(baseUrl, {
      method: 'POST',
      path: '/api/v1/cos/upload/init',
      body: {
        to_device_id: options.toDeviceId,
        file_name: options.fileName,
        file_size: options.size,
        file_sha256: options.sha,
      },
      deviceId: A,
      keys: options.keys ?? keysA,
    });
    assert.equal(res.status, 201, JSON.stringify(res.body));
    return res.json.data;
  }

  async function putTo(url: string, body: Buffer, headers: Record<string, string> = {}): Promise<Response> {
    return fetch(url, {
      method: 'PUT',
      body: new Uint8Array(body),
      headers: { 'content-type': 'application/octet-stream', ...headers },
    });
  }

  it('T9 小文件 single：预签名直传 → 通知 → 下载校验 → 收完删除', async () => {
    const payload = randomBytes(2 * 1024 * 1024);
    const data = await initUpload({
      toDeviceId: B,
      fileName: '../a/b/秘密 报告.pdf',
      size: payload.length,
      sha: sha256Hex(payload),
    });
    assert.equal(data.upload_mode, 'single');
    assert.match(data.put_url, /\/mock-cos\//);

    const put = await putTo(data.put_url, payload, data.required_headers);
    assert.equal(put.status, 200, await put.clone().text());

    const completed = await signedRequest(baseUrl, {
      method: 'POST',
      path: `/api/v1/cos/upload/${data.task_id}/complete`,
      body: {},
      deviceId: A,
      keys: keysA,
    });
    assert.equal(completed.status, 200, JSON.stringify(completed.body));
    assert.equal(completed.json.data.status, 'ready');

    const offer = await wsB.waitFor((m) => m.type === 'file_offer' && m.payload?.task_id === data.task_id, 5_000);
    assert.equal(offer.payload.file_name, '秘密 报告.pdf');
    assert.equal(offer.payload.transport, 'cos');
    assert.equal(offer.payload.file_size, payload.length);

    const download = await signedRequest(baseUrl, {
      method: 'GET',
      path: `/api/v1/cos/download/${data.task_id}`,
      deviceId: B,
      keys: keysB,
    });
    assert.equal(download.status, 200, JSON.stringify(download.body));
    assert.equal(download.json.data.file_sha256, sha256Hex(payload));
    const accepted = await wsA.waitFor(
      (frame) => frame.type === 'file_accepted' && frame.payload?.task_id === data.task_id,
    );
    assert.equal(accepted.payload.file_name, '秘密 报告.pdf');

    const ranged = await fetch(download.json.data.get_url, {
      headers: { Range: 'bytes=0-1023' },
    });
    assert.equal(ranged.status, 206);
    assert.equal((await ranged.arrayBuffer()).byteLength, 1024);

    const full = Buffer.from(await (await fetch(download.json.data.get_url)).arrayBuffer());
    assert.equal(sha256Hex(full), sha256Hex(payload));

    const removed = await signedRequest(baseUrl, {
      method: 'DELETE',
      path: `/api/v1/cos/tasks/${data.task_id}`,
      deviceId: B,
      keys: keysB,
    });
    assert.equal(removed.status, 200, JSON.stringify(removed.body));
    assert.equal(removed.json.data.status, 'completed');
    const doneNotice = await wsA.waitFor(
      (m) => m.type === 'file_completed' && m.payload?.task_id === data.task_id,
      5_000,
    );
    assert.equal(doneNotice.payload.by_device_id, B);
    assert.equal(provider.peekObject(`relay/default/${data.task_id}/秘密 报告.pdf`), undefined);
  });

  it('T10 大文件 multipart：3 分片上传合并、下载逐字节一致', async () => {
    const payload = Buffer.alloc(20 * 1024 * 1024);
    for (let i = 0; i < payload.length; i += 1) payload[i] = (i * 31 + 7) % 256;
    const data = await initUpload({
      toDeviceId: B,
      fileName: 'video.bin',
      size: payload.length,
      sha: sha256Hex(payload),
    });
    assert.equal(data.upload_mode, 'multipart');
    assert.equal(data.chunk_size, 8 * 1024 * 1024);
    assert.equal(data.total_parts, 3);

    const partsRes = await signedRequest(baseUrl, {
      method: 'POST',
      path: `/api/v1/cos/upload/${data.task_id}/parts`,
      body: { part_numbers: [1, 2, 3] },
      deviceId: A,
      keys: keysA,
    });
    assert.equal(partsRes.status, 200, JSON.stringify(partsRes.body));
    const urls = new Map<number, string>(
      partsRes.json.data.parts.map((p: any) => [p.part_number, p.put_url]),
    );

    const completedParts: Array<{ part_number: number; etag: string }> = [];
    for (let index = 0; index < 3; index += 1) {
      const partNumber = index + 1;
      const start = index * data.chunk_size;
      const slice = payload.subarray(start, Math.min(start + data.chunk_size, payload.length));
      const put = await putTo(urls.get(partNumber)!, slice);
      assert.equal(put.status, 200, await put.clone().text());
      const etag = put.headers.get('etag');
      assert.ok(etag);
      completedParts.push({ part_number: partNumber, etag });
    }

    const completed = await signedRequest(baseUrl, {
      method: 'POST',
      path: `/api/v1/cos/upload/${data.task_id}/complete`,
      body: { parts: completedParts },
      deviceId: A,
      keys: keysA,
    });
    assert.equal(completed.status, 200, JSON.stringify(completed.body));
    await wsB.waitFor((m) => m.type === 'file_offer' && m.payload?.task_id === data.task_id, 5_000);

    const download = await signedRequest(baseUrl, {
      method: 'GET',
      path: `/api/v1/cos/download/${data.task_id}`,
      deviceId: B,
      keys: keysB,
    });
    const full = Buffer.from(await (await fetch(download.json.data.get_url)).arrayBuffer());
    assert.equal(sha256Hex(full), sha256Hex(payload));

    const removed = await signedRequest(baseUrl, {
      method: 'DELETE',
      path: `/api/v1/cos/tasks/${data.task_id}`,
      deviceId: B,
      keys: keysB,
    });
    assert.equal(removed.status, 200);
  });

  it('T13 接收方离线：上线后通过 GET /cos/tasks 拉到 ready 任务', async () => {
    const payload = randomBytes(4096);
    const data = await initUpload({
      toDeviceId: C,
      fileName: 'offline.txt',
      size: payload.length,
      sha: sha256Hex(payload),
    });
    const put = await putTo(data.put_url, payload, data.required_headers);
    assert.equal(put.status, 200);
    const completed = await signedRequest(baseUrl, {
      method: 'POST',
      path: `/api/v1/cos/upload/${data.task_id}/complete`,
      body: {},
      deviceId: A,
      keys: keysA,
    });
    assert.equal(completed.status, 200);

    const listed = await signedRequest(baseUrl, {
      method: 'GET',
      path: '/api/v1/cos/tasks?direction=incoming&status=ready',
      deviceId: C,
      keys: keysC,
    });
    assert.equal(listed.status, 200, JSON.stringify(listed.body));
    const task = listed.json.data.tasks.find((t: any) => t.task_id === data.task_id);
    assert.ok(task);
    assert.equal(task.file_name, 'offline.txt');
    assert.equal(task.from_device_id, A);
    assert.equal(task.file_size, payload.length);
  });

  it('T14 取消上传：清理 COS 分片并向对端推送 file_cancel', async () => {
    const payload = randomBytes(18 * 1024 * 1024);
    const data = await initUpload({
      toDeviceId: B,
      fileName: 'cancel.bin',
      size: payload.length,
      sha: sha256Hex(payload),
    });
    assert.equal(data.upload_mode, 'multipart');
    const partsRes = await signedRequest(baseUrl, {
      method: 'POST',
      path: `/api/v1/cos/upload/${data.task_id}/parts`,
      body: { part_numbers: [1] },
      deviceId: A,
      keys: keysA,
    });
    await putTo(partsRes.json.data.parts[0].put_url, payload.subarray(0, data.chunk_size));

    const aborted = await signedRequest(baseUrl, {
      method: 'POST',
      path: `/api/v1/cos/tasks/${data.task_id}/abort`,
      body: {},
      deviceId: A,
      keys: keysA,
    });
    assert.equal(aborted.status, 200, JSON.stringify(aborted.body));
    assert.equal(aborted.json.data.status, 'aborted');
    const notice = await wsB.waitFor(
      (m) => m.type === 'file_cancel' && m.payload?.task_id === data.task_id,
      5_000,
    );
    assert.equal(notice.payload.by_device_id, A);
  });

  it('T16 越权：C 不能下载 A→B 的任务', async () => {
    const payload = randomBytes(1024);
    const data = await initUpload({
      toDeviceId: B,
      fileName: 'secret.bin',
      size: payload.length,
      sha: sha256Hex(payload),
    });
    await putTo(data.put_url, payload, data.required_headers);
    await signedRequest(baseUrl, {
      method: 'POST',
      path: `/api/v1/cos/upload/${data.task_id}/complete`,
      body: {},
      deviceId: A,
      keys: keysA,
    });

    const denied = await signedRequest(baseUrl, {
      method: 'GET',
      path: `/api/v1/cos/download/${data.task_id}`,
      deviceId: C,
      keys: keysC,
    });
    assert.equal(denied.status, 403);
    assert.equal(denied.json.error.code, 'FORBIDDEN');
  });

  it('T16b 越权：接收方不能申请分片 URL 或触发合并', async () => {
    const size = 20 * 1024 * 1024;
    const data = await initUpload({
      toDeviceId: B,
      fileName: 'multipart.bin',
      size,
      sha: 'a'.repeat(64),
    });
    const parts = await signedRequest(baseUrl, {
      method: 'POST',
      path: `/api/v1/cos/upload/${data.task_id}/parts`,
      body: { part_numbers: [1] },
      deviceId: B,
      keys: keysB,
    });
    assert.equal(parts.status, 403);
    assert.equal(parts.json.error.code, 'FORBIDDEN');

    const completed = await signedRequest(baseUrl, {
      method: 'POST',
      path: `/api/v1/cos/upload/${data.task_id}/complete`,
      body: { parts: [] },
      deviceId: B,
      keys: keysB,
    });
    assert.equal(completed.status, 403);
    assert.equal(completed.json.error.code, 'FORBIDDEN');
  });

  it('T17 超限：超过 TRANSFER_MAX_FILE_SIZE 在 init 阶段拦截', async () => {
    const res = await signedRequest(baseUrl, {
      method: 'POST',
      path: '/api/v1/cos/upload/init',
      body: {
        to_device_id: B,
        file_name: 'huge.bin',
        file_size: 2 * 1024 * 1024 * 1024 + 1,
        file_sha256: 'a'.repeat(64),
      },
      deviceId: A,
      keys: keysA,
    });
    assert.equal(res.status, 400);
    assert.equal(res.json.error.code, 'FILE_TOO_LARGE');
  });

  it('T18 状态保护：未上传完成不能下载，完成后重复删除幂等', async () => {
    const payload = randomBytes(2048);
    const data = await initUpload({
      toDeviceId: B,
      fileName: 'state.bin',
      size: payload.length,
      sha: sha256Hex(payload),
    });
    const early = await signedRequest(baseUrl, {
      method: 'GET',
      path: `/api/v1/cos/download/${data.task_id}`,
      deviceId: B,
      keys: keysB,
    });
    assert.equal(early.status, 400);
    assert.equal(early.json.error.code, 'INVALID_TASK_STATE');

    await putTo(data.put_url, payload, data.required_headers);
    await signedRequest(baseUrl, {
      method: 'POST',
      path: `/api/v1/cos/upload/${data.task_id}/complete`,
      body: {},
      deviceId: A,
      keys: keysA,
    });
    for (let i = 0; i < 2; i += 1) {
      const removed = await signedRequest(baseUrl, {
        method: 'DELETE',
        path: `/api/v1/cos/tasks/${data.task_id}`,
        deviceId: B,
        keys: keysB,
      });
      assert.equal(removed.status, 200);
      assert.equal(removed.json.data.status, 'completed');
    }
    await sleep(10);
  });
});
