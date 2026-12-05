import crypto from 'node:crypto';
import type { KeyObject } from 'node:crypto';
import { WebSocket } from 'ws';
import { loadConfig, type AppConfig } from '../src/config.js';
import {
  buildHttpSigningString,
  buildRegisterSigningString,
  buildWsAuthSigningString,
} from '../src/auth/canonical.js';

export interface DeviceKeyPair {
  publicKey: KeyObject;
  privateKey: KeyObject;
  pubkey: string;
}

export function generateDeviceKeys(): DeviceKeyPair {
  const { publicKey, privateKey } = crypto.generateKeyPairSync('ed25519');
  const der = publicKey.export({ format: 'der', type: 'spki' }) as Buffer;
  const raw = der.subarray(der.length - 32);
  return { publicKey, privateKey, pubkey: raw.toString('base64') };
}

export function sign(privateKey: KeyObject, message: string): string {
  return crypto.sign(null, Buffer.from(message, 'utf8'), privateKey).toString('base64');
}

export function newNonce(): string {
  return crypto.randomBytes(16).toString('hex');
}

export function testConfig(overrides: Partial<AppConfig['auth']> = {}): AppConfig {
  const base = loadConfig();
  return {
    ...base,
    deploySecret: process.env.DEPLOY_SECRET ?? base.deploySecret,
    mysql: {
      ...base.mysql,
      database: process.env.TEST_MYSQL_DATABASE ?? base.mysql.database,
    },
    auth: { ...base.auth, ...overrides },
  };
}

export interface HttpCallOptions {
  method?: string;
  path: string;
  body?: unknown;
  /** 覆盖 body 原始文本（用于篡改测试） */
  rawBody?: string;
  /** 计算签名时使用的 body 文本（默认与发送内容一致；篡改测试用它保留原签名） */
  signBody?: string;
  timestamp?: number;
  nonce?: string;
  /** 使用该 device_id 签名（默认取 keys 对应值） */
  deviceId: string;
  keys: DeviceKeyPair;
}

export async function signedRequest(
  baseUrl: string,
  options: HttpCallOptions,
): Promise<{ status: number; json: any; res: Response }> {
  const method = options.method ?? 'GET';
  const bodyText =
    options.rawBody !== undefined
      ? options.rawBody
      : options.body !== undefined
        ? JSON.stringify(options.body)
        : '';
  const timestamp = String(options.timestamp ?? Date.now());
  const nonce = options.nonce ?? newNonce();
  const bodyBuffer = Buffer.from(options.signBody ?? bodyText, 'utf8');
  const signingString = buildHttpSigningString({
    method,
    pathAndQuery: options.path,
    timestamp,
    nonce,
    body: bodyBuffer,
  });
  const signature = sign(options.keys.privateKey, signingString);

  const res = await fetch(`${baseUrl}${options.path}`, {
    method,
    headers: {
      'content-type': 'application/json',
      'x-device-id': options.deviceId,
      'x-timestamp': timestamp,
      'x-nonce': nonce,
      'x-signature': signature,
    },
    ...(method === 'GET' || method === 'HEAD' ? {} : { body: bodyText }),
  });
  const text = await res.text();
  let json: any = null;
  try {
    json = text.length > 0 ? JSON.parse(text) : null;
  } catch {
    json = text;
  }
  return { status: res.status, json, res };
}

export interface RegisterInput {
  baseUrl: string;
  deploySecret: string;
  deviceId: string;
  name: string;
  platform?: string;
  capabilities?: string[];
  certFp?: string | null;
  keys: DeviceKeyPair;
}

export async function registerDevice(
  input: RegisterInput,
): Promise<{ status: number; json: any }> {
  const timestamp = Date.now();
  const nonce = newNonce();
  const proof = sign(
    input.keys.privateKey,
    buildRegisterSigningString({
      deviceId: input.deviceId,
      pubkey: input.keys.pubkey,
      timestamp: String(timestamp),
      nonce,
    }),
  );
  const res = await fetch(`${input.baseUrl}/api/v1/devices/register`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      deploy_secret: input.deploySecret,
      device_id: input.deviceId,
      name: input.name,
      platform: input.platform ?? 'linux',
      pubkey: input.keys.pubkey,
      cert_fp: input.certFp ?? null,
      capabilities: input.capabilities ?? ['file', 'status_report'],
      timestamp,
      nonce,
      proof_signature: proof,
    }),
  });
  const json = await res.json();
  return { status: res.status, json };
}

/** 一步到位的 WSS 测试客户端 */
export class TestWsClient {
  readonly ws: WebSocket;
  private readonly messages: any[] = [];
  private readonly waiters: Array<{ predicate: (m: any) => boolean; resolve: (m: any) => void }> =
    [];
  readonly closed: Promise<{ code: number; reason: string }>;

  private constructor(ws: WebSocket) {
    this.ws = ws;
    ws.on('message', (data) => {
      let frame: any;
      try {
        frame = JSON.parse(data.toString('utf8'));
      } catch {
        return;
      }
      const index = this.waiters.findIndex((w) => w.predicate(frame));
      if (index >= 0) {
        const [waiter] = this.waiters.splice(index, 1);
        waiter!.resolve(frame);
      } else {
        this.messages.push(frame);
      }
    });
    this.closed = new Promise((resolve) => {
      ws.on('close', (code, reason) => resolve({ code, reason: reason.toString() }));
      ws.on('error', () => undefined);
    });
  }

  static async connect(url: string): Promise<TestWsClient> {
    const ws = new WebSocket(url);
    const client = new TestWsClient(ws);
    await new Promise<void>((resolve, reject) => {
      ws.once('open', () => resolve());
      ws.once('error', reject);
    });
    return client;
  }

  async authenticate(deviceId: string, keys: DeviceKeyPair, rosterVersion = 0): Promise<any> {
    const timestamp = Date.now();
    const nonce = newNonce();
    const signature = sign(
      keys.privateKey,
      buildWsAuthSigningString({ deviceId, timestamp: String(timestamp), nonce, rosterVersion }),
    );
    this.send({
      type: 'auth',
      device_id: deviceId,
      timestamp,
      nonce,
      roster_version: rosterVersion,
      signature,
    });
    return this.waitFor((m) => m.type === 'auth_ok' || m.type === 'auth_error');
  }

  send(frame: unknown): void {
    this.ws.send(JSON.stringify(frame));
  }

  async waitFor(predicate: (m: any) => boolean, timeoutMs = 3_000): Promise<any> {
    const index = this.messages.findIndex(predicate);
    if (index >= 0) return this.messages.splice(index, 1)[0];
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        const at = this.waiters.findIndex((w) => w.resolve === wrappedResolve);
        if (at >= 0) this.waiters.splice(at, 1);
        reject(new Error(`等待 WSS 帧超时（${timeoutMs}ms）`));
      }, timeoutMs);
      const wrappedResolve = (message: any): void => {
        clearTimeout(timer);
        resolve(message);
      };
      this.waiters.push({ predicate, resolve: wrappedResolve });
    });
  }

  /** 断言在窗口期内没有匹配帧 */
  async expectNone(predicate: (m: any) => boolean, windowMs = 400): Promise<void> {
    await new Promise((resolve) => setTimeout(resolve, windowMs));
    const found = this.messages.find(predicate);
    if (found) throw new Error(`不应收到该帧：${JSON.stringify(found)}`);
  }

  close(): void {
    try {
      this.ws.close();
    } catch {
      /* ignore */
    }
  }

  terminate(): void {
    this.ws.terminate();
  }
}
