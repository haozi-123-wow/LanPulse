//! Flutter/FFI 边界的薄封装。
//!
//! 与 `docs/PHASE1_DESIGN.md` §6.3 的 FRB 接口一一对应；差异：`subscribe_events`
//! 当前接收 Rust 回调而非 `StreamSink<CoreEvent>`（本环境未安装 Flutter/FRB 代码生成），
//! 接入 FRB 时只需把回调桥接到 `StreamSink`。
//!
//! 进程内单例：`init_core` 只允许成功一次。

use std::sync::{Arc, OnceLock};

use tokio::sync::broadcast;

use crate::core::Core;
use crate::error::CoreError;
use crate::events::CoreEvent;
use crate::models::{CoreInitConfig, IdentityInfo, LanEndpoint, PeerDevice, RegisterRequest};

static INSTANCE: OnceLock<Arc<Core>> = OnceLock::new();

fn instance() -> Result<Arc<Core>, CoreError> {
    INSTANCE.get().cloned().ok_or(CoreError::NotInitialized)
}

/// 初始化核心（打开本地库、加载身份、生成证书）。重复调用返回同一实例。
pub async fn init_core(config: CoreInitConfig) -> Result<IdentityInfo, CoreError> {
    if let Some(core) = INSTANCE.get() {
        return Ok(core.identity_info().await);
    }
    let core = Arc::new(Core::init(config).await?);
    let info = core.identity_info().await;
    // 并发初始化时以先写入者为准
    if INSTANCE.set(Arc::clone(&core)).is_err() {
        return Ok(instance()?.identity_info().await);
    }
    Ok(info)
}

pub async fn identity_info() -> Result<IdentityInfo, CoreError> {
    Ok(instance()?.identity_info().await)
}

pub async fn register_device(request: RegisterRequest) -> Result<IdentityInfo, CoreError> {
    instance()?.register(&request.deploy_secret).await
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

/// 订阅核心事件。
///
/// 与文档 FRB 版 `StreamSink<CoreEvent>` 的差异：本环境没有 FRB 代码生成，
/// 为让 FFI 边界保持稳定，这里回调 **JSON 字符串**（`kind` 字段区分事件类型），
/// Dart 侧用 `jsonDecode` 解析。接入 FRB 后可改成 StreamSink，不影响事件语义。
/// 返回后订阅在后台运行，随事件通道关闭而结束。
pub fn subscribe_events<F>(callback: F) -> Result<(), CoreError>
where
    F: Fn(String) + Send + 'static,
{
    let core = instance()?;
    let mut receiver = core.subscribe();
    tokio::spawn(async move {
        loop {
            match receiver.recv().await {
                Ok(event) => callback(event_json(&event)),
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
        CoreEvent::DeliveryFailed { ref_id, reason } => serde_json::json!({
            "kind": "delivery_failed",
            "ref_id": ref_id,
            "reason": reason,
        }),
    };
    value.to_string()
}
