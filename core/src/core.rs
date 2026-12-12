use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use ed25519_dalek::SigningKey;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc, watch, Mutex, RwLock};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;

use crate::crypto;
use crate::error::CoreError;
use crate::events::{CoreEvent, WsState};
use crate::http_client::{parse_peer, sign_register_proof, ApiClient};
use crate::models::{
    ChatConversationInfo, ChatMessageInfo, CoreInitConfig, IdentityInfo, PeerDevice,
    TransferTaskInfo,
};
use crate::storage::Storage;
use crate::transfer::TransferManager;

/// 断线重连退避：2s -> 5s -> 15s -> 30s（之后固定 30s）。
pub const WS_BACKOFF_MS: [u64; 4] = [2_000, 5_000, 15_000, 30_000];
const WS_AUTH_TIMEOUT: Duration = Duration::from_secs(5);
const WS_IDLE_TIMEOUT: Duration = Duration::from_secs(90);
/// 客户端主动心跳间隔。服务端只做 90s 入站超时，不会主动发 ping，
/// 因此必须由客户端每 30s 发送一次 ping 来刷新 lastSeenAt。
const WS_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);
const EVENT_CHANNEL_CAPACITY: usize = 256;

/// 测试可通过 `LANPULSE_WS_HEARTBEAT_MS` 缩短心跳间隔（最小 50ms）。
fn heartbeat_interval() -> Duration {
    std::env::var("LANPULSE_WS_HEARTBEAT_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|ms| *ms >= 50)
        .map(Duration::from_millis)
        .unwrap_or(WS_HEARTBEAT_INTERVAL)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionEnd {
    Closed,
    Revoked,
    Cancelled,
    AuthFailed,
}

fn ws_url(server_url: &str) -> Result<String, CoreError> {
    let (scheme, rest) = if let Some(rest) = server_url.strip_prefix("https://") {
        ("wss", rest)
    } else if let Some(rest) = server_url.strip_prefix("http://") {
        ("ws", rest)
    } else {
        return Err(CoreError::InvalidArgument(
            "server_url 必须以 http:// 或 https:// 开头".into(),
        ));
    };
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, ""),
    };
    if authority.is_empty() {
        return Err(CoreError::InvalidArgument("server_url 缺少主机部分".into()));
    }
    Ok(format!(
        "{scheme}://{}{}/ws",
        authority,
        path.trim_end_matches('/')
    ))
}

fn close_code(frame: Option<&tokio_tungstenite::tungstenite::protocol::CloseFrame>) -> Option<u16> {
    frame.map(|f| u16::from(f.code))
}

pub struct Core {
    identity: RwLock<IdentityInfo>,
    key: SigningKey,
    storage: Arc<StdMutex<Storage>>,
    api: Arc<ApiClient>,
    events: broadcast::Sender<CoreEvent>,
    transfers: Arc<TransferManager>,
    lan: Arc<crate::lan::LanManager>,
    ws_out: Mutex<Option<mpsc::Sender<Message>>>,
    ws_cancel: Mutex<Option<watch::Sender<bool>>>,
    ws_task: Mutex<Option<JoinHandle<()>>>,
    revoked: AtomicBool,
}

impl Core {
    /// 打开/创建本地数据目录，加载或写入身份，生成缺失的自签名证书。
    pub async fn init(config: CoreInitConfig) -> Result<Self, CoreError> {
        if config.private_key.len() != 32 {
            return Err(CoreError::InvalidArgument(format!(
                "private_key 必须为 32 字节种子，收到 {} 字节",
                config.private_key.len()
            )));
        }
        let mut seed = [0u8; 32];
        seed.copy_from_slice(&config.private_key);
        let key = SigningKey::from_bytes(&seed);
        let pubkey = crypto::verifying_key_base64(&key);

        let storage = Storage::open(&config.data_dir)?;
        let normalized_server = config.server_url.trim_end_matches('/');
        let existing = storage.load_identity()?;
        if let Some(existing) = existing.as_ref() {
            if existing.pubkey != pubkey {
                return Err(CoreError::InvalidArgument(
                    "注入的私钥与本地身份公钥不匹配".into(),
                ));
            }
        }
        // 登录导入的身份可能与本机旧 SQLite 不同：设备 ID 不一致就丢弃旧身份。
        let existing = existing.filter(|item| item.device_id == config.device_id);
        // 服务端地址变化时丢弃旧服务器的名册，避免两台服务器的设备混在一起。
        let server_changed = existing
            .as_ref()
            .is_some_and(|item| item.server_url != normalized_server);
        if server_changed {
            storage.clear_peers()?;
        }

        let mut identity = existing.unwrap_or_else(|| IdentityInfo {
            device_id: config.device_id.clone(),
            group_id: String::new(),
            name: config.name.clone(),
            platform: config.platform.clone(),
            pubkey: pubkey.clone(),
            cert_fp: None,
            server_url: config.server_url.clone(),
            roster_version: 0,
            status: "unregistered".into(),
        });
        identity.pubkey = pubkey;
        identity.server_url = normalized_server.to_string();
        if server_changed {
            // 让新服务器在 WSS 鉴权时下发完整名册。
            identity.roster_version = 0;
        }
        if identity.name.is_empty() {
            identity.name = config.name.clone();
        }
        if identity.platform.is_empty() {
            identity.platform = config.platform.clone();
        }

        // 证书：仅本地文件（0600），私钥不写 SQLite
        if identity.cert_fp.is_none() {
            let material = crypto::generate_self_signed_cert(vec![
                "lanpulse.local".to_string(),
                "localhost".to_string(),
            ])?;
            let cert_dir = std::path::Path::new(&config.data_dir).join("certs");
            std::fs::create_dir_all(&cert_dir)
                .map_err(|e| CoreError::Storage(format!("创建证书目录失败：{e}")))?;
            let cert_path = cert_dir.join("lanpulse-cert.pem");
            let key_path = cert_dir.join("lanpulse-key.pem");
            std::fs::write(&cert_path, &material.cert_pem)
                .map_err(|e| CoreError::Storage(format!("写入证书失败：{e}")))?;
            std::fs::write(&key_path, &material.key_pem)
                .map_err(|e| CoreError::Storage(format!("写入证书私钥失败：{e}")))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600));
            }
            identity.cert_fp = Some(material.cert_fp);
        }

        storage.save_identity(&identity)?;
        let revoked = identity.status == "revoked";
        let api = Arc::new(ApiClient::new(
            &identity.server_url,
            &identity.device_id,
            key.clone(),
        )?);
        let (events, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        let storage = Arc::new(StdMutex::new(storage));
        let transfers = Arc::new(TransferManager::new(
            identity.device_id.clone(),
            Arc::clone(&api),
            Arc::clone(&storage),
            events.clone(),
        ));
        let cert_dir = std::path::Path::new(&config.data_dir).join("certs");
        let lan = Arc::new(crate::lan::LanManager::new(
            &identity.device_id,
            &identity.group_id,
            identity.cert_fp.as_deref().unwrap_or_default(),
            key.clone(),
            &cert_dir.join("lanpulse-cert.pem").to_string_lossy(),
            &cert_dir.join("lanpulse-key.pem").to_string_lossy(),
            Arc::clone(&storage),
            Arc::clone(&transfers),
            events.clone(),
            120_000,
        ));
        // 集成测试/排障时可临时关闭局域网直连，强制全部走 COS 中转。
        let lan_disabled = std::env::var("LANPULSE_DISABLE_LAN")
            .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        if !lan_disabled {
            if let Err(error) = lan.start().await {
                tracing::warn!(%error, "局域网服务启动失败");
            }
        }

        Ok(Self {
            identity: RwLock::new(identity),
            key,
            storage,
            api,
            events,
            transfers,
            lan,
            ws_out: Mutex::new(None),
            ws_cancel: Mutex::new(None),
            ws_task: Mutex::new(None),
            revoked: AtomicBool::new(revoked),
        })
    }

    pub async fn identity_info(&self) -> IdentityInfo {
        self.identity.read().await.clone()
    }

    fn storage(&self) -> std::sync::MutexGuard<'_, Storage> {
        self.storage.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn subscribe(&self) -> broadcast::Receiver<CoreEvent> {
        self.events.subscribe()
    }

    fn emit(&self, event: CoreEvent) {
        let _ = self.events.send(event);
    }

    async fn persist_identity(&self, identity: &IdentityInfo) -> Result<(), CoreError> {
        let saved = self.storage().save_identity(identity);
        *self.identity.write().await = identity.clone();
        saved
    }

    async fn mark_revoked(&self) {
        self.revoked.store(true, Ordering::SeqCst);
        let mut identity = self.identity.write().await.clone();
        if identity.status != "revoked" {
            identity.status = "revoked".into();
            let _ = self.storage().set_identity_status("revoked");
            *self.identity.write().await = identity;
        }
    }

    /// 首次注册（消费一次 deploy_secret）。
    pub async fn register(&self, deploy_secret: &str) -> Result<IdentityInfo, CoreError> {
        if deploy_secret.is_empty() {
            return Err(CoreError::InvalidArgument("deploy_secret 不能为空".into()));
        }
        let identity = self.identity.read().await.clone();
        let timestamp = crypto::now_ms();
        let timestamp_text = timestamp.to_string();
        let nonce = crypto::new_nonce();
        let proof = sign_register_proof(
            &self.key,
            &identity.device_id,
            &identity.pubkey,
            &timestamp_text,
            &nonce,
        );
        let data = self
            .api
            .register(
                &identity,
                deploy_secret,
                timestamp,
                &nonce,
                &proof,
                identity.cert_fp.as_deref(),
            )
            .await?;
        let group_id = data["group_id"]
            .as_str()
            .ok_or_else(|| CoreError::Protocol("注册响应缺少 group_id".into()))?
            .to_string();
        let roster_version = data["roster_version"]
            .as_u64()
            .ok_or_else(|| CoreError::Protocol("注册响应缺少 roster_version".into()))?;

        let mut next = identity.clone();
        next.group_id = group_id;
        next.roster_version = roster_version;
        next.status = "active".into();
        self.persist_identity(&next).await?;

        // 注册响应只含版本号、不含名册内容，且本地版本已等于服务端版本，
        // 增量接口会返回 changed:false。因此显式用 since_version=0 拉一次完整名册。
        match self.api.get_devices(0).await {
            Ok(data) => {
                if let Err(error) = self.apply_roster(&data).await {
                    tracing::warn!(%error, "注册后写入初始名册失败");
                }
            }
            Err(error) => tracing::warn!(%error, "注册后拉取初始名册失败"),
        }
        Ok(next)
    }

    /// 拉取名册（增量）；本地版本落后时写入 SQLite 并广播事件。
    pub async fn sync_roster(&self) -> Result<Vec<PeerDevice>, CoreError> {
        if self.revoked.load(Ordering::SeqCst) {
            return Err(CoreError::Revoked);
        }
        let identity = self.identity.read().await.clone();
        let data = match self.api.get_devices(identity.roster_version).await {
            Ok(data) => data,
            Err(error) if error.is_revoked() => {
                self.mark_revoked().await;
                return Err(CoreError::Revoked);
            }
            Err(error) => return Err(error),
        };
        if data["changed"].as_bool().unwrap_or(false) {
            self.apply_roster(&data).await
        } else {
            self.storage().list_peers()
        }
    }

    /// 登录已有设备：用本机私钥取回服务端分组/名册，不重新注册。
    pub async fn login(&self) -> Result<IdentityInfo, CoreError> {
        let data = match self.api.get_self().await {
            Ok(data) => data,
            Err(error) if error.is_revoked() => {
                self.mark_revoked().await;
                return Err(CoreError::Revoked);
            }
            Err(error) => return Err(error),
        };
        let device = &data["device"];
        {
            let mut identity = self.identity.write().await;
            if let Some(group_id) = device["group_id"].as_str() {
                identity.group_id = group_id.to_string();
            }
            if let Some(name) = device["name"].as_str() {
                identity.name = name.to_string();
            }
            if let Some(platform) = device["platform"].as_str() {
                identity.platform = platform.to_string();
            }
            if let Some(status) = device["status"].as_str() {
                identity.status = status.to_string();
            }
            identity.roster_version = data["roster_version"]
                .as_u64()
                .unwrap_or(identity.roster_version);
        }
        {
            let current = self.identity.read().await.clone();
            self.storage().save_identity(&current)?;
        }
        self.revoked.store(false, Ordering::SeqCst);
        let roster = self.api.get_devices(0).await?;
        let _ = self.apply_roster(&roster).await?;
        if let Err(error) = self.sync_chat_messages().await {
            tracing::warn!(%error, "登录后追平消息失败");
        }
        Ok(self.identity.read().await.clone())
    }

    /// 把服务端名册响应写入 SQLite 并广播 `RosterUpdated`（调用方保证 devices 存在）。
    async fn apply_roster(&self, data: &Value) -> Result<Vec<PeerDevice>, CoreError> {
        let server_version = data["roster_version"].as_u64().unwrap_or_else(|| 0);
        let peers: Vec<PeerDevice> = data["devices"]
            .as_array()
            .map(|items| items.iter().filter_map(parse_peer).collect())
            .unwrap_or_default();
        self.storage().upsert_peers(&peers)?;
        self.storage().set_roster_version(server_version)?;
        {
            let mut current = self.identity.write().await;
            current.roster_version = server_version;
        }
        let snapshot = self.identity.read().await.clone();
        self.storage().save_identity(&snapshot)?;
        self.emit(CoreEvent::RosterUpdated {
            roster_version: server_version,
            devices: peers.clone(),
        });
        self.lan.trigger_discovery();
        Ok(peers)
    }

    pub async fn list_local_peers(&self) -> Result<Vec<PeerDevice>, CoreError> {
        Ok(self.storage().list_peers()?)
    }

    /// 吊销同组设备；服务端会实时踢下线并广播。
    pub async fn revoke_device(&self, target_device_id: &str) -> Result<(), CoreError> {
        if target_device_id == self.identity.read().await.device_id {
            return Err(CoreError::InvalidArgument("不能吊销本机".into()));
        }
        self.api.revoke(target_device_id).await?;
        let _ = self.storage().set_peer_status(target_device_id, "revoked");
        Ok(())
    }

    /// 上报内网候选地址与证书指纹（Phase 3 预埋接口）。
    pub async fn update_endpoints(
        &self,
        cert_fp: Option<&str>,
        endpoints: &[crate::models::LanEndpoint],
    ) -> Result<(), CoreError> {
        self.api.put_endpoints(cert_fp, endpoints).await?;
        Ok(())
    }

    // ===== Phase 2：COS 传输入口（供 FRB 层与测试使用）=====

    pub fn transfer_manager(&self) -> &TransferManager {
        &self.transfers
    }

    pub async fn send_file(
        self: &Arc<Self>,
        to_device_id: &str,
        local_path: &str,
        cleanup_source: bool,
    ) -> Result<TransferTaskInfo, CoreError> {
        if self.lan.route(to_device_id).await.is_some() {
            match self
                .lan
                .send_file(to_device_id, local_path, cleanup_source)
                .await
            {
                Ok(task) => return Ok(task),
                Err(error) => {
                    tracing::warn!(%error, "局域网发送失败，回退 COS");
                }
            }
        }
        self.transfers
            .send_file(to_device_id, local_path, cleanup_source)
            .await
    }

    /// 群发文件到同组全部设备：上传 `to="*"` 的 COS 任务，完成后写一条
    /// `group:<gid>` 消息；接收设备通过消息系统领取。
    pub async fn send_broadcast_file(
        self: &Arc<Self>,
        local_path: &str,
        ttl_hours: u32,
        cleanup_source: bool,
    ) -> Result<TransferTaskInfo, CoreError> {
        if !(1..=720).contains(&ttl_hours) {
            return Err(CoreError::InvalidArgument(
                "群发保留时长需为 1~720 小时".into(),
            ));
        }
        let identity = self.identity.read().await.clone();
        if identity.status != "active" {
            return Err(CoreError::InvalidArgument("设备尚未注册/已吊销".into()));
        }
        if identity.group_id.is_empty() {
            return Err(CoreError::InvalidArgument("尚未加入分组".into()));
        }
        self.transfers
            .set_conversation_id(Some(format!("group:{}", identity.group_id)));
        self.transfers
            .send_broadcast_file(ttl_hours, local_path, cleanup_source)
            .await
    }

    pub async fn accept_file(
        self: &Arc<Self>,
        task_id: &str,
        save_dir: &str,
    ) -> Result<TransferTaskInfo, CoreError> {
        let task = self
            .transfers
            .get(task_id)?
            .ok_or_else(|| CoreError::InvalidArgument("本地没有该任务，请先同步待收列表".into()))?;
        if task.transport == "lan" {
            self.lan.accept_file(&task, save_dir).await
        } else {
            self.transfers.accept_file(task_id, save_dir).await
        }
    }

    pub async fn pause_transfer(self: &Arc<Self>, task_id: &str) -> Result<(), CoreError> {
        self.transfers.pause(task_id).await
    }

    pub async fn resume_transfer(self: &Arc<Self>, task_id: &str) -> Result<(), CoreError> {
        self.transfers.resume(task_id).await
    }

    pub async fn cancel_transfer(self: &Arc<Self>, task_id: &str) -> Result<(), CoreError> {
        self.transfers.cancel(task_id).await
    }

    pub fn trigger_lan_discovery(&self) {
        self.lan.trigger_discovery();
    }

    pub async fn peer_routes(&self) -> Vec<crate::models::PeerRouteInfo> {
        self.lan.routes().await
    }

    pub async fn sync_incoming_transfers(&self) -> Result<Vec<TransferTaskInfo>, CoreError> {
        self.lan.trigger_discovery();
        self.transfers.sync_incoming().await
    }

    pub fn list_transfers(&self) -> Result<Vec<TransferTaskInfo>, CoreError> {
        self.transfers.list()
    }

    /// 建立 WSS 长连接（立即返回，连接结果通过事件推送）。
    pub async fn connect_ws(self: &Arc<Self>) -> Result<(), CoreError> {
        if self.revoked.load(Ordering::SeqCst) {
            return Err(CoreError::Revoked);
        }
        {
            let guard = self.ws_cancel.lock().await;
            if guard.is_some() {
                return Ok(());
            }
        }
        let (cancel_tx, cancel_rx) = watch::channel(false);
        *self.ws_cancel.lock().await = Some(cancel_tx);
        let core = Arc::clone(self);
        let task = tokio::spawn(async move {
            core.ws_loop(cancel_rx).await;
        });
        *self.ws_task.lock().await = Some(task);
        Ok(())
    }

    /// 主动断开（取消重连，不注销身份）。
    pub async fn disconnect_ws(&self) -> Result<(), CoreError> {
        if let Some(cancel) = self.ws_cancel.lock().await.take() {
            let _ = cancel.send(true);
        }
        if let Some(task) = self.ws_task.lock().await.take() {
            task.abort();
        }
        *self.ws_out.lock().await = None;
        self.emit(CoreEvent::WsStateChanged(WsState::Disconnected));
        Ok(())
    }

    /// 发送业务信令 Envelope；返回消息 id。
    pub async fn send_envelope(
        &self,
        to: &str,
        msg_type: &str,
        payload: Value,
        ttl_ms: u64,
    ) -> Result<String, CoreError> {
        let sender = self
            .ws_out
            .lock()
            .await
            .clone()
            .ok_or(CoreError::NotConnected)?;
        let from = self.identity.read().await.device_id.clone();
        let id = uuid::Uuid::new_v4().to_string();
        let frame = json!({
            "id": id,
            "type": msg_type,
            "from": from,
            "to": to,
            "ts": crypto::now_ms(),
            "ttl_ms": ttl_ms,
            "payload": payload,
        });
        sender
            .send(Message::text(frame.to_string()))
            .await
            .map_err(|_| CoreError::NotConnected)?;
        Ok(id)
    }

    async fn ws_loop(self: Arc<Self>, mut cancel: watch::Receiver<bool>) {
        let mut attempt = 0usize;
        let mut ended_revoked = false;
        loop {
            if *cancel.borrow() {
                break;
            }
            let started = std::time::Instant::now();
            let end = self.ws_session(&mut cancel).await;
            match end {
                SessionEnd::Revoked => {
                    ended_revoked = true;
                    self.mark_revoked().await;
                    self.emit(CoreEvent::WsStateChanged(WsState::Revoked));
                    break;
                }
                SessionEnd::Cancelled | SessionEnd::AuthFailed => break,
                SessionEnd::Closed => {
                    if *cancel.borrow() {
                        break;
                    }
                    if started.elapsed() >= Duration::from_secs(30) {
                        attempt = 0;
                    }
                    self.emit(CoreEvent::WsStateChanged(WsState::Reconnecting));
                    let delay = WS_BACKOFF_MS[attempt.min(WS_BACKOFF_MS.len() - 1)];
                    attempt += 1;
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_millis(delay)) => {}
                        _ = cancel.changed() => break,
                    }
                }
            }
        }
        // 被吊销时保留 Revoked，不能再被 Disconnected 覆盖（否则 Flutter 会误判为可重连）。
        if !ended_revoked && !self.revoked.load(Ordering::SeqCst) {
            self.emit(CoreEvent::WsStateChanged(WsState::Disconnected));
        }
        *self.ws_cancel.lock().await = None;
        *self.ws_out.lock().await = None;
    }

    fn auth_frame(&self, identity: &IdentityInfo) -> Value {
        let timestamp = crypto::now_ms();
        let timestamp_text = timestamp.to_string();
        let nonce = crypto::new_nonce();
        let signature = crypto::sign_base64(
            &self.key,
            &crypto::build_ws_auth_signing_string(
                &identity.device_id,
                &timestamp_text,
                &nonce,
                identity.roster_version,
            ),
        );
        json!({
            "type": "auth",
            "device_id": identity.device_id,
            "timestamp": timestamp,
            "nonce": nonce,
            "roster_version": identity.roster_version,
            "signature": signature,
        })
    }

    async fn ws_session(&self, cancel: &mut watch::Receiver<bool>) -> SessionEnd {
        let identity = self.identity.read().await.clone();
        let url = match ws_url(&identity.server_url) {
            Ok(url) => url,
            Err(error) => {
                tracing::warn!(%error, "无法由 server_url 推导 WSS 地址");
                return SessionEnd::Closed;
            }
        };
        let stream = match tokio_tungstenite::connect_async(&url).await {
            Ok((stream, _)) => stream,
            Err(error) => {
                tracing::debug!(%error, %url, "WSS 连接失败");
                return SessionEnd::Closed;
            }
        };
        let (mut write, mut read) = stream.split();
        if write
            .send(Message::text(self.auth_frame(&identity).to_string()))
            .await
            .is_err()
        {
            return SessionEnd::Closed;
        }

        // 鉴权阶段：5s 内必须收到 auth_ok
        let deadline = tokio::time::sleep(WS_AUTH_TIMEOUT);
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                _ = &mut deadline => {
                    let _ = write.send(Message::Close(None)).await;
                    tracing::warn!("WSS 鉴权超时");
                    return SessionEnd::AuthFailed;
                }
                _ = cancel.changed() => return SessionEnd::Cancelled,
                item = read.next() => match item {
                    Some(Ok(Message::Text(text))) => {
                        let value: Value = match serde_json::from_str(text.as_str()) {
                            Ok(value) => value,
                            Err(_) => continue,
                        };
                        match value["type"].as_str() {
                            Some("auth_ok") => {
                                // auth_ok 带初始在线集合；后上线设备必须据此刷新，
                                // 否则已在线、但本地名册未标记的成员会显示为离线。
                                if let Some(items) = value["online_device_ids"].as_array() {
                                    for id in items.iter().filter_map(|id| id.as_str()) {
                                        if id != identity.device_id {
                                            self.emit(CoreEvent::PresenceChanged {
                                                device_id: id.to_string(),
                                                online: true,
                                            });
                                        }
                                    }
                                }
                                break;
                            }
                            Some("auth_error") => {
                                // 服务端对已吊销设备先发 auth_error(DEVICE_REVOKED) 再 Close 4003；
                                // 必须落盘吊销状态，不能当成普通鉴权失败直接重连。
                                if value["code"].as_str() == Some("DEVICE_REVOKED") {
                                    return SessionEnd::Revoked;
                                }
                                tracing::warn!(code = %value["code"], "WSS 鉴权失败");
                                return SessionEnd::AuthFailed;
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(Message::Close(frame))) => {
                        let code = close_code(frame.as_ref());
                        return if code == Some(4003) { SessionEnd::Revoked } else { SessionEnd::AuthFailed };
                    }
                    Some(Ok(_)) => {}
                    Some(Err(_)) | None => return SessionEnd::Closed,
                },
            }
        }

        // 写半部交给独立任务，读循环只处理入站帧。
        // 先挂上 ws_out 再发 Connected，保证监听者收到 Connected 后能立即发送。
        let (out_tx, mut out_rx) = mpsc::channel::<Message>(64);
        *self.ws_out.lock().await = Some(out_tx);
        let writer = tokio::spawn(async move {
            while let Some(message) = out_rx.recv().await {
                let closing = message.is_close();
                if write.send(message).await.is_err() || closing {
                    break;
                }
            }
        });
        // 先公布局域网候选地址，再通知已连接，确保对端同步到新端口。
        let endpoints = crate::lan::discovery::lan_endpoints(self.lan.port());
        if !endpoints.is_empty() {
            let cert_fp = identity.cert_fp.as_deref();
            if let Err(error) = self.api.put_endpoints(cert_fp, &endpoints).await {
                tracing::warn!(%error, "公布局域网地址失败");
            }
        }
        self.emit(CoreEvent::WsStateChanged(WsState::Connected));
        self.lan.trigger_discovery();
        // 上线后拉取待收队列（离线期间的文件提议）；限定 10s，避免阻塞读循环太久。
        match tokio::time::timeout(Duration::from_secs(10), self.transfers.sync_incoming()).await {
            Ok(Err(error)) => tracing::warn!(%error, "同步待收传输任务失败"),
            Err(_) => tracing::warn!("同步待收传输任务超时"),
            Ok(Ok(_)) => {}
        }
        match tokio::time::timeout(Duration::from_secs(10), self.sync_chat_messages()).await {
            Ok(Err(error)) => tracing::warn!(%error, "上线后追平消息失败"),
            Err(_) => tracing::warn!("上线后追平消息超时"),
            Ok(Ok(_)) => {}
        }

        let mut end = SessionEnd::Closed;
        // 客户端 30s 心跳：服务端只做 90s 入站超时，不主动 ping，必须由客户端刷新。
        let mut heartbeat = tokio::time::interval(heartbeat_interval());
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        heartbeat.tick().await; // 丢弃立即触发的首帧，首跳从完整间隔后开始
        loop {
            tokio::select! {
                _ = heartbeat.tick() => {
                    let frame = json!({ "type": "ping", "ts": crypto::now_ms() });
                    let sender = self.ws_out.lock().await.clone();
                    match sender {
                        Some(tx) => {
                            if tx.send(Message::text(frame.to_string())).await.is_err() {
                                break;
                            }
                        }
                        None => break,
                    }
                }
                _ = cancel.changed() => {
                    if let Some(tx) = self.ws_out.lock().await.as_ref() {
                        let _ = tx.send(Message::Close(None)).await;
                    }
                    end = SessionEnd::Cancelled;
                    break;
                }
                item = tokio::time::timeout(WS_IDLE_TIMEOUT, read.next()) => match item {
                    Err(_) => {
                        tracing::warn!("WSS 超过 90s 未收到任何帧，触发重连");
                        break;
                    }
                    Ok(None) => break,
                    Ok(Some(Err(error))) => {
                        tracing::debug!(%error, "WSS 读错误");
                        break;
                    }
                    Ok(Some(Ok(message))) => match message {
                        Message::Text(text) => self.handle_frame(text.as_str()).await,
                        Message::Ping(data) => {
                            if let Some(tx) = self.ws_out.lock().await.as_ref() {
                                let _ = tx.send(Message::Pong(data)).await;
                            }
                        }
                        Message::Close(frame) => {
                            if close_code(frame.as_ref()) == Some(4003) {
                                end = SessionEnd::Revoked;
                            }
                            break;
                        }
                        _ => {}
                    },
                }
            }
        }
        writer.abort();
        *self.ws_out.lock().await = None;
        end
    }

    async fn handle_frame(&self, text: &str) {
        let value: Value = match serde_json::from_str(text) {
            Ok(value) => value,
            Err(error) => {
                tracing::debug!(%error, "忽略无法解析的 WSS 帧");
                return;
            }
        };
        match value["type"].as_str() {
            Some("roster_sync") => {
                let payload = &value["payload"];
                let version = payload["roster_version"]
                    .as_u64()
                    .or_else(|| value["roster_version"].as_u64())
                    .unwrap_or(0);
                let peers: Vec<PeerDevice> = payload["devices"]
                    .as_array()
                    .map(|items| items.iter().filter_map(parse_peer).collect())
                    .unwrap_or_default();
                if let Err(error) = self.storage().upsert_peers(&peers) {
                    tracing::error!(%error, "写入 roster_sync 失败");
                }
                let _ = self.storage().set_roster_version(version);
                {
                    let mut identity = self.identity.write().await;
                    identity.roster_version = version;
                }
                let snapshot = self.identity.read().await.clone();
                let _ = self.storage().save_identity(&snapshot);
                self.emit(CoreEvent::RosterUpdated {
                    roster_version: version,
                    devices: peers,
                });
            }
            Some("presence_update") => {
                if let (Some(device_id), Some(online)) =
                    (value["device_id"].as_str(), value["online"].as_bool())
                {
                    self.emit(CoreEvent::PresenceChanged {
                        device_id: device_id.to_string(),
                        online,
                    });
                }
            }
            Some("device_revoked") => {
                let device_id = value["payload"]["device_id"]
                    .as_str()
                    .or_else(|| value["device_id"].as_str())
                    .unwrap_or_default()
                    .to_string();
                let roster_version = value["payload"]["roster_version"]
                    .as_u64()
                    .or_else(|| value["roster_version"].as_u64())
                    .unwrap_or(0);
                if !device_id.is_empty() {
                    let _ = self.storage().set_peer_status(&device_id, "revoked");
                    self.lan.on_device_revoked(&device_id).await;
                }
                self.emit(CoreEvent::DeviceRevoked {
                    device_id,
                    roster_version,
                });
            }
            Some("delivery_error") => {
                self.emit(CoreEvent::DeliveryFailed {
                    ref_id: value["ref_id"].as_str().unwrap_or_default().to_string(),
                    reason: value["reason"].as_str().unwrap_or_default().to_string(),
                });
            }
            Some("file_offer") => {
                if let Err(error) = self.transfers.on_file_offer(&value["payload"]) {
                    tracing::warn!(%error, "处理 file_offer 失败");
                }
            }
            Some("file_cancel") => self.transfers.on_file_cancel(&value["payload"]),
            Some("file_completed") => self.transfers.on_file_completed(&value["payload"]),
            Some("chat_message") => {
                let payload = &value["payload"];
                if let Some(message) = ChatMessageInfo::from_server(payload) {
                    let is_new = self
                        .storage()
                        .has_chat_message(&message.msg_id)
                        .map(|exists| !exists)
                        .unwrap_or(true);
                    if let Err(error) = self.storage().upsert_chat_message(&message) {
                        tracing::warn!(%error, "写入实时消息失败");
                    }
                    let _ = self.storage().set_chat_last_seq(message.seq);
                    if is_new {
                        self.emit(CoreEvent::ChatMessageReceived {
                            message,
                            is_realtime: true,
                        });
                    }
                }
            }
            Some("lan_endpoints_update") => {
                let payload = &value["payload"];
                let peer_id = payload["device_id"].as_str().unwrap_or_default();
                // 注意：不要把 self.storage() 作为 match  scrutinee——guard 会活到整个
                // match 结束，分支里再取一次会自锁。先取出 owned 值再处理。
                let existing = self.storage().find_peer(peer_id).ok().flatten();
                if let Some(mut peer) = existing {
                    if let Some(fp) = payload["cert_fp"].as_str() {
                        peer.cert_fp = Some(fp.to_string());
                    }
                    peer.lan_endpoints = serde_json::from_value(payload["lan_endpoints"].clone())
                        .unwrap_or_default();
                    peer.updated_at = crate::crypto::now_ms();
                    if let Err(error) = self.storage().upsert_peers(&[peer]) {
                        tracing::warn!(%error, "更新对端局域网地址失败");
                    }
                    self.lan.trigger_discovery();
                }
            }
            Some("error") => {
                tracing::warn!(code = %value["code"], message = %value["message"], "WSS 服务端错误帧");
            }
            _ => {
                // 服务端“原样转发”业务信令：type 即业务消息类型，不是 "envelope"。
                if value["id"].is_string()
                    && value["from"].is_string()
                    && value["payload"].is_object()
                {
                    self.emit(CoreEvent::PeerMessageReceived {
                        from: value["from"].as_str().unwrap_or_default().to_string(),
                        msg_type: value["type"].as_str().unwrap_or_default().to_string(),
                        payload: value["payload"].clone(),
                        ts: value["ts"].as_i64().unwrap_or_default(),
                    });
                }
            }
        }
    }
    // ---------- P4 聊天消息与附件 ----------

    /// 循环追平服务端消息，直到 `has_more=false`。已存在的消息不会重复发事件。
    pub async fn sync_chat_messages(&self) -> Result<u32, CoreError> {
        if self.revoked.load(Ordering::SeqCst) {
            return Err(CoreError::Revoked);
        }
        let mut applied = 0u32;
        for _ in 0..100 {
            let after = self.storage().get_chat_last_seq()?;
            let data = self.api.list_messages(after, 100).await?;
            let items = data["items"].as_array().cloned().unwrap_or_default();
            let latest = data["latest_seq"].as_u64().unwrap_or(after);
            let mut page_max = after;
            for item in &items {
                let Some(message) = ChatMessageInfo::from_server(item) else {
                    continue;
                };
                let is_new = !self.storage().has_chat_message(&message.msg_id)?;
                page_max = page_max.max(message.seq);
                self.storage().upsert_chat_message(&message)?;
                if is_new {
                    applied += 1;
                    self.emit(CoreEvent::ChatMessageReceived {
                        message,
                        is_realtime: false,
                    });
                }
            }
            let next = latest.max(page_max);
            if next > after {
                self.storage().set_chat_last_seq(next)?;
            }
            if !data["has_more"].as_bool().unwrap_or(false) || items.is_empty() {
                break;
            }
        }
        Ok(applied)
    }

    /// 发送文本/链接/普通消息；本地先落发送中记录，失败保留可重试。
    #[allow(clippy::too_many_arguments)]
    pub async fn send_chat_message(
        &self,
        conversation_id: &str,
        to_device_id: &str,
        kind: &str,
        content: &str,
        url: Option<&str>,
        title: Option<&str>,
        open_action: bool,
    ) -> Result<ChatMessageInfo, CoreError> {
        if content.trim().is_empty() {
            return Err(CoreError::InvalidArgument("消息内容不能为空".into()));
        }
        if !matches!(kind, "text" | "link" | "image" | "file" | "control") {
            return Err(CoreError::InvalidArgument("不支持的消息类型".into()));
        }
        if kind == "control" && content != "lock" {
            return Err(CoreError::InvalidArgument("control 消息只支持 lock".into()));
        }
        let identity = self.identity.read().await.clone();
        let msg_id = uuid::Uuid::new_v4().to_string();
        let now = crypto::now_ms();
        let mut local = ChatMessageInfo {
            msg_id: msg_id.clone(),
            seq: 0,
            conversation_id: conversation_id.to_string(),
            from_device_id: identity.device_id.clone(),
            to_device_id: to_device_id.to_string(),
            kind: kind.to_string(),
            content: content.to_string(),
            url: url.map(str::to_string),
            title: title.map(str::to_string),
            open_action,
            task_id: None,
            meta_json: "{}".into(),
            local_path: None,
            download_status: "none".into(),
            status: "sending".into(),
            auto_opened: false,
            created_at: now,
            read: true,
            error_message: None,
        };
        self.storage().upsert_chat_message(&local)?;
        match self
            .api
            .send_message(
                &msg_id,
                conversation_id,
                to_device_id,
                kind,
                content,
                url,
                title,
                open_action,
                None,
                None,
            )
            .await
        {
            Ok(data) => {
                local.seq = data["seq"].as_u64().unwrap_or(0);
                local.created_at = data["created_at"].as_i64().unwrap_or(now);
                local.status = "sent".into();
                self.storage().upsert_chat_message(&local)?;
                self.storage().set_chat_last_seq(local.seq)?;
                self.emit(CoreEvent::ChatMessageReceived {
                    message: local.clone(),
                    is_realtime: false,
                });
                Ok(local)
            }
            Err(error) => {
                local.status = "failed".into();
                local.error_message = Some(error.to_string());
                self.storage().upsert_chat_message(&local)?;
                self.emit(CoreEvent::ChatMessageReceived {
                    message: local,
                    is_realtime: false,
                });
                Err(error)
            }
        }
    }

    /// 上传并发送图片/文件消息；消息在附件上传完成后自动写入。
    pub async fn send_chat_attachment(
        self: &Arc<Self>,
        conversation_id: &str,
        to_device_id: &str,
        local_path: &str,
        ttl_hours: Option<u32>,
        cleanup_source: bool,
    ) -> Result<TransferTaskInfo, CoreError> {
        let identity = self.identity.read().await;
        if identity.status != "active" {
            return Err(CoreError::InvalidArgument("设备未注册或已吊销".into()));
        }
        drop(identity);
        self.transfers
            .set_conversation_id(Some(conversation_id.to_string()));
        if to_device_id == "*" {
            let ttl = ttl_hours.unwrap_or(24);
            self.transfers
                .send_broadcast_file(ttl, local_path, cleanup_source)
                .await
        } else {
            let task = self
                .transfers
                .send_file(to_device_id, local_path, cleanup_source)
                .await?;
            // 1v1 附件完成后补一条聊天消息；file_offer 仍负责接收端自动接收。
            let core = Arc::clone(self);
            let conversation = conversation_id.to_string();
            let to = to_device_id.to_string();
            let task_id = task.task_id.clone();
            tokio::spawn(async move {
                let started = Instant::now();
                loop {
                    tokio::time::sleep(Duration::from_millis(400)).await;
                    let Some(current) = core.transfers.get(&task_id).ok().flatten() else {
                        break;
                    };
                    if current.status == "done" {
                        if let Err(error) = core
                            .send_attachment_message(&conversation, &to, &current)
                            .await
                        {
                            tracing::warn!(%error, "1v1 附件消息写入失败");
                        }
                        break;
                    }
                    if matches!(current.status.as_str(), "failed" | "canceled" | "cancelled") {
                        break;
                    }
                    if started.elapsed() > Duration::from_secs(6 * 60 * 60) {
                        break;
                    }
                }
            });
            Ok(task)
        }
    }

    async fn send_attachment_message(
        &self,
        conversation_id: &str,
        to_device_id: &str,
        task: &TransferTaskInfo,
    ) -> Result<ChatMessageInfo, CoreError> {
        let identity = self.identity.read().await.clone();
        let msg_id = uuid::Uuid::new_v4().to_string();
        let now = crypto::now_ms();
        let meta_json = json!({
            "file_size": task.file_size,
            "file_sha256": task.file_sha256,
        })
        .to_string();
        let mut local = ChatMessageInfo {
            msg_id: msg_id.clone(),
            seq: 0,
            conversation_id: conversation_id.to_string(),
            from_device_id: identity.device_id.clone(),
            to_device_id: to_device_id.to_string(),
            kind: "file".into(),
            content: task.file_name.clone(),
            url: None,
            title: Some(task.file_name.clone()),
            open_action: false,
            task_id: Some(task.task_id.clone()),
            meta_json: meta_json.clone(),
            local_path: Some(task.local_path.clone()),
            download_status: "none".into(),
            status: "sending".into(),
            auto_opened: false,
            created_at: now,
            read: true,
            error_message: None,
        };
        self.storage().upsert_chat_message(&local)?;
        let data = self
            .api
            .send_message(
                &msg_id,
                conversation_id,
                to_device_id,
                "file",
                &task.file_name,
                None,
                Some(&task.file_name),
                false,
                Some(&task.task_id),
                serde_json::from_str(&local.meta_json).ok(),
            )
            .await?;
        local.seq = data["seq"].as_u64().unwrap_or(0);
        local.created_at = data["created_at"].as_i64().unwrap_or(now);
        local.status = "sent".into();
        self.storage().upsert_chat_message(&local)?;
        self.storage().set_chat_last_seq(local.seq)?;
        self.emit(CoreEvent::ChatMessageReceived {
            message: local.clone(),
            is_realtime: false,
        });
        Ok(local)
    }

    /// 下载聊天附件：把消息里的 COS 任务映射成本地接收任务并复用下载引擎。
    pub async fn download_chat_attachment(
        self: &Arc<Self>,
        msg_id: &str,
        save_dir: &str,
    ) -> Result<ChatMessageInfo, CoreError> {
        let message = self
            .storage()
            .get_chat_message(msg_id)?
            .ok_or_else(|| CoreError::InvalidArgument("消息不存在".into()))?;
        let task_id = message
            .task_id
            .clone()
            .ok_or_else(|| CoreError::InvalidArgument("该消息没有附件".into()))?;
        if message.download_status == "done" {
            return Ok(message);
        }
        if message.download_status == "downloading" {
            return Ok(message);
        }
        let info = match self.api.transfer_download_info(&task_id).await {
            Ok(info) => info,
            Err(error) => {
                let status = if error.to_string().contains("TASK_EXPIRED") {
                    "expired"
                } else {
                    "failed"
                };
                self.storage().update_chat_attachment(
                    msg_id,
                    status,
                    None,
                    Some(&error.to_string()),
                )?;
                self.emit(CoreEvent::ChatAttachmentStateChanged {
                    msg_id: msg_id.to_string(),
                    download_status: status.into(),
                    local_path: None,
                    error_message: Some(error.to_string()),
                });
                return Err(error);
            }
        };
        if !self.storage().get_transfer_task(&task_id)?.is_some() {
            let total_chunks =
                info.file_size
                    .div_ceil(crate::transfer::DOWNLOAD_CHUNK_SIZE) as u32;
            let now = crypto::now_ms();
            let task = TransferTaskInfo {
                task_id: task_id.clone(),
                direction: "recv".into(),
                peer_device_id: message.from_device_id.clone(),
                transport: "cos".into(),
                file_name: message
                    .title
                    .clone()
                    .unwrap_or_else(|| message.content.clone()),
                local_path: String::new(),
                temp_path: None,
                cleanup_source: 0,
                file_size: info.file_size,
                file_sha256: info.file_sha256.clone(),
                upload_mode: "single".into(),
                chunk_size: crate::transfer::DOWNLOAD_CHUNK_SIZE,
                total_chunks,
                done_bytes: 0,
                status: "ready".into(),
                error_message: None,
                created_at: now,
                updated_at: now,
            };
            self.storage().upsert_transfer_task(&task)?;
            self.storage().ensure_transfer_chunks(
                &task_id,
                task.chunk_size,
                task.total_chunks,
                task.file_size,
            )?;
        }
        self.storage()
            .update_chat_attachment(msg_id, "downloading", None, None)?;
        self.emit(CoreEvent::ChatAttachmentStateChanged {
            msg_id: msg_id.to_string(),
            download_status: "downloading".into(),
            local_path: None,
            error_message: None,
        });
        match self.transfers.accept_file(&task_id, save_dir).await {
            Ok(_) => {
                let core = Arc::clone(self);
                let id = msg_id.to_string();
                let task = task_id.clone();
                tokio::spawn(async move { core.watch_chat_attachment(id, task).await });
                Ok(self.storage().get_chat_message(msg_id)?.unwrap_or(message))
            }
            Err(error) => {
                self.storage().update_chat_attachment(
                    msg_id,
                    "failed",
                    None,
                    Some(&error.to_string()),
                )?;
                self.emit(CoreEvent::ChatAttachmentStateChanged {
                    msg_id: msg_id.to_string(),
                    download_status: "failed".into(),
                    local_path: None,
                    error_message: Some(error.to_string()),
                });
                Err(error)
            }
        }
    }

    async fn watch_chat_attachment(self: Arc<Self>, msg_id: String, task_id: String) {
        let started = Instant::now();
        loop {
            tokio::time::sleep(Duration::from_millis(350)).await;
            let Some(task) = self.transfers.get(&task_id).ok().flatten() else {
                break;
            };
            self.emit(CoreEvent::ChatAttachmentProgress {
                msg_id: msg_id.clone(),
                done_bytes: task.done_bytes,
                total_bytes: task.file_size,
            });
            match task.status.as_str() {
                "done" => {
                    let path = task.local_path.clone();
                    let _ =
                        self.storage()
                            .update_chat_attachment(&msg_id, "done", Some(&path), None);
                    self.emit(CoreEvent::ChatAttachmentStateChanged {
                        msg_id,
                        download_status: "done".into(),
                        local_path: Some(path),
                        error_message: None,
                    });
                    break;
                }
                "failed" | "canceled" | "cancelled" | "expired" => {
                    let status = if task.status == "expired" {
                        "expired"
                    } else {
                        "failed"
                    };
                    let _ = self.storage().update_chat_attachment(
                        &msg_id,
                        status,
                        None,
                        task.error_message.as_deref(),
                    );
                    self.emit(CoreEvent::ChatAttachmentStateChanged {
                        msg_id,
                        download_status: status.into(),
                        local_path: None,
                        error_message: task.error_message,
                    });
                    break;
                }
                _ => {}
            }
            if started.elapsed() > Duration::from_secs(6 * 60 * 60) {
                let _ = self.storage().update_chat_attachment(
                    &msg_id,
                    "failed",
                    None,
                    Some("下载超时"),
                );
                break;
            }
        }
    }

    pub fn list_chat_messages(
        &self,
        conversation_id: &str,
        limit: u32,
        before_seq: u64,
    ) -> Result<Vec<ChatMessageInfo>, CoreError> {
        Ok(self
            .storage()
            .list_chat_messages(conversation_id, limit, before_seq)?)
    }

    pub async fn list_chat_conversations(&self) -> Result<Vec<ChatConversationInfo>, CoreError> {
        let identity = self.identity.read().await.clone();
        let peers = self.storage().list_peers()?;
        let name_of = |device_id: &str| -> String {
            peers
                .iter()
                .find(|peer| peer.device_id == device_id)
                .map(|peer| peer.name.clone())
                .unwrap_or_else(|| device_id.to_string())
        };
        let rows = self
            .storage()
            .list_chat_conversations(&identity.device_id)?;
        let mut conversations = Vec::new();
        let mut has_group = false;
        for (conversation_id, latest, unread) in rows {
            let is_group = conversation_id == format!("group:{}", identity.group_id);
            let peer_device_id = if is_group {
                "*".to_string()
            } else if latest.from_device_id == identity.device_id {
                latest.to_device_id.clone()
            } else {
                latest.from_device_id.clone()
            };
            let title = if is_group {
                "全设备群（传输助手）".to_string()
            } else {
                name_of(&peer_device_id)
            };
            if is_group {
                has_group = true;
            }
            conversations.push(ChatConversationInfo {
                conversation_id,
                is_group,
                peer_device_id,
                title,
                unread_count: unread,
                updated_at: latest.created_at,
                last_message: Some(latest),
            });
        }
        if !has_group && identity.status == "active" && !identity.group_id.is_empty() {
            conversations.insert(
                0,
                ChatConversationInfo {
                    conversation_id: format!("group:{}", identity.group_id),
                    is_group: true,
                    peer_device_id: "*".into(),
                    title: "全设备群（传输助手）".into(),
                    unread_count: 0,
                    last_message: None,
                    updated_at: 0,
                },
            );
        }
        conversations.sort_by(|a, b| {
            b.is_group
                .cmp(&a.is_group)
                .then(b.updated_at.cmp(&a.updated_at))
        });
        Ok(conversations)
    }

    pub fn mark_conversation_read(&self, conversation_id: &str) -> Result<(), CoreError> {
        let device_id = self
            .storage()
            .load_identity()?
            .map(|identity| identity.device_id)
            .unwrap_or_default();
        self.storage()
            .mark_conversation_read(conversation_id, &device_id)
    }

    pub fn mark_message_auto_opened(&self, msg_id: &str) -> Result<(), CoreError> {
        self.storage().mark_message_auto_opened(msg_id)
    }
}
