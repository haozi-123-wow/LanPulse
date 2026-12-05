import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { NonceCache } from '../../src/auth/nonce.js';

describe('NonceCache', () => {
  it('首次出现未命中，加入后命中，重复加入仍存在', () => {
    const cache = new NonceCache(60_000);
    try {
      assert.equal(cache.has('dev-a', 'n1'), false);
      cache.add('dev-a', 'n1');
      assert.equal(cache.has('dev-a', 'n1'), true);
      cache.add('dev-a', 'n1');
      assert.equal(cache.size, 1);
    } finally {
      cache.dispose();
    }
  });

  it('不同设备/不同 nonce 互不影响', () => {
    const cache = new NonceCache(60_000);
    try {
      cache.add('dev-a', 'n1');
      assert.equal(cache.has('dev-b', 'n1'), false);
      assert.equal(cache.has('dev-a', 'n2'), false);
      cache.add('dev-b', 'n1');
      assert.equal(cache.size, 2);
    } finally {
      cache.dispose();
    }
  });

  it('过期后可再次使用（惰性清理）', () => {
    const cache = new NonceCache(1_000);
    try {
      const now = Date.now();
      cache.add('dev-a', 'n1', now);
      assert.equal(cache.has('dev-a', 'n1', now + 999), true);
      assert.equal(cache.has('dev-a', 'n1', now + 1_001), false);
      assert.equal(cache.size, 0);
    } finally {
      cache.dispose();
    }
  });

  it('sweep 清理全部过期项', () => {
    const cache = new NonceCache(1_000);
    try {
      const now = Date.now();
      cache.add('dev-a', 'n1', now);
      cache.add('dev-b', 'n2', now + 500);
      assert.equal(cache.sweep(now + 1_200), 1);
      assert.equal(cache.size, 1);
      assert.equal(cache.sweep(now + 2_000), 1);
      assert.equal(cache.size, 0);
    } finally {
      cache.dispose();
    }
  });
});
