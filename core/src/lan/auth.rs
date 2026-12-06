//! 局域网 HTTP 鉴权：复用 Phase 1 的 Ed25519 签名头与防重放规则。

use base64::Engine;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use hyper::HeaderMap;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::crypto::build_http_signing_string;
use crate::error::CoreError;
use crate::models::PeerDevice;
use crate::storage::Storage;

pub const HEADER_DEVICE_ID: &str = "x-device-id";
pub const HEADER_TIMESTAMP: &str = "x-timestamp";
pub const HEADER_NONCE: &str = "x-nonce";
pub const HEADER_SIGNATURE: &str = "x-signature";

pub fn header_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

fn decode_pubkey(raw: &str) -> Option<VerifyingKey> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(raw).ok()?;
    if bytes.len() != 32 {
        return None;
    }
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&bytes);
    VerifyingKey::from_bytes(&arr).ok()
}

/// 校验局域网请求；成功返回已配对的对端设备。
pub fn verify_request(
    storage: &Storage,
    nonces: &NonceCache,
    method: &str,
    path: &str,
    body: &[u8],
    headers: &HeaderMap,
    time_window_ms: i64,
) -> Result<PeerDevice, CoreError> {
    let device_id = header_value(headers, HEADER_DEVICE_ID)
        .ok_or_else(|| CoreError::InvalidArgument("缺少 X-Device-Id".into()))?;
    let timestamp_text = header_value(headers, HEADER_TIMESTAMP)
        .ok_or_else(|| CoreError::InvalidArgument("缺少 X-Timestamp".into()))?;
    let nonce = header_value(headers, HEADER_NONCE)
        .ok_or_else(|| CoreError::InvalidArgument("缺少 X-Nonce".into()))?;
    let signature = header_value(headers, HEADER_SIGNATURE)
        .ok_or_else(|| CoreError::InvalidArgument("缺少 X-Signature".into()))?;

    let peer = storage
        .find_peer(device_id)?
        .ok_or_else(|| CoreError::InvalidArgument("局域网请求来自未配对设备".into()))?;
    if peer.status != "active" {
        return Err(CoreError::Revoked);
    }

    let timestamp: i64 = timestamp_text
        .parse()
        .map_err(|_| CoreError::InvalidArgument("X-Timestamp 格式错误".into()))?;
    if !(1..=9_999_999_999_999).contains(&timestamp) {
        return Err(CoreError::InvalidArgument("X-Timestamp 超出范围".into()));
    }
    if (crate::crypto::now_ms() - timestamp).abs() > time_window_ms {
        return Err(CoreError::InvalidArgument("局域网请求时间戳过期".into()));
    }
    if nonce.len() != 32
        || !nonce
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(CoreError::InvalidArgument("X-Nonce 格式错误".into()));
    }
    let nonce_key = format!("{device_id}:{nonce}");
    if nonces.has(&nonce_key) {
        return Err(CoreError::InvalidArgument("局域网请求 nonce 重放".into()));
    }

    let signing = build_http_signing_string(method, path, timestamp_text, nonce, body);
    let pubkey = decode_pubkey(&peer.pubkey)
        .ok_or_else(|| CoreError::InvalidArgument("对端公钥格式错误".into()))?;
    let sig_bytes = base64::engine::general_purpose::STANDARD
        .decode(signature)
        .map_err(|_| CoreError::InvalidArgument("X-Signature 不是 Base64".into()))?;
    if sig_bytes.len() != 64 {
        return Err(CoreError::InvalidArgument("X-Signature 长度错误".into()));
    }
    let mut sig_arr = [0u8; 64];
    sig_arr.copy_from_slice(&sig_bytes);
    let sig = Signature::from_bytes(&sig_arr);
    if pubkey.verify(signing.as_bytes(), &sig).is_err() {
        return Err(CoreError::InvalidArgument("局域网请求签名错误".into()));
    }
    nonces.add(nonce_key);
    Ok(peer)
}

/// 构造局域网请求的签名头（客户端使用）。
pub fn signed_headers(
    device_id: &str,
    key: &ed25519_dalek::SigningKey,
    method: &str,
    path: &str,
    body: &[u8],
) -> Vec<(String, String)> {
    use crate::crypto::{new_nonce, now_ms, sign_base64};

    let timestamp = now_ms().to_string();
    let nonce = new_nonce();
    let signing = build_http_signing_string(method, path, &timestamp, &nonce, body);
    let signature = sign_base64(key, &signing);
    vec![
        (HEADER_DEVICE_ID.to_string(), device_id.to_string()),
        (HEADER_TIMESTAMP.to_string(), timestamp),
        (HEADER_NONCE.to_string(), nonce),
        (HEADER_SIGNATURE.to_string(), signature),
    ]
}

pub fn handshake_response_string(device_id: &str, requester_nonce: &str) -> String {
    format!("LAN_HANDSHAKE_RESP\n{device_id}\n{requester_nonce}")
}

pub fn discovery_signing_string(
    device_id: &str,
    port: u16,
    cert_fp: &str,
    ts: i64,
    nonce: &str,
) -> String {
    format!("DISCOVER\n{device_id}\n{port}\n{cert_fp}\n{ts}\n{nonce}")
}

pub fn value_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(|item| item.as_str())
}

/// 进程内 nonce 防重放缓存（局域网请求与 UDP 发现共用）。
pub struct NonceCache {
    ttl: Duration,
    entries: Mutex<HashMap<String, Instant>>,
}

impl NonceCache {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub fn has(&self, key: &str) -> bool {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        entries.retain(|_, at| now.duration_since(*at) < self.ttl);
        entries.contains_key(key)
    }

    pub fn add(&self, key: String) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, Instant::now());
    }
}
