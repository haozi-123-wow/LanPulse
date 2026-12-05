//! 端到端集成测试：真实 Rust 核心库 ↔ 真实 Node 服务端 ↔ 真实 SQLite。
//!
//! 需要先启动服务端（并在同一个库里执行过迁移）：
//!
//! ```bash
//! cd server && npm run dev            # 默认 127.0.0.1:8787
//! cd core && cargo test --test integration_server -- --nocapture
//! ```
//!
//! 可用环境变量覆盖：`LANPULSE_SERVER_URL`、`LANPULSE_DEPLOY_SECRET`。
//! 覆盖场景：注册、名册同步、WSS 双向鉴权、Envelope 投递、吊销踢下线、
//! 吊销后拒绝重连、离线设备带旧版本名册上线收到 roster_sync。

use std::time::Duration;

use lanpulse_core::crypto;
use lanpulse_core::models::{CoreInitConfig, IdentityInfo, LanEndpoint, PeerDevice};
use lanpulse_core::{Core, CoreError, CoreEvent, WsState};
use tokio::sync::broadcast;

const DEFAULT_SERVER_URL: &str = "http://127.0.0.1:8787";
const DEFAULT_DEPLOY_SECRET: &str = "dev-deploy-secret-please-change-0123456789";
const WAIT: Duration = Duration::from_secs(10);

fn server_url() -> String {
    std::env::var("LANPULSE_SERVER_URL").unwrap_or_else(|_| DEFAULT_SERVER_URL.to_string())
}

fn deploy_secret() -> String {
    std::env::var("LANPULSE_DEPLOY_SECRET").unwrap_or_else(|_| DEFAULT_DEPLOY_SECRET.to_string())
}

fn unique(tag: &str) -> String {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    format!("it-{tag}-{}-{millis}", std::process::id())
}

async fn make_core(name: &str, device_id: &str) -> (std::sync::Arc<Core>, tempfile::TempDir) {
    let seed = crypto::generate_signing_key().to_bytes();
    make_core_with_seed(name, device_id, &seed).await
}

async fn make_core_with_seed(
    name: &str,
    device_id: &str,
    seed: &[u8; 32],
) -> (std::sync::Arc<Core>, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("创建临时数据目录");
    let config = CoreInitConfig {
        data_dir: dir.path().to_string_lossy().to_string(),
        server_url: server_url(),
        device_id: device_id.to_string(),
        name: name.to_string(),
        platform: "linux".to_string(),
        private_key: seed.to_vec(),
    };
    let core = std::sync::Arc::new(Core::init(config).await.expect("初始化核心"));
    (core, dir)
}

async fn register(core: &Core, tag: &str) -> IdentityInfo {
    let info = core
        .register(&deploy_secret())
        .await
        .unwrap_or_else(|e| panic!("{tag} 注册失败：{e}"));
    assert_eq!(info.status, "active");
    assert!(!info.group_id.is_empty(), "{tag} 缺少 group_id");
    assert_eq!(info.cert_fp.as_deref().map(str::len), Some(64));
    info
}

async fn wait_for<F>(
    rx: &mut broadcast::Receiver<CoreEvent>,
    what: &str,
    mut predicate: F,
) -> CoreEvent
where
    F: FnMut(&CoreEvent) -> bool,
{
    tokio::time::timeout(WAIT, async {
        loop {
            match rx.recv().await {
                Ok(event) if predicate(&event) => return event,
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    panic!("等待 {what} 时事件落后 {skipped} 条")
                }
                Err(broadcast::error::RecvError::Closed) => panic!("等待 {what} 时事件通道关闭"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("等待 {what} 超时"))
}

fn peer<'a>(peers: &'a [PeerDevice], device_id: &str) -> &'a PeerDevice {
    peers
        .iter()
        .find(|p| p.device_id == device_id)
        .unwrap_or_else(|| panic!("名册缺少设备 {device_id}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "需要先启动真实服务端：cargo test --test integration_server -- --ignored"]
async fn phase1_end_to_end_flow() {
    let suffix = unique("flow");
    let a_id = format!("{suffix}-a");
    let b_id = format!("{suffix}-b");
    let c_id = format!("{suffix}-c");

    let (a, _a_dir) = make_core("Test A", &a_id).await;
    let mut a_events = a.subscribe();

    // A 注册：名册版本 1
    let a_info = register(&a, "A").await;
    assert_eq!(a_info.device_id, a_id);
    assert!(a_info.roster_version >= 1);

    // C 较早注册并同步一份“旧名册”（此时只有 A），之后离线保持旧版本
    let (c, _c_dir) = make_core("Test C", &c_id).await;
    let mut c_events = c.subscribe();
    register(&c, "C").await;
    let c_peers = c.sync_roster().await.expect("C 首次同步名册");
    assert!(c_peers.iter().any(|p| p.device_id == a_id), "C 应看到 A");
    let c_old_version = c.identity_info().await.roster_version;

    // B 注册后，A 同步到完整名册（A、B、C）
    let (b, _b_dir) = make_core("Test B", &b_id).await;
    let mut b_events = b.subscribe();
    register(&b, "B").await;

    let a_peers = a.sync_roster().await.expect("A 同步名册");
    for id in [&a_id, &b_id, &c_id] {
        peer(&a_peers, id);
    }
    let a_version = a.identity_info().await.roster_version;
    assert!(a_version > c_old_version, "A 的名册版本应比 C 的旧版本新");

    // A、B 都建立 WSS 连接
    a.connect_ws().await.expect("A 连接 WSS");
    b.connect_ws().await.expect("B 连接 WSS");
    wait_for(&mut a_events, "A Connected", |e| {
        matches!(e, CoreEvent::WsStateChanged(WsState::Connected))
    })
    .await;
    wait_for(&mut b_events, "B Connected", |e| {
        matches!(e, CoreEvent::WsStateChanged(WsState::Connected))
    })
    .await;

    // A -> B 业务信令投递
    let payload = serde_json::json!({"hello": "lan", "from_test": true});
    let message_id = a
        .send_envelope(&b_id, "probe.message", payload.clone(), 60_000)
        .await
        .expect("A 发送 Envelope");
    assert!(!message_id.is_empty());
    let received = wait_for(
        &mut b_events,
        "B 收到 Envelope",
        |e| matches!(e, CoreEvent::PeerMessageReceived { from, .. } if from == &a_id),
    )
    .await;
    match received {
        CoreEvent::PeerMessageReceived {
            from,
            msg_type,
            payload: got,
            ..
        } => {
            assert_eq!(from, a_id);
            assert_eq!(msg_type, "probe.message");
            assert_eq!(got, payload);
        }
        _ => unreachable!(),
    }

    // A 吊销在线的 B：B 收到 device_revoked 后被踢下线（4003）
    a.revoke_device(&b_id).await.expect("A 吊销 B");
    let revoked = wait_for(
        &mut b_events,
        "B device_revoked",
        |e| matches!(e, CoreEvent::DeviceRevoked { device_id, .. } if device_id == &b_id),
    )
    .await;
    assert!(!matches!(
        revoked,
        CoreEvent::DeviceRevoked {
            roster_version: 0,
            ..
        }
    ));
    wait_for(&mut b_events, "B WsState::Revoked", |e| {
        matches!(e, CoreEvent::WsStateChanged(WsState::Revoked))
    })
    .await;
    match b.sync_roster().await {
        Err(CoreError::Revoked) => {}
        other => panic!("B 被吊销后同步名册应返回 Revoked，实际：{other:?}"),
    }

    // C 离线持有旧名册，吊销后上线：auth_ok 之后服务端推送 roster_sync
    c.connect_ws().await.expect("C 连接 WSS");
    let sync_event = wait_for(&mut c_events, "C roster_sync", |e| {
        matches!(e, CoreEvent::RosterUpdated { roster_version, .. } if *roster_version > c_old_version)
    })
    .await;
    let CoreEvent::RosterUpdated {
        roster_version,
        devices,
    } = sync_event
    else {
        unreachable!()
    };
    assert!(roster_version > c_old_version);
    assert_eq!(peer(&devices, &b_id).status, "revoked", "C 应看到 B 已吊销");
    assert_eq!(c.identity_info().await.roster_version, roster_version);
    let local = c.list_local_peers().await.expect("读取 C 本地名册");
    assert_eq!(peer(&local, &b_id).status, "revoked");

    // 本机地址接口预埋：上报后服务端广播，不改变名册版本语义
    a.update_endpoints(
        None,
        &[LanEndpoint {
            ip: "192.168.1.10".into(),
            port: 9443,
        }],
    )
    .await
    .expect("A 上报内网候选地址，可能因测试网段不合法被拒绝");

    a.disconnect_ws().await.expect("断开 A");
    c.disconnect_ws().await.expect("断开 C");
}

/// P0 回归：客户端 30s 心跳必须保证空闲超过服务端 90s 入站超时后连接仍可用。
///
/// 运行约 95 秒；默认 ignore，需服务端已启动。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "耗时约 95 秒，需要真实服务端：cargo test --test integration_server -- --ignored"]
async fn heartbeat_survives_server_idle_timeout() {
    let (a, _dir_a) = make_core("心跳-A", &unique("hb-a")).await;
    let (b, _dir_b) = make_core("心跳-B", &unique("hb-b")).await;
    let b_id = register(&b, "心跳-B").await.device_id;
    register(&a, "心跳-A").await;

    let mut events = a.subscribe();
    a.connect_ws().await.expect("连接 A");
    wait_for(&mut events, "A Connected", |e| {
        matches!(e, CoreEvent::WsStateChanged(WsState::Connected))
    })
    .await;

    // 服务端在 90s 无入站帧时踢人；客户端心跳应在期间多次刷新 lastSeenAt。
    tokio::time::sleep(Duration::from_secs(95)).await;

    // 用业务信令证明 WSS 仍可用（B 未连接，应收到 PEER_OFFLINE）。
    let id = a
        .send_envelope(
            &b_id,
            "probe.heartbeat",
            serde_json::json!({ "alive": true }),
            5_000,
        )
        .await
        .expect("心跳后 WSS 应仍可发送");
    assert!(!id.is_empty());
    wait_for(&mut events, "delivery_error", |e| {
        matches!(
            e,
            CoreEvent::DeliveryFailed { ref_id, reason }
                if ref_id == &id && reason == "PEER_OFFLINE"
        )
    })
    .await;

    assert_eq!(a.identity_info().await.status, "active");
    a.disconnect_ws().await.expect("断开 A");
}

/// P1 回归：后上线设备的 auth_ok 中带初始在线集合，必须转成 PresenceChanged，
/// 否则已在线的对端会显示为离线。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "需要先启动真实服务端：cargo test --test integration_server -- --ignored"]
async fn auth_ok_reports_initially_online_peers() {
    let (a, _dir_a) = make_core("在线-A", &unique("pres-a")).await;
    let (b, _dir_b) = make_core("在线-B", &unique("pres-b")).await;
    let a_id = register(&a, "在线-A").await.device_id;
    register(&b, "在线-B").await;

    let mut a_events = a.subscribe();
    a.connect_ws().await.expect("连接 A");
    wait_for(&mut a_events, "A Connected", |e| {
        matches!(e, CoreEvent::WsStateChanged(WsState::Connected))
    })
    .await;

    // A 已在线时 B 才上线：B 的 auth_ok 必须包含 A。
    let mut b_events = b.subscribe();
    b.connect_ws().await.expect("连接 B");
    wait_for(&mut b_events, "B 收到 A 在线", |e| {
        matches!(
            e,
            CoreEvent::PresenceChanged { device_id, online: true } if device_id == &a_id
        )
    })
    .await;

    a.disconnect_ws().await.expect("断开 A");
    b.disconnect_ws().await.expect("断开 B");
}

/// P1 回归：设备被吊销后，即使本地状态丢失（模拟重装/换数据目录），
/// 重连时服务端的 auth_error(DEVICE_REVOKED) 也必须落盘吊销状态并发出 Revoked，
/// 而不是当成普通鉴权失败。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "需要先启动真实服务端：cargo test --test integration_server -- --ignored"]
async fn revoked_reconnect_is_detected_from_server() {
    let (a, _dir_a) = make_core("吊销-A", &unique("rev-a")).await;
    let seed = crypto::generate_signing_key().to_bytes();
    let b_id = unique("rev-b");
    let (b, _dir_b) = make_core_with_seed("吊销-B", &b_id, &seed).await;

    register(&a, "吊销-A").await;
    register(&b, "吊销-B").await;
    let mut a_events = a.subscribe();
    a.connect_ws().await.expect("连接 A");
    wait_for(&mut a_events, "A Connected", |e| {
        matches!(e, CoreEvent::WsStateChanged(WsState::Connected))
    })
    .await;

    let mut b_events = b.subscribe();
    b.connect_ws().await.expect("连接 B");
    wait_for(&mut b_events, "B Connected", |e| {
        matches!(e, CoreEvent::WsStateChanged(WsState::Connected))
    })
    .await;

    a.revoke_device(&b_id).await.expect("A 吊销 B");
    wait_for(&mut b_events, "B Revoked", |e| {
        matches!(e, CoreEvent::WsStateChanged(WsState::Revoked))
    })
    .await;

    // 同一私钥 + 设备 ID 在全新数据目录重启（本地吊销标记丢失）。
    let (b2, _dir_b2) = make_core_with_seed("吊销-B", &b_id, &seed).await;
    let mut b2_events = b2.subscribe();
    b2.connect_ws().await.expect("B2 发起重连");
    wait_for(&mut b2_events, "B2 Revoked", |e| {
        matches!(e, CoreEvent::WsStateChanged(WsState::Revoked))
    })
    .await;
    assert_eq!(b2.identity_info().await.status, "revoked");
    match b2.connect_ws().await {
        Err(CoreError::Revoked) => {}
        other => panic!("本地已标记吊销后应拒绝重连，实际：{other:?}"),
    }

    a.disconnect_ws().await.expect("断开 A");
}
