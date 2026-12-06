//! lanpulse_core —— LanPulse 跨平台共享核心库（Phase 1）。
//!
//! 职责：设备身份（Ed25519）、本地 SQLite 名册、HTTP 签名请求、WSS 长连接与
//! 业务信令收发。Flutter 通过 FFI（后续接入 flutter_rust_bridge）调用 [`api`] 层，
//! 私钥由 Flutter 安全存储提供并在初始化时注入，核心库不落盘私钥。

pub mod api;
#[allow(clippy::module_inception)]
pub mod core;
pub mod crypto;
pub mod error;
pub mod events;
pub mod frb_generated;
pub mod http_client;
pub mod lan;
pub mod models;
pub mod storage;
pub mod transfer;

pub use crate::core::{Core, WS_BACKOFF_MS};
pub use crate::error::CoreError;
pub use crate::events::{CoreEvent, WsState};
pub use crate::models::{
    CoreInitConfig, IdentityInfo, LanEndpoint, PeerDevice, PeerRouteInfo, RegisterRequest,
    TransferTaskInfo,
};
pub use crate::transfer::TransferManager;

/// 协议常量，供上层与测试引用。
pub mod protocol {
    /// WSS 自定义关闭码。
    pub const CLOSE_AUTH_TIMEOUT: u16 = 4001;
    pub const CLOSE_AUTH_FAILED: u16 = 4002;
    pub const CLOSE_REVOKED: u16 = 4003;
    pub const CLOSE_REPLACED: u16 = 4004;
}
