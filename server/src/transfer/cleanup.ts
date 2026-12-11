import type { RowDataPacket } from 'mysql2/promise';
import type { Queryable } from '../db/types.js';
import type { TransferTaskRow } from '../db/tasks.js';
import { updateTaskStatus } from '../db/tasks.js';
import type { CosProvider } from '../cos/types.js';

export interface CleanupLogger {
  warn: (obj: object, msg: string) => void;
}

/**
 * 过期任务清理：群发附件不会被单台设备“下载完即删”，必须由这里统一释放。
 * 也顺带清理 1v1 未完成/未领取的过期对象，避免 COS 长期泄漏。
 */
export async function cleanupExpiredTasks(
  db: Queryable,
  provider: CosProvider,
  now: number,
  limit = 100,
  log?: CleanupLogger,
): Promise<number> {
  const [rows] = await db.query(
    `SELECT * FROM \`transfer_tasks\`
      WHERE \`expires_at\` <= ?
        AND \`status\` IN ('init', 'uploading', 'ready')
      ORDER BY \`expires_at\` ASC
      LIMIT ?`,
    [now, limit],
  );
  const tasks = rows as RowDataPacket[];
  let cleaned = 0;
  for (const raw of tasks) {
    const task = raw as unknown as TransferTaskRow;
    try {
      if (task.upload_mode === 'multipart' && task.cos_upload_id && task.status !== 'ready') {
        await provider.abortMultipart(task.cos_key, String(task.cos_upload_id));
      } else {
        await provider.deleteObject(task.cos_key);
      }
      await updateTaskStatus(db, task.task_id, 'expired');
      cleaned += 1;
    } catch (err) {
      log?.warn({ err, task_id: task.task_id }, '过期任务清理失败，将在下一轮重试');
    }
  }
  return cleaned;
}
