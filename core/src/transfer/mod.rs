pub mod downloader;
pub mod filename;
pub mod uploader;

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::{broadcast, watch, Notify};

use crate::crypto;
use crate::error::CoreError;
use crate::events::CoreEvent;
use crate::http_client::ApiClient;
use crate::models::{ChatMessageInfo, TransferTaskInfo};
use crate::storage::Storage;

/// 本地分片大小（下载固定 8MB，与服务端默认值对齐）
pub const DOWNLOAD_CHUNK_SIZE: u64 = 8 * 1024 * 1024;
/// 磁盘预留（接收前要求剩余空间 >= file_size + 32MB）
pub const DISK_RESERVE_BYTES: u64 = 32 * 1024 * 1024;
pub const UPLOAD_CONCURRENCY: usize = 3;
pub const DOWNLOAD_CONCURRENCY: usize = 2;
pub const PARTS_BATCH: usize = 20;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);

pub(crate) struct TaskControl {
    pub(crate) paused: AtomicBool,
    pub(crate) notify: Notify,
    pub(crate) cancel_tx: watch::Sender<bool>,
}

impl TaskControl {
    pub(crate) fn cancel_rx(&self) -> watch::Receiver<bool> {
        self.cancel_tx.subscribe()
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        *self.cancel_tx.borrow()
    }

    pub(crate) async fn wait_if_paused(&self) {
        while self.paused.load(Ordering::SeqCst) {
            self.notify.notified().await;
        }
    }

    /// 取消并唤醒暂停中的任务：只发 cancel 信号而不解除暂停，会让
    /// wait_if_paused 永远等不到通知，abort 与临时文件清理都不会发生。
    pub(crate) fn signal_cancel(&self) {
        // 先落取消标记再唤醒，避免被唤醒的任务在 send 之前读取到 false。
        self.cancel_tx.send_replace(true);
        self.paused.store(false, Ordering::SeqCst);
        self.notify.notify_waiters();
    }
}

/// 250ms 节流的进度上报器（同时把 done_bytes 周期写入 SQLite）。
pub(crate) struct Progress {
    manager: Arc<TransferManager>,
    task_id: String,
    /// 进度写库时保持的状态（uploading / downloading），不能写 "running"。
    status: &'static str,
    total: u64,
    done: AtomicU64,
    last: StdMutex<(Instant, u64)>,
}

impl Progress {
    pub(crate) fn new(
        manager: Arc<TransferManager>,
        task_id: String,
        status: &'static str,
        total: u64,
        initial: u64,
    ) -> Self {
        Self {
            manager,
            task_id,
            status,
            total,
            done: AtomicU64::new(initial),
            last: StdMutex::new((Instant::now(), initial)),
        }
    }

    pub(crate) fn add(&self, bytes: u64) {
        let done = self.done.fetch_add(bytes, Ordering::SeqCst) + bytes;
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        let elapsed = last.0.elapsed();
        if elapsed >= PROGRESS_INTERVAL {
            let delta = done.saturating_sub(last.1);
            let speed = (delta as f64 / elapsed.as_secs_f64()) as u64;
            *last = (Instant::now(), done);
            drop(last);
            self.manager
                .emit_progress(&self.task_id, done, self.total, speed);
            let _ = self
                .manager
                .storage
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .update_transfer_state(&self.task_id, self.status, done, None);
        }
    }

    pub(crate) fn finish(&self) {
        self.manager
            .emit_progress(&self.task_id, self.total, self.total, 0);
    }
}

/// 传输调度器：负责任务落库、取消/暂停控制、进度事件与状态迁移。
pub struct TransferManager {
    pub(crate) api: Arc<ApiClient>,
    pub(crate) storage: Arc<StdMutex<Storage>>,
    pub(crate) events: broadcast::Sender<CoreEvent>,
    pub(crate) controls: StdMutex<HashMap<String, Arc<TaskControl>>>,
    /// 本机 device_id，用于构造本地聊天消息。
    device_id: String,
    /// 附件上传完成后写入消息的会话（发送附件前由 Core 注入）。
    conversation_id: StdMutex<Option<String>>,
}

impl TransferManager {
    pub fn new(
        device_id: String,
        api: Arc<ApiClient>,
        storage: Arc<StdMutex<Storage>>,
        events: broadcast::Sender<CoreEvent>,
    ) -> Self {
        Self {
            api,
            storage,
            events,
            device_id,
            controls: StdMutex::new(HashMap::new()),
            conversation_id: StdMutex::new(None),
        }
    }

    pub fn set_conversation_id(&self, conversation_id: Option<String>) {
        *self
            .conversation_id
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = conversation_id;
    }

    fn conversation_id(&self) -> Option<String> {
        self.conversation_id
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn storage(&self) -> std::sync::MutexGuard<'_, Storage> {
        self.storage.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn list(&self) -> Result<Vec<TransferTaskInfo>, CoreError> {
        Ok(self.storage().list_transfer_tasks()?)
    }

    pub fn get(&self, task_id: &str) -> Result<Option<TransferTaskInfo>, CoreError> {
        Ok(self.storage().get_transfer_task(task_id)?)
    }

    pub(crate) fn emit_state(
        &self,
        task_id: &str,
        status: &str,
        local_path: Option<String>,
        error: Option<String>,
    ) {
        let _ = self.events.send(CoreEvent::TransferStateChanged {
            task_id: task_id.to_string(),
            status: status.to_string(),
            local_path,
            error_message: error,
        });
    }

    pub(crate) fn emit_progress(&self, task_id: &str, done: u64, total: u64, speed: u64) {
        let _ = self.events.send(CoreEvent::TransferProgress {
            task_id: task_id.to_string(),
            done_bytes: done,
            total_bytes: total,
            speed_bps: speed,
        });
    }

    pub(crate) fn update_state(
        &self,
        task_id: &str,
        status: &str,
        done: u64,
        error: Option<&str>,
    ) -> Result<TransferTaskInfo, CoreError> {
        {
            let storage = self.storage();
            storage.update_transfer_state(task_id, status, done, error)?;
        }
        let task = self
            .storage()
            .get_transfer_task(task_id)?
            .ok_or_else(|| CoreError::InvalidArgument("任务不存在".into()))?;
        self.emit_state(
            task_id,
            status,
            Some(task.local_path.clone()).filter(|p| !p.is_empty()),
            error.map(ToOwned::to_owned),
        );
        Ok(task)
    }

    pub(crate) fn register_control(&self, task_id: &str) -> Arc<TaskControl> {
        let (cancel_tx, _) = watch::channel(false);
        let control = Arc::new(TaskControl {
            paused: AtomicBool::new(false),
            notify: Notify::new(),
            cancel_tx,
        });
        self.controls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(task_id.to_string(), Arc::clone(&control));
        control
    }

    pub(crate) fn control(&self, task_id: &str) -> Option<Arc<TaskControl>> {
        self.controls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(task_id)
            .cloned()
    }

    pub(crate) fn finish_control(&self, task_id: &str) {
        self.controls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(task_id);
    }

    /// 附件上传完成后写入聊天消息（群发 to='*'，私聊 to=对端）。
    ///
    /// 1v1 任务还会收到服务端 `file_offer`；消息只是聊天记录，不重复触发下载。
    async fn post_upload_message(&self, task: &TransferTaskInfo) {
        let Some(conversation) = self.conversation_id() else {
            tracing::warn!(task_id = %task.task_id, "附件完成，但缺少会话，未写消息");
            return;
        };
        let to_device = task.peer_device_id.clone();
        let kind = if is_image_name(&task.file_name) {
            "image"
        } else {
            "file"
        };
        let msg_id = uuid::Uuid::new_v4().to_string();
        let now = crypto::now_ms();
        let mut local = ChatMessageInfo {
            msg_id: msg_id.clone(),
            seq: 0,
            conversation_id: conversation.clone(),
            from_device_id: self.device_id.clone(),
            to_device_id: to_device.clone(),
            kind: kind.into(),
            content: task.file_name.clone(),
            url: None,
            title: Some(task.file_name.clone()),
            open_action: false,
            task_id: Some(task.task_id.clone()),
            meta_json: serde_json::json!({
                "file_size": task.file_size,
                "file_sha256": task.file_sha256,
            })
            .to_string(),
            local_path: Some(task.local_path.clone()),
            download_status: "none".into(),
            status: "sending".into(),
            auto_opened: false,
            created_at: now,
            read: true,
            error_message: None,
        };
        let _ = self.storage().upsert_chat_message(&local);
        let meta = serde_json::from_str(&local.meta_json).ok();
        match self
            .api
            .send_message(
                &msg_id,
                &conversation,
                &to_device,
                kind,
                &task.file_name,
                None,
                Some(&task.file_name),
                false,
                Some(&task.task_id),
                meta,
            )
            .await
        {
            Ok(data) => {
                local.seq = data.get("seq").and_then(|v| v.as_u64()).unwrap_or(0);
                local.created_at = data
                    .get("created_at")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(now);
                local.status = "sent".into();
                let _ = self.storage().upsert_chat_message(&local);
                let _ = self.storage().set_chat_last_seq(local.seq);
                let _ = self.events.send(CoreEvent::ChatMessageReceived {
                    message: local,
                    is_realtime: false,
                });
            }
            Err(error) => {
                local.status = "failed".into();
                local.error_message = Some(error.to_string());
                let _ = self.storage().upsert_chat_message(&local);
                let _ = self.events.send(CoreEvent::ChatMessageReceived {
                    message: local,
                    is_realtime: false,
                });
                tracing::warn!(%error, task_id = %task.task_id, "附件消息写入失败");
            }
        }
    }

    pub(crate) fn cleanup_source(&self, task: &TransferTaskInfo) {
        if task.cleanup_source == 1 && task.direction == "send" && !task.local_path.is_empty() {
            if let Err(error) = std::fs::remove_file(&task.local_path) {
                tracing::warn!(%error, path = %task.local_path, "清理分享缓存失败");
            }
        }
    }

    /// 发送单个文件：流式哈希 → init → 落库 → 后台直传。
    pub async fn send_file(
        self: &Arc<Self>,
        to_device_id: &str,
        local_path: &str,
        cleanup_source: bool,
    ) -> Result<TransferTaskInfo, CoreError> {
        self.send_file_inner(to_device_id, None, local_path, cleanup_source)
            .await
    }

    /// 群发附件：上传到 to="*" 的任务，完成后再写一条消息通知全组。
    pub async fn send_broadcast_file(
        self: &Arc<Self>,
        ttl_hours: u32,
        local_path: &str,
        cleanup_source: bool,
    ) -> Result<TransferTaskInfo, CoreError> {
        self.send_file_inner("*", Some(ttl_hours), local_path, cleanup_source)
            .await
    }

    async fn send_file_inner(
        self: &Arc<Self>,
        to_device_id: &str,
        ttl_hours: Option<u32>,
        local_path: &str,
        cleanup_source: bool,
    ) -> Result<TransferTaskInfo, CoreError> {
        let path = Path::new(local_path);
        let metadata = std::fs::metadata(path)
            .map_err(|e| CoreError::InvalidArgument(format!("读取文件失败：{e}")))?;
        if !metadata.is_file() {
            return Err(CoreError::InvalidArgument("只支持发送普通文件".into()));
        }
        let file_size = metadata.len();
        if file_size == 0 {
            return Err(CoreError::InvalidArgument("空文件不支持传输".into()));
        }
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| CoreError::InvalidArgument("文件名无法识别".into()))?
            .to_string();

        let path_owned = path.to_path_buf();
        let file_sha256 = tokio::task::spawn_blocking(move || sha256_file(&path_owned))
            .await
            .map_err(|e| CoreError::Internal(format!("哈希任务失败：{e}")))??;

        let init = self
            .api
            .transfer_init(to_device_id, &file_name, file_size, &file_sha256, ttl_hours)
            .await?;
        let now = crypto::now_ms();
        let task = TransferTaskInfo {
            task_id: init.task_id.clone(),
            direction: "send".into(),
            peer_device_id: to_device_id.to_string(),
            transport: "cos".into(),
            file_name,
            local_path: local_path.to_string(),
            temp_path: None,
            cleanup_source: i32::from(cleanup_source),
            file_size,
            file_sha256,
            upload_mode: init.upload_mode.clone(),
            chunk_size: init.chunk_size.unwrap_or(0),
            total_chunks: init.total_parts.unwrap_or(1),
            done_bytes: 0,
            status: "running".into(),
            error_message: None,
            created_at: now,
            updated_at: now,
        };
        self.storage().upsert_transfer_task(&task)?;
        if task.upload_mode == "multipart" {
            self.storage().ensure_transfer_chunks(
                &task.task_id,
                task.chunk_size,
                task.total_chunks,
                task.file_size,
            )?;
        }
        let control = self.register_control(&task.task_id);
        self.emit_state(&task.task_id, "running", None, None);

        let manager = Arc::clone(self);
        let task_id = task.task_id.clone();
        if task.upload_mode == "single" {
            let put_url = init
                .put_url
                .ok_or_else(|| CoreError::Protocol("single 模式缺少 put_url".into()))?;
            let headers = init.required_headers.unwrap_or_default();
            tokio::spawn(async move {
                uploader::run_single(manager, task_id, put_url, headers, control).await;
            });
        } else {
            tokio::spawn(async move {
                uploader::run_multipart(manager, task_id, control).await;
            });
        }
        Ok(task)
    }

    /// 接收任务：磁盘预检 → 建 .part → 后台 Range 下载。
    pub async fn accept_file(
        self: &Arc<Self>,
        task_id: &str,
        save_dir: &str,
    ) -> Result<TransferTaskInfo, CoreError> {
        let mut task = self
            .storage()
            .get_transfer_task(task_id)?
            .ok_or_else(|| CoreError::InvalidArgument("本地没有该任务，请先同步待收列表".into()))?;
        if task.direction != "recv" {
            return Err(CoreError::InvalidArgument("该任务不是接收任务".into()));
        }
        if task.status == "running" {
            return Ok(task);
        }
        if task.status == "done" {
            return Err(CoreError::InvalidArgument("任务已完成".into()));
        }

        std::fs::create_dir_all(save_dir)
            .map_err(|e| CoreError::InvalidArgument(format!("创建保存目录失败：{e}")))?;
        let available = fs2::available_space(save_dir)
            .map_err(|e| CoreError::InvalidArgument(format!("读取磁盘空间失败：{e}")))?;
        if available < task.file_size + DISK_RESERVE_BYTES {
            return Err(CoreError::InvalidArgument(format!(
                "磁盘空间不足：需要 {} 字节，可用 {} 字节",
                task.file_size + DISK_RESERVE_BYTES,
                available
            )));
        }

        let safe_name = filename::safe_file_name(&task.file_name);
        let target = filename::unique_target(Path::new(save_dir), &safe_name);
        let short_id: String = task.task_id.chars().take(8).collect();
        let temp = Path::new(save_dir).join(format!(".{safe_name}.{short_id}.lanpulse.part"));

        task.local_path = target.to_string_lossy().to_string();
        task.temp_path = Some(temp.to_string_lossy().to_string());
        task.upload_mode = "multipart".into();
        task.chunk_size = DOWNLOAD_CHUNK_SIZE;
        task.total_chunks = task.file_size.div_ceil(DOWNLOAD_CHUNK_SIZE) as u32;
        task.status = "running".into();
        task.updated_at = crypto::now_ms();
        task.done_bytes = 0;
        task.error_message = None;
        {
            let storage = self.storage();
            storage.upsert_transfer_task(&task)?;
            storage.ensure_transfer_chunks(
                task_id,
                DOWNLOAD_CHUNK_SIZE,
                task.total_chunks,
                task.file_size,
            )?;
        }
        let control = self.register_control(task_id);
        self.emit_state(task_id, "running", Some(task.local_path.clone()), None);

        let manager = Arc::clone(self);
        let id = task_id.to_string();
        tokio::spawn(async move {
            downloader::run(manager, id, control).await;
        });
        Ok(task)
    }

    pub async fn pause(self: &Arc<Self>, task_id: &str) -> Result<(), CoreError> {
        let task = self
            .storage()
            .get_transfer_task(task_id)?
            .ok_or_else(|| CoreError::InvalidArgument("任务不存在".into()))?;
        if !matches!(task.status.as_str(), "running" | "pending") {
            return Err(CoreError::InvalidArgument("当前状态不能暂停".into()));
        }
        if let Some(control) = self.control(task_id) {
            control.paused.store(true, Ordering::SeqCst);
        }
        self.update_state(task_id, "paused", task.done_bytes, None)?;
        Ok(())
    }

    pub async fn resume(self: &Arc<Self>, task_id: &str) -> Result<(), CoreError> {
        let task = self
            .storage()
            .get_transfer_task(task_id)?
            .ok_or_else(|| CoreError::InvalidArgument("任务不存在".into()))?;
        if !matches!(task.status.as_str(), "paused" | "failed") {
            return Err(CoreError::InvalidArgument("当前状态不能恢复".into()));
        }
        if let Some(control) = self.control(task_id) {
            control.paused.store(false, Ordering::SeqCst);
            control.notify.notify_waiters();
            self.update_state(task_id, "running", task.done_bytes, None)?;
            return Ok(());
        }
        if task.status == "failed" && task.direction == "recv" && task.done_bytes >= task.file_size
        {
            return Err(CoreError::InvalidArgument(
                "已完成下载但校验失败的临时文件不支持自动恢复".into(),
            ));
        }
        let control = self.register_control(task_id);
        self.update_state(task_id, "running", task.done_bytes, None)?;
        let manager = Arc::clone(self);
        let id = task_id.to_string();
        if task.direction == "recv" {
            tokio::spawn(async move {
                downloader::run(manager, id, control).await;
            });
        } else if task.upload_mode == "multipart" {
            tokio::spawn(async move {
                uploader::run_multipart(manager, id, control).await;
            });
        } else {
            return Err(CoreError::InvalidArgument(
                "小文件任务不支持断点续传，请重新发送".into(),
            ));
        }
        Ok(())
    }

    /// 唤醒并终止正在运行的后台任务；暂停中的任务必须先解除暂停，
    /// 否则 wait_if_paused 永远等不到通知，abort/清理都不会执行。
    fn signal_cancel(&self, task_id: &str) {
        if let Some(control) = self.control(task_id) {
            control.signal_cancel();
        }
    }

    pub async fn cancel(self: &Arc<Self>, task_id: &str) -> Result<(), CoreError> {
        let task = self
            .storage()
            .get_transfer_task(task_id)?
            .ok_or_else(|| CoreError::InvalidArgument("任务不存在".into()))?;
        if matches!(task.status.as_str(), "done" | "canceled") {
            return Err(CoreError::InvalidArgument("任务已结束".into()));
        }
        let control = self.control(task_id);
        if let Some(control) = &control {
            control.signal_cancel();
        } else {
            let api = Arc::clone(&self.api);
            let id = task_id.to_string();
            tokio::spawn(async move {
                if let Err(error) = api.transfer_abort(&id).await {
                    tracing::warn!(%error, "取消任务时服务端 abort 失败");
                }
            });
        }
        self.update_state(task_id, "canceled", task.done_bytes, None)?;
        self.cleanup_source(&task);
        Ok(())
    }

    /// 上线后拉取服务端待收队列，补齐本地并推送 TransferOffered。
    pub async fn sync_incoming(&self) -> Result<Vec<TransferTaskInfo>, CoreError> {
        let remote = self.api.transfer_list_incoming().await?;
        for item in remote {
            if self.storage().get_transfer_task(&item.task_id)?.is_some() {
                continue;
            }
            let now = crypto::now_ms();
            let task = TransferTaskInfo {
                task_id: item.task_id,
                direction: "recv".into(),
                peer_device_id: item.from_device_id,
                transport: "cos".into(),
                file_name: item.file_name,
                local_path: String::new(),
                temp_path: None,
                cleanup_source: 0,
                file_size: item.file_size,
                file_sha256: item.file_sha256,
                upload_mode: "single".into(),
                chunk_size: 0,
                total_chunks: 0,
                done_bytes: 0,
                status: "pending".into(),
                error_message: None,
                created_at: now,
                updated_at: now,
            };
            self.storage().upsert_transfer_task(&task)?;
            let _ = self.events.send(CoreEvent::TransferOffered { task });
        }
        self.storage().list_transfer_tasks().map_err(Into::into)
    }

    /// WSS `file_offer`：落库为 pending 接收任务并推送事件。
    pub fn on_file_offer(&self, payload: &Value) -> Result<(), CoreError> {
        let task_id = payload["task_id"]
            .as_str()
            .ok_or_else(|| CoreError::Protocol("file_offer 缺少 task_id".into()))?;
        if self.storage().get_transfer_task(task_id)?.is_some() {
            return Ok(());
        }
        let now = crypto::now_ms();
        let task = TransferTaskInfo {
            task_id: task_id.to_string(),
            direction: "recv".into(),
            peer_device_id: payload["from_device_id"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            transport: payload["transport"].as_str().unwrap_or("cos").to_string(),
            file_name: payload["file_name"].as_str().unwrap_or("file").to_string(),
            local_path: String::new(),
            temp_path: None,
            cleanup_source: 0,
            file_size: payload["file_size"].as_u64().unwrap_or(0),
            file_sha256: payload["file_sha256"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            upload_mode: "single".into(),
            chunk_size: 0,
            total_chunks: 0,
            done_bytes: 0,
            status: "pending".into(),
            error_message: None,
            created_at: now,
            updated_at: now,
        };
        self.storage().upsert_transfer_task(&task)?;
        let _ = self.events.send(CoreEvent::TransferOffered { task });
        Ok(())
    }

    pub fn on_file_cancel(&self, payload: &Value) {
        if let Some(task_id) = payload["task_id"].as_str() {
            // 对端取消时要真正打断后台上传/下载，否则任务会继续跑完并浪费流量。
            self.signal_cancel(task_id);
            let done = self
                .storage()
                .get_transfer_task(task_id)
                .ok()
                .flatten()
                .map(|t| t.done_bytes)
                .unwrap_or(0);
            let _ = self.update_state(task_id, "canceled", done, Some("对端已取消"));
        }
    }

    pub fn on_file_completed(&self, payload: &Value) {
        if let Some(task_id) = payload["task_id"].as_str() {
            let done = self
                .storage()
                .get_transfer_task(task_id)
                .ok()
                .flatten()
                .map(|t| t.done_bytes)
                .unwrap_or(0);
            let _ = self.update_state(task_id, "done", done, None);
        }
    }
    /// 对端被吊销：立即取消与它的运行中任务，避免继续发送文件。
    pub(crate) fn on_peer_revoked(&self, peer_device_id: &str) {
        let tasks = self.list().unwrap_or_default();
        for task in tasks {
            if task.peer_device_id != peer_device_id {
                continue;
            }
            self.signal_cancel(&task.task_id);
            if task.direction == "send" {
                self.update_state(
                    task.task_id.as_str(),
                    "failed",
                    task.done_bytes,
                    Some("对端已吊销"),
                );
            }
        }
    }
}

pub(crate) fn sha256_file(path: &Path) -> Result<String, CoreError> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

pub(crate) fn read_range(path: &Path, offset: u64, length: u64) -> Result<Vec<u8>, CoreError> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    file.seek(SeekFrom::Start(offset))?;
    let mut buffer = vec![0u8; length as usize];
    file.read_exact(&mut buffer)?;
    Ok(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn signal_cancel_wakes_paused_task() {
        let control = Arc::new(TaskControl {
            paused: AtomicBool::new(true),
            notify: Notify::new(),
            cancel_tx: watch::channel(false).0,
        });
        let waiter = {
            let control = Arc::clone(&control);
            tokio::spawn(async move {
                control.wait_if_paused().await;
                control.is_cancelled()
            })
        };
        // 确保 waiter 已进入 paused 等待。
        tokio::time::sleep(Duration::from_millis(50)).await;
        control.signal_cancel();
        let cancelled = tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("暂停中的任务未被取消唤醒")
            .expect("等待任务 panic");
        assert!(cancelled, "唤醒后应看到取消标记");
    }
}

fn is_image_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".heic"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}
