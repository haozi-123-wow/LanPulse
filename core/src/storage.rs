use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::CoreError;
use crate::models::{ChatMessageInfo, IdentityInfo, PeerDevice};

/// 客户端本地 SQLite。
///
/// **私钥隔离**：本模块只存公钥与元数据，Ed25519 私钥/证书私钥不写入数据库。
pub struct Storage {
    conn: Connection,
}

impl Storage {
    pub fn open(data_dir: &str) -> Result<Self, CoreError> {
        std::fs::create_dir_all(data_dir)
            .map_err(|e| CoreError::Storage(format!("创建数据目录失败：{e}")))?;
        let path = Path::new(data_dir).join("lanpulse.db");
        let conn = Connection::open(&path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        let storage = Self { conn };
        storage.migrate()?;
        Ok(storage)
    }

    fn migrate(&self) -> Result<(), CoreError> {
        self.conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS self_identity (
                id            INTEGER PRIMARY KEY CHECK (id = 1),
                device_id     TEXT NOT NULL,
                name          TEXT NOT NULL,
                platform      TEXT NOT NULL,
                pubkey        TEXT NOT NULL,
                cert_fp       TEXT,
                server_url    TEXT NOT NULL,
                roster_version INTEGER NOT NULL DEFAULT 0,
                status        TEXT NOT NULL DEFAULT 'active'
            );

            CREATE TABLE IF NOT EXISTS self_identity_meta (
                key   TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS transfer_tasks (
                task_id        TEXT PRIMARY KEY,
                direction      TEXT NOT NULL,
                peer_device_id TEXT NOT NULL,
                transport      TEXT NOT NULL DEFAULT 'cos',
                file_name      TEXT NOT NULL,
                local_path     TEXT NOT NULL,
                temp_path      TEXT,
                cleanup_source INTEGER NOT NULL DEFAULT 0,
                file_size      INTEGER NOT NULL,
                file_sha256    TEXT NOT NULL,
                upload_mode    TEXT NOT NULL,
                chunk_size     INTEGER NOT NULL,
                total_chunks   INTEGER NOT NULL,
                done_bytes     INTEGER NOT NULL DEFAULT 0,
                status         TEXT NOT NULL,
                error_message  TEXT,
                created_at     INTEGER NOT NULL,
                updated_at     INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS transfer_chunks (
                task_id      TEXT NOT NULL,
                chunk_index  INTEGER NOT NULL,
                byte_offset  INTEGER NOT NULL,
                byte_length  INTEGER NOT NULL,
                etag         TEXT,
                status       TEXT NOT NULL DEFAULT 'pending',
                PRIMARY KEY (task_id, chunk_index)
            );

            CREATE TABLE IF NOT EXISTS peer_devices (
                device_id     TEXT PRIMARY KEY,
                name          TEXT NOT NULL,
                platform      TEXT NOT NULL,
                pubkey        TEXT NOT NULL,
                cert_fp       TEXT,
                capabilities  TEXT NOT NULL DEFAULT '[]',
                lan_endpoints TEXT NOT NULL DEFAULT '[]',
                status        TEXT NOT NULL DEFAULT 'active',
                updated_at    INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS chat_messages (
                msg_id          TEXT PRIMARY KEY,
                seq             INTEGER NOT NULL DEFAULT 0,
                conversation_id TEXT NOT NULL,
                from_device_id  TEXT NOT NULL,
                to_device_id    TEXT NOT NULL,
                kind            TEXT NOT NULL,
                content         TEXT NOT NULL,
                url             TEXT,
                title           TEXT,
                open_action     INTEGER NOT NULL DEFAULT 0,
                task_id         TEXT,
                meta_json       TEXT,
                local_path      TEXT,
                download_status TEXT NOT NULL DEFAULT 'none',
                status          TEXT NOT NULL DEFAULT 'sent',
                auto_opened     INTEGER NOT NULL DEFAULT 0,
                created_at      INTEGER NOT NULL,
                read_at         INTEGER,
                error_message   TEXT
            );

            CREATE INDEX IF NOT EXISTS idx_chat_conv_seq
                ON chat_messages (conversation_id, seq DESC, created_at DESC);
            "#,
        )?;
        Ok(())
    }

    pub fn load_identity(&self) -> Result<Option<IdentityInfo>, CoreError> {
        let row = self
            .conn
            .query_row(
                "SELECT device_id, name, platform, pubkey, cert_fp, server_url, roster_version, status
                 FROM self_identity WHERE id = 1",
                [],
                |row| {
                    Ok(IdentityInfo {
                        device_id: row.get(0)?,
                        group_id: String::new(),
                        name: row.get(1)?,
                        platform: row.get(2)?,
                        pubkey: row.get(3)?,
                        cert_fp: row.get(4)?,
                        server_url: row.get(5)?,
                        roster_version: row.get::<_, i64>(6)? as u64,
                        status: row.get(7)?,
                    })
                },
            )
            .optional()?;
        let Some(mut identity) = row else {
            return Ok(None);
        };
        identity.group_id = self
            .conn
            .query_row(
                "SELECT value FROM self_identity_meta WHERE key = 'group_id'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .unwrap_or_default();
        Ok(Some(identity))
    }

    /// `group_id` 不属于文档规定的 `self_identity` 列，单独存 meta 表以便重启恢复。
    pub fn save_identity(&self, identity: &IdentityInfo) -> Result<(), CoreError> {
        self.conn.execute(
            "INSERT INTO self_identity
                (id, device_id, name, platform, pubkey, cert_fp, server_url, roster_version, status)
             VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
                device_id = excluded.device_id,
                name = excluded.name,
                platform = excluded.platform,
                pubkey = excluded.pubkey,
                cert_fp = excluded.cert_fp,
                server_url = excluded.server_url,
                roster_version = excluded.roster_version,
                status = excluded.status",
            params![
                identity.device_id,
                identity.name,
                identity.platform,
                identity.pubkey,
                identity.cert_fp,
                identity.server_url,
                identity.roster_version as i64,
                identity.status,
            ],
        )?;
        self.conn.execute(
            "INSERT INTO self_identity_meta (key, value) VALUES ('group_id', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![identity.group_id],
        )?;
        Ok(())
    }

    pub fn set_roster_version(&self, version: u64) -> Result<(), CoreError> {
        self.conn.execute(
            "UPDATE self_identity SET roster_version = ?1 WHERE id = 1",
            params![version as i64],
        )?;
        Ok(())
    }

    pub fn set_identity_status(&self, status: &str) -> Result<(), CoreError> {
        self.conn.execute(
            "UPDATE self_identity SET status = ?1 WHERE id = 1",
            params![status],
        )?;
        Ok(())
    }

    /// 切换服务端后清理旧名册，避免不同服务器的设备混在一起。
    pub fn clear_peers(&self) -> Result<(), CoreError> {
        self.conn.execute("DELETE FROM peer_devices", [])?;
        Ok(())
    }

    pub fn upsert_peers(&self, peers: &[PeerDevice]) -> Result<(), CoreError> {
        for peer in peers {
            let capabilities = serde_json::to_string(&peer.capabilities)?;
            let endpoints = serde_json::to_string(&peer.lan_endpoints)?;
            self.conn.execute(
                "INSERT INTO peer_devices
                    (device_id, name, platform, pubkey, cert_fp, capabilities, lan_endpoints, status, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(device_id) DO UPDATE SET
                    name = excluded.name,
                    platform = excluded.platform,
                    pubkey = excluded.pubkey,
                    cert_fp = excluded.cert_fp,
                    capabilities = excluded.capabilities,
                    lan_endpoints = CASE
                        WHEN excluded.lan_endpoints = '[]' THEN peer_devices.lan_endpoints
                        ELSE excluded.lan_endpoints
                    END,
                    status = excluded.status,
                    updated_at = excluded.updated_at",
                params![
                    peer.device_id,
                    peer.name,
                    peer.platform,
                    peer.pubkey,
                    peer.cert_fp,
                    capabilities,
                    endpoints,
                    peer.status,
                    peer.updated_at,
                ],
            )?;
        }
        Ok(())
    }

    pub fn set_peer_status(&self, device_id: &str, status: &str) -> Result<(), CoreError> {
        self.conn.execute(
            "UPDATE peer_devices SET status = ?1, updated_at = ?2 WHERE device_id = ?3",
            params![status, crate::crypto::now_ms(), device_id],
        )?;
        Ok(())
    }

    pub fn list_peers(&self) -> Result<Vec<PeerDevice>, CoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT device_id, name, platform, pubkey, cert_fp, capabilities, lan_endpoints, status, updated_at
             FROM peer_devices ORDER BY device_id",
        )?;
        let rows = stmt.query_map([], |row| {
            let capabilities: String = row.get(5)?;
            let endpoints: String = row.get(6)?;
            Ok(PeerDevice {
                device_id: row.get(0)?,
                name: row.get(1)?,
                platform: row.get(2)?,
                pubkey: row.get(3)?,
                cert_fp: row.get(4)?,
                capabilities: serde_json::from_str(&capabilities).unwrap_or_default(),
                lan_endpoints: serde_json::from_str(&endpoints).unwrap_or_default(),
                status: row.get(7)?,
                updated_at: row.get(8)?,
            })
        })?;
        let mut peers = Vec::new();
        for row in rows {
            peers.push(row?);
        }
        Ok(peers)
    }

    pub fn find_peer(&self, device_id: &str) -> Result<Option<PeerDevice>, CoreError> {
        Ok(self
            .list_peers()?
            .into_iter()
            .find(|peer| peer.device_id == device_id))
    }

    // ===== Phase 2：本地传输任务与分块进度 =====

    pub fn upsert_transfer_task(
        &self,
        task: &crate::models::TransferTaskInfo,
    ) -> Result<(), CoreError> {
        self.conn.execute(
            "INSERT INTO transfer_tasks
                (task_id, direction, peer_device_id, transport, file_name, local_path, temp_path,
                 cleanup_source, file_size, file_sha256, upload_mode, chunk_size, total_chunks,
                 done_bytes, status, error_message, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
             ON CONFLICT(task_id) DO UPDATE SET
                direction = excluded.direction,
                peer_device_id = excluded.peer_device_id,
                transport = excluded.transport,
                file_name = excluded.file_name,
                local_path = excluded.local_path,
                temp_path = excluded.temp_path,
                cleanup_source = excluded.cleanup_source,
                file_size = excluded.file_size,
                file_sha256 = excluded.file_sha256,
                upload_mode = excluded.upload_mode,
                chunk_size = excluded.chunk_size,
                total_chunks = excluded.total_chunks,
                done_bytes = excluded.done_bytes,
                status = excluded.status,
                error_message = excluded.error_message,
                updated_at = excluded.updated_at",
            params![
                task.task_id,
                task.direction,
                task.peer_device_id,
                task.transport,
                task.file_name,
                task.local_path,
                task.temp_path,
                task.cleanup_source,
                task.file_size as i64,
                task.file_sha256,
                task.upload_mode,
                task.chunk_size as i64,
                task.total_chunks as i64,
                task.done_bytes as i64,
                task.status,
                task.error_message,
                task.created_at,
                task.updated_at,
            ],
        )?;
        Ok(())
    }

    fn map_transfer_row(
        row: &rusqlite::Row<'_>,
    ) -> rusqlite::Result<crate::models::TransferTaskInfo> {
        Ok(crate::models::TransferTaskInfo {
            task_id: row.get(0)?,
            direction: row.get(1)?,
            peer_device_id: row.get(2)?,
            transport: row.get(3)?,
            file_name: row.get(4)?,
            local_path: row.get(5)?,
            temp_path: row.get(6)?,
            cleanup_source: row.get(7)?,
            file_size: row.get::<_, i64>(8)? as u64,
            file_sha256: row.get(9)?,
            upload_mode: row.get(10)?,
            chunk_size: row.get::<_, i64>(11)? as u64,
            total_chunks: row.get::<_, i64>(12)? as u32,
            done_bytes: row.get::<_, i64>(13)? as u64,
            status: row.get(14)?,
            error_message: row.get(15)?,
            created_at: row.get(16)?,
            updated_at: row.get(17)?,
        })
    }

    const TRANSFER_COLUMNS: &'static str = "task_id, direction, peer_device_id, transport,
        file_name, local_path, temp_path, cleanup_source, file_size, file_sha256, upload_mode,
        chunk_size, total_chunks, done_bytes, status, error_message, created_at, updated_at";

    pub fn get_transfer_task(
        &self,
        task_id: &str,
    ) -> Result<Option<crate::models::TransferTaskInfo>, CoreError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {} FROM transfer_tasks WHERE task_id = ?1",
            Self::TRANSFER_COLUMNS
        ))?;
        Ok(stmt
            .query_row(params![task_id], Self::map_transfer_row)
            .optional()?)
    }

    pub fn list_transfer_tasks(&self) -> Result<Vec<crate::models::TransferTaskInfo>, CoreError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {} FROM transfer_tasks ORDER BY created_at DESC",
            Self::TRANSFER_COLUMNS
        ))?;
        let rows = stmt.query_map([], Self::map_transfer_row)?;
        let mut tasks = Vec::new();
        for row in rows {
            tasks.push(row?);
        }
        Ok(tasks)
    }

    pub fn update_transfer_state(
        &self,
        task_id: &str,
        status: &str,
        done_bytes: u64,
        error_message: Option<&str>,
    ) -> Result<(), CoreError> {
        self.conn.execute(
            "UPDATE transfer_tasks SET status = ?1, done_bytes = ?2, error_message = ?3, updated_at = ?4
             WHERE task_id = ?5",
            params![status, done_bytes as i64, error_message, crate::crypto::now_ms(), task_id],
        )?;
        Ok(())
    }

    pub fn set_transfer_paths(
        &self,
        task_id: &str,
        local_path: &str,
        temp_path: Option<&str>,
    ) -> Result<(), CoreError> {
        self.conn.execute(
            "UPDATE transfer_tasks SET local_path = ?1, temp_path = ?2, updated_at = ?3 WHERE task_id = ?4",
            params![local_path, temp_path, crate::crypto::now_ms(), task_id],
        )?;
        Ok(())
    }

    pub fn ensure_transfer_chunks(
        &self,
        task_id: &str,
        chunk_size: u64,
        total_chunks: u32,
        file_size: u64,
    ) -> Result<(), CoreError> {
        let transaction = self.conn.unchecked_transaction()?;
        for index in 1..=total_chunks {
            let offset = (index as u64 - 1) * chunk_size;
            let length = std::cmp::min(chunk_size, file_size.saturating_sub(offset));
            transaction.execute(
                "INSERT OR IGNORE INTO transfer_chunks
                    (task_id, chunk_index, byte_offset, byte_length, etag, status)
                 VALUES (?1, ?2, ?3, ?4, NULL, 'pending')",
                params![task_id, index as i64, offset as i64, length as i64],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn mark_transfer_chunk_done(
        &self,
        task_id: &str,
        chunk_index: u32,
        etag: Option<&str>,
    ) -> Result<(), CoreError> {
        self.conn.execute(
            "UPDATE transfer_chunks SET status = 'done', etag = ?1 WHERE task_id = ?2 AND chunk_index = ?3",
            params![etag, task_id, chunk_index as i64],
        )?;
        Ok(())
    }

    pub fn pending_transfer_chunks(&self, task_id: &str) -> Result<Vec<u32>, CoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT chunk_index FROM transfer_chunks WHERE task_id = ?1 AND status != 'done' ORDER BY chunk_index",
        )?;
        let rows = stmt.query_map(params![task_id], |row| {
            row.get::<_, i64>(0).map(|v| v as u32)
        })?;
        let mut indexes = Vec::new();
        for row in rows {
            indexes.push(row?);
        }
        Ok(indexes)
    }

    pub fn transfer_chunk_etags(&self, task_id: &str) -> Result<Vec<(u32, String)>, CoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT chunk_index, etag FROM transfer_chunks
             WHERE task_id = ?1 AND status = 'done' AND etag IS NOT NULL ORDER BY chunk_index",
        )?;
        let rows = stmt.query_map(params![task_id], |row| {
            Ok((row.get::<_, i64>(0)? as u32, row.get::<_, String>(1)?))
        })?;
        let mut parts = Vec::new();
        for row in rows {
            parts.push(row?);
        }
        Ok(parts)
    }

    pub fn transfer_done_bytes(&self, task_id: &str) -> Result<u64, CoreError> {
        let value: i64 = self.conn.query_row(
            "SELECT COALESCE(SUM(byte_length), 0) FROM transfer_chunks
             WHERE task_id = ?1 AND status = 'done'",
            params![task_id],
            |row| row.get(0),
        )?;
        Ok(value as u64)
    }

    // ---------- 聊天消息（本地缓存） ----------

    pub fn get_chat_last_seq(&self) -> Result<u64, CoreError> {
        let value = self
            .conn
            .query_row(
                "SELECT value FROM self_identity_meta WHERE key = 'chat_last_seq'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .unwrap_or_else(|| "0".into());
        Ok(value.parse().unwrap_or(0))
    }

    pub fn set_chat_last_seq(&self, seq: u64) -> Result<(), CoreError> {
        // 单调递增，避免追平时旧响应把进度回退。
        self.conn.execute(
            "INSERT INTO self_identity_meta (key, value) VALUES ('chat_last_seq', ?1)
             ON CONFLICT(key) DO UPDATE SET value =
                 CAST(MAX(CAST(self_identity_meta.value AS INTEGER), CAST(excluded.value AS INTEGER)) AS TEXT)",
            params![seq.to_string()],
        )?;
        Ok(())
    }

    pub fn has_chat_message(&self, msg_id: &str) -> Result<bool, CoreError> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM chat_messages WHERE msg_id = ?1",
            params![msg_id],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    }

    pub fn get_chat_message(&self, msg_id: &str) -> Result<Option<ChatMessageInfo>, CoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT msg_id, seq, conversation_id, from_device_id, to_device_id, kind, content,
                    url, title, open_action, task_id, meta_json, local_path, download_status,
                    status, auto_opened, created_at, read_at, error_message
             FROM chat_messages WHERE msg_id = ?1",
        )?;
        let mut rows = stmt.query_map(params![msg_id], chat_row_to_message)?;
        Ok(rows.next().transpose()?)
    }

    pub fn upsert_chat_message(&self, message: &ChatMessageInfo) -> Result<(), CoreError> {
        self.conn.execute(
            "INSERT INTO chat_messages
                (msg_id, seq, conversation_id, from_device_id, to_device_id, kind, content,
                 url, title, open_action, task_id, meta_json, local_path, download_status,
                 status, auto_opened, created_at, read_at, error_message)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                     CASE WHEN ?18 = 0 THEN NULL ELSE ?17 END, ?19)
             ON CONFLICT(msg_id) DO UPDATE SET
                seq = excluded.seq,
                conversation_id = excluded.conversation_id,
                from_device_id = excluded.from_device_id,
                to_device_id = excluded.to_device_id,
                kind = excluded.kind,
                content = excluded.content,
                url = excluded.url,
                title = excluded.title,
                open_action = excluded.open_action,
                task_id = excluded.task_id,
                meta_json = excluded.meta_json,
                created_at = excluded.created_at,
                status = CASE
                    WHEN chat_messages.status IN ('sending', 'failed') AND excluded.status = 'sent'
                    THEN 'sent' ELSE chat_messages.status END,
                download_status = CASE
                    WHEN chat_messages.download_status IN ('downloading', 'done')
                    THEN chat_messages.download_status ELSE excluded.download_status END,
                local_path = COALESCE(chat_messages.local_path, excluded.local_path),
                error_message = COALESCE(chat_messages.error_message, excluded.error_message)",
            params![
                message.msg_id,
                message.seq as i64,
                message.conversation_id,
                message.from_device_id,
                message.to_device_id,
                message.kind,
                message.content,
                message.url,
                message.title,
                i32::from(message.open_action),
                message.task_id,
                message.meta_json,
                message.local_path,
                message.download_status,
                message.status,
                i32::from(message.auto_opened),
                message.created_at,
                i32::from(message.read),
                message.error_message,
            ],
        )?;
        Ok(())
    }

    /// 返回按 seq 升序的消息；`before_seq=0` 表示取最新一页。
    pub fn list_chat_messages(
        &self,
        conversation_id: &str,
        limit: u32,
        before_seq: u64,
    ) -> Result<Vec<ChatMessageInfo>, CoreError> {
        let limit = limit.clamp(1, 200);
        let mut stmt = self.conn.prepare(
            "SELECT msg_id, seq, conversation_id, from_device_id, to_device_id, kind, content,
                    url, title, open_action, task_id, meta_json, local_path, download_status,
                    status, auto_opened, created_at, read_at, error_message
             FROM chat_messages
             WHERE conversation_id = ?1 AND (?2 = 0 OR seq < ?2)
             ORDER BY seq DESC, created_at DESC LIMIT ?3",
        )?;
        let rows = stmt.query_map(
            params![conversation_id, before_seq as i64, limit as i64],
            chat_row_to_message,
        )?;
        let mut messages = Vec::new();
        for row in rows {
            messages.push(row?);
        }
        messages.reverse();
        Ok(messages)
    }

    /// 返回 (conversation_id, latest_message, unread_count)，按最新消息倒序。
    pub fn list_chat_conversations(
        &self,
        self_device_id: &str,
    ) -> Result<Vec<(String, ChatMessageInfo, u32)>, CoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT msg_id, seq, conversation_id, from_device_id, to_device_id, kind, content,
                    url, title, open_action, task_id, meta_json, local_path, download_status,
                    status, auto_opened, created_at, read_at, error_message
             FROM chat_messages ORDER BY seq DESC, created_at DESC",
        )?;
        let rows = stmt.query_map([], chat_row_to_message)?;
        let mut order: Vec<String> = Vec::new();
        let mut latest: std::collections::HashMap<String, ChatMessageInfo> =
            std::collections::HashMap::new();
        let mut unread: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
        for row in rows {
            let message = row?;
            let conversation = message.conversation_id.clone();
            if !latest.contains_key(&conversation) {
                order.push(conversation.clone());
                latest.insert(conversation.clone(), message.clone());
            }
            if !message.read && message.from_device_id != self_device_id {
                *unread.entry(conversation).or_insert(0) += 1;
            }
        }
        let mut result = Vec::new();
        for conversation in order {
            if let Some(message) = latest.remove(&conversation) {
                result.push((
                    conversation.clone(),
                    message,
                    *unread.get(&conversation).unwrap_or(&0),
                ));
            }
        }
        Ok(result)
    }

    pub fn mark_conversation_read(
        &self,
        conversation_id: &str,
        self_device_id: &str,
    ) -> Result<(), CoreError> {
        self.conn.execute(
            "UPDATE chat_messages SET read_at = ?1
             WHERE conversation_id = ?2 AND read_at IS NULL AND from_device_id != ?3",
            params![crate::crypto::now_ms(), conversation_id, self_device_id],
        )?;
        Ok(())
    }

    pub fn mark_message_auto_opened(&self, msg_id: &str) -> Result<(), CoreError> {
        self.conn.execute(
            "UPDATE chat_messages SET auto_opened = 1 WHERE msg_id = ?1",
            params![msg_id],
        )?;
        Ok(())
    }

    pub fn update_chat_attachment(
        &self,
        msg_id: &str,
        download_status: &str,
        local_path: Option<&str>,
        error_message: Option<&str>,
    ) -> Result<(), CoreError> {
        self.conn.execute(
            "UPDATE chat_messages SET download_status = ?1,
                local_path = COALESCE(?2, local_path),
                error_message = ?3
             WHERE msg_id = ?4",
            params![download_status, local_path, error_message, msg_id],
        )?;
        Ok(())
    }
}

fn chat_row_to_message(row: &rusqlite::Row<'_>) -> rusqlite::Result<ChatMessageInfo> {
    let meta_json: Option<String> = row.get(11)?;
    let read_at: Option<i64> = row.get(17)?;
    Ok(ChatMessageInfo {
        msg_id: row.get(0)?,
        seq: row.get::<_, i64>(1)? as u64,
        conversation_id: row.get(2)?,
        from_device_id: row.get(3)?,
        to_device_id: row.get(4)?,
        kind: row.get(5)?,
        content: row.get(6)?,
        url: row.get(7)?,
        title: row.get(8)?,
        open_action: row.get::<_, i64>(9)? != 0,
        task_id: row.get(10)?,
        meta_json: meta_json.unwrap_or_else(|| "{}".into()),
        local_path: row.get(12)?,
        download_status: row.get(13)?,
        status: row.get(14)?,
        auto_opened: row.get::<_, i64>(15)? != 0,
        created_at: row.get(16)?,
        read: read_at.is_some(),
        error_message: row.get(18)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_chat_message() -> ChatMessageInfo {
        ChatMessageInfo {
            msg_id: "msg-1".to_string(),
            seq: 1,
            conversation_id: "group:default".to_string(),
            from_device_id: "device-a".to_string(),
            to_device_id: "*".to_string(),
            kind: "text".to_string(),
            content: "hello".to_string(),
            url: None,
            title: None,
            open_action: false,
            task_id: None,
            meta_json: "{}".to_string(),
            local_path: None,
            download_status: "none".to_string(),
            status: "sent".to_string(),
            auto_opened: false,
            created_at: 1_700_000_000_000,
            read: true,
            error_message: None,
        }
    }

    #[test]
    fn chat_message_upsert_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let storage = Storage::open(dir.path().to_str().expect("path")).expect("open storage");
        let message = sample_chat_message();
        storage.upsert_chat_message(&message).expect("insert");

        let loaded = storage
            .get_chat_message(&message.msg_id)
            .expect("query")
            .expect("message");
        assert_eq!(loaded.content, "hello");
        assert_eq!(loaded.read, message.read);
        assert_eq!(loaded.created_at, message.created_at);

        // 同一 msg_id 再写一次应更新内容而不是报错。
        let mut updated = message.clone();
        updated.content = "updated".to_string();
        updated.status = "sent".to_string();
        storage.upsert_chat_message(&updated).expect("upsert");
        let loaded = storage
            .get_chat_message(&message.msg_id)
            .expect("query")
            .expect("message");
        assert_eq!(loaded.content, "updated");
    }
}
