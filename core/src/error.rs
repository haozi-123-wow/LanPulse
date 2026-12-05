use thiserror::Error;

/// 核心库统一错误。
///
/// 注意：FRB 生成 Dart 异常时会保留 `message()`；`Server` 分支携带服务端
/// 错误码，方便 Flutter 侧按 `DEVICE_REVOKED` 等分支处理。
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("核心尚未初始化，请先调用 init_core")]
    NotInitialized,

    #[error("参数非法：{0}")]
    InvalidArgument(String),

    #[error("本地存储错误：{0}")]
    Storage(String),

    #[error("网络错误：{0}")]
    Network(String),

    #[error("WebSocket 未连接")]
    NotConnected,
    #[error("任务已取消")]
    Cancelled,

    #[error("设备已被吊销")]
    Revoked,

    #[error("服务端错误 {status} {code}: {message}")]
    Server {
        status: u16,
        code: String,
        message: String,
    },

    #[error("服务端响应格式非法：{0}")]
    Protocol(String),

    #[error("内部错误：{0}")]
    Internal(String),
}

impl CoreError {
    pub fn server(status: u16, code: impl Into<String>, message: impl Into<String>) -> Self {
        CoreError::Server {
            status,
            code: code.into(),
            message: message.into(),
        }
    }

    /// 是否为“设备已吊销”语义（HTTP 403 / 本地标记）。
    pub fn is_revoked(&self) -> bool {
        match self {
            CoreError::Revoked => true,
            CoreError::Server { status, code, .. } => *status == 403 && code == "DEVICE_REVOKED",
            _ => false,
        }
    }
}

impl From<rusqlite::Error> for CoreError {
    fn from(value: rusqlite::Error) -> Self {
        CoreError::Storage(value.to_string())
    }
}

impl From<std::io::Error> for CoreError {
    fn from(error: std::io::Error) -> Self {
        CoreError::Storage(format!("IO 错误：{error}"))
    }
}

impl From<reqwest::Error> for CoreError {
    fn from(value: reqwest::Error) -> Self {
        CoreError::Network(value.to_string())
    }
}

impl From<serde_json::Error> for CoreError {
    fn from(value: serde_json::Error) -> Self {
        CoreError::Protocol(value.to_string())
    }
}
