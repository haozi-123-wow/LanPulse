/**
 * nonce 防重放内存缓存。
 *
 * - Key 为 `${device_id}:${nonce}`
 * - TTL 默认 5 分钟
 * - 每 60s 定时清理一次过期项（惰性清理 + 定时清理双保险）
 */
export class NonceCache {
  private readonly entries = new Map<string, number>();
  private readonly ttlMs: number;
  private timer: NodeJS.Timeout | null = null;

  constructor(ttlMs: number, sweepIntervalMs = 60_000) {
    this.ttlMs = ttlMs;
    this.timer = setInterval(() => this.sweep(), sweepIntervalMs);
    // 不阻止进程退出（测试里也不会悬挂）
    this.timer.unref();
  }

  static key(deviceId: string, nonce: string): string {
    return `${deviceId}:${nonce}`;
  }

  has(deviceId: string, nonce: string, now = Date.now()): boolean {
    const key = NonceCache.key(deviceId, nonce);
    const expiresAt = this.entries.get(key);
    if (expiresAt === undefined) return false;
    if (expiresAt <= now) {
      this.entries.delete(key);
      return false;
    }
    return true;
  }

  add(deviceId: string, nonce: string, now = Date.now()): void {
    this.entries.set(NonceCache.key(deviceId, nonce), now + this.ttlMs);
  }

  sweep(now = Date.now()): number {
    let removed = 0;
    for (const [key, expiresAt] of this.entries) {
      if (expiresAt <= now) {
        this.entries.delete(key);
        removed += 1;
      }
    }
    return removed;
  }

  get size(): number {
    return this.entries.size;
  }

  dispose(): void {
    if (this.timer) {
      clearInterval(this.timer);
      this.timer = null;
    }
    this.entries.clear();
  }
}
