import COS from 'cos-nodejs-sdk-v5';
import type { AppConfig } from '../config.js';
import { ApiError } from '../errors.js';
import { applyDownloadDomain } from './download-domain.js';
import type {
  CosProvider,
  MultipartPart,
  ObjectHead,
  PresignedGet,
  PresignedPut,
} from './types.js';

interface UrlOptions {
  Method: 'PUT' | 'GET';
  Key: string;
  Expires: number;
  Query?: Record<string, string | number>;
  Headers?: Record<string, string>;
}

/**
 * 腾讯云 COS 真实实现：全部签名在服务端完成，客户端只拿到短期预签名 URL。
 * 使用服务端 SDK 的 getObjectUrl 生成 V5 签名（单传/分片/下载共用）。
 */
export class RealCosProvider implements CosProvider {
  readonly kind = 'cos' as const;
  private readonly cos: COS;
  private readonly config: AppConfig;

  constructor(config: AppConfig) {
    this.config = config;
    this.cos = new COS({
      SecretId: config.cos.secretId,
      SecretKey: config.cos.secretKey,
      Protocol: 'https:',
    });
  }

  private call<T>(method: string, params: Record<string, unknown>): Promise<T> {
    const cos = this.cos as unknown as Record<
      string,
      (options: Record<string, unknown>, cb: (err: unknown, data: T) => void) => void
    >;
    return new Promise<T>((resolve, reject) => {
      const fn = cos[method];
      if (!fn) {
        reject(new Error(`COS SDK 不支持方法 ${method}`));
        return;
      }
      // 必须用 call 绑定 cos 实例：SDK 方法内部依赖 this.options。
      fn.call(this.cos, { Bucket: this.config.cos.bucket, Region: this.config.cos.region, ...params },
        (err, data) => {
          if (err) {
            reject(err);
            return;
          }
          resolve(data);
        });
    });
  }

  private async signUrl(options: UrlOptions): Promise<string> {
    const params = {
      Bucket: this.config.cos.bucket,
      Region: this.config.cos.region,
      Key: options.Key,
      Method: options.Method,
      Sign: true,
      Expires: options.Expires,
      ...(options.Query ? { Query: options.Query } : {}),
      ...(options.Headers ? { Headers: options.Headers } : {}),
    };
    const data = await this.call<{ Url: string }>('getObjectUrl', params);
    return data.Url;
  }

  private sseHeaders(): Record<string, string> {
    return this.config.cos.sseAes256
      ? { 'x-cos-server-side-encryption': 'AES256' }
      : {};
  }

  async presignPut(key: string, contentLength: number, expiresSec: number): Promise<PresignedPut> {
    const required_headers = {
      'Content-Length': String(contentLength),
      ...this.sseHeaders(),
    };
    const url = await this.signUrl({
      Method: 'PUT',
      Key: key,
      Expires: expiresSec,
      Headers: required_headers,
    });
    return { url, required_headers, expires_at: Date.now() + expiresSec * 1000 };
  }

  async initiateMultipart(key: string): Promise<string> {
    const data = await this.call<{ UploadId: string }>('multipartInit', {
      Key: key,
      ...(this.config.cos.sseAes256
        ? { Headers: { 'x-cos-server-side-encryption': 'AES256' } }
        : {}),
    });
    return data.UploadId;
  }

  async presignPutPart(
    key: string,
    uploadId: string,
    partNumber: number,
    expiresSec: number,
  ): Promise<PresignedPut> {
    const url = await this.signUrl({
      Method: 'PUT',
      Key: key,
      Expires: expiresSec,
      Query: { partNumber, uploadId },
    });
    return { url, required_headers: {}, expires_at: Date.now() + expiresSec * 1000 };
  }

  async completeMultipart(key: string, uploadId: string, parts: MultipartPart[]): Promise<void> {
    await this.call('multipartComplete', {
      Key: key,
      UploadId: uploadId,
      Parts: parts.map((part) => ({ PartNumber: part.part_number, ETag: part.etag })),
    });
  }

  async abortMultipart(key: string, uploadId: string): Promise<void> {
    await this.call('multipartAbort', { Key: key, UploadId: uploadId });
  }

  async headObject(key: string): Promise<ObjectHead | null> {
    try {
      const data = await this.call<{ headers?: Record<string, string> }>('headObject', { Key: key });
      const raw = data.headers?.['content-length'];
      return { content_length: Number(raw ?? 0) };
    } catch (err) {
      if (isNotFound(err)) return null;
      throw err;
    }
  }

  async presignGet(key: string, expiresSec: number): Promise<PresignedGet> {
    const originUrl = await this.signUrl({ Method: 'GET', Key: key, Expires: expiresSec });
    return {
      url: applyDownloadDomain(originUrl, this.config.cos.downloadDomain),
      expires_at: Date.now() + expiresSec * 1000,
    };
  }

  async deleteObject(key: string): Promise<void> {
    await this.call('deleteObject', { Key: key });
  }
}

function isNotFound(err: unknown): boolean {
  const e = err as { statusCode?: number; code?: string } | null;
  return e?.statusCode === 404 || e?.code === 'NoSuchKey';
}

export function wrapCosError(err: unknown): ApiError {
  if (err instanceof ApiError) return err;
  const e = err as { message?: string } | null;
  return new ApiError('COS_ERROR', `COS 调用失败：${e?.message ?? String(err)}`);
}
