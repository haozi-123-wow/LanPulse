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
    let dir = tempfile::tempdir().expect("创建临时数据目录");
    let key = crypto::generate_signing_key();
    let config = CoreInitConfig {
        data_dir: dir.path().to_string_lossy().to_string(),
        server_url: server_url(),
        device_id: device_id.to_string(),
        name: name.to_string(),
        platform: "linux".to_string(),
        private_key: key.to_bytes().to_vec(),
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
