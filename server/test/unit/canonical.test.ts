import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import {
  EMPTY_BODY_SHA256,
  buildHttpSigningString,
  buildRegisterSigningString,
  buildWsAuthSigningString,
  isValidNonce,
  isValidTimestamp,
  publicKeyFromRawBase64,
  verifyEd25519,
} from '../../src/auth/canonical.js';
import { generateDeviceKeys, sign } from '../helpers.js';

describe('canonical', () => {
  it('空 body 的 SHA-256 是已知常量', () => {
    const s = buildHttpSigningString({
      method: 'get',
      pathAndQuery: '/healthz',
      timestamp: '1700000000000',
      nonce: 'a'.repeat(32),
      body: Buffer.alloc(0),
    });
    assert.equal(
      s,
      `GET\n/healthz\n1700000000000\n${'a'.repeat(32)}\n${EMPTY_BODY_SHA256}`,
    );
  });

  it('HTTP 签名原文包含 body 哈希且大小写归一', () => {
    const body = Buffer.from('{"a":1}', 'utf8');
    const s = buildHttpSigningString({
      method: 'post',
      pathAndQuery: '/api/v1/devices/register',
      timestamp: '1',
      nonce: 'b'.repeat(32),
      body,
    });
    const lines = s.split('\n');
    assert.equal(lines[0], 'POST');
    assert.equal(lines[1], '/api/v1/devices/register');
    assert.equal(lines[4], crypto.createHash('sha256').update(body).digest('hex'));
  });

  it('WSS 与注册签名原文格式正确', () => {
    assert.equal(
      buildWsAuthSigningString({
        deviceId: 'dev-a',
        timestamp: '1700000000000',
        nonce: 'c'.repeat(32),
        rosterVersion: 7,
      }),
      `WS_AUTH\ndev-a\n1700000000000\n${'c'.repeat(32)}\n7`,
    );
    assert.equal(
      buildRegisterSigningString({
        deviceId: 'dev-a',
        pubkey: 'pk',
        timestamp: '1700000000000',
        nonce: 'd'.repeat(32),
      }),
      `REGISTER\ndev-a\npk\n1700000000000\n${'d'.repeat(32)}`,
    );
  });

  it('nonce 只接受 32 位小写十六进制', () => {
    assert.equal(isValidNonce('0123456789abcdef0123456789abcdef'), true);
    assert.equal(isValidNonce('0123456789ABCDEF0123456789ABCDEF'), false);
    assert.equal(isValidNonce('0123456789abcdef0123456789abcde'), false);
    assert.equal(isValidNonce(123), false);
  });

  it('timestamp 只接受正整数秒/毫秒', () => {
    assert.equal(isValidTimestamp('1700000000000'), true);
    assert.equal(isValidTimestamp('0'), false);
    assert.equal(isValidTimestamp('-1'), false);
    assert.equal(isValidTimestamp('abc'), false);
  });

  it('Raw 公钥往返与结构校验', () => {
    const keys = generateDeviceKeys();
    const parsed = publicKeyFromRawBase64(keys.pubkey);
    assert.ok(parsed);
    assert.equal(
      (parsed.export({ format: 'der', type: 'spki' }) as Buffer).toString('hex').endsWith(
        Buffer.from(keys.pubkey, 'base64').toString('hex'),
      ),
      true,
    );
    // 31 字节与 URL-safe 均拒绝
    assert.equal(publicKeyFromRawBase64(Buffer.alloc(31, 1).toString('base64')), null);
    const urlSafe = Buffer.alloc(32, 0xfb).toString('base64').replace(/\+/g, '-');
    assert.equal(publicKeyFromRawBase64(urlSafe), null);
  });

  it('Ed25519 验签正确/篡改/错误签名均处理', () => {
    const keys = generateDeviceKeys();
    const message = 'hello lanpulse';
    const signature = sign(keys.privateKey, message);
    assert.equal(verifyEd25519(keys.pubkey, message, signature), true);
    assert.equal(verifyEd25519(keys.pubkey, `${message}!`, signature), false);
    assert.equal(verifyEd25519(keys.pubkey, message, signature.slice(0, -4)), false);
    // 其他设备的签名
    const other = generateDeviceKeys();
    assert.equal(verifyEd25519(other.pubkey, message, signature), false);
  });
});
