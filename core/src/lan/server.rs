//! 局域网 HTTPS 服务：握手、ping、消息转发与带 Range 的文件流。

use std::convert::Infallible;
use std::io::SeekFrom;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::TryStreamExt;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::Frame;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tokio_util::io::ReaderStream;

use super::auth;
use super::tls;
use super::{LanManager, LAN_DOWNLOAD_CHUNK};
use crate::crypto;

type Resp = Response<BoxBody<Bytes, std::io::Error>>;

pub async fn serve(manager: Arc<LanManager>, listener: TcpListener) {
    let config = match tls::server_config(&manager.cert_path, &manager.key_path) {
        Ok(config) => config,
        Err(error) => {
            tracing::error!(%error, "加载局域网 TLS 证书失败，局域网服务不可用");
            tracing::warn!(%error, "局域网 TLS 配置失败");
            return;
        }
    };
    let acceptor = TlsAcceptor::from(config);
    loop {
        let (stream, addr) = match listener.accept().await {
            Ok(value) => value,
            Err(error) => {
                tracing::warn!(%error, "局域网 accept 失败");
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        let acceptor = acceptor.clone();
        let manager = Arc::clone(&manager);
        tokio::spawn(async move {
            let tls_stream =
                match tokio::time::timeout(Duration::from_secs(5), acceptor.accept(stream)).await {
                    Ok(Ok(stream)) => stream,
                    Ok(Err(error)) => {
                        tracing::debug!(%error, %addr, "局域网 TLS 握手失败");
                        return;
                    }
                    Err(_) => {
                        tracing::debug!(%addr, "局域网 TLS 握手超时");
                        return;
                    }
                };
            let io = TokioIo::new(tls_stream);
            let service = service_fn(move |request| {
                let manager = Arc::clone(&manager);
                async move { handle(manager, request).await }
            });
            if let Err(error) = hyper::server::conn::http1::Builder::new()
                .serve_connection(io, service)
                .await
            {
                tracing::debug!(%error, "局域网 HTTP 连接结束");
            }
        });
    }
}

async fn handle(
    manager: Arc<LanManager>,
    request: Request<hyper::body::Incoming>,
) -> Result<Resp, Infallible> {
    let method = request.method().clone();
    let path = request
        .uri()
        .path_and_query()
        .map(|value| value.as_str().to_string())
        .unwrap_or_else(|| request.uri().path().to_string());
    let (parts, body) = request.into_parts();
    let body = match body.collect().await {
        Ok(value) => value.to_bytes(),
        Err(error) => {
            return Ok(error_response(
                StatusCode::BAD_REQUEST,
                &format!("读取请求失败：{error}"),
            ))
        }
    };

    let device = match auth::verify_request(
        &manager.storage(),
        &manager.nonces,
        method.as_str(),
        &path,
        &body,
        &parts.headers,
        manager.time_window_ms,
    ) {
        Ok(device) => device,
        Err(error) => {
            let status = if error.is_revoked() {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::UNAUTHORIZED
            };
            return Ok(error_response(status, &error.to_string()));
        }
    };

    if method == Method::POST && parts.uri.path() == "/lan/v1/handshake" {
        return Ok(handle_handshake(&manager, &device, &body).await);
    }
    if method == Method::POST && parts.uri.path() == "/lan/v1/ping" {
        let echo = serde_json::from_slice::<Value>(&body)
            .ok()
            .and_then(|value| value.get("echo").cloned())
            .unwrap_or(Value::Null);
        return Ok(json_response(
            StatusCode::OK,
            json!({"ok": true, "data": {"ts": crypto::now_ms(), "echo": echo}}),
        ));
    }
    if method == Method::POST && parts.uri.path() == "/lan/v1/message" {
        let value: Value = match serde_json::from_slice(&body) {
            Ok(value) => value,
            Err(_) => return Ok(error_response(StatusCode::BAD_REQUEST, "消息不是合法 JSON")),
        };
        if value["from"].as_str() != Some(&device.device_id) {
            return Ok(error_response(
                StatusCode::FORBIDDEN,
                "消息 from 与认证设备不一致",
            ));
        }
        if manager
            .storage()
            .find_peer(&device.device_id)
            .ok()
            .flatten()
            .is_none()
        {
            return Ok(error_response(StatusCode::FORBIDDEN, "设备不在名册"));
        }
        manager.handle_message(&device.device_id, &value).await;
        return Ok(json_response(
            StatusCode::OK,
            json!({"ok": true, "data": {"accepted": true}}),
        ));
    }
    if method == Method::GET && parts.uri.path().starts_with("/lan/v1/files/") {
        let task_id = parts.uri.path().trim_start_matches("/lan/v1/files/");
        return Ok(handle_file(&manager, &device.device_id, task_id, &parts.headers).await);
    }
    Ok(error_response(StatusCode::NOT_FOUND, "未知局域网接口"))
}

async fn handle_handshake(
    manager: &Arc<LanManager>,
    device: &crate::models::PeerDevice,
    body: &[u8],
) -> Resp {
    let value: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => return error_response(StatusCode::BAD_REQUEST, "handshake 不是合法 JSON"),
    };
    let offered_fp = value["cert_fp"].as_str().unwrap_or_default();
    let expected_fp = device.cert_fp.as_deref().unwrap_or_default();
    if offered_fp.is_empty() || !offered_fp.eq_ignore_ascii_case(expected_fp) {
        return error_response(StatusCode::FORBIDDEN, "证书指纹与名册不一致");
    }
    let nonce = value["nonce"].as_str().unwrap_or_default();
    let response = auth::handshake_response_string(&manager.device_id, nonce);
    let sig = crypto::sign_base64(&manager.key, &response);
    json_response(
        StatusCode::OK,
        json!({
            "ok": true,
            "data": {
                "device_id": manager.device_id,
                "ts": crypto::now_ms(),
                "nonce": nonce,
                "sig": sig,
            }
        }),
    )
}

async fn handle_file(
    manager: &Arc<LanManager>,
    requester: &str,
    task_id: &str,
    headers: &hyper::HeaderMap,
) -> Resp {
    let Some((path, size, _sha, _name)) = manager.file_for(task_id, requester) else {
        return error_response(StatusCode::NOT_FOUND, "文件不存在或未授权");
    };
    let range = headers
        .get("range")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| parse_range(value, size));
    let (start, end) = match range {
        Some(range) => range,
        None => {
            if headers.contains_key("range") {
                return error_response(StatusCode::RANGE_NOT_SATISFIABLE, "Range 无效");
            }
            (0, size.saturating_sub(1))
        }
    };
    if size == 0 {
        return error_response(StatusCode::NOT_FOUND, "空文件");
    }
    let length = end.saturating_sub(start) + 1;
    let status = if range.is_some() {
        StatusCode::PARTIAL_CONTENT
    } else {
        StatusCode::OK
    };
    let file = match std::fs::File::open(&path) {
        Ok(file) => file,
        Err(_) => return error_response(StatusCode::NOT_FOUND, "文件无法读取"),
    };
    let mut file = tokio::fs::File::from_std(file);
    if let Err(error) = file.seek(SeekFrom::Start(start)).await {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("定位文件失败：{error}"),
        );
    }
    let stream = ReaderStream::new(file.take(length));
    let stream_body = StreamBody::new(stream.map_ok(Frame::data));
    let body = stream_body.boxed();
    let mut response = Response::new(body);
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert("content-type", "application/octet-stream".parse().unwrap());
    headers.insert("accept-ranges", "bytes".parse().unwrap());
    headers.insert("content-length", length.to_string().parse().unwrap());
    if range.is_some() {
        headers.insert(
            "content-range",
            format!("bytes {start}-{end}/{size}").parse().unwrap(),
        );
    }
    response
}

fn parse_range(value: &str, size: u64) -> Option<(u64, u64)> {
    let text = value.trim().strip_prefix("bytes=")?;
    let (start, end) = text.split_once('-')?;
    let start: u64 = start.parse().ok()?;
    if start >= size {
        return None;
    }
    let end = if end.is_empty() {
        size - 1
    } else {
        end.parse::<u64>().ok()?.min(size - 1)
    };
    if end < start {
        return None;
    }
    Some((start, end))
}

fn json_response(status: StatusCode, value: Value) -> Resp {
    let body = serde_json::to_vec(&value).unwrap_or_else(|_| b"{\"ok\":false}".to_vec());
    let mut response = Response::new(
        Full::new(Bytes::from(body))
            .map_err(|never| match never {})
            .boxed(),
    );
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert("content-type", "application/json".parse().unwrap());
    response
}

fn error_response(status: StatusCode, message: &str) -> Resp {
    json_response(status, json!({"ok": false, "error": {"message": message}}))
}

#[allow(dead_code)]
const _CHUNK: u64 = LAN_DOWNLOAD_CHUNK;
