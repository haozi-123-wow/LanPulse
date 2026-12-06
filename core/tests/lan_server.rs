//! Phase 3 局域网直连集成测试：真实服务端 + 两个 Rust 核心 + 本机 LAN TLS。
//!
//! 先启动服务端，再执行：
//! `cargo test --test lan_server -- --ignored --test-threads=1 --nocapture`

use std::time::Duration;

use lanpulse_core::crypto;
use lanpulse_core::models::{CoreInitConfig, IdentityInfo, TransferTaskInfo};
use lanpulse_core::Core;
use tokio::sync::broadcast;

const DEFAULT_SERVER_URL: &str = "http://127.0.0.1:8787";
const DEFAULT_DEPLOY_SECRET: &str = "dev-deploy-secret-please-change-0123456789";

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
    format!("lan-{tag}-{}-{millis}", std::process::id())
}

async fn make_core(name: &str, device_id: &str) -> (std::sync::Arc<Core>, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("临时目录");
    let config = CoreInitConfig {
        data_dir: dir.path().to_string_lossy().to_string(),
        server_url: server_url(),
        device_id: device_id.to_string(),
        name: name.to_string(),
        platform: "linux".to_string(),
        private_key: crypto::generate_signing_key().to_bytes().to_vec(),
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
    info
}

async fn wait_connected(
    core: &std::sync::Arc<Core>,
    rx: &mut broadcast::Receiver<lanpulse_core::CoreEvent>,
) {
    core.connect_ws().await.expect("连接 WSS");
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(lanpulse_core::CoreEvent::WsStateChanged(lanpulse_core::WsState::Connected)) =
                rx.recv().await
            {
                return;
            }
        }
    })
    .await
    .expect("WSS 连接超时");
}

async fn wait_lan_route(core: &std::sync::Arc<Core>, peer_id: &str) -> Option<u32> {
    tokio::time::timeout(Duration::from_secs(20), async {
        let mut n = 0u32;
        loop {
            n += 1;
            core.trigger_lan_discovery();
            let routes = core.peer_routes().await;
            if let Some(route) = routes
                .into_iter()
                .find(|route| route.device_id == peer_id && route.mode == "lan")
                .into_iter()
                .find(|route| route.device_id == peer_id && route.mode == "lan")
            {
                return route.rtt_ms;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    })
    .await
    .expect("等待局域网路由超时")
}

async fn wait_done(core: &std::sync::Arc<Core>, task_id: &str) -> TransferTaskInfo {
    tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            let tasks = core.list_transfers().expect("读取任务");
            if let Some(task) = tasks.into_iter().find(|task| task.task_id == task_id) {
                if task.status == "done" {
                    return task;
                }
                if task.status == "failed" || task.status == "canceled" {
                    panic!("任务结束状态异常：{} {:?}", task.status, task.error_message);
                }
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    })
    .await
    .expect("等待传输完成超时")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "需要 Node 服务端：cargo test --test lan_server -- --ignored --test-threads=1"]
async fn lan_route_and_direct_transfer() {
    let suffix = unique("direct");
    let a_id = format!("{suffix}-a");
    let b_id = format!("{suffix}-b");
    let (a, _a_dir) = make_core("LAN A", &a_id).await;
    let (b, _b_dir) = make_core("LAN B", &b_id).await;
    register(&a, "A").await;
    register(&b, "B").await;
    let mut a_events = a.subscribe();
    let mut b_events = b.subscribe();
    wait_connected(&a, &mut a_events).await;
    wait_connected(&b, &mut b_events).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    for _round in 0..2 {
        let _peers = a.sync_roster().await.expect("同步 A 名册");
    }
    b.sync_roster().await.expect("同步 B 名册");
    for (_tag, core) in [("A", &a), ("B", &b)] {
        let _peers = core.list_local_peers().await.expect("本地名册");
    }
    let rtt = wait_lan_route(&a, &b_id).await;
    assert!(rtt.is_some(), "应当通过 TCP/TLS 探测到 RTT");
    wait_lan_route(&b, &a_id).await;

    let dir = tempfile::tempdir().expect("发送目录");
    let path = dir.path().join("lan-直连.bin");
    let size = 12 * 1024 * 1024 + 12345;
    let mut bytes = vec![0u8; size];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = (index * 31 % 251) as u8;
    }
    std::fs::write(&path, &bytes).expect("写测试文件");
    let sent = a
        .send_file(&b_id, &path.to_string_lossy(), false)
        .await
        .expect("发送文件");
    assert_eq!(sent.transport, "lan", "存在 LAN 路由时必须走直连");

    // LAN 是接收方拉取：等 B 收到 file_offer 并接受后，发送方任务才会完成。
    let recv_task = tokio::time::timeout(Duration::from_secs(30), async {
        let mut n = 0;
        loop {
            n += 1;
            if let Some(task) = b
                .list_transfers()
                .expect("B 任务")
                .into_iter()
                .find(|task| task.task_id == sent.task_id)
            {
                return task;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("B 应看到待收任务");
    let save_dir = tempfile::tempdir().expect("接收目录");
    let accepted = b
        .accept_file(&recv_task.task_id, &save_dir.path().to_string_lossy())
        .await
        .expect("接受文件");
    let done = wait_done(&b, &accepted.task_id).await;
    wait_done(&a, &sent.task_id).await;
    let received = std::fs::read(&done.local_path).expect("读取接收文件");
    assert_eq!(received.len(), bytes.len());
    assert_eq!(received, bytes, "接收内容必须与发送内容一致");
}
