use serde::{Deserialize, Serialize};

/// `init_core` 入参。
///
/// 私钥由 Flutter 从 `flutter_secure_storage` 读出后注入，**不写入 SQLite**。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoreInitConfig {
    /// 应用私有数据目录（SQLite 与自签名证书放这里）
    pub data_dir: String,
    /// 服务端根地址，如 `http://192.168.1.2:8787`
    pub server_url: String,
    pub device_id: String,
    pub name: String,
    /// `android` / `linux` / `windows`
    pub platform: String,
    /// Ed25519 私钥种子，长度必须为 32 字节
    pub private_key: Vec<u8>,
}

/// `register_device` 入参：消费一次 `DEPLOY_SECRET`，不落盘。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterRequest {
    pub deploy_secret: String,
}

/// 本机身份（也用于 `self_identity` 表）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IdentityInfo {
    pub device_id: String,
    pub group_id: String,
    pub name: String,
    pub platform: String,
    /// Raw 32 字节 Ed25519 公钥的 Standard Base64
    pub pubkey: String,
    /// 自签名证书 SHA-256 指纹（Phase 3 预埋）
    pub cert_fp: Option<String>,
    pub server_url: String,
    pub roster_version: u64,
    /// `active` / `revoked` / `unregistered`
    pub status: String,
}

/// 内网候选地址。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LanEndpoint {
    pub ip: String,
    pub port: u16,
}

/// 同组对端设备（也用于 `peer_devices` 表）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PeerDevice {
    pub device_id: String,
    pub name: String,
    pub platform: String,
    pub pubkey: String,
    pub cert_fp: Option<String>,
    pub capabilities: Vec<String>,
    pub lan_endpoints: Vec<LanEndpoint>,
    /// `active` / `revoked`
    pub status: String,
    pub updated_at: i64,
}

/// 本地传输任务（对应 SQLite transfer_tasks）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferTaskInfo {
    pub task_id: String,
    /// "send" | "recv"
    pub direction: String,
    pub peer_device_id: String,
    pub transport: String,
    pub file_name: String,
    pub local_path: String,
    pub temp_path: Option<String>,
    /// 1 表示 Android 分享缓存文件，传完/取消后自动删除
    pub cleanup_source: i32,
    pub file_size: u64,
    pub file_sha256: String,
    pub upload_mode: String,
    pub chunk_size: u64,
    pub total_chunks: u32,
    pub done_bytes: u64,
    /// pending | running | paused | done | failed | canceled
    pub status: String,
    pub error_message: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Phase 3：对端当前选路结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerRouteInfo {
    pub device_id: String,
    /// lan / wan / offline
    pub mode: String,
    pub rtt_ms: Option<u32>,
    pub ip: Option<String>,
    pub port: Option<u16>,
    pub last_ok_at: Option<i64>,
}

/// 一条聊天消息（服务端 messages 表 + 本地附件状态）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessageInfo {
    pub msg_id: String,
    pub seq: u64,
    pub conversation_id: String,
    pub from_device_id: String,
    pub to_device_id: String,
    pub kind: String,
    pub content: String,
    pub url: Option<String>,
    pub title: Option<String>,
    pub open_action: bool,
    pub task_id: Option<String>,
    pub meta_json: String,
    pub local_path: Option<String>,
    pub download_status: String,
    pub status: String,
    pub auto_opened: bool,
    pub created_at: i64,
    pub read: bool,
    pub error_message: Option<String>,
}

impl ChatMessageInfo {
    /// 从服务端 `MessageView` JSON 转本地模型（本地字段取默认值）。
    pub fn from_server(value: &serde_json::Value) -> Option<Self> {
        let msg_id = value.get("msg_id")?.as_str()?.to_string();
        Some(Self {
            msg_id,
            seq: value.get("seq").and_then(|v| v.as_u64()).unwrap_or(0),
            conversation_id: value.get("conversation_id")?.as_str()?.to_string(),
            from_device_id: value.get("from_device_id")?.as_str()?.to_string(),
            to_device_id: value
                .get("to_device_id")?
                .as_str()
                .unwrap_or("*")
                .to_string(),
            kind: value
                .get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("text")
                .to_string(),
            content: value
                .get("content")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            url: value
                .get("url")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            title: value
                .get("title")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            open_action: value
                .get("open_action")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            task_id: value
                .get("task_id")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            meta_json: value
                .get("meta")
                .map(|item| item.to_string())
                .unwrap_or_else(|| "{}".into()),
            local_path: None,
            download_status: "none".into(),
            status: "sent".into(),
            auto_opened: false,
            created_at: value
                .get("created_at")
                .and_then(|v| v.as_i64())
                .unwrap_or_else(crate::crypto::now_ms),
            read: false,
            error_message: None,
        })
    }
}

/// 会话摘要（用于消息列表）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatConversationInfo {
    pub conversation_id: String,
    pub is_group: bool,
    /// 1v1 对端；群为 `*`。
    pub peer_device_id: String,
    pub title: String,
    pub unread_count: u32,
    pub last_message: Option<ChatMessageInfo>,
    pub updated_at: i64,
}
