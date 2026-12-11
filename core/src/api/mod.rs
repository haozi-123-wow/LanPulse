//! Flutter/FFI 边界的薄封装。
//!
//! 与 `docs/PHASE1_DESIGN.md` §6.3 的 FRB 接口一一对应。`subscribe_events`
//! 使用 FRB 标准 `StreamSink<String>`（生成代码路径 `crate::frb_generated::StreamSink`），
//! Dart 侧对应 `Stream<String>`。
//!
//! 进程内单例：`init_core` 会重建核心实例，用于首次注册失败后修改
//! 服务端地址/参数重试（旧实例的 WSS 任务会被主动断开）。

use std::sync::{Arc, Mutex, OnceLock};

use tokio::sync::broadcast;

use crate::core::Core;
use crate::error::CoreError;
use crate::events::CoreEvent;
use crate::models::{
    ChatConversationInfo, ChatMessageInfo, CoreInitConfig, IdentityInfo, LanEndpoint, PeerDevice,
    PeerRouteInfo, RegisterRequest, TransferTaskInfo,
};

static INSTANCE: OnceLock<Mutex<Option<Arc<Core>>>> = OnceLock::new();

fn slot() -> &'static Mutex<Option<Arc<Core>>> {
    INSTANCE.get_or_init(|| Mutex::new(None))
}

fn instance() -> Result<Arc<Core>, CoreError> {
    slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
        .ok_or(CoreError::NotInitialized)
}

/// 初始化/重建核心（打开本地库、加载身份、生成证书）。
///
/// 重复调用会以新配置重建实例，并断开旧实例的 WSS 连接：
/// 首次注册失败后用户修改地址/密钥重试时，不能因为进程级单例而沿用旧配置。
pub async fn init_core(config: CoreInitConfig) -> Result<IdentityInfo, CoreError> {
    let core = Arc::new(Core::init(config).await?);
    let info = core.identity_info().await;
    let previous = {
        let mut guard = slot()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.replace(Arc::clone(&core))
    };
    if let Some(previous) = previous {
        // 重建时静默断开旧连接；旧广播通道随之关闭，旧订阅任务自然退出。
        let _ = previous.disconnect_ws().await;
    }
    Ok(info)
}

pub async fn identity_info() -> Result<IdentityInfo, CoreError> {
    Ok(instance()?.identity_info().await)
}

pub async fn register_device(request: RegisterRequest) -> Result<IdentityInfo, CoreError> {
    instance()?.register(&request.deploy_secret).await
}

/// 登录已有设备：用本机私钥取回服务端分组和名册，不重新注册。
pub async fn login() -> Result<IdentityInfo, CoreError> {
    instance()?.login().await
}

pub async fn connect_ws() -> Result<(), CoreError> {
    instance()?.connect_ws().await
}

pub async fn disconnect_ws() -> Result<(), CoreError> {
    instance()?.disconnect_ws().await
}

pub async fn sync_roster() -> Result<Vec<PeerDevice>, CoreError> {
    instance()?.sync_roster().await
}

pub async fn list_local_peers() -> Result<Vec<PeerDevice>, CoreError> {
    instance()?.list_local_peers().await
}

pub async fn revoke_device(device_id: String) -> Result<(), CoreError> {
    instance()?.revoke_device(&device_id).await
}

pub async fn update_endpoints(
    cert_fp: Option<String>,
    endpoints: Vec<LanEndpoint>,
) -> Result<(), CoreError> {
    instance()?
        .update_endpoints(cert_fp.as_deref(), &endpoints)
        .await
}

// ===== Phase 2：文件传输（COS 中转）=====

/// 发送本地文件给同组在线/离线设备（离线时接收方上线后自动追平）。
pub async fn send_file(
    to_device_id: String,
    local_path: String,
    cleanup_source: bool,
) -> Result<TransferTaskInfo, CoreError> {
    instance()?
        .send_file(&to_device_id, &local_path, cleanup_source)
        .await
}

/// 群发文件到同组全部设备（群发任务保留 ttl_hours 小时后由服务端清理）。
pub async fn send_broadcast_file(
    local_path: String,
    ttl_hours: u32,
    cleanup_source: bool,
) -> Result<TransferTaskInfo, CoreError> {
    instance()?
        .send_broadcast_file(&local_path, ttl_hours, cleanup_source)
        .await
}

/// 接收文件到指定目录（含磁盘预检、断点续传与 SHA-256 校验）。
pub async fn accept_file(task_id: String, save_dir: String) -> Result<TransferTaskInfo, CoreError> {
    instance()?.accept_file(&task_id, &save_dir).await
}

pub async fn pause_transfer(task_id: String) -> Result<(), CoreError> {
    instance()?.pause_transfer(&task_id).await
}

pub async fn resume_transfer(task_id: String) -> Result<(), CoreError> {
    instance()?.resume_transfer(&task_id).await
}

pub async fn cancel_transfer(task_id: String) -> Result<(), CoreError> {
    instance()?.cancel_transfer(&task_id).await
}

/// 上线后主动拉取服务端待收队列（离线期间的文件提议）。
pub async fn sync_incoming_transfers() -> Result<Vec<TransferTaskInfo>, CoreError> {
    instance()?.sync_incoming_transfers().await
}

pub async fn list_transfers() -> Result<Vec<TransferTaskInfo>, CoreError> {
    instance()?.list_transfers()
}

// ---------- P4 聊天 ----------

pub async fn sync_chat_messages() -> Result<u32, CoreError> {
    instance()?.sync_chat_messages().await
}

#[allow(clippy::too_many_arguments)]
pub async fn send_chat_message(
    conversation_id: String,
    to_device_id: String,
    kind: String,
    content: String,
    url: Option<String>,
    title: Option<String>,
    open_action: bool,
) -> Result<ChatMessageInfo, CoreError> {
    instance()?
        .send_chat_message(
            &conversation_id,
            &to_device_id,
            &kind,
            &content,
            url.as_deref(),
            title.as_deref(),
            open_action,
        )
        .await
}

pub async fn send_chat_attachment(
    conversation_id: String,
    to_device_id: String,
    local_path: String,
    ttl_hours: Option<u32>,
    cleanup_source: bool,
) -> Result<TransferTaskInfo, CoreError> {
    let core = instance()?;
    core.send_chat_attachment(
        &conversation_id,
        &to_device_id,
        &local_path,
        ttl_hours,
        cleanup_source,
    )
    .await
}

pub async fn download_chat_attachment(
    msg_id: String,
    save_dir: String,
) -> Result<ChatMessageInfo, CoreError> {
    let core = instance()?;
    core.download_chat_attachment(&msg_id, &save_dir).await
}

pub async fn list_chat_conversations() -> Result<Vec<ChatConversationInfo>, CoreError> {
    let core = instance()?;
    core.list_chat_conversations().await
}

pub fn list_chat_messages(
    conversation_id: String,
    limit: u32,
    before_seq: u64,
) -> Result<Vec<ChatMessageInfo>, CoreError> {
    instance()?.list_chat_messages(&conversation_id, limit, before_seq)
}

pub fn mark_conversation_read(conversation_id: String) -> Result<(), CoreError> {
    instance()?.mark_conversation_read(&conversation_id)
}

pub fn mark_message_auto_opened(msg_id: String) -> Result<(), CoreError> {
    instance()?.mark_message_auto_opened(&msg_id)
}

/// `subscribe_events` 由 Dart 同步调用，调用线程不在 Tokio runtime 内；
/// 这里持有独立 runtime，避免 “there is no reactor running” panic。
static EVENT_RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

fn event_runtime() -> &'static tokio::runtime::Runtime {
    EVENT_RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("lanpulse-events")
            .enable_all()
            .build()
            .expect("创建事件 runtime 失败")
    })
}

/// 订阅核心事件。
///
/// 事件以 **JSON 字符串** 发送（`kind` 字段区分类型），Dart 侧拿到
/// `Stream<String>` 后用 `jsonDecode` 解析；语义与 `CoreEvent` 一一对应。
/// 返回后订阅在后台运行，随事件通道关闭或 Dart 侧取消订阅而结束。
pub fn trigger_lan_discovery() -> Result<(), CoreError> {
    let core = instance()?;
    core.trigger_lan_discovery();
    Ok(())
}

pub async fn get_peer_routes() -> Result<Vec<PeerRouteInfo>, CoreError> {
    let core = instance()?;
    Ok(core.peer_routes().await)
}

pub fn subscribe_events(sink: crate::frb_generated::StreamSink<String>) -> Result<(), CoreError> {
    let core = instance()?;
    let mut receiver = core.subscribe();
    event_runtime().spawn(async move {
        loop {
            match receiver.recv().await {
                Ok(event) => {
                    if sink.add(event_json(&event)).is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    tracing::warn!(skipped, "事件订阅处理过慢，事件被丢弃");
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });
    Ok(())
}

fn ws_state_name(state: crate::events::WsState) -> &'static str {
    match state {
        crate::events::WsState::Connected => "connected",
        crate::events::WsState::Reconnecting => "reconnecting",
        crate::events::WsState::Disconnected => "disconnected",
        crate::events::WsState::Revoked => "revoked",
    }
}

fn event_json(event: &CoreEvent) -> String {
    let value = match event {
        CoreEvent::WsStateChanged(state) => serde_json::json!({
            "kind": "ws_state_changed",
            "state": ws_state_name(*state),
        }),
        CoreEvent::RosterUpdated {
            roster_version,
            devices,
        } => serde_json::json!({
            "kind": "roster_updated",
            "roster_version": roster_version,
            "devices": devices,
        }),
        CoreEvent::PresenceChanged { device_id, online } => serde_json::json!({
            "kind": "presence_changed",
            "device_id": device_id,
            "online": online,
        }),
        CoreEvent::PeerMessageReceived {
            from,
            msg_type,
            payload,
            ts,
        } => serde_json::json!({
            "kind": "peer_message_received",
            "from": from,
            "msg_type": msg_type,
            "payload": payload,
            "ts": ts,
        }),
        CoreEvent::DeviceRevoked {
            device_id,
            roster_version,
        } => serde_json::json!({
            "kind": "device_revoked",
            "device_id": device_id,
            "roster_version": roster_version,
        }),
        CoreEvent::RouteChanged {
            device_id,
            mode,
            rtt_ms,
        } => serde_json::json!({
            "kind": "route_changed",
            "device_id": device_id,
            "mode": mode,
            "rtt_ms": rtt_ms,
        }),
        CoreEvent::DeliveryFailed { ref_id, reason } => serde_json::json!({
            "kind": "delivery_failed",
            "ref_id": ref_id,
            "reason": reason,
        }),
        CoreEvent::TransferOffered { task } => serde_json::json!({
            "kind": "transfer_offered",
            "task": task,
        }),
        CoreEvent::TransferProgress {
            task_id,
            done_bytes,
            total_bytes,
            speed_bps,
        } => serde_json::json!({
            "kind": "transfer_progress",
            "task_id": task_id,
            "done_bytes": done_bytes,
            "total_bytes": total_bytes,
            "speed_bps": speed_bps,
        }),
        CoreEvent::TransferStateChanged {
            task_id,
            status,
            local_path,
            error_message,
        } => serde_json::json!({
            "kind": "transfer_state_changed",
            "task_id": task_id,
            "status": status,
            "local_path": local_path,
            "error_message": error_message,
        }),
        CoreEvent::ChatMessageReceived {
            message,
            is_realtime,
        } => serde_json::json!({
            "kind": "chat_message_received",
            "message": message,
            "is_realtime": is_realtime,
        }),
        CoreEvent::ChatAttachmentProgress {
            msg_id,
            done_bytes,
            total_bytes,
        } => serde_json::json!({
            "kind": "chat_attachment_progress",
            "msg_id": msg_id,
            "done_bytes": done_bytes,
            "total_bytes": total_bytes,
        }),
        CoreEvent::ChatAttachmentStateChanged {
            msg_id,
            download_status,
            local_path,
            error_message,
        } => serde_json::json!({
            "kind": "chat_attachment_state_changed",
            "msg_id": msg_id,
            "download_status": download_status,
            "local_path": local_path,
            "error_message": error_message,
        }),
    };
    value.to_string()
}
