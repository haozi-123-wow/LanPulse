import crypto from 'node:crypto';

/**
 * Raw 32B Ed25519 公钥 → SPKI DER 的固定 12 字节 ASN.1 前缀。
 * node:crypto 不能直接接收 Raw 公钥，必须拼接成 SPKI DER。
 */
export const ED25519_SPKI_PREFIX = Buffer.from('302a300506032b6570032100', 'hex');

/** 空请求体的 SHA-256（常量，便于测试断言） */
export const EMPTY_BODY_SHA256 =
  'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855';

const NONCE_RE = /^[0-9a-f]{32}$/;

export function sha256Hex(data: Buffer | string): string {
  return crypto.createHash('sha256').update(data).digest('hex');
}

export function isValidNonce(nonce: unknown): nonce is string {
  return typeof nonce === 'string' && NONCE_RE.test(nonce);
}

export function isValidTimestamp(value: unknown): value is string {
  if (typeof value !== 'string' || !/^\d{1,16}$/.test(value)) return false;
  const parsed = Number(value);
  return Number.isSafeInteger(parsed) && parsed > 0;
}

/** HTTP 签名原文：METHOD\nPATH_AND_QUERY\nTIMESTAMP\nNONCE\nBODY_SHA256_HEX */
export function buildHttpSigningString(input: {
  method: string;
  pathAndQuery: string;
  timestamp: string;
  nonce: string;
  body: Buffer;
}): string {
  return [
    input.method.toUpperCase(),
    input.pathAndQuery,
    input.timestamp,
    input.nonce,
    sha256Hex(input.body),
  ].join('\n');
}

/** WSS 首帧签名原文：WS_AUTH\nDEVICE_ID\nTIMESTAMP\nNONCE\nROSTER_VERSION */
export function buildWsAuthSigningString(input: {
  deviceId: string;
  timestamp: string;
  nonce: string;
  rosterVersion: string | number;
}): string {
  return [
    'WS_AUTH',
    input.deviceId,
    input.timestamp,
    input.nonce,
    String(input.rosterVersion),
  ].join('\n');
}

/** 注册自签名原文：REGISTER\nDEVICE_ID\nPUBKEY\nTIMESTAMP\nNONCE */
export function buildRegisterSigningString(input: {
  deviceId: string;
  pubkey: string;
  timestamp: string;
  nonce: string;
}): string {
  return ['REGISTER', input.deviceId, input.pubkey, input.timestamp, input.nonce].join('\n');
}

/** 把 Raw 32B Base64 公钥还原为 KeyObject，非法输入返回 null */
export function publicKeyFromRawBase64(pubkeyBase64: string): crypto.KeyObject | null {
  let raw: Buffer;
  try {
    raw = Buffer.from(pubkeyBase64, 'base64');
  } catch {
    return null;
  }
  // 标准 Base64 往返必须完全一致（拒绝 URL-safe、含空白或长度不符的输入）
  if (raw.length !== 32 || raw.toString('base64') !== pubkeyBase64) return null;
  try {
    return crypto.createPublicKey({
      key: Buffer.concat([ED25519_SPKI_PREFIX, raw]),
      format: 'der',
      type: 'spki',
    });
  } catch {
    return null;
  }
}

/**
 * 校验 Ed25519 签名。
 * @returns 签名有效为 true；公钥/签名格式非法或验签失败均为 false。
 */
export function verifyEd25519(
  pubkeyBase64: string,
  message: string,
  signatureBase64: string,
): boolean {
  if (typeof signatureBase64 !== 'string' || signatureBase64.length === 0) return false;
  let sig: Buffer;
  try {
    sig = Buffer.from(signatureBase64, 'base64');
  } catch {
    return false;
  }
  if (sig.length !== 64 || sig.toString('base64') !== signatureBase64) return false;

  const key = publicKeyFromRawBase64(pubkeyBase64);
  if (!key) return false;

  try {
    return crypto.verify(null, Buffer.from(message, 'utf8'), key, sig);
  } catch {
    return false;
  }
}

/** 常量时间比较两个字符串（先做等长填充，避免长度泄露） */
export function timingSafeEqualString(a: string, b: string): boolean {
  const bufA = Buffer.from(a, 'utf8');
  const bufB = Buffer.from(b, 'utf8');
  const len = Math.max(bufA.length, bufB.length, 1);
  const padA = Buffer.alloc(len);
  const padB = Buffer.alloc(len);
  bufA.copy(padA);
  bufB.copy(padB);
  const equal = crypto.timingSafeEqual(padA, padB);
  return equal && bufA.length === bufB.length;
}
