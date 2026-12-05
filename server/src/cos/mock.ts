import { createHash, randomUUID } from 'node:crypto';
import { ApiError } from '../errors.js';
import type {
  CosProvider,
  MultipartPart,
  ObjectHead,
  PresignedGet,
  PresignedPut,
} from './types.js';

interface MockToken {
  op: 'put' | 'part' | 'get';
  key: string;
  uploadId?: string;
  partNumber?: number;
  expiresAt: number;
}

interface MockMultipart {
  key: string;
  parts: Map<number, { data: Buffer; etag: string }>;
}

function md5Hex(data: Buffer): string {
  return createHash('md5').update(data).digest('hex');
}

/**
 * 内存 COS：对象/分片都放在进程内，并为每次操作签发带 token 的 HTTP URL。
 * 测试与本地开发可直接发起真实 PUT/GET（含 Range），无需云端凭证与网络。
 */
export class MockCosProvider implements CosProvider {
  readonly kind = 'mock' as const;
  /** 在 listen 之后由调用方注入实际监听地址 */
  baseUrl: string;

  private readonly objects = new Map<string, Buffer>();
  private readonly multiparts = new Map<string, MockMultipart>();
  private readonly tokens = new Map<string, MockToken>();

  constructor(baseUrl = 'http://127.0.0.1:8787') {
    this.baseUrl = baseUrl.replace(/\/+$/, '');
  }

  private issue(token: Omit<MockToken, 'expiresAt'>, expiresSec: number): string {
    const id = randomUUID().replace(/-/g, '');
    this.tokens.set(id, { ...token, expiresAt: Date.now() + expiresSec * 1000 });
    return `${this.baseUrl}/mock-cos/${id}`;
  }

  private now(): number {
    return Date.now();
  }

  async presignPut(key: string, contentLength: number, expiresSec: number): Promise<PresignedPut> {
    const url = this.issue({ op: 'put', key }, expiresSec);
    return {
      url,
      required_headers: {
        'Content-Length': String(contentLength),
        'x-cos-server-side-encryption': 'AES256',
      },
      expires_at: this.now() + expiresSec * 1000,
    };
  }

  async initiateMultipart(key: string): Promise<string> {
    const uploadId = randomUUID().replace(/-/g, '');
    this.multiparts.set(uploadId, { key, parts: new Map() });
    return uploadId;
  }

  async presignPutPart(
    key: string,
    uploadId: string,
    partNumber: number,
    expiresSec: number,
  ): Promise<PresignedPut> {
    if (!this.multiparts.has(uploadId)) throw new ApiError('COS_ERROR', 'Mock 分片上传不存在');
    const url = this.issue({ op: 'part', key, uploadId, partNumber }, expiresSec);
    return { url, required_headers: {}, expires_at: this.now() + expiresSec * 1000 };
  }

  async completeMultipart(key: string, uploadId: string, parts: MultipartPart[]): Promise<void> {
    const upload = this.multiparts.get(uploadId);
    if (!upload || upload.key !== key) throw new ApiError('COS_ERROR', 'Mock 分片上传不存在');
    const buffers: Buffer[] = [];
    for (const part of [...parts].sort((a, b) => a.part_number - b.part_number)) {
      const stored = upload.parts.get(part.part_number);
      if (!stored) {
        throw new ApiError('COS_ERROR', `缺少分片 ${part.part_number}`);
      }
      if (stored.etag.replaceAll('"', '') !== part.etag.replaceAll('"', '')) {
        throw new ApiError('COS_ERROR', `分片 ${part.part_number} ETag 不匹配`);
      }
      buffers.push(stored.data);
    }
    this.objects.set(key, Buffer.concat(buffers));
    this.multiparts.delete(uploadId);
  }

  async abortMultipart(_key: string, uploadId: string): Promise<void> {
    this.multiparts.delete(uploadId);
  }

  async headObject(key: string): Promise<ObjectHead | null> {
    const object = this.objects.get(key);
    return object ? { content_length: object.length } : null;
  }

  async presignGet(key: string, expiresSec: number): Promise<PresignedGet> {
    if (!this.objects.has(key)) throw new ApiError('COS_ERROR', 'Mock 对象不存在');
    const url = this.issue({ op: 'get', key }, expiresSec);
    return { url, expires_at: this.now() + expiresSec * 1000 };
  }

  async deleteObject(key: string): Promise<void> {
    this.objects.delete(key);
    for (const [id, upload] of this.multiparts) {
      if (upload.key === key) this.multiparts.delete(id);
    }
  }

  /** 仅供测试：绕过 HTTP 直接查看对象内容 */
  peekObject(key: string): Buffer | undefined {
    return this.objects.get(key);
  }

  /** 处理 /mock-cos/:token 的 PUT/GET（由 mock 路由调用） */
  handle(token: string, method: string, body: Buffer, range?: string): MockHttpResponse {
    const entry = this.tokens.get(token);
    if (!entry || entry.expiresAt < this.now()) {
      throw new ApiError('COS_ERROR', 'Mock 预签名 URL 已过期或不存在');
    }
    if (method === 'PUT' && (entry.op === 'put' || entry.op === 'part')) {
      return this.handlePut(entry, body);
    }
    if (method === 'GET' && entry.op === 'get') {
      return this.handleGet(entry, range);
    }
    throw new ApiError('COS_ERROR', `Mock URL 不支持 ${method}`);
  }

  private handlePut(entry: MockToken, body: Buffer): MockHttpResponse {
    if (entry.op === 'put') {
      this.objects.set(entry.key, Buffer.from(body));
      const etag = `"${md5Hex(body)}"`;
      return { status: 200, headers: { ETag: etag }, body: Buffer.alloc(0) };
    }
    const upload = entry.uploadId ? this.multiparts.get(entry.uploadId) : undefined;
    if (!upload || !entry.partNumber) throw new ApiError('COS_ERROR', 'Mock 分片上传不存在');
    const etag = `"${md5Hex(body)}"`;
    upload.parts.set(entry.partNumber, { data: Buffer.from(body), etag });
    return { status: 200, headers: { ETag: etag }, body: Buffer.alloc(0) };
  }

  private handleGet(entry: MockToken, range?: string): MockHttpResponse {
    const data = this.objects.get(entry.key);
    if (!data) throw new ApiError('COS_ERROR', 'Mock 对象不存在');
    const etag = `"${md5Hex(data)}"`;
    const match = /^bytes=(\d+)-(\d*)$/.exec(range ?? '');
    if (!match) {
      return {
        status: 200,
        headers: {
          'Content-Length': String(data.length),
          'Accept-Ranges': 'bytes',
          ETag: etag,
        },
        body: data,
      };
    }
    const start = Number(match[1]);
    const end = match[2] ? Math.min(Number(match[2]), data.length - 1) : data.length - 1;
    if (start > end || start >= data.length) {
      return { status: 416, headers: { 'Content-Range': `bytes */${data.length}` }, body: Buffer.alloc(0) };
    }
    const slice = data.subarray(start, end + 1);
    return {
      status: 206,
      headers: {
        'Content-Length': String(slice.length),
        'Content-Range': `bytes ${start}-${end}/${data.length}`,
        'Accept-Ranges': 'bytes',
        ETag: etag,
      },
      body: slice,
    };
  }
}

export interface MockHttpResponse {
  status: number;
  headers: Record<string, string>;
  body: Buffer;
}
