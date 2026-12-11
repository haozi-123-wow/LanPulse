import { randomUUID } from 'node:crypto';
import type { FastifyPluginAsync, FastifyRequest } from 'fastify';
import { ApiError } from '../errors.js';
import { findDevice } from '../db/devices.js';
import {
  createTask,
  findTask,
  listTasks,
  markUploading,
  toTaskView,
  updateTaskStatus,
  type TransferTaskRow,
} from '../db/tasks.js';
import type { DeviceRow } from '../db/types.js';
import { isSha256Hex, safeFileName } from '../transfer/filename.js';
import type { CosProvider, MultipartPart } from '../cos/types.js';
import { wrapCosError } from '../cos/real.js';

const TASK_OFFER_TTL_MS = 86_400_000;
const MAX_PARTS_PER_REQUEST = 50;

/** 每个任务只通知发送方一次「对方同意接收」；续传不会重复打扰。 */
const acceptedNotified = new Set<string>();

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

function isExpired(task: TransferTaskRow, now: number): boolean {
  return Number(task.expires_at) <= now;
}

function assertNotExpired(task: TransferTaskRow, now: number): void {
  if (isExpired(task, now)) throw new ApiError('TASK_EXPIRED');
}

function requireSender(task: TransferTaskRow, device: DeviceRow): void {
  if (task.from_device_id !== device.device_id) {
    // 接收方或同组其他设备都不能申请分片 URL / 触发合并。
    throw new ApiError('FORBIDDEN');
  }
}

async function loadTaskFor(
  req: FastifyRequest,
  taskId: string,
): Promise<{ task: TransferTaskRow; device: DeviceRow }> {
  const device = requireDevice(req);
  const task = await findTask(req.server.db, taskId);
  if (!task) throw new ApiError('TASK_NOT_FOUND');
  if (task.group_id !== device.group_id) throw new ApiError('FORBIDDEN');
  return { task, device };
}

export const transferRoutes: FastifyPluginAsync = async (app) => {
  const provider: CosProvider = app.cosProvider;
  const config = app.config;

  const auth = { preHandler: app.httpAuth.handler };

  app.post('/cos/upload/init', auth, async (req, reply) => {
    const device = requireDevice(req);
    const body = req.body;
    if (!isRecord(body)) badRequest('请求体必须是 JSON 对象');
    const toDeviceId = body.to_device_id;
    const fileName = body.file_name;
    const fileSize = body.file_size;
    const fileSha256 = body.file_sha256;
    if (typeof toDeviceId !== 'string' || !toDeviceId) badRequest('to_device_id 缺失');
    if (typeof fileName !== 'string' || !fileName.trim()) badRequest('file_name 缺失');
    if (typeof fileSize !== 'number' || !Number.isSafeInteger(fileSize) || fileSize <= 0) {
      badRequest('file_size 必须是正整数');
    }
    if (fileSize > config.transfer.maxFileSize) {
      throw new ApiError('FILE_TOO_LARGE');
    }
    if (!isSha256Hex(fileSha256)) badRequest('file_sha256 必须是 64 位小写 hex');

    const broadcast = toDeviceId === '*';
    if (!broadcast) {
      if (toDeviceId === device.device_id) throw new ApiError('FORBIDDEN', '不能发送给自己');
      const target = await findDevice(req.server.db, toDeviceId);
      if (!target) throw new ApiError('NOT_FOUND', '目标设备不存在');
      if (target.group_id !== device.group_id) throw new ApiError('FORBIDDEN', '目标设备不在同组');
      if (target.status !== 'active') throw new ApiError('FORBIDDEN', '目标设备不可用');
    }

    const now = Date.now();
    // 群发附件由上传者选择保留时长；1v1 仍使用全局任务 TTL。
    let expiresAt = now + config.transfer.taskTtlMs;
    if (broadcast) {
      const rawTtl = body.ttl_hours;
      const ttlHours = rawTtl === undefined ? 24 : rawTtl;
      if (
        typeof ttlHours !== 'number' ||
        !Number.isInteger(ttlHours) ||
        ttlHours < 1 ||
        ttlHours > config.transfer.maxBroadcastTtlHours
      ) {
        badRequest(`ttl_hours 需为 1~${config.transfer.maxBroadcastTtlHours} 的整数`);
      }
      expiresAt = now + ttlHours * 3600 * 1000;
    } else if (body.ttl_hours !== undefined) {
      badRequest('只有群发（to_device_id=*）支持 ttl_hours');
    }

    const chunkSize = config.transfer.chunkSize;
    if (chunkSize < 1024 * 1024 || chunkSize > 5 * 1024 * 1024 * 1024) {
      throw new ApiError('INTERNAL_ERROR', 'TRANSFER_CHUNK_SIZE 必须在 1MB~5GB 之间');
    }
    const multipart = fileSize >= config.transfer.multipartThreshold;
    const totalParts = multipart ? Math.ceil(fileSize / chunkSize) : null;
    if (totalParts !== null && totalParts > 10000) {
      throw new ApiError('FILE_TOO_LARGE', '分片数超过 COS 上限 10000');
    }

    const taskId = randomUUID();
    const safeName = safeFileName(fileName);
    const cosKey = `relay/${device.group_id}/${taskId}/${safeName}`;

    try {
      if (multipart) {
        const uploadId = await provider.initiateMultipart(cosKey);
        await createTask(req.server.db, {
          taskId,
          groupId: device.group_id,
          fromDeviceId: device.device_id,
          toDeviceId,
          fileName: safeName,
          fileSize,
          fileSha256,
          cosKey,
          uploadMode: 'multipart',
          uploadId,
          chunkSize,
          totalParts,
          now,
          expiresAt,
        });
        return reply.code(201).send({
          ok: true,
          data: {
            task_id: taskId,
            upload_mode: 'multipart',
            chunk_size: chunkSize,
            total_parts: totalParts,
            expires_at: expiresAt,
          },
        });
      }

      const presigned = await provider.presignPut(cosKey, fileSize, config.transfer.signExpiresSec);
      await createTask(req.server.db, {
        taskId,
        groupId: device.group_id,
        fromDeviceId: device.device_id,
        toDeviceId,
        fileName: safeName,
        fileSize,
        fileSha256,
        cosKey,
        uploadMode: 'single',
        uploadId: null,
        chunkSize: null,
        totalParts: null,
        now,
        expiresAt,
      });
      return reply.code(201).send({
        ok: true,
        data: {
          task_id: taskId,
          upload_mode: 'single',
          put_url: presigned.url,
          required_headers: presigned.required_headers,
          expires_at: presigned.expires_at,
        },
      });
    } catch (err) {
      throw wrapCosError(err);
    }
  });

  app.post('/cos/upload/:task_id/parts', auth, async (req, reply) => {
    const { task_id: taskId } = req.params as { task_id: string };
    const { task, device } = await loadTaskFor(req, taskId);
    requireSender(task, device);
    assertNotExpired(task, Date.now());
    if (task.upload_mode !== 'multipart') throw new ApiError('INVALID_TASK_STATE');
    if (task.status !== 'init' && task.status !== 'uploading') {
      throw new ApiError('INVALID_TASK_STATE');
    }
    const body = req.body;
    if (!isRecord(body) || !Array.isArray(body.part_numbers)) {
      badRequest('part_numbers 必须是数组');
    }
    const numbers = body.part_numbers;
    if (numbers.length === 0 || numbers.length > MAX_PARTS_PER_REQUEST) {
      badRequest(`part_numbers 每次需 1~${MAX_PARTS_PER_REQUEST} 个`);
    }
    const totalParts = Number(task.total_parts);
    const seen = new Set<number>();
    for (const value of numbers) {
      if (typeof value !== 'number' || !Number.isInteger(value)) {
        badRequest('part_number 必须是整数');
      }
      if (value < 1 || value > totalParts) badRequest(`part_number 超出 1~${totalParts}`);
      if (seen.has(value)) badRequest('part_number 不能重复');
      seen.add(value);
    }

    await markUploading(req.server.db, taskId);
    try {
      const parts = await Promise.all(
        [...seen]
          .sort((a, b) => a - b)
          .map(async (partNumber) => {
            const presigned = await provider.presignPutPart(
              task.cos_key,
              String(task.cos_upload_id),
              partNumber,
              config.transfer.signExpiresSec,
            );
            return {
              part_number: partNumber,
              put_url: presigned.url,
              expires_at: presigned.expires_at,
            };
          }),
      );
      return reply.send({ ok: true, data: { task_id: taskId, parts } });
    } catch (err) {
      throw wrapCosError(err);
    }
  });

  app.post('/cos/upload/:task_id/complete', auth, async (req, reply) => {
    const { task_id: taskId } = req.params as { task_id: string };
    const { task, device } = await loadTaskFor(req, taskId);
    requireSender(task, device);
    assertNotExpired(task, Date.now());
    if (task.status !== 'init' && task.status !== 'uploading') {
      throw new ApiError('INVALID_TASK_STATE');
    }

    try {
      if (task.upload_mode === 'single') {
        const head = await provider.headObject(task.cos_key);
        if (!head || head.content_length !== Number(task.file_size)) {
          throw new ApiError('COS_ERROR', 'COS 对象不存在或大小与声明不一致');
        }
      } else {
        const body = req.body;
        if (!isRecord(body) || !Array.isArray(body.parts)) {
          badRequest('multipart 模式必须提交 parts 数组');
        }
        const totalParts = Number(task.total_parts);
        const parts = parseParts(body.parts, totalParts);
        await provider.completeMultipart(task.cos_key, String(task.cos_upload_id), parts);
      }
    } catch (err) {
      throw wrapCosError(err);
    }

    await updateTaskStatus(req.server.db, taskId, 'ready');
    // 群发任务不在这里逐台 file_offer：发送方随后 POST /messages 落库，
    // 由消息系统统一实时推送/离线补拉，避免重复通知。
    if (task.to_device_id !== '*') {
      notifyPeer(req, task, task.to_device_id, {
        type: 'file_offer',
        payload: {
          task_id: task.task_id,
          from_device_id: task.from_device_id,
          file_name: task.file_name,
          file_size: Number(task.file_size),
          file_sha256: task.file_sha256,
          transport: 'cos',
          expires_at: Number(task.expires_at),
        },
      });
    }
    return reply.send({ ok: true, data: { task_id: taskId, status: 'ready' } });
  });

  app.post('/cos/tasks/:task_id/abort', auth, async (req, reply) => {
    const { task_id: taskId } = req.params as { task_id: string };
    const { task, device } = await loadTaskFor(req, taskId);
    if (device.device_id !== task.from_device_id && device.device_id !== task.to_device_id) {
      throw new ApiError('FORBIDDEN');
    }
    if (task.status === 'aborted') {
      return reply.send({ ok: true, data: { task_id: taskId, status: 'aborted' } });
    }
    if (task.status === 'completed') throw new ApiError('INVALID_TASK_STATE');

    try {
      if (task.upload_mode === 'multipart' && task.cos_upload_id && task.status !== 'ready') {
        await provider.abortMultipart(task.cos_key, String(task.cos_upload_id));
      } else {
        await provider.deleteObject(task.cos_key);
      }
    } catch (err) {
      throw wrapCosError(err);
    }
    await updateTaskStatus(req.server.db, taskId, 'aborted');
    if (task.to_device_id !== '*') {
      notifyPeer(
        req,
        task,
        device.device_id === task.from_device_id ? task.to_device_id : task.from_device_id,
        {
          type: 'file_cancel',
          payload: {
            task_id: taskId,
            by_device_id: device.device_id,
            reason: 'user_canceled',
          },
        },
      );
    }
    return reply.send({ ok: true, data: { task_id: taskId, status: 'aborted' } });
  });

  app.get('/cos/tasks', auth, async (req, reply) => {
    const device = requireDevice(req);
    const query = req.query as Record<string, string | undefined>;
    const direction = query.direction ?? 'incoming';
    if (!['incoming', 'outgoing', 'all'].includes(direction)) {
      badRequest('direction 必须是 incoming|outgoing|all');
    }
    const status = query.status ?? 'ready';
    if (!['ready', 'all'].includes(status)) badRequest('status 必须是 ready|all');
    const limit = query.limit === undefined ? 50 : Number(query.limit);
    if (!Number.isInteger(limit) || limit < 1 || limit > 100) badRequest('limit 需为 1~100');

    const rows = await listTasks(req.server.db, {
      groupId: device.group_id,
      deviceId: device.device_id,
      direction: direction as 'incoming' | 'outgoing' | 'all',
      status: status as 'ready' | 'all',
      limit,
      now: Date.now(),
    });
    return reply.send({ ok: true, data: { tasks: rows.map(toTaskView) } });
  });

  app.get('/cos/download/:task_id', auth, async (req, reply) => {
    const { task_id: taskId } = req.params as { task_id: string };
    const { task, device } = await loadTaskFor(req, taskId);
    const broadcast = task.to_device_id === '*';
    if (!broadcast && device.device_id !== task.to_device_id) throw new ApiError('FORBIDDEN');
    if (broadcast && device.status !== 'active') throw new ApiError('FORBIDDEN');
    assertNotExpired(task, Date.now());
    if (task.status !== 'ready') throw new ApiError('INVALID_TASK_STATE');
    try {
      const presigned = await provider.presignGet(task.cos_key, config.transfer.signExpiresSec);
      if (!broadcast && !acceptedNotified.has(taskId)) {
        acceptedNotified.add(taskId);
        req.server.hub.notifyDevice(task.from_device_id, 'file_accepted', {
          task_id: taskId,
          file_name: task.file_name,
        }, TASK_OFFER_TTL_MS);
      }
      return reply.send({
        ok: true,
        data: {
          task_id: taskId,
          get_url: presigned.url,
          file_size: Number(task.file_size),
          file_sha256: task.file_sha256,
          expires_at: presigned.expires_at,
        },
      });
    } catch (err) {
      throw wrapCosError(err);
    }
  });

  app.delete('/cos/tasks/:task_id', auth, async (req, reply) => {
    const { task_id: taskId } = req.params as { task_id: string };
    const { task, device } = await loadTaskFor(req, taskId);
    if (task.to_device_id === '*') {
      // 群发对象要被多台设备下载：单台确认完成不能删 COS 对象，
      // 由过期清理统一释放；这里只做幂等 ack。
      assertNotExpired(task, Date.now());
      if (task.status !== 'ready') throw new ApiError('INVALID_TASK_STATE');
      return reply.send({
        ok: true,
        data: { task_id: taskId, status: 'ready', shared: true },
      });
    }
    if (device.device_id !== task.to_device_id) throw new ApiError('FORBIDDEN');
    if (task.status === 'completed') {
      return reply.send({ ok: true, data: { task_id: taskId, status: 'completed' } });
    }
    if (task.status !== 'ready') throw new ApiError('INVALID_TASK_STATE');
    assertNotExpired(task, Date.now());
    try {
      await provider.deleteObject(task.cos_key);
    } catch (err) {
      throw wrapCosError(err);
    }
    const now = Date.now();
    await updateTaskStatus(req.server.db, taskId, 'completed', now);
    notifyPeer(req, task, task.from_device_id, {
      type: 'file_completed',
      payload: { task_id: taskId, by_device_id: device.device_id, completed_at: now },
    });
    return reply.send({ ok: true, data: { task_id: taskId, status: 'completed' } });
  });
};

function parseParts(raw: unknown[], totalParts: number): MultipartPart[] {
  if (raw.length !== totalParts) {
    badRequest(`parts 数量必须等于 total_parts=${totalParts}`);
  }
  const seen = new Set<number>();
  const parts: MultipartPart[] = [];
  for (const item of raw) {
    if (!isRecord(item)) badRequest('parts 元素必须是对象');
    const partNumber = item.part_number;
    const etag = item.etag;
    if (typeof partNumber !== 'number' || !Number.isInteger(partNumber)) {
      badRequest('part_number 必须是整数');
    }
    if (partNumber < 1 || partNumber > totalParts) badRequest('part_number 越界');
    if (seen.has(partNumber)) badRequest('part_number 不能重复');
    if (typeof etag !== 'string' || !etag) badRequest('etag 缺失');
    seen.add(partNumber);
    parts.push({ part_number: partNumber, etag });
  }
  // 腾讯云 CompleteMultipartUpload 要求 Parts 严格按 PartNumber 升序。
  return parts.sort((a, b) => a.part_number - b.part_number);
}

function notifyPeer(
  req: FastifyRequest,
  _task: TransferTaskRow,
  targetDeviceId: string,
  message: { type: string; payload: Record<string, unknown> },
): void {
  req.server.hub.notifyDevice(targetDeviceId, message.type, message.payload, TASK_OFFER_TTL_MS);
}
