use serde::{Deserialize, Serialize};

use crate::models::{ChatMessageInfo, PeerDevice, TransferTaskInfo};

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
    RouteChanged {
        device_id: String,
        mode: String,
        rtt_ms: Option<u32>,
    },
    DeliveryFailed {
        ref_id: String,
        reason: String,
    },
    /// 收到对端文件提议（在线 WSS 或上线追平）
    TransferOffered {
        task: TransferTaskInfo,
    },
    /// 传输进度（250ms 节流）
    TransferProgress {
        task_id: String,
        done_bytes: u64,
        total_bytes: u64,
        speed_bps: u64,
    },
    /// 传输状态变化
    TransferStateChanged {
        task_id: String,
        status: String,
        local_path: Option<String>,
        error_message: Option<String>,
    },
    /// 新聊天消息（实时 WSS 或历史追平）
    ChatMessageReceived {
        message: ChatMessageInfo,
        is_realtime: bool,
    },
    /// 聊天附件下载进度（由 transfer 进度转换）
    ChatAttachmentProgress {
        msg_id: String,
        done_bytes: u64,
        total_bytes: u64,
    },
    /// 聊天附件下载状态变化
    ChatAttachmentStateChanged {
        msg_id: String,
        download_status: String,
        local_path: Option<String>,
        error_message: Option<String>,
    },
}
