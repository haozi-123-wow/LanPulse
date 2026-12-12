import type { RowDataPacket } from 'mysql2/promise';
import type { Queryable } from './types.js';

export type MessageKind = 'text' | 'link' | 'image' | 'file' | 'control';

export const MESSAGE_KINDS: readonly MessageKind[] = ['text', 'link', 'image', 'file', 'control'];

export interface MessageRow {
  seq: number;
  msg_id: string;
  group_id: string;
  conversation_id: string;
  from_device_id: string;
  to_device_id: string;
  kind: MessageKind;
  content: string;
  url: string | null;
  title: string | null;
  open_action: number;
  task_id: string | null;
  meta_json: string | null;
  created_at: number;
}

/** 对外消息视图：meta 还原为对象，不暴露内部 group_id 之外的冗余信息。 */
export interface MessageView {
  seq: number;
  msg_id: string;
  conversation_id: string;
  from_device_id: string;
  to_device_id: string;
  kind: MessageKind;
  content: string;
  url: string | null;
  title: string | null;
  open_action: boolean;
  task_id: string | null;
  meta: Record<string, unknown> | null;
  created_at: number;
}

function rowsOf(rows: unknown): RowDataPacket[] {
  return rows as RowDataPacket[];
}

function normalizeRow(row: MessageRow): MessageRow {
  return { ...row, seq: Number(row.seq), created_at: Number(row.created_at) };
}

function parseMeta(raw: string | null): Record<string, unknown> | null {
  if (!raw) return null;
  try {
    const parsed = JSON.parse(raw) as unknown;
    return typeof parsed === 'object' && parsed !== null && !Array.isArray(parsed)
      ? (parsed as Record<string, unknown>)
      : null;
  } catch {
    return null;
  }
}

export function toMessageView(row: MessageRow): MessageView {
  return {
    seq: Number(row.seq),
    msg_id: row.msg_id,
    conversation_id: row.conversation_id,
    from_device_id: row.from_device_id,
    to_device_id: row.to_device_id,
    kind: row.kind,
    content: row.content,
    url: row.url,
    title: row.title,
    open_action: Number(row.open_action) === 1,
    task_id: row.task_id,
    meta: parseMeta(row.meta_json),
    created_at: Number(row.created_at),
  };
}

export async function findMessageByMsgId(
  conn: Queryable,
  msgId: string,
): Promise<MessageRow | null> {
  const [rows] = await conn.query('SELECT * FROM `messages` WHERE `msg_id` = ? LIMIT 1', [msgId]);
  const first = rowsOf(rows)[0] as MessageRow | undefined;
  return first ? normalizeRow(first) : null;
}

export interface CreateMessageInput {
  msgId: string;
  groupId: string;
  conversationId: string;
  fromDeviceId: string;
  toDeviceId: string;
  kind: MessageKind;
  content: string;
  url: string | null;
  title: string | null;
  openAction: boolean;
  taskId: string | null;
  metaJson: string | null;
  createdAt: number;
}

/**
 * 幂等插入：弱网重试同 msg_id 时直接返回已有记录。
 * 并发重试由唯一键兜底，拿到已有行后返回。
 */
export async function createMessage(
  conn: Queryable,
  input: CreateMessageInput,
): Promise<MessageRow> {
  await conn.query(
    `INSERT INTO \`messages\` (
      \`msg_id\`, \`group_id\`, \`conversation_id\`, \`from_device_id\`, \`to_device_id\`,
      \`kind\`, \`content\`, \`url\`, \`title\`, \`open_action\`, \`task_id\`, \`meta_json\`, \`created_at\`
    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
    ON DUPLICATE KEY UPDATE \`msg_id\` = VALUES(\`msg_id\`)`,
    [
      input.msgId,
      input.groupId,
      input.conversationId,
      input.fromDeviceId,
      input.toDeviceId,
      input.kind,
      input.content,
      input.url,
      input.title,
      input.openAction ? 1 : 0,
      input.taskId,
      input.metaJson,
      input.createdAt,
    ],
  );
  const row = await findMessageByMsgId(conn, input.msgId);
  if (!row) throw new Error('消息写入后读取失败');
  return row;
}

export interface ListMessagesInput {
  groupId: string;
  deviceId: string;
  afterSeq: number;
  limit: number;
}

export interface ListMessagesResult {
  items: MessageRow[];
  hasMore: boolean;
  latestSeq: number;
}

/** 可见性：群发 + 自己发出 + 发给自己；按 seq 升序增量拉取。 */
export async function listMessages(
  conn: Queryable,
  input: ListMessagesInput,
): Promise<ListMessagesResult> {
  const [rows] = await conn.query(
    `SELECT * FROM \`messages\`
      WHERE \`group_id\` = ?
        AND \`seq\` > ?
        AND (\`to_device_id\` = '*' OR \`from_device_id\` = ? OR \`to_device_id\` = ?)
      ORDER BY \`seq\` ASC
      LIMIT ?`,
    [input.groupId, input.afterSeq, input.deviceId, input.deviceId, input.limit + 1],
  );
  const all = rowsOf(rows).map((row) => normalizeRow(row as MessageRow));
  const items = all.slice(0, input.limit);
  const latest = await latestVisibleSeq(conn, input.groupId, input.deviceId);
  return { items, hasMore: all.length > input.limit, latestSeq: latest };
}

export async function latestVisibleSeq(
  conn: Queryable,
  groupId: string,
  deviceId: string,
): Promise<number> {
  const [rows] = await conn.query(
    `SELECT COALESCE(MAX(\`seq\`), 0) AS latest_seq FROM \`messages\`
      WHERE \`group_id\` = ?
        AND (\`to_device_id\` = '*' OR \`from_device_id\` = ? OR \`to_device_id\` = ?)`,
    [groupId, deviceId, deviceId],
  );
  const first = rowsOf(rows)[0] as { latest_seq: number | string } | undefined;
  return first ? Number(first.latest_seq) : 0;
}
