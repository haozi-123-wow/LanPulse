import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { applyDownloadDomain } from '../../src/cos/download-domain.js';

const ORIGIN =
  'https://lanpulse-relay-1250000000.cos.ap-guangzhou.myqcloud.com/relay/g/task/report.pdf' +
  '?q-sign-algorithm=sha1&q-ak=AKID&q-sign-time=1700000000%3B1700000900&q-signature=abc123';

describe('applyDownloadDomain', () => {
  it('未配置 CDN 时原样返回 COS 源站 URL', () => {
    assert.equal(applyDownloadDomain(ORIGIN, ''), ORIGIN);
  });

  it('仅替换域名，保留路径和全部签名参数', () => {
    const url = applyDownloadDomain(ORIGIN, 'https://cdn.example.com');
    assert.ok(url.startsWith('https://cdn.example.com/relay/g/task/report.pdf?'));
    const parsed = new URL(url);
    assert.equal(parsed.searchParams.get('q-sign-algorithm'), 'sha1');
    assert.equal(parsed.searchParams.get('q-ak'), 'AKID');
    assert.equal(parsed.searchParams.get('q-sign-time'), '1700000000;1700000900');
    assert.equal(parsed.searchParams.get('q-signature'), 'abc123');
  });

  it('CDN 域名带路径前缀和结尾斜杠时正确拼接', () => {
    const url = applyDownloadDomain(ORIGIN, 'https://cdn.example.com/lanpulse/');
    assert.ok(
      url.startsWith('https://cdn.example.com/lanpulse/relay/g/task/report.pdf?q-sign-algorithm=sha1'),
    );
  });
});
