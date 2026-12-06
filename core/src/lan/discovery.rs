//! 局域网发现：网卡筛选、UDP 广播、TCP/TLS 探测与退避。

use std::collections::HashSet;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde_json::{json, Value};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::Notify;

use super::auth;
use super::tls;
use super::{LanManager, LanRoute, DISCOVER_MAGIC, LAN_UDP_PORT};
use crate::crypto;
use crate::models::PeerDevice;

const BACKOFF: [Duration; 6] = [
    Duration::from_millis(2500),
    Duration::from_millis(2500),
    Duration::from_secs(10),
    Duration::from_secs(30),
    Duration::from_secs(60),
    Duration::from_secs(120),
];
const PROBE_CONNECT_TIMEOUT: Duration = Duration::from_millis(900);
const PROBE_REQUEST_TIMEOUT: Duration = Duration::from_secs(2);

/// 过滤虚拟网卡并排序；最多返回 4 个地址。
pub fn local_ipv4_addresses() -> Vec<String> {
    let mut candidates: Vec<(u8, String)> = Vec::new();
    let interfaces = match if_addrs::get_if_addrs() {
        Ok(value) => value,
        Err(_) => return Vec::new(),
    };
    for interface in interfaces {
        let ip = match interface.addr {
            if_addrs::IfAddr::V4(v4) => v4.ip,
            _ => continue,
        };
        if ip.is_loopback() || ip.is_unspecified() || ip.is_link_local() {
            continue;
        }
        let name = interface.name.to_lowercase();
        if name.starts_with("docker")
            || name.starts_with("br-")
            || name.starts_with("veth")
            || name.starts_with("virbr")
            || name.starts_with("vmnet")
            || name.starts_with("vboxnet")
            || name.starts_with("tun")
            || name.starts_with("tap")
            || name.starts_with("utun")
            || name == "wg0"
            || name.starts_with("tailscale")
            || name.starts_with("wsl")
            || name.starts_with("hyper-v")
        {
            continue;
        }
        let octets = ip.octets();
        if !(octets[0] == 192 && octets[1] == 168
            || octets[0] == 10
            || (octets[0] == 172 && (16..=31).contains(&octets[1]))
            || octets[0] == 100)
        {
            continue;
        }
        if octets[0] == 172 && octets[1] == 17 {
            continue;
        }
        let priority = if octets[0] == 192 && octets[1] == 168 {
            0
        } else if octets[0] == 10 {
            1
        } else if octets[0] == 172 {
            2
        } else {
            3
        };
        candidates.push((priority, ip.to_string()));
    }
    candidates.sort_by(|a, b| a.0.cmp(&b.0));
    let mut seen = HashSet::new();
    candidates
        .into_iter()
        .filter(|(_, ip)| seen.insert(ip.clone()))
        .take(4)
        .map(|(_, ip)| ip)
        .collect()
}

pub fn lan_endpoints(port: u16) -> Vec<crate::models::LanEndpoint> {
    local_ipv4_addresses()
        .into_iter()
        .map(|ip| crate::models::LanEndpoint { ip, port })
        .collect()
}

pub fn local_endpoints(port: u16) -> Vec<Value> {
    local_ipv4_addresses()
        .into_iter()
        .map(|ip| json!({"ip": ip, "port": port}))
        .collect()
}

/// 发现主循环：启动立即探测；无路由时按 2.5/2.5/10/30/60/120 秒退避。
pub async fn run(manager: Arc<LanManager>) {
    let mut backoff_index = 0usize;
    loop {
        let peers = manager.storage().list_peers().unwrap_or_default();
        let active: Vec<PeerDevice> = peers
            .into_iter()
            .filter(|peer| {
                peer.device_id != manager.device_id
                    && peer.status == "active"
                    && peer.cert_fp.is_some()
            })
            .collect();
        let mut all_lan = !active.is_empty();
        for peer in &active {
            let route_exists = manager.route(&peer.device_id).await.is_some();
            if route_exists {
                if !ping_route(&manager, peer).await {
                    tracing::info!(peer = %peer.device_id, "局域网路由连续失败，降级 WAN");
                    manager.clear_route(&peer.device_id).await;
                    all_lan = false;
                }
            } else {
                all_lan = false;
                if let Some(route) = discover_peer(&manager, peer).await {
                    tracing::info!(peer = %peer.device_id, ip = %route.ip, port = route.port, rtt = route.rtt_ms, "局域网路由已建立");
                    manager.set_route(&peer.device_id, route).await;
                }
            }
        }

        let delay = if all_lan {
            Duration::from_secs(30)
        } else {
            let value = BACKOFF[backoff_index.min(BACKOFF.len() - 1)];
            backoff_index += 1;
            value
        };
        let manager_ref = Arc::clone(&manager);
        let notify = manager_ref.trigger.notified();
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = notify => { backoff_index = 0; }
        }
    }
}

async fn discover_peer(manager: &Arc<LanManager>, peer: &PeerDevice) -> Option<LanRoute> {
    let mut candidates: Vec<(String, u16)> = Vec::new();
    if let Some((ip, port)) = manager.discovered(&peer.device_id).await {
        candidates.push((ip, port));
    }
    for endpoint in &peer.lan_endpoints {
        let candidate = (endpoint.ip.clone(), endpoint.port);
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    }
    let Some(fp) = peer.cert_fp.clone() else {
        return None;
    };
    for (ip, port) in candidates {
        let address = format!("{ip}:{port}");
        let started = Instant::now();
        let connect = timeout_connect(&address).await;
        if !connect {
            continue;
        }
        let client = match tls::pinned_http_client(&fp, PROBE_REQUEST_TIMEOUT) {
            Ok(client) => client,
            Err(_error) => {
                continue;
            }
        };
        let body = json!({"echo": crypto::now_ms()}).to_string();
        let headers = auth::signed_headers(
            &manager.device_id,
            &manager.key,
            "POST",
            "/lan/v1/ping",
            body.as_bytes(),
        );
        let mut request = client
            .post(format!("https://{address}/lan/v1/ping"))
            .header("content-type", "application/json")
            .body(body);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        match tokio::time::timeout(PROBE_REQUEST_TIMEOUT, request.send()).await {
            Ok(Ok(response)) if response.status().is_success() => {
                let rtt_ms = started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
                return Some(LanRoute {
                    ip,
                    port,
                    rtt_ms,
                    last_ok_at: crypto::now_ms(),
                });
            }
            Ok(Ok(response)) => {
                tracing::debug!(peer = %peer.device_id, %address, status = %response.status(), "局域网探测返回非 200");
            }
            Ok(Err(error)) => {
                tracing::debug!(peer = %peer.device_id, %address, %error, "局域网探测失败")
            }
            Err(_) => tracing::debug!(peer = %peer.device_id, %address, "局域网探测超时"),
        }
    }
    None
}

async fn timeout_connect(address: &str) -> bool {
    matches!(
        tokio::time::timeout(PROBE_CONNECT_TIMEOUT, TcpStream::connect(address)).await,
        Ok(Ok(_))
    )
}

/// 已建立路由的保活 ping，连续两次失败由调用方清理。
async fn ping_route(manager: &Arc<LanManager>, peer: &PeerDevice) -> bool {
    let Some(route) = manager.route(&peer.device_id).await else {
        return false;
    };
    let fp = peer.cert_fp.clone().unwrap_or_default();
    for attempt in 0..2 {
        let client = match tls::pinned_http_client(&fp, PROBE_REQUEST_TIMEOUT) {
            Ok(client) => client,
            Err(_) => return false,
        };
        let body = json!({"echo": crypto::now_ms()}).to_string();
        let headers = auth::signed_headers(
            &manager.device_id,
            &manager.key,
            "POST",
            "/lan/v1/ping",
            body.as_bytes(),
        );
        let mut request = client
            .post(format!("https://{}:{}/lan/v1/ping", route.ip, route.port))
            .header("content-type", "application/json")
            .body(body);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        if matches!(
            tokio::time::timeout(PROBE_REQUEST_TIMEOUT, request.send()).await,
            Ok(Ok(response)) if response.status().is_success()
        ) {
            return true;
        }
        if attempt == 0 {
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }
    false
}

/// UDP 广播发现：签名校验通过后立即触发 TCP/TLS 探测。
pub async fn udp_loop(manager: Arc<LanManager>) {
    let socket = match bind_udp() {
        Ok(socket) => socket,
        Err(error) => {
            tracing::warn!(%error, "局域网 UDP 发现不可用");
            return;
        }
    };
    let mut current_ip: Option<String> = None;
    let mut buffer = vec![0u8; 2048];
    let mut last_broadcast = std::time::Instant::now() - std::time::Duration::from_secs(60);
    loop {
        if current_ip.is_none() {
            current_ip = local_ipv4_addresses().into_iter().next();
        }
        if last_broadcast.elapsed() >= std::time::Duration::from_secs(5) {
            last_broadcast = std::time::Instant::now();
            if let Some(ip) = current_ip.clone() {
                if let Ok(parsed) = ip.parse::<IpAddr>() {
                    if let IpAddr::V4(v4) = parsed {
                        let octets = v4.octets();
                        let broadcast = format!(
                            "{}.{}.{}.255:{}",
                            octets[0], octets[1], octets[2], LAN_UDP_PORT
                        );
                        let payload = build_broadcast(&manager);
                        let _ = socket.send_to(payload.as_bytes(), &broadcast).await;
                    }
                }
            }
        }
        let receive =
            tokio::time::timeout(Duration::from_secs(5), socket.recv_from(&mut buffer)).await;
        match receive {
            Ok(Ok((length, from))) => {
                let data = &buffer[..length];
                if length > 512 {
                    continue;
                }
                if let Some(device_id) = verify_broadcast(&manager, data).await {
                    let ip = from.ip().to_string();
                    if let Ok(value) = serde_json::from_slice::<Value>(data) {
                        if let Some(port) = value["port"].as_u64() {
                            manager
                                .remember_discovered(&device_id, ip, port as u16)
                                .await;
                            Arc::clone(&manager).trigger.notify_waiters();
                        }
                    }
                }
            }
            Ok(Err(error)) => tracing::debug!(%error, "局域网 UDP 接收失败"),
            Err(_) => {}
        }
    }
}

fn bind_udp() -> std::io::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    socket.set_broadcast(true)?;
    let address: std::net::SocketAddr = format!("0.0.0.0:{LAN_UDP_PORT}").parse().expect("valid");
    socket.bind(&address.into())?;
    socket.set_nonblocking(true)?;
    UdpSocket::from_std(socket.into())
}

fn build_broadcast(manager: &Arc<LanManager>) -> String {
    let ts = crypto::now_ms();
    let nonce = crypto::new_nonce();
    let port = manager.port();
    let signing =
        auth::discovery_signing_string(&manager.device_id, port, &manager.cert_fp, ts, &nonce);
    let sig = crypto::sign_base64(&manager.key, &signing);
    json!({
        "magic": DISCOVER_MAGIC,
        "device_id": manager.device_id,
        "port": port,
        "cert_fp": manager.cert_fp,
        "ts": ts,
        "nonce": nonce,
        "sig": sig,
    })
    .to_string()
}

async fn verify_broadcast(manager: &Arc<LanManager>, data: &[u8]) -> Option<String> {
    let value: Value = serde_json::from_slice(data).ok()?;
    if value["magic"].as_str() != Some(DISCOVER_MAGIC) {
        return None;
    }
    let device_id = value["device_id"].as_str()?.to_string();
    let port = value["port"].as_u64()? as u16;
    if port == 0 {
        return None;
    }
    let cert_fp = value["cert_fp"].as_str()?;
    let ts = value["ts"].as_i64()?;
    let nonce = value["nonce"].as_str()?;
    let sig = value["sig"].as_str()?;
    if (crypto::now_ms() - ts).abs() > 10_000 {
        return None;
    }
    let nonce_key = format!("udp:{device_id}:{nonce}");
    if manager.nonces.has(&nonce_key) {
        return None;
    }
    let peer = manager.storage().find_peer(&device_id).ok().flatten()?;
    if peer.status != "active" || peer.cert_fp.as_deref() != Some(cert_fp) {
        return None;
    }
    let signing = auth::discovery_signing_string(&device_id, port, cert_fp, ts, nonce);
    let pubkey_bytes = base64::engine::general_purpose::STANDARD
        .decode(&peer.pubkey)
        .ok()?;
    if pubkey_bytes.len() != 32 {
        return None;
    }
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&pubkey_bytes);
    let pubkey = VerifyingKey::from_bytes(&arr).ok()?;
    let sig_bytes = base64::engine::general_purpose::STANDARD.decode(sig).ok()?;
    if sig_bytes.len() != 64 {
        return None;
    }
    let mut sig_arr = [0u8; 64];
    sig_arr.copy_from_slice(&sig_bytes);
    let signature = Signature::from_bytes(&sig_arr);
    if pubkey.verify(signing.as_bytes(), &signature).is_err() {
        return None;
    }
    manager.nonces.add(nonce_key);
    Some(device_id)
}

#[allow(dead_code)]
pub async fn wait_trigger(manager: &LanManager) {
    let _notify: &Notify = &manager.trigger;
    manager.trigger.notified().await;
}
