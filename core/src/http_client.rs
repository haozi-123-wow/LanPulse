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
        if base.starts_with("https://") {
            return Err(CoreError::InvalidArgument(
                "Phase 1 核心库未启用 TLS，请使用 http:// 服务端地址（局域网 TLS 属 Phase 3）"
                    .into(),
            ));
        }
        if !base.starts_with("http://") {
            return Err(CoreError::InvalidArgument(format!(
                "server_url 必须以 http:// 开头，收到：{base}"
            )));
        }
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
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

    pub async fn revoke(&self, target_device_id: &str) -> Result<Value, CoreError> {
        self.signed(
            reqwest::Method::POST,
            &format!("/api/v1/devices/{target_device_id}/revoke"),
            Some(json!({})),
        )
        .await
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
