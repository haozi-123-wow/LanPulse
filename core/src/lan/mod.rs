//! Phase 3：局域网 TLS 直连、双源发现、路由与直连文件传输。

pub(crate) mod auth;
pub mod discovery;
pub mod download;
pub mod server;
pub mod tls;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use ed25519_dalek::SigningKey;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, Notify, RwLock};
use uuid::Uuid;

use crate::crypto;
use crate::error::CoreError;
use crate::events::CoreEvent;
use crate::models::{PeerDevice, PeerRouteInfo, TransferTaskInfo};
use crate::storage::Storage;
use crate::transfer::TransferManager;

use self::auth::NonceCache;

pub const LAN_TLS_PORT: u16 = 47821;
pub const LAN_UDP_PORT: u16 = 47820;
pub const DISCOVER_MAGIC: &str = "LP_DISCOVER_V1";
pub const LAN_DOWNLOAD_CHUNK: u64 = 8 * 1024 * 1024;
pub const LAN_DOWNLOAD_CONCURRENCY: usize = 2;

#[derive(Debug, Clone)]
pub struct LanRoute {
    pub ip: String,
    pub port: u16,
    pub rtt_ms: u32,
    pub last_ok_at: i64,
}

pub(crate) struct LanFile {
    pub path: PathBuf,
    pub file_name: String,
    pub file_size: u64,
    pub file_sha256: String,
    pub to_device: String,
}

pub struct LanManager {
    pub(crate) device_id: String,
    pub(crate) cert_fp: String,
    pub(crate) group_id: String,
    pub(crate) key: SigningKey,
    pub(crate) cert_path: String,
    pub(crate) key_path: String,
    pub(crate) storage: Arc<StdMutex<Storage>>,
    pub(crate) transfers: Arc<TransferManager>,
    pub(crate) events: broadcast::Sender<CoreEvent>,
    pub(crate) nonces: Arc<NonceCache>,
    pub(crate) port: AtomicU16,
    pub(crate) routes: RwLock<HashMap<String, LanRoute>>,
    pub(crate) discovered: RwLock<HashMap<String, (String, u16)>>,
    pub(crate) registry: StdMutex<HashMap<String, LanFile>>,
    pub(crate) trigger: Notify,
    pub(crate) started_at: Instant,
    pub(crate) time_window_ms: i64,
}

impl LanManager {
    pub fn new(
        device_id: &str,
        group_id: &str,
        cert_fp: &str,
        key: SigningKey,
        cert_path: &str,
        key_path: &str,
        storage: Arc<StdMutex<Storage>>,
        transfers: Arc<TransferManager>,
        events: broadcast::Sender<CoreEvent>,
        time_window_ms: i64,
    ) -> Self {
        Self {
            device_id: device_id.to_string(),
            cert_fp: cert_fp.to_string(),
            group_id: group_id.to_string(),
            key,
            cert_path: cert_path.to_string(),
            key_path: key_path.to_string(),
            storage,
            transfers,
            events,
            nonces: Arc::new(NonceCache::new(Duration::from_secs(300))),
            port: AtomicU16::new(0),
            routes: RwLock::new(HashMap::new()),
            discovered: RwLock::new(HashMap::new()),
            registry: StdMutex::new(HashMap::new()),
            trigger: Notify::new(),
            started_at: Instant::now(),
            time_window_ms,
        }
    }

    pub fn storage(&self) -> std::sync::MutexGuard<'_, Storage> {
        self.storage.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn port(&self) -> u16 {
        self.port.load(Ordering::SeqCst)
    }

    /// 启动本地 HTTPS 监听与发现循环，返回监听端口。
    pub async fn start(self: &Arc<Self>) -> Result<u16, CoreError> {
        // rustls 0.23 同时链接多个 provider 特性时不会自动选择，显式安装 ring。
        let _ = rustls::crypto::ring::default_provider().install_default();
        let listener = match TcpListener::bind(("0.0.0.0", LAN_TLS_PORT)).await {
            Ok(listener) => listener,
            Err(_) => TcpListener::bind(("0.0.0.0", 0))
                .await
                .map_err(|e| CoreError::Network(format!("绑定局域网端口失败：{e}")))?,
        };
        let port = listener
            .local_addr()
            .map_err(|e| CoreError::Network(format!("读取局域网端口失败：{e}")))?
            .port();
        self.port.store(port, Ordering::SeqCst);
        tracing::info!(port, "局域网 HTTPS 监听已启动");
        tokio::spawn(server::serve(Arc::clone(self), listener));
        tokio::spawn(discovery::run(Arc::clone(self)));
        tokio::spawn(discovery::udp_loop(Arc::clone(self)));
        Ok(port)
    }

    /// 立即触发一轮发现（切网、亮屏、窗口获焦、收到地址更新时调用）。
    pub fn trigger_discovery(&self) {
        self.trigger.notify_waiters();
    }

    pub async fn routes(&self) -> Vec<PeerRouteInfo> {
        let peers = self.storage().list_peers().unwrap_or_default();
        let routes = self.routes.read().await.clone();
        peers
            .into_iter()
            .map(|peer| {
                let route = routes.get(&peer.device_id);
                PeerRouteInfo {
                    device_id: peer.device_id.clone(),
                    mode: if route.is_some() {
                        "lan".into()
                    } else if peer.status == "active" {
                        "wan".into()
                    } else {
                        "offline".into()
                    },
                    rtt_ms: route.map(|r| r.rtt_ms),
                    ip: route.map(|r| r.ip.clone()),
                    port: route.map(|r| r.port),
                    last_ok_at: route.map(|r| r.last_ok_at),
                }
            })
            .collect()
    }

    pub async fn route(&self, device_id: &str) -> Option<LanRoute> {
        self.routes.read().await.get(device_id).cloned()
    }

    pub(crate) async fn remember_discovered(&self, device_id: &str, ip: String, port: u16) {
        self.discovered
            .write()
            .await
            .insert(device_id.to_string(), (ip, port));
    }

    pub(crate) async fn discovered(&self, device_id: &str) -> Option<(String, u16)> {
        self.discovered.read().await.get(device_id).cloned()
    }

    pub(crate) async fn set_route(&self, device_id: &str, route: LanRoute) {
        let rtt = route.rtt_ms;
        self.routes
            .write()
            .await
            .insert(device_id.to_string(), route);
        self.emit_route(device_id, "lan", Some(rtt));
    }

    pub(crate) async fn clear_route(&self, device_id: &str) {
        let removed = self.routes.write().await.remove(device_id);
        if removed.is_some() {
            self.emit_route(device_id, "wan", None);
        }
    }

    pub(crate) fn emit_route(&self, device_id: &str, mode: &str, rtt_ms: Option<u32>) {
        let _ = self.events.send(CoreEvent::RouteChanged {
            device_id: device_id.to_string(),
            mode: mode.to_string(),
            rtt_ms,
        });
    }

    /// 吊销设备时立即移除路由、登记表，并通知界面。
    pub async fn on_device_revoked(&self, device_id: &str) {
        self.routes.write().await.remove(device_id);
        self.registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, file| file.to_device != device_id);
        self.emit_route(device_id, "offline", None);
        self.transfers.on_peer_revoked(device_id);
    }

    /// 发送文件：存在健康 LAN 路由时走直连，否则返回错误让 Core 回退 COS。
    pub async fn send_file(
        &self,
        to_device_id: &str,
        local_path: &str,
        cleanup_source: bool,
    ) -> Result<TransferTaskInfo, CoreError> {
        if self.route(to_device_id).await.is_none() {
            return Err(CoreError::NotConnected);
        }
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
        let file_sha256 =
            tokio::task::spawn_blocking(move || crate::transfer::sha256_file(&path_owned))
                .await
                .map_err(|e| CoreError::Internal(format!("哈希任务失败：{e}")))??;

        let task_id = Uuid::new_v4().to_string();
        let now = crypto::now_ms();
        let task = TransferTaskInfo {
            task_id: task_id.clone(),
            direction: "send".into(),
            peer_device_id: to_device_id.to_string(),
            transport: "lan".into(),
            file_name: file_name.clone(),
            local_path: local_path.to_string(),
            temp_path: None,
            cleanup_source: i32::from(cleanup_source),
            file_size,
            file_sha256: file_sha256.clone(),
            upload_mode: "lan".into(),
            chunk_size: LAN_DOWNLOAD_CHUNK,
            total_chunks: file_size.div_ceil(LAN_DOWNLOAD_CHUNK) as u32,
            done_bytes: 0,
            status: "ready".into(),
            error_message: None,
            created_at: now,
            updated_at: now,
        };
        self.registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                task_id.clone(),
                LanFile {
                    path: path.to_path_buf(),
                    file_name: file_name.clone(),
                    file_size,
                    file_sha256: file_sha256.clone(),
                    to_device: to_device_id.to_string(),
                },
            );
        self.storage().upsert_transfer_task(&task)?;

        let offer = json!({
            "task_id": task_id,
            "from_device_id": self.device_id,
            "file_name": file_name,
            "file_size": file_size,
            "file_sha256": file_sha256,
            "transport": "lan",
            "lan_endpoints": discovery::local_endpoints(self.port()),
        });
        if let Err(error) = self
            .post_message(to_device_id, "file_offer", offer, 86_400_000)
            .await
        {
            self.registry
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&task_id);
            let _ =
                self.storage()
                    .update_transfer_state(&task_id, "failed", 0, Some("局域网发送失败"));
            return Err(error);
        }
        Ok(task)
    }

    /// 接收方接受 LAN 任务：磁盘预检、.part、并发 Range 拉取。
    pub async fn accept_file(
        &self,
        task: &TransferTaskInfo,
        save_dir: &str,
    ) -> Result<TransferTaskInfo, CoreError> {
        let route = self
            .route(&task.peer_device_id)
            .await
            .ok_or_else(|| CoreError::NotConnected)?;
        std::fs::create_dir_all(save_dir)
            .map_err(|e| CoreError::InvalidArgument(format!("创建保存目录失败：{e}")))?;
        let available = fs2::available_space(save_dir)
            .map_err(|e| CoreError::InvalidArgument(format!("读取磁盘空间失败：{e}")))?;
        if available < task.file_size + 32 * 1024 * 1024 {
            return Err(CoreError::InvalidArgument("磁盘空间不足".into()));
        }
        let safe_name = crate::transfer::filename::safe_file_name(&task.file_name);
        let target = crate::transfer::filename::unique_target(Path::new(save_dir), &safe_name);
        let short_id: String = task.task_id.chars().take(8).collect();
        let temp = Path::new(save_dir).join(format!(".{safe_name}.{short_id}.lanpulse.part"));
        let mut task = task.clone();
        task.local_path = target.to_string_lossy().to_string();
        task.temp_path = Some(temp.to_string_lossy().to_string());
        task.upload_mode = "multipart".into();
        task.chunk_size = LAN_DOWNLOAD_CHUNK;
        task.total_chunks = task.file_size.div_ceil(LAN_DOWNLOAD_CHUNK) as u32;
        task.status = "running".into();
        task.done_bytes = 0;
        task.error_message = None;
        task.updated_at = crypto::now_ms();
        {
            let storage = self.storage();
            storage.upsert_transfer_task(&task)?;
            storage.ensure_transfer_chunks(
                &task.task_id,
                LAN_DOWNLOAD_CHUNK,
                task.total_chunks,
                task.file_size,
            )?;
        }
        let control = self.transfers.register_control(&task.task_id);
        self.transfers.emit_state(
            &task.task_id,
            "running",
            Some(task.local_path.clone()),
            None,
        );
        let peer_cert_fp = self
            .storage()
            .find_peer(&task.peer_device_id)?
            .and_then(|peer| peer.cert_fp)
            .ok_or_else(|| CoreError::InvalidArgument("对端缺少证书指纹".into()))?;
        let manager = Arc::new(LanContext {
            base_url: format!("https://{}:{}", route.ip, route.port),
            peer_id: task.peer_device_id.clone(),
            device_id: self.device_id.clone(),
            key: self.key.clone(),
            cert_fp: peer_cert_fp,
            transfers: Arc::clone(&self.transfers),
            nonces: Arc::clone(&self.nonces),
            time_window_ms: self.time_window_ms,
        });
        let task_clone = task.clone();
        tokio::spawn(async move {
            download::run(manager, task_clone, control).await;
        });
        Ok(task)
    }

    /// 注册表里的文件（供局域网 GET /lan/v1/files/:task_id 使用）。
    pub(crate) fn file_for(
        &self,
        task_id: &str,
        requester: &str,
    ) -> Option<(PathBuf, u64, String, String)> {
        let guard = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        let file = guard.get(task_id)?;
        if file.to_device != requester {
            return None;
        }
        Some((
            file.path.clone(),
            file.file_size,
            file.file_sha256.clone(),
            file.file_name.clone(),
        ))
    }

    pub(crate) fn registry_remove(&self, task_id: &str) {
        self.registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(task_id);
    }

    /// 通过局域网 HTTPS 发送一条业务消息（失败由调用方回退）。
    pub async fn post_message(
        &self,
        to_device_id: &str,
        msg_type: &str,
        payload: Value,
        ttl_ms: i64,
    ) -> Result<(), CoreError> {
        let route = self
            .route(to_device_id)
            .await
            .ok_or_else(|| CoreError::NotConnected)?;
        let peer = self
            .storage()
            .find_peer(to_device_id)?
            .ok_or_else(|| CoreError::InvalidArgument("对端不在名册".into()))?;
        let cert_fp = peer
            .cert_fp
            .clone()
            .ok_or_else(|| CoreError::InvalidArgument("对端缺少证书指纹".into()))?;
        let client = tls::pinned_http_client(&cert_fp, Duration::from_secs(15))?;
        let envelope = json!({
            "id": Uuid::new_v4().to_string(),
            "type": msg_type,
            "from": self.device_id,
            "to": to_device_id,
            "ts": crypto::now_ms(),
            "ttl_ms": ttl_ms,
            "payload": payload,
        });
        let body = serde_json::to_vec(&envelope)
            .map_err(|e| CoreError::Protocol(format!("消息序列化失败：{e}")))?;
        let path = "/lan/v1/message";
        let headers = auth::signed_headers(&self.device_id, &self.key, "POST", path, &body);
        let mut request = client
            .post(format!("https://{}:{}{path}", route.ip, route.port))
            .header("content-type", "application/json")
            .body(body);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        let response = request
            .send()
            .await
            .map_err(|e| CoreError::Network(format!("局域网消息发送失败：{e}")))?;
        if !response.status().is_success() {
            return Err(CoreError::Network(format!(
                "局域网消息返回 {}",
                response.status()
            )));
        }
        Ok(())
    }

    /// 收到局域网业务消息。
    pub async fn handle_message(&self, from: &str, value: &Value) {
        let Some(frame_type) = value["type"].as_str() else {
            return;
        };
        let payload = &value["payload"];
        if let Some(ts) = value["ts"].as_i64() {
            let ttl = value["ttl_ms"].as_i64().unwrap_or(0);
            if ttl > 0 && crypto::now_ms() - ts > ttl {
                return;
            }
        }
        match frame_type {
            "file_offer" => {
                // 局域网 offer 只接受已配对且 active 的设备。
                let peer_ok = self
                    .storage()
                    .find_peer(from)
                    .ok()
                    .flatten()
                    .is_some_and(|p| p.status == "active");
                if peer_ok {
                    if let Err(error) = self.transfers.on_file_offer(payload) {
                        tracing::warn!(%error, "处理局域网 file_offer 失败");
                    }
                }
            }
            "file_completed" => {
                self.transfers.on_file_completed(payload);
                if let Some(task_id) = payload["task_id"].as_str() {
                    self.registry_remove(task_id);
                    if let Ok(Some(task)) = self.storage().get_transfer_task(task_id) {
                        self.transfers.cleanup_source(&task);
                    }
                }
            }
            "file_cancel" => {
                self.transfers.on_file_cancel(payload);
                if let Some(task_id) = payload["task_id"].as_str() {
                    self.registry_remove(task_id);
                }
            }
            other => {
                let _ = self.events.send(CoreEvent::PeerMessageReceived {
                    from: from.to_string(),
                    msg_type: other.to_string(),
                    payload: payload.clone(),
                    ts: value["ts"].as_i64().unwrap_or_else(crypto::now_ms),
                });
            }
        }
    }
}

/// 接收方拉取上下文（独立于 Manager，避免下载任务持有整个 Manager）。
pub(crate) struct LanContext {
    pub base_url: String,
    pub peer_id: String,
    pub device_id: String,
    pub key: SigningKey,
    pub cert_fp: String,
    pub transfers: Arc<TransferManager>,
    pub nonces: Arc<NonceCache>,
    pub time_window_ms: i64,
}

#[allow(dead_code)]
pub(crate) fn peer_has_endpoint(peer: &PeerDevice) -> bool {
    !peer.lan_endpoints.is_empty() && peer.cert_fp.is_some()
}

#[allow(dead_code)]
pub(crate) fn endpoint_text(ip: &str, port: u16) -> SocketAddr {
    format!("{ip}:{port}")
        .parse()
        .unwrap_or_else(|_| "127.0.0.1:0".parse().expect("valid"))
}
