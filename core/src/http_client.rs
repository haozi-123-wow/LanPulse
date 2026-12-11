use ed25519_dalek::SigningKey;
use serde_json::{json, Value};

use crate::crypto;
use crate::error::CoreError;
use crate::models::{IdentityInfo, LanEndpoint, PeerDevice};

/// 服务端 HTTP 客户端：负责统一签名、错误包解析。
pub struct ApiClient {
    base: String,
    http: reqwest::Client,
    device_id: String,
    key: SigningKey,
}

fn parse_error(status: u16, value: &Value) -> CoreError {
    let code = value["error"]["code"].as_str().unwrap_or("UNKNOWN");
    let message = value["error"]["message"]
        .as_str()
        .unwrap_or("服务端未提供错误信息");
    CoreError::server(status, code, message)
}

/// 把设备 JSON 转成 `PeerDevice`。
pub fn parse_peer(value: &Value) -> Option<PeerDevice> {
    Some(PeerDevice {
        device_id: value["device_id"].as_str()?.to_string(),
        name: value["name"].as_str()?.to_string(),
        platform: value["platform"].as_str().unwrap_or("").to_string(),
        pubkey: value["pubkey"].as_str()?.to_string(),
        cert_fp: value["cert_fp"].as_str().map(ToOwned::to_owned),
        capabilities: value["capabilities"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                    .collect()
            })
            .unwrap_or_default(),
        lan_endpoints: serde_json::from_value(value["lan_endpoints"].clone()).unwrap_or_default(),
        status: value["status"].as_str().unwrap_or("active").to_string(),
        updated_at: value["last_seen_at"]
            .as_i64()
            .unwrap_or_else(crypto::now_ms),
    })
}

impl ApiClient {
    pub fn new(base: &str, device_id: &str, key: SigningKey) -> Result<Self, CoreError> {
        let base = base.trim_end_matches('/').to_string();
        if !base.starts_with("http://") && !base.starts_with("https://") {
            return Err(CoreError::InvalidArgument(format!(
                "server_url 必须以 http:// 或 https:// 开头，收到：{base}"
            )));
        }
        // LanPulse 目标都是局域网/直连地址，避免系统代理把内网请求转发出错。
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .no_proxy()
            .build()?;
        Ok(Self {
            base,
            http,
            device_id: device_id.to_string(),
            key,
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base
    }

    /// 复用连接池直接访问预签名 COS URL。
    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    fn sign_headers(&self, method: &str, path: &str, body: &[u8]) -> (String, String, String) {
        let timestamp = crate::crypto::now_ms().to_string();
        let nonce = crypto::new_nonce();
        let signing_string =
            crypto::build_http_signing_string(method, path, &timestamp, &nonce, body);
        let signature = crypto::sign_base64(&self.key, &signing_string);
        (timestamp, nonce, signature)
    }

    pub async fn signed(
        &self,
        method: reqwest::Method,
        path_and_query: &str,
        body: Option<Value>,
    ) -> Result<Value, CoreError> {
        let has_body = body.is_some();
        let raw = body
            .map(|b| serde_json::to_vec(&b))
            .transpose()?
            .unwrap_or_default();
        let (timestamp, nonce, signature) =
            self.sign_headers(method.as_str(), path_and_query, &raw);

        let mut request = self
            .http
            .request(method.clone(), format!("{}{}", self.base, path_and_query))
            .header("x-device-id", &self.device_id)
            .header("x-timestamp", timestamp)
            .header("x-nonce", nonce)
            .header("x-signature", signature);
        if has_body {
            request = request.header("content-type", "application/json").body(raw);
        }
        let response = request.send().await?;
        let status = response.status().as_u16();
        let value: Value = response.json().await.map_err(|e| {
            CoreError::Protocol(format!("解析服务端响应失败（HTTP {status}）：{e}"))
        })?;
        if !(200..300).contains(&status) {
            return Err(parse_error(status, &value));
        }
        if value["ok"].as_bool() != Some(true) {
            return Err(parse_error(status, &value));
        }
        Ok(value.get("data").cloned().unwrap_or(Value::Null))
    }

    /// 注册：携带 `deploy_secret` 与私钥对注册原文的签名（无需已注册身份）。
    pub async fn register(
        &self,
        identity: &IdentityInfo,
        deploy_secret: &str,
        timestamp: i64,
        nonce: &str,
        proof_signature: &str,
        cert_fp: Option<&str>,
    ) -> Result<Value, CoreError> {
        let body = json!({
            "deploy_secret": deploy_secret,
            "device_id": identity.device_id,
            "name": identity.name,
            "platform": identity.platform,
            "pubkey": identity.pubkey,
            "cert_fp": cert_fp,
            "capabilities": ["file", "status_report"],
            "timestamp": timestamp,
            "nonce": nonce,
            "proof_signature": proof_signature,
        });
        // 注册请求不走鉴权头，直接用同一 HTTP 客户端发原始 JSON。
        let response = self
            .http
            .post(format!("{}/api/v1/devices/register", self.base))
            .header("content-type", "application/json")
            .body(serde_json::to_vec(&body)?)
            .send()
            .await?;
        let status = response.status().as_u16();
        let value: Value = response.json().await?;
        if !(200..300).contains(&status) || value["ok"].as_bool() != Some(true) {
            return Err(parse_error(status, &value));
        }
        Ok(value.get("data").cloned().unwrap_or(Value::Null))
    }

    pub async fn get_devices(&self, since_version: u64) -> Result<Value, CoreError> {
        self.signed(
            reqwest::Method::GET,
            &format!("/api/v1/devices?since_version={since_version}"),
            None,
        )
        .await
    }

    /// 取回当前设备在服务端的分组与名册版本（登录/重装后恢复）。
    pub async fn get_self(&self) -> Result<Value, CoreError> {
        self.signed(reqwest::Method::GET, "/api/v1/devices/me", None)
            .await
    }

    pub async fn revoke(&self, target_device_id: &str) -> Result<Value, CoreError> {
        self.signed(
            reqwest::Method::POST,
            &format!("/api/v1/devices/{target_device_id}/revoke"),
            Some(json!({})),
        )
        .await
    }

    // ===== Phase 2：COS 中转接口（全部 Ed25519 签名）=====

    pub async fn transfer_init(
        &self,
        to_device_id: &str,
        file_name: &str,
        file_size: u64,
        file_sha256: &str,
        ttl_hours: Option<u32>,
    ) -> Result<InitUploadResponse, CoreError> {
        let mut body = json!({
            "to_device_id": to_device_id,
            "file_name": file_name,
            "file_size": file_size,
            "file_sha256": file_sha256,
        });
        if let Some(hours) = ttl_hours {
            body["ttl_hours"] = json!(hours);
        }
        let data = self
            .signed(reqwest::Method::POST, "/api/v1/cos/upload/init", Some(body))
            .await?;
        serde_json::from_value(data)
            .map_err(|e| CoreError::Protocol(format!("init 响应格式错误：{e}")))
    }

    /// 发送聊天消息（P2 服务端 messages）。
    ///
    /// `msg_id` 由 Core 生成，便于本地先落“发送中”记录并用同名重试。
    #[allow(clippy::too_many_arguments)]
    pub async fn send_message(
        &self,
        msg_id: &str,
        conversation_id: &str,
        to_device_id: &str,
        kind: &str,
        content: &str,
        url: Option<&str>,
        title: Option<&str>,
        open_action: bool,
        task_id: Option<&str>,
        meta: Option<Value>,
    ) -> Result<Value, CoreError> {
        let mut body = json!({
            "msg_id": msg_id,
            "conversation_id": conversation_id,
            "to_device_id": to_device_id,
            "kind": kind,
            "content": content,
            "open_action": open_action,
        });
        if let Some(value) = url {
            body["url"] = json!(value);
        }
        if let Some(value) = task_id {
            body["task_id"] = json!(value);
        }
        if let Some(value) = title {
            body["title"] = json!(value);
        }
        if let Some(value) = meta {
            body["meta"] = value;
        }
        self.signed(reqwest::Method::POST, "/api/v1/messages", Some(body))
            .await
    }

    /// 增量拉取可见消息（群聊 + 私聊），按 seq 升序。
    pub async fn list_messages(&self, after_seq: u64, limit: u32) -> Result<Value, CoreError> {
        let path = format!(
            "/api/v1/messages?after_seq={after_seq}&limit={}",
            limit.clamp(1, 500)
        );
        self.signed(reqwest::Method::GET, &path, None).await
    }

    pub async fn transfer_parts(
        &self,
        task_id: &str,
        part_numbers: &[u32],
    ) -> Result<Vec<PartUrl>, CoreError> {
        let data = self
            .signed(
                reqwest::Method::POST,
                &format!("/api/v1/cos/upload/{task_id}/parts"),
                Some(json!({ "part_numbers": part_numbers })),
            )
            .await?;
        #[derive(serde::Deserialize)]
        struct PartsData {
            parts: Vec<PartUrl>,
        }
        let parsed: PartsData = serde_json::from_value(data)
            .map_err(|e| CoreError::Protocol(format!("parts 响应格式错误：{e}")))?;
        Ok(parsed.parts)
    }

    pub async fn transfer_complete(
        &self,
        task_id: &str,
        parts: &[(u32, String)],
    ) -> Result<(), CoreError> {
        let parts: Vec<Value> = parts
            .iter()
            .map(|(number, etag)| json!({ "part_number": number, "etag": etag }))
            .collect();
        self.signed(
            reqwest::Method::POST,
            &format!("/api/v1/cos/upload/{task_id}/complete"),
            Some(json!({ "parts": parts })),
        )
        .await?;
        Ok(())
    }

    pub async fn transfer_abort(&self, task_id: &str) -> Result<(), CoreError> {
        self.signed(
            reqwest::Method::POST,
            &format!("/api/v1/cos/tasks/{task_id}/abort"),
            Some(json!({})),
        )
        .await?;
        Ok(())
    }

    pub async fn transfer_download_info(&self, task_id: &str) -> Result<DownloadInfo, CoreError> {
        let data = self
            .signed(
                reqwest::Method::GET,
                &format!("/api/v1/cos/download/{task_id}"),
                None,
            )
            .await?;
        serde_json::from_value(data)
            .map_err(|e| CoreError::Protocol(format!("download 响应格式错误：{e}")))
    }

    pub async fn transfer_delete(&self, task_id: &str) -> Result<(), CoreError> {
        self.signed(
            reqwest::Method::DELETE,
            &format!("/api/v1/cos/tasks/{task_id}"),
            None,
        )
        .await?;
        Ok(())
    }

    /// 拉取服务端待收任务（离线追平）。
    pub async fn transfer_list_incoming(&self) -> Result<Vec<RemoteTask>, CoreError> {
        let data = self
            .signed(
                reqwest::Method::GET,
                "/api/v1/cos/tasks?direction=incoming&status=ready&limit=100",
                None,
            )
            .await?;
        #[derive(serde::Deserialize)]
        struct ListData {
            tasks: Vec<RemoteTask>,
        }
        let parsed: ListData = serde_json::from_value(data)
            .map_err(|e| CoreError::Protocol(format!("tasks 响应格式错误：{e}")))?;
        Ok(parsed.tasks)
    }

    pub async fn put_endpoints(
        &self,
        cert_fp: Option<&str>,
        endpoints: &[LanEndpoint],
    ) -> Result<Value, CoreError> {
        self.signed(
            reqwest::Method::PUT,
            "/api/v1/devices/me/endpoints",
            Some(json!({ "cert_fp": cert_fp, "lan_endpoints": endpoints })),
        )
        .await
    }
}

/// 注册原文的签名（供 Core 复用）。
pub fn sign_register_proof(
    key: &SigningKey,
    device_id: &str,
    pubkey: &str,
    timestamp: &str,
    nonce: &str,
) -> String {
    let message = crypto::build_register_signing_string(device_id, pubkey, timestamp, nonce);
    crypto::sign_base64(key, &message)
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct InitUploadResponse {
    pub task_id: String,
    pub upload_mode: String,
    pub put_url: Option<String>,
    pub required_headers: Option<std::collections::BTreeMap<String, String>>,
    pub chunk_size: Option<u64>,
    pub total_parts: Option<u32>,
    pub expires_at: u64,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct PartUrl {
    pub part_number: u32,
    pub put_url: String,
    pub expires_at: u64,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct DownloadInfo {
    pub get_url: String,
    pub file_size: u64,
    pub file_sha256: String,
    pub expires_at: u64,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct RemoteTask {
    pub task_id: String,
    pub from_device_id: String,
    pub to_device_id: String,
    pub file_name: String,
    pub file_size: u64,
    pub file_sha256: String,
    pub status: String,
    pub created_at: i64,
    pub expires_at: u64,
}
