//! 局域网自签名 TLS：服务端加载证书，客户端按 cert_fp 做证书指纹 Pinning。

use std::fs::File;
use std::io::BufReader;
use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};

use crate::crypto::sha256_hex;
use crate::error::CoreError;

#[derive(Debug)]
struct PinnedVerifier {
    expected_fp: String,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for PinnedVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        // 局域网使用自签证书，不校验证书链/域名，只比对事先交换过的指纹。
        let actual = sha256_hex(end_entity.as_ref());
        if actual.eq_ignore_ascii_case(&self.expected_fp) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General("局域网证书指纹不匹配".to_string()))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// 服务端配置：加载自签名证书链与 PKCS#8 私钥。
pub fn server_config(
    cert_path: &str,
    key_path: &str,
) -> Result<Arc<rustls::ServerConfig>, CoreError> {
    let cert_file = File::open(cert_path)
        .map_err(|e| CoreError::Storage(format!("打开局域网证书失败：{e}")))?;
    let certs: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut BufReader::new(cert_file))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| CoreError::Storage(format!("解析局域网证书失败：{e}")))?;
    let key_file =
        File::open(key_path).map_err(|e| CoreError::Storage(format!("打开局域网私钥失败：{e}")))?;
    let key: PrivateKeyDer<'static> = rustls_pemfile::private_key(&mut BufReader::new(key_file))
        .map_err(|e| CoreError::Storage(format!("解析局域网私钥失败：{e}")))?
        .ok_or_else(|| CoreError::Storage("局域网私钥为空".into()))?;
    let config = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| CoreError::Storage(format!("构造 TLS 服务端配置失败：{e}")))?;
    Ok(Arc::new(config))
}

/// 客户端配置：只信任指定证书指纹，忽略系统 CA 与域名。
pub fn pinned_client_config(expected_fp: &str) -> Result<Arc<rustls::ClientConfig>, CoreError> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = PinnedVerifier {
        expected_fp: expected_fp.to_string(),
        provider: Arc::clone(&provider),
    };
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| CoreError::Storage(format!("TLS 版本配置失败：{e}")))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// 构造带指纹 Pinning 的 reqwest 客户端（仅 HTTP/1.1）。
pub fn pinned_http_client(
    expected_fp: &str,
    timeout: std::time::Duration,
) -> Result<reqwest::Client, CoreError> {
    let tls = pinned_client_config(expected_fp)?;
    reqwest::Client::builder()
        .use_preconfigured_tls((*tls).clone())
        .http1_only()
        .no_proxy()
        .timeout(timeout)
        .build()
        .map_err(|e| CoreError::Network(format!("构造局域网 HTTPS 客户端失败：{e}")))
}
