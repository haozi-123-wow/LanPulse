use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use ed25519_dalek::{Signer, SigningKey, Verifier, VerifyingKey};
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256};

use crate::error::CoreError;

/// 空 body 的 SHA-256（与服务端常量一致）。
pub const EMPTY_BODY_SHA256: &str =
    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

pub fn generate_signing_key() -> SigningKey {
    SigningKey::generate(&mut OsRng)
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

pub fn new_nonce() -> String {
    let mut bytes = [0u8; 16];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Raw 32 字节公钥的 Standard Base64。
pub fn verifying_key_base64(key: &SigningKey) -> String {
    B64.encode(key.verifying_key().to_bytes())
}

pub fn sign_base64(key: &SigningKey, message: &str) -> String {
    B64.encode(key.sign(message.as_bytes()).to_bytes())
}

/// 校验签名（主要用于本地自检/测试）。
pub fn verify_base64(pubkey_base64: &str, message: &str, signature_base64: &str) -> bool {
    let Ok(raw) = B64.decode(pubkey_base64) else {
        return false;
    };
    let Ok(raw): Result<[u8; 32], _> = raw.try_into() else {
        return false;
    };
    let Ok(key) = VerifyingKey::from_bytes(&raw) else {
        return false;
    };
    let Ok(sig_bytes) = B64.decode(signature_base64) else {
        return false;
    };
    let Ok(sig) = ed25519_dalek::Signature::from_slice(&sig_bytes) else {
        return false;
    };
    key.verify(message.as_bytes(), &sig).is_ok()
}

/// HTTP 签名原文：METHOD\nPATH_AND_QUERY\nTIMESTAMP\nNONCE\nBODY_SHA256_HEX
pub fn build_http_signing_string(
    method: &str,
    path_and_query: &str,
    timestamp: &str,
    nonce: &str,
    body: &[u8],
) -> String {
    [
        method.to_uppercase(),
        path_and_query.to_string(),
        timestamp.to_string(),
        nonce.to_string(),
        sha256_hex(body),
    ]
    .join("\n")
}

/// WSS 首帧签名原文：WS_AUTH\nDEVICE_ID\nTIMESTAMP\nNONCE\nROSTER_VERSION
pub fn build_ws_auth_signing_string(
    device_id: &str,
    timestamp: &str,
    nonce: &str,
    roster_version: u64,
) -> String {
    [
        "WS_AUTH".to_string(),
        device_id.to_string(),
        timestamp.to_string(),
        nonce.to_string(),
        roster_version.to_string(),
    ]
    .join("\n")
}

/// 注册自签名原文：REGISTER\nDEVICE_ID\nPUBKEY\nTIMESTAMP\nNONCE
pub fn build_register_signing_string(
    device_id: &str,
    pubkey: &str,
    timestamp: &str,
    nonce: &str,
) -> String {
    [
        "REGISTER".to_string(),
        device_id.to_string(),
        pubkey.to_string(),
        timestamp.to_string(),
        nonce.to_string(),
    ]
    .join("\n")
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 自签名局域网 TLS 证书（Phase 3 预埋）。
pub struct CertMaterial {
    pub cert_pem: String,
    pub key_pem: String,
    /// 证书 DER 的 SHA-256（小写十六进制）
    pub cert_fp: String,
}

pub fn generate_self_signed_cert(
    subject_alt_names: Vec<String>,
) -> Result<CertMaterial, CoreError> {
    let names = if subject_alt_names.is_empty() {
        vec!["lanpulse.local".to_string()]
    } else {
        subject_alt_names
    };
    let certified = rcgen::generate_simple_self_signed(names)
        .map_err(|e| CoreError::Internal(format!("生成自签名证书失败：{e}")))?;
    let der = certified.cert.der();
    let cert_fp = sha256_hex(der.as_ref());
    Ok(CertMaterial {
        cert_pem: certified.cert.pem(),
        key_pem: certified.key_pair.serialize_pem(),
        cert_fp,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signing_strings_match_contract() {
        let s = build_http_signing_string(
            "get",
            "/api/v1/devices?since_version=0",
            "1700000000000",
            &"a".repeat(32),
            b"",
        );
        assert_eq!(
            s,
            format!(
                "GET\n/api/v1/devices?since_version=0\n1700000000000\n{}\n{EMPTY_BODY_SHA256}",
                "a".repeat(32)
            )
        );

        let ws = build_ws_auth_signing_string("dev-a", "1700000000000", &"b".repeat(32), 7);
        assert_eq!(
            ws,
            format!("WS_AUTH\ndev-a\n1700000000000\n{}\n7", "b".repeat(32))
        );

        let reg = build_register_signing_string("dev-a", "pk", "1700000000000", &"c".repeat(32));
        assert_eq!(
            reg,
            format!("REGISTER\ndev-a\npk\n1700000000000\n{}", "c".repeat(32))
        );
    }

    #[test]
    fn sign_and_verify_roundtrip() {
        let key = generate_signing_key();
        let pubkey = verifying_key_base64(&key);
        let sig = sign_base64(&key, "hello");
        assert!(verify_base64(&pubkey, "hello", &sig));
        assert!(!verify_base64(&pubkey, "hello!", &sig));
    }

    #[test]
    fn self_signed_cert_has_stable_fingerprint() {
        let cert = generate_self_signed_cert(vec!["lanpulse.local".into()]).unwrap();
        assert_eq!(cert.cert_fp.len(), 64);
        assert!(cert.cert_pem.contains("BEGIN CERTIFICATE"));
        assert!(cert.key_pem.contains("PRIVATE KEY"));
    }
}
