import type { Pool } from 'mysql2/promise';
import type { AppConfig } from './config.js';
import type { NonceCache } from './auth/nonce.js';
import type { WsHub } from './ws/hub.js';
import type { DeviceRow } from './db/types.js';
import type { HttpAuthenticator } from './auth/http.js';
import type { CosProvider } from './cos/types.js';

declare module 'fastify' {
  interface FastifyInstance {
    config: AppConfig;
    db: Pool;
    nonces: NonceCache;
    hub: WsHub;
    httpAuth: HttpAuthenticator;
    cosProvider: CosProvider;
  }

  interface FastifyRequest {
    /** 请求体原始字节（验签用，必须保留 JSON 解析前的 Buffer） */
    rawBody?: Buffer;
    /** 通过 Ed25519 鉴权后注入的当前设备记录 */
    device?: DeviceRow;
  }
}

export {};
