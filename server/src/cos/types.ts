/** 预签名直传信息：URL + 客户端必须原样携带的请求头 */
export interface PresignedPut {
  url: string;
  required_headers: Record<string, string>;
  expires_at: number;
}

export interface PresignedGet {
  url: string;
  expires_at: number;
}

export interface ObjectHead {
  content_length: number;
}

export interface MultipartPart {
  part_number: number;
  etag: string;
}

/**
 * COS 能力抽象：路由层只依赖本接口。
 * 真实实现走腾讯云 SDK；测试/本地开发使用内存 Mock（可接收真实 HTTP PUT/GET）。
 */
export interface CosProvider {
  readonly kind: 'cos' | 'mock';
  presignPut(key: string, contentLength: number, expiresSec: number): Promise<PresignedPut>;
  initiateMultipart(key: string): Promise<string>;
  presignPutPart(
    key: string,
    uploadId: string,
    partNumber: number,
    expiresSec: number,
  ): Promise<PresignedPut>;
  completeMultipart(key: string, uploadId: string, parts: MultipartPart[]): Promise<void>;
  abortMultipart(key: string, uploadId: string): Promise<void>;
  headObject(key: string): Promise<ObjectHead | null>;
  presignGet(key: string, expiresSec: number): Promise<PresignedGet>;
  deleteObject(key: string): Promise<void>;
}
