import type { RowDataPacket } from 'mysql2/promise';
import type { Queryable } from './types.js';

export interface TransferTaskRow {
  task_id: string;
  group_id: string;
  from_device_id: string;
  to_device_id: string;
  file_name: string;
  file_size: number;
  file_sha256: string;
  cos_key: string;
  upload_mode: 'single' | 'multipart';
  cos_upload_id: string | null;
  chunk_size: number | null;
  total_parts: number | null;
  status: string;
  created_at: number;
  expires_at: number;
  completed_at: number | null;
}

/** 对外任务视图：不暴露 cos_key / cos_upload_id */
export interface TransferTaskView {
  task_id: string;
  group_id: string;
  from_device_id: string;
  to_device_id: string;
  file_name: string;
  file_size: number;
  file_sha256: string;
  upload_mode: 'single' | 'multipart';
  chunk_size: number | null;
  total_parts: number | null;
  status: string;
  created_at: number;
  expires_at: number;
  completed_at: number | null;
}

function rowsOf(rows: unknown): RowDataPacket[] {
  return rows as RowDataPacket[];
}

export async function findTask(conn: Queryable, taskId: string): Promise<TransferTaskRow | null> {
  const [rows] = await conn.query('SELECT * FROM `transfer_tasks` WHERE `task_id` = ? LIMIT 1', [
    taskId,
  ]);
  const first = rowsOf(rows)[0] as TransferTaskRow | undefined;
  return first ?? null;
}

export interface CreateTaskInput {
  taskId: string;
  groupId: string;
  fromDeviceId: string;
  toDeviceId: string;
  fileName: string;
  fileSize: number;
  fileSha256: string;
  cosKey: string;
  uploadMode: 'single' | 'multipart';
  uploadId: string | null;
  chunkSize: number | null;
  totalParts: number | null;
  now: number;
  expiresAt: number;
}

export async function createTask(conn: Queryable, input: CreateTaskInput): Promise<void> {
  await conn.query(
    'INSERT INTO `transfer_tasks` (`task_id`, `group_id`, `from_device_id`, `to_device_id`, ' +
      '`file_name`, `file_size`, `file_sha256`, `cos_key`, `upload_mode`, `cos_upload_id`, ' +
      '`chunk_size`, `total_parts`, `status`, `created_at`, `expires_at`) VALUES ' +
      '(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)',
    [
      input.taskId,
      input.groupId,
      input.fromDeviceId,
      input.toDeviceId,
      input.fileName,
      input.fileSize,
      input.fileSha256,
      input.cosKey,
      input.uploadMode,
      input.uploadId,
      input.chunkSize,
      input.totalParts,
      'init',
      input.now,
      input.expiresAt,
    ],
  );
}

export async function updateTaskStatus(
  conn: Queryable,
  taskId: string,
  status: string,
  completedAt?: number,
): Promise<void> {
  if (completedAt === undefined) {
    await conn.query('UPDATE `transfer_tasks` SET `status` = ? WHERE `task_id` = ?', [
      status,
      taskId,
    ]);
  } else {
    await conn.query(
      'UPDATE `transfer_tasks` SET `status` = ?, `completed_at` = ? WHERE `task_id` = ?',
      [status, completedAt, taskId],
    );
  }
}

export async function markUploading(conn: Queryable, taskId: string): Promise<void> {
  await conn.query(
    'UPDATE `transfer_tasks` SET `status` = ? WHERE `task_id` = ? AND `status` = ?',
    ['uploading', taskId, 'init'],
  );
}

export interface ListTasksQuery {
  groupId: string;
  deviceId: string;
  direction: 'incoming' | 'outgoing' | 'all';
  status: 'ready' | 'all';
  limit: number;
  now: number;
}

export async function listTasks(conn: Queryable, query: ListTasksQuery): Promise<TransferTaskRow[]> {
  const clauses = ['`group_id` = ?', '`expires_at` > ?'];
  const params: unknown[] = [query.groupId, query.now];
  if (query.direction === 'incoming') {
    clauses.push('`to_device_id` = ?');
    params.push(query.deviceId);
  } else if (query.direction === 'outgoing') {
    clauses.push('`from_device_id` = ?');
    params.push(query.deviceId);
  } else {
    clauses.push('(`from_device_id` = ? OR `to_device_id` = ?)');
    params.push(query.deviceId, query.deviceId);
  }
  if (query.status === 'ready') {
    clauses.push("`status` = 'ready'");
  }
  params.push(query.limit);
  const [rows] = await conn.query(
    `SELECT * FROM \`transfer_tasks\` WHERE ${clauses.join(' AND ')} ` +
      'ORDER BY `created_at` DESC LIMIT ?',
    params,
  );
  return rowsOf(rows) as unknown as TransferTaskRow[];
}

export function toTaskView(row: TransferTaskRow): TransferTaskView {
  return {
    task_id: row.task_id,
    group_id: row.group_id,
    from_device_id: row.from_device_id,
    to_device_id: row.to_device_id,
    file_name: row.file_name,
    file_size: Number(row.file_size),
    file_sha256: row.file_sha256,
    upload_mode: row.upload_mode,
    chunk_size: row.chunk_size === null ? null : Number(row.chunk_size),
    total_parts: row.total_parts === null ? null : Number(row.total_parts),
    status: row.status,
    created_at: Number(row.created_at),
    expires_at: Number(row.expires_at),
    completed_at: row.completed_at === null ? null : Number(row.completed_at),
  };
}
