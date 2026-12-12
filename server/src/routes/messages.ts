import { randomUUID } from 'node:crypto';
import type { FastifyPluginAsync, FastifyRequest } from 'fastify';
import { ApiError } from '../errors.js';
import { findDevice } from '../db/devices.js';
import { findTask } from '../db/tasks.js';
import {
  createMessage,
  findMessageByMsgId,
  listMessages,
  MESSAGE_KINDS,
  toMessageView,
  type MessageKind,
  type MessageRow,
} from '../db/messages.js';
import type { DeviceRow } from '../db/types.js';

const MSG_ID_RE = /^[A-Za-z0-9._:-]{8,64}$/;
const MAX_CONTENT_BYTES = 16 * 1024;
const MAX_META_BYTES = 16 * 1024;
const MESSAGE_PUSH_TTL_MS = 86_400_000;

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function badRequest(message: string): never {
  throw new ApiError('BAD_REQUEST', message);
}

function requireDevice(req: FastifyRequest): DeviceRow {
  const device = req.device;
  if (!device) throw new ApiError('INTERNAL_ERROR', '鉴权设备未注入');
  return device;
}

function byteLength(value: string): number {
  return Buffer.byteLength(value, 'utf8');
}

function dmConversation(a: string, b: string): string {
  return a < b ? `dm:${a}:${b}` : `dm:${b}:${a}`;
}

interface ConversationTarget {
  conversationId: string;
  toDeviceId: string;
  /** 私聊对端；群聊为 null */
  peer: DeviceRow | null;
}

async function resolveConversation(
  req: FastifyRequest,
  device: DeviceRow,
  rawConversation: unknown,
  rawToDevice: unknown,
): Promise<ConversationTarget> {
  if (typeof rawConversation !== 'string' || !rawConversation) badRequest('conversation_id 缺失');
  if (typeof rawToDevice !== 'string' || !rawToDevice) badRequest('to_device_id 缺失');

  if (rawConversation === `group:${device.group_id}`) {
    if (rawToDevice !== '*') badRequest('群聊的 to_device_id 必须是 *');
    return { conversationId: rawConversation, toDeviceId: '*', peer: null };
  }

  if (!rawConversation.startsWith('dm:')) badRequest('conversation_id 格式不正确');
  const parts = rawConversation.slice(3).split(':');
  if (parts.length !== 2 || !parts[0] || !parts[1] || parts[0] === parts[1]) {
    badRequest('conversation_id 必须为 dm:<device_a>:<device_b>');
  }
  if (parts[0] !== device.device_id && parts[1] !== device.device_id) {
    throw new ApiError('FORBIDDEN', '不能访问不属于自己的私聊');
  }
  const peerId = parts[0] === device.device_id ? parts[1] : parts[0];
  if (rawToDevice !== peerId) badRequest('私聊的 to_device_id 必须是对端设备');
  const peer = await findDevice(req.server.db, peerId);
  if (!peer) throw new ApiError('NOT_FOUND', '私聊对端不存在');
  if (peer.group_id !== device.group_id) throw new ApiError('FORBIDDEN', '对端不在同组');
  if (peer.status !== 'active') throw new ApiError('FORBIDDEN', '对端设备不可用');
  return {
    conversationId: dmConversation(device.device_id, peerId),
    toDeviceId: peerId,
    peer,
  };
}

function validateUrl(raw: unknown): string | null {
  if (raw === undefined || raw === null || raw === '') return null;
  if (typeof raw !== 'string' || raw.length > 4096) badRequest('url 不合法或过长');
  let parsed: URL;
  try {
    parsed = new URL(raw);
  } catch {
    badRequest('url 必须是合法 URL');
  }
  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
    badRequest('url 只支持 http/https');
  }
  return raw;
}

function parseMeta(raw: unknown): string | null {
  if (raw === undefined || raw === null) return null;
  if (!isRecord(raw)) badRequest('meta 必须是 JSON 对象');
  const json = JSON.stringify(raw);
  if (byteLength(json) > MAX_META_BYTES) badRequest('meta 超过 16KB');
  return json;
}

function pushFrame(row: MessageRow): Record<string, unknown> {
  return {
    id: randomUUID(),
    type: 'chat_message',
    from: 'server',
    to: row.to_device_id,
    ts: Date.now(),
    ttl_ms: MESSAGE_PUSH_TTL_MS,
    payload: toMessageView(row),
  };
}

export const messageRoutes: FastifyPluginAsync = async (app) => {
  const auth = { preHandler: app.httpAuth.handler };

  app.post('/messages', auth, async (req, reply) => {
    const device = requireDevice(req);
    const body = req.body;
    if (!isRecord(body)) badRequest('请求体必须是 JSON 对象');

    const msgId = body.msg_id;
    if (typeof msgId !== 'string' || !MSG_ID_RE.test(msgId)) {
      badRequest('msg_id 必须是 8~64 位字母/数字/._:-');
    }
    const kind = body.kind;
    if (typeof kind !== 'string' || !MESSAGE_KINDS.includes(kind as MessageKind)) {
      badRequest('kind 必须是 text|link|image|file|control');
    }
    if (typeof body.content !== 'string') badRequest('content 必须是字符串');
    const content = body.content.trim();
    if (!content) badRequest('content 不能为空');
    if (byteLength(content) > MAX_CONTENT_BYTES) badRequest('content 超过 16KB');

    const titleRaw = body.title;
    if (titleRaw !== undefined && titleRaw !== null && typeof titleRaw !== 'string') {
      badRequest('title 必须是字符串');
    }
    const title = typeof titleRaw === 'string' && titleRaw.trim() ? titleRaw.trim() : null;
    if (title && byteLength(title) > 255) badRequest('title 超过 255 字节');

    if (body.open_action !== undefined && typeof body.open_action !== 'boolean') {
      badRequest('open_action 必须是布尔值');
    }
    const openAction = body.open_action === true;

    const url = validateUrl(body.url);
    if (kind === 'link' && !url) badRequest('link 消息必须携带 url');
    if (kind === 'control') {
      // 控制消息只允许固定动作，避免把聊天通道变成任意命令通道。
      if (content !== 'lock') badRequest('control 消息只支持 lock');
      if (url) badRequest('control 消息不能携带 url');
      if (openAction) badRequest('control 消息不能设置 open_action');
    }

    const target = await resolveConversation(req, device, body.conversation_id, body.to_device_id);

    let taskId: string | null = null;
    if (kind === 'image' || kind === 'file') {
      if (typeof body.task_id !== 'string' || !body.task_id) {
        badRequest('image/file 消息必须携带 task_id');
      }
      taskId = body.task_id;
      const task = await findTask(req.server.db, taskId);
      if (!task) throw new ApiError('TASK_NOT_FOUND');
      if (task.group_id !== device.group_id) throw new ApiError('FORBIDDEN', '任务不在同组');
      if (task.from_device_id !== device.device_id) {
        throw new ApiError('FORBIDDEN', '只能转发自己上传的任务');
      }
      if (task.status !== 'ready') throw new ApiError('INVALID_TASK_STATE');
      if (target.toDeviceId === '*' && task.to_device_id !== '*') {
        badRequest('群聊只能引用群发任务');
      }
      if (target.toDeviceId !== '*' && task.to_device_id !== target.toDeviceId) {
        badRequest('私聊任务与目标设备不一致');
      }
    } else if (body.task_id !== undefined && body.task_id !== null) {
      badRequest('text/link 消息不能携带 task_id');
    }

    // 幂等：同一个 msg_id 直接返回已有记录，不重复推送。
    const existing = await findMessageByMsgId(req.server.db, msgId);
    if (existing) {
      if (existing.from_device_id !== device.device_id) throw new ApiError('FORBIDDEN');
      return reply.send({
        ok: true,
        data: {
          seq: Number(existing.seq),
          msg_id: existing.msg_id,
          created_at: Number(existing.created_at),
        },
      });
    }

    const row = await createMessage(req.server.db, {
      msgId,
      groupId: device.group_id,
      conversationId: target.conversationId,
      fromDeviceId: device.device_id,
      toDeviceId: target.toDeviceId,
      kind: kind as MessageKind,
      content,
      url,
      title,
      openAction,
      taskId,
      metaJson: parseMeta(body.meta),
      createdAt: Date.now(),
    });
    // 并发重试可能撞到其他设备先写入的 msg_id；这里再兜底校验归属。
    if (row.from_device_id !== device.device_id) throw new ApiError('FORBIDDEN');

    const frame = pushFrame(row);
    if (target.toDeviceId === '*') {
      app.hub.broadcastToGroup(device.group_id, device.device_id, frame);
    } else {
      app.hub.notifyDevice(
        target.toDeviceId,
        'chat_message',
        frame.payload as Record<string, unknown>,
        MESSAGE_PUSH_TTL_MS,
      );
    }

    return reply.code(201).send({
      ok: true,
      data: { seq: row.seq, msg_id: row.msg_id, created_at: row.created_at },
    });
  });

  app.get('/messages', auth, async (req, reply) => {
    const device = requireDevice(req);
    const query = req.query as Record<string, string | undefined>;
    const afterSeq = query.after_seq === undefined ? 0 : Number(query.after_seq);
    if (!Number.isSafeInteger(afterSeq) || afterSeq < 0) {
      badRequest('after_seq 必须是非负整数');
    }
    const limit = query.limit === undefined ? 200 : Number(query.limit);
    if (!Number.isInteger(limit) || limit < 1 || limit > 500) {
      badRequest('limit 需为 1~500');
    }
    const result = await listMessages(req.server.db, {
      groupId: device.group_id,
      deviceId: device.device_id,
      afterSeq,
      limit,
    });
    return reply.send({
      ok: true,
      data: {
        items: result.items.map(toMessageView),
        has_more: result.hasMore,
        latest_seq: result.latestSeq,
      },
    });
  });
};
