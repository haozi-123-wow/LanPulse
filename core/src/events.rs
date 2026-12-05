use serde::{Deserialize, Serialize};

use crate::models::PeerDevice;

/// WSS 连接状态（对应文档 §6.3 的事件枚举）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WsState {
    Connected,
    Reconnecting,
    Disconnected,
    Revoked,
}

/// 推送给 Flutter UI 的事件。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum CoreEvent {
    WsStateChanged(WsState),
    RosterUpdated {
        roster_version: u64,
        devices: Vec<PeerDevice>,
    },
    PresenceChanged {
        device_id: String,
        online: bool,
    },
    PeerMessageReceived {
        from: String,
        msg_type: String,
        payload: serde_json::Value,
        ts: i64,
    },
    /// 本机或同组设备被吊销
    DeviceRevoked {
        device_id: String,
        roster_version: u64,
    },
    /// 信令投递失败（对端离线/不存在/无权限）
    DeliveryFailed {
        ref_id: String,
        reason: String,
    },
}
