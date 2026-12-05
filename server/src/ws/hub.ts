import { randomUUID } from 'node:crypto';
import type { IncomingMessage, Server as HttpServer } from 'node:http';
import { WebSocket, WebSocketServer } from 'ws';
import type { Pool } from 'mysql2/promise';
import type { AppConfig } from '../config.js';
import type { NonceCache } from '../auth/nonce.js';
import type { DeviceRow } from '../db/types.js';
import { toDeviceView, type DeviceView } from '../db/types.js';
import { findDevice, getRosterVersion, listGroupDevices, touchLastSeen } from '../db/devices.js';
import {
  buildWsAuthSigningString,
  isValidNonce,
  verifyEd25519,
} from '../auth/canonical.js';
import { isRecord, WS_CLOSE, type ServerFrame } from './protocol.js';

const MAX_PAYLOAD_BYTES = 256 * 1024;
const DEVICE_ID_RE = /^[A-Za-z0-9._:-]{1,64}$/;

export interface Logger {
  info(obj: unknown, msg?: string): void;
  warn(obj: unknown, msg?: string): void;
  error(obj: unknown, msg?: string): void;
  debug(obj: unknown, msg?: string): void;
}

interface Session {
  id: string;
  socket: WebSocket;
  deviceId: string | null;
  groupId: string | null;
  authed: boolean;
  lastSeenAt: number;
  authTimer: NodeJS.Timeout;
}

export interface RosterSnapshot {
  rosterVersion: number;
  devices: DeviceView[];
  onlineDeviceIds: string[];
}

/**
 * WSS `/ws` 在线会话管理：
 * - 首帧 5s 内鉴权，超时 4001 / 失败 4002
 * - 同 device_id 顶号（4004）
 * - 心跳 90s 无消息断开
 * - 吊销实时下发 device_revoked + 4003
 * - 同组 presence / roster_sync / 信令转发
 */
export class WsHub {
  private readonly config: AppConfig;
  private readonly db: Pool;
  private readonly nonces: NonceCache;
  private readonly log: Logger;
  private readonly sessions = new Map<string, Session>();
  private wss: WebSocketServer | null = null;
  private heartbeatTimer: NodeJS.Timeout | null = null;

  constructor(options: { config: AppConfig; db: Pool; nonces: NonceCache; log: Logger }) {
    this.config = options.config;
    this.db = options.db;
    this.nonces = options.nonces;
    this.log = options.log;
  }

  attach(server: HttpServer): void {
    const wss = new WebSocketServer({
      server,
      path: '/ws',
      maxPayload: MAX_PAYLOAD_BYTES,
      perMessageDeflate: false,
    });
    this.wss = wss;
    wss.on('connection', (socket, req) => {
      void this.onConnection(socket, req);
    });
    wss.on('error', (err) => this.log.error({ err }, 'WSS 服务异常'));

    this.heartbeatTimer = setInterval(
      () => this.sweepHeartbeat(),
      Math.max(1_000, Math.min(15_000, this.config.auth.wsHeartbeatIntervalMs)),
    );
    this.heartbeatTimer.unref();
  }

  async close(): Promise<void> {
    if (this.heartbeatTimer) {
      clearInterval(this.heartbeatTimer);
      this.heartbeatTimer = null;
    }
    for (const session of this.sessions.values()) {
      clearTimeout(session.authTimer);
      try {
        session.socket.terminate();
      } catch {
        /* ignore */
      }
    }
    this.sessions.clear();
    if (this.wss) {
      await new Promise<void>((resolve) => this.wss!.close(() => resolve()));
      this.wss = null;
    }
  }

  // ---------------------------------------------------------------- 连接生命周期

  private async onConnection(socket: WebSocket, _req: IncomingMessage): Promise<void> {
    const session: Session = {
      id: randomUUID(),
      socket,
      deviceId: null,
      groupId: null,
      authed: false,
      lastSeenAt: Date.now(),
      authTimer: setTimeout(() => {
        if (!session.authed) {
          this.log.debug({ session: session.id }, 'WSS 鉴权超时');
          this.sendAndClose(socket, WS_CLOSE.AUTH_TIMEOUT, 'AUTH_TIMEOUT');
        }
      }, this.config.auth.wsAuthTimeoutMs),
    };
    session.authTimer.unref();

    socket.on('message', (data, isBinary) => {
      void this.onMessage(session, data as Buffer, isBinary);
    });
    socket.on('pong', () => {
      session.lastSeenAt = Date.now();
    });
    socket.on('close', () => {
      clearTimeout(session.authTimer);
      this.onClosed(session);
    });
    socket.on('error', (err) => {
      this.log.debug({ err, session: session.id }, 'WSS 连接错误');
    });
  }

  private onClosed(session: Session): void {
    if (!session.deviceId) return;
    const current = this.sessions.get(session.deviceId);
    if (current !== session) return; // 已被新连接顶替，不广播离线
    this.sessions.delete(session.deviceId);
    const groupId = session.groupId;
    if (groupId) {
      this.broadcastToGroup(groupId, session.deviceId, {
        type: 'presence_update',
        device_id: session.deviceId,
        online: false,
        ts: Date.now(),
      });
    }
  }

  private async onMessage(session: Session, data: Buffer, isBinary: boolean): Promise<void> {
    session.lastSeenAt = Date.now();
    if (isBinary) {
      this.sendAndClose(session.socket, WS_CLOSE.AUTH_TIMEOUT, 'BINARY_NOT_SUPPORTED');
      return;
    }

    let frame: unknown;
    try {
      frame = JSON.parse(data.toString('utf8'));
    } catch {
      this.sendAndClose(session.socket, WS_CLOSE.AUTH_TIMEOUT, 'INVALID_JSON');
      return;
    }
    if (!isRecord(frame)) {
      this.sendAndClose(session.socket, WS_CLOSE.AUTH_TIMEOUT, 'INVALID_FRAME');
      return;
    }

    if (!session.authed) {
      if (frame.type !== 'auth') {
        this.sendAndClose(session.socket, WS_CLOSE.AUTH_TIMEOUT, 'AUTH_REQUIRED');
        return;
      }
      await this.handleAuth(session, frame);
      return;
    }

    switch (frame.type) {
      case 'ping':
        this.sendFrame(session.socket, { type: 'pong', ts: frame.ts ?? Date.now() });
        return;
      case 'auth':
        // 已鉴权连接重复 auth 视为协议错误
        this.sendAndClose(session.socket, WS_CLOSE.AUTH_TIMEOUT, 'ALREADY_AUTHED');
        return;
      default:
        await this.handleSignal(session, frame);
    }
  }

  // ---------------------------------------------------------------- 鉴权

  private async handleAuth(session: Session, frame: Record<string, unknown>): Promise<void> {
    const deviceId = frame.device_id;
    const timestamp = frame.timestamp;
    const nonce = frame.nonce;
    const rosterVersion = frame.roster_version;
    const signature = frame.signature;

    const fail = (code: string, message: string, closeCode: number): void => {
      this.log.debug({ deviceId, code }, 'WSS 鉴权失败');
      this.sendFrame(session.socket, { type: 'auth_error', code, message });
      this.sendAndClose(session.socket, closeCode, code);
    };

    if (
      typeof deviceId !== 'string' ||
      !DEVICE_ID_RE.test(deviceId) ||
      typeof signature !== 'string' ||
      !isValidNonce(nonce) ||
      !Number.isSafeInteger(rosterVersion) ||
      (rosterVersion as number) < 0 ||
      !isTimestampNumber(timestamp)
    ) {
      fail('BAD_REQUEST', 'auth 帧字段缺失或格式非法', WS_CLOSE.AUTH_FAILED);
      return;
    }

    const now = Date.now();
    if (Math.abs(now - timestamp) > this.config.auth.timeWindowMs) {
      fail('TIMESTAMP_EXPIRED', '时间戳超出允许窗口', WS_CLOSE.AUTH_FAILED);
      return;
    }

    let device: DeviceRow | null;
    try {
      device = await findDevice(this.db, deviceId);
    } catch (err) {
      this.log.error({ err }, 'WSS 鉴权读取设备失败');
      fail('INTERNAL_ERROR', '服务端数据库异常', WS_CLOSE.AUTH_FAILED);
      return;
    }
    if (!device) {
      fail('DEVICE_NOT_FOUND', '设备未注册', WS_CLOSE.AUTH_FAILED);
      return;
    }
    if (device.status !== 'active') {
      fail('DEVICE_REVOKED', 'Device has been revoked', WS_CLOSE.REVOKED);
      return;
    }
    if (this.nonces.has(deviceId, nonce as string, now)) {
      fail('NONCE_REPLAYED', 'nonce 已被使用', WS_CLOSE.AUTH_FAILED);
      return;
    }

    const signingString = buildWsAuthSigningString({
      deviceId,
      timestamp: String(timestamp),
      nonce: nonce as string,
      rosterVersion: rosterVersion as number,
    });
    if (!verifyEd25519(device.pubkey, signingString, signature)) {
      fail('INVALID_SIGNATURE', 'Ed25519 签名无效', WS_CLOSE.AUTH_FAILED);
      return;
    }

    this.nonces.add(deviceId, nonce as string, now);
    clearTimeout(session.authTimer);

    // 顶号：先踢旧连接，再接管
    const previous = this.sessions.get(deviceId);
    if (previous && previous !== session) {
      this.sessions.delete(deviceId);
      this.sendAndClose(previous.socket, WS_CLOSE.REPLACED, 'REPLACED');
    }

    session.authed = true;
    session.deviceId = deviceId;
    session.groupId = device.group_id;
    this.sessions.set(deviceId, session);

    try {
      await touchLastSeen(this.db, deviceId, now);
    } catch {
      /* 展示字段，忽略 */
    }

    const snapshot = await this.loadRoster(device.group_id);
    this.sendFrame(session.socket, {
      type: 'auth_ok',
      server_time_ms: now,
      roster_version: snapshot.rosterVersion,
      online_device_ids: snapshot.onlineDeviceIds,
    });

    if ((rosterVersion as number) < snapshot.rosterVersion) {
      this.sendFrame(session.socket, this.rosterSyncFrame(deviceId, snapshot));
    }

    this.broadcastToGroup(device.group_id, deviceId, {
      type: 'presence_update',
      device_id: deviceId,
      online: true,
      ts: now,
    });
  }

  // ---------------------------------------------------------------- 业务信令

  private async handleSignal(session: Session, frame: Record<string, unknown>): Promise<void> {
    const from = session.deviceId!;
    const id = frame.id;
    const to = frame.to;
    const ts = frame.ts;
    const ttlMs = frame.ttl_ms;
    const type = frame.type;

    if (
      typeof id !== 'string' ||
      id.length === 0 ||
      typeof type !== 'string' ||
      type.length === 0 ||
      typeof to !== 'string' ||
      to.length === 0 ||
      typeof ts !== 'number' ||
      !Number.isFinite(ts) ||
      typeof ttlMs !== 'number' ||
      !Number.isFinite(ttlMs) ||
      ttlMs < 0
    ) {
      this.sendFrame(session.socket, { type: 'error', code: 'BAD_REQUEST', message: '信令格式非法' });
      return;
    }

    if (frame.from !== from) {
      this.sendFrame(session.socket, {
        type: 'error',
        code: 'FORBIDDEN',
        message: 'from 必须等于当前鉴权设备',
      });
      return;
    }

    // TTL：过期消息直接丢弃，防止离线堆积的敏感指令误触发
    if (Date.now() - ts > ttlMs) {
      this.log.debug({ from, id, type, ts, ttlMs }, '丢弃过期信令');
      return;
    }

    const target = to;
    if (target === from) {
      this.sendFrame(session.socket, { type: 'delivery_error', ref_id: id, reason: 'PEER_INVALID' });
      return;
    }

    let targetDevice: DeviceRow | null;
    try {
      targetDevice = await findDevice(this.db, target);
    } catch (err) {
      this.log.error({ err }, '信令读取目标设备失败');
      this.sendFrame(session.socket, { type: 'delivery_error', ref_id: id, reason: 'SERVER_ERROR' });
      return;
    }

    if (!targetDevice) {
      this.sendFrame(session.socket, { type: 'delivery_error', ref_id: id, reason: 'PEER_NOT_FOUND' });
      return;
    }
    if (targetDevice.group_id !== session.groupId || targetDevice.status !== 'active') {
      this.sendFrame(session.socket, { type: 'delivery_error', ref_id: id, reason: 'FORBIDDEN' });
      return;
    }

    const targetSession = this.sessions.get(target);
    if (!targetSession) {
      this.sendFrame(session.socket, { type: 'delivery_error', ref_id: id, reason: 'PEER_OFFLINE' });
      return;
    }

    // 原样转发（仅补齐 from，防止伪造）
    this.sendFrame(targetSession.socket, {
      id,
      type,
      from,
      to: target,
      ts,
      ttl_ms: ttlMs,
      payload: isRecord(frame.payload) ? frame.payload : {},
    });
  }

  // ---------------------------------------------------------------- 主动推送

  async loadRoster(groupId: string): Promise<RosterSnapshot> {
    const devices = await listGroupDevices(this.db, groupId);
    const rosterVersion = await getRosterVersion(this.db, groupId);
    const onlineDeviceIds = [...this.sessions.values()]
      .filter((s) => s.authed && s.groupId === groupId && s.deviceId)
      .map((s) => s.deviceId as string)
      .sort();
    return { rosterVersion, devices: devices.map(toDeviceView), onlineDeviceIds };
  }

  rosterSyncFrame(to: string, snapshot: RosterSnapshot): ServerFrame {
    return {
      id: randomUUID(),
      type: 'roster_sync',
      from: 'server',
      to,
      ts: Date.now(),
      ttl_ms: 60_000,
      payload: {
        roster_version: snapshot.rosterVersion,
        devices: snapshot.devices,
        online_device_ids: snapshot.onlineDeviceIds,
      },
    };
  }

  /** 名册变化后，向同组其他在线设备广播 roster_sync */
  async broadcastRosterSync(groupId: string, excludeDeviceId?: string): Promise<void> {
    const snapshot = await this.loadRoster(groupId);
    for (const session of this.sessions.values()) {
      if (session.groupId !== groupId) continue;
      if (!session.authed || !session.deviceId) continue;
      if (session.deviceId === excludeDeviceId) continue;
      this.sendFrame(session.socket, this.rosterSyncFrame(session.deviceId, snapshot));
    }
  }

  /** 吊销：先下发 device_revoked 再以 4003 断开目标，并通知同组其他设备 */
  kickRevoked(deviceId: string, groupId: string, rosterVersion: number): void {
    const session = this.sessions.get(deviceId);
    if (session) {
      this.sessions.delete(deviceId);
      this.sendFrame(session.socket, {
        id: randomUUID(),
        type: 'device_revoked',
        from: 'server',
        to: deviceId,
        ts: Date.now(),
        ttl_ms: 0,
        payload: { device_id: deviceId, roster_version: rosterVersion },
      });
      this.sendAndClose(session.socket, WS_CLOSE.REVOKED, 'DEVICE_REVOKED');
    }
    this.broadcastToGroup(groupId, deviceId, {
      type: 'device_revoked',
      device_id: deviceId,
      roster_version: rosterVersion,
      ts: Date.now(),
    });
  }

  broadcastToGroup(groupId: string, exceptDeviceId: string | undefined, frame: unknown): void {
    for (const session of this.sessions.values()) {
      if (!session.authed || session.groupId !== groupId) continue;
      if (exceptDeviceId && session.deviceId === exceptDeviceId) continue;
      this.sendFrame(session.socket, frame);
    }
  }

  /** 服务端主动向单台在线设备推送业务信令（离线直接丢弃，由对方上线拉取） */
  notifyDevice(
    deviceId: string,
    type: string,
    payload: Record<string, unknown>,
    ttlMs: number,
  ): boolean {
    const session = this.sessions.get(deviceId);
    if (!session || !session.authed) return false;
    this.sendFrame(session.socket, {
      id: randomUUID(),
      type,
      from: 'server',
      to: deviceId,
      ts: Date.now(),
      ttl_ms: ttlMs,
      payload,
    });
    return true;
  }

  onlineDeviceIds(groupId: string): string[] {
    return [...this.sessions.values()]
      .filter((s) => s.authed && s.groupId === groupId)
      .map((s) => s.deviceId as string)
      .sort();
  }

  // ---------------------------------------------------------------- 底层工具

  private sendFrame(socket: WebSocket, frame: unknown): void {
    if (socket.readyState !== WebSocket.OPEN) return;
    try {
      socket.send(JSON.stringify(frame));
    } catch (err) {
      this.log.debug({ err }, 'WSS 发送失败');
    }
  }

  private sendAndClose(socket: WebSocket, code: number, reason: string): void {
    if (socket.readyState === WebSocket.OPEN) {
      socket.close(code, reason);
    } else if (socket.readyState === WebSocket.CONNECTING) {
      socket.terminate();
    }
  }

  private sweepHeartbeat(): void {
    const now = Date.now();
    for (const session of this.sessions.values()) {
      if (now - session.lastSeenAt > this.config.auth.wsHeartbeatTimeoutMs) {
        this.log.debug({ deviceId: session.deviceId }, 'WSS 心跳超时，断开连接');
        // 不要先 delete：terminate 触发的 close 回调需要按 session 身份
        // 完成删除并向同组广播 presence_update(online:false)。
        session.socket.terminate();
      }
    }
  }

  /** 供测试/优雅关闭使用 */
  sessionCount(): number {
    return this.sessions.size;
  }
}

function isTimestampNumber(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value > 0;
}
