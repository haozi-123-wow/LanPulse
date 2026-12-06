//! Phase 2 传输端到端测试：Rust 核心 ↔ 真实服务端 ↔ Mock COS。
//!
//! 前置：服务端以 Mock COS 启动（无 COS 凭证时自动 mock），并已迁移 001+002。
//! 运行：`cargo test --test transfer_server -- --ignored --nocapture`

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use lanpulse_core::crypto;
use lanpulse_core::models::CoreInitConfig;
use lanpulse_core::{Core, CoreEvent, WsState};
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
    format!("tx-{tag}-{}-{millis}", std::process::id())
}

async fn make_core(name: &str, device_id: &str) -> (Arc<Core>, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("创建临时数据目录");
    let seed = crypto::generate_signing_key().to_bytes();
    let config = CoreInitConfig {
        data_dir: dir.path().to_string_lossy().to_string(),
        server_url: server_url(),
        device_id: device_id.to_string(),
        name: name.to_string(),
        platform: "linux".to_string(),
        private_key: seed.to_vec(),
    };
    let core = Arc::new(Core::init(config).await.expect("初始化核心"));
    (core, dir)
}

async fn register(core: &Core, tag: &str) {
    let info = core
        .register(&deploy_secret())
        .await
        .unwrap_or_else(|e| panic!("{tag} 注册失败：{e}"));
    assert_eq!(info.status, "active");
}

async fn wait_connected(core: &Arc<Core>, tag: &str) {
    let mut rx = core.subscribe();
    core.connect_ws().await.expect("启动 WSS");
    let event = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match rx.recv().await {
                Ok(CoreEvent::WsStateChanged(WsState::Connected)) => return,
                Ok(_) => {}
                Err(_) => panic!("{tag} 事件通道关闭"),
            }
        }
    })
    .await;
    assert!(event.is_ok(), "{tag} WSS 未在 10s 内连上");
}

async fn wait_offer(core: &Core, task_id: Option<&str>) -> String {
    let mut rx = core.subscribe();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match rx.recv().await {
                Ok(CoreEvent::TransferOffered { task }) => {
                    if task_id.is_none_or(|id| id == task.task_id) {
                        return task.task_id;
                    }
                }
                Ok(_) => {}
                Err(_) => panic!("事件通道关闭"),
            }
        }
    })
    .await
    .expect("等待 file_offer 超时")
}

async fn wait_task_done(core: &Core, task_id: &str) -> lanpulse_core::TransferTaskInfo {
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let task = core
                .list_transfers()
                .expect("读取传输任务")
                .into_iter()
                .find(|t| t.task_id == task_id)
                .unwrap_or_else(|| panic!("本地缺少任务 {task_id}"));
            match task.status.as_str() {
                "done" => return task,
                "failed" | "canceled" => {
                    panic!("任务异常结束：{} {:?}", task.status, task.error_message)
                }
                _ => tokio::time::sleep(Duration::from_millis(200)).await,
            }
        }
    })
    .await
    .expect("等待传输完成超时")
}

fn write_random(path: &Path, size: usize) {
    use rand::RngCore;
    let mut buffer = vec![0u8; size];
    rand::thread_rng().fill_bytes(&mut buffer);
    std::fs::write(path, &buffer).expect("写入测试文件");
}

fn read(path: impl AsRef<Path>) -> Vec<u8> {
    std::fs::read(path).expect("读取传输结果")
}

fn find_downloaded(dir: &Path, name: &str) -> PathBuf {
    dir.join(name)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "需要先启动真实服务端（Mock COS）：cargo test --test transfer_server -- --ignored"]
async fn transfer_small_large_and_cancel() {
    // 该用例验证 COS 传输链路；本机同时具备 LAN 条件时强制关闭直连。
    std::env::set_var("LANPULSE_DISABLE_LAN", "1");
    let suffix = unique("e2e");
    let a_id = format!("{suffix}-a");
    let b_id = format!("{suffix}-b");
    let (a, _a_dir) = make_core("Tx A", &a_id).await;
    let (b, _b_dir) = make_core("Tx B", &b_id).await;
    register(&a, "A").await;
    register(&b, "B").await;

    let source_dir = tempfile::tempdir().expect("源目录");
    let save_dir = tempfile::tempdir().expect("接收目录");

    // 1) 离线小文件：A 发送时 B 未连接，B 上线后 sync 追平并接收。
    let small = source_dir.path().join("小 文件.bin");
    write_random(&small, 1024 * 1024);
    let small_task = a
        .send_file(&b_id, small.to_str().unwrap(), false)
        .await
        .expect("发送小文件");
    assert_eq!(small_task.upload_mode, "single");
    // 上传在后台完成，服务端任务 ready 后接收方才能拉取。
    wait_task_done(&a, &small_task.task_id).await;
    let synced = b.sync_incoming_transfers().await.expect("同步待收");
    assert!(
        synced
            .iter()
            .any(|t| t.task_id == small_task.task_id && t.status == "pending"),
        "离线接收方未看到待收任务"
    );
    b.accept_file(&small_task.task_id, save_dir.path().to_str().unwrap())
        .await
        .expect("接收小文件");
    let done_small = wait_task_done(&b, &small_task.task_id).await;
    assert_eq!(done_small.done_bytes, done_small.file_size);
    assert_eq!(
        read(find_downloaded(save_dir.path(), "小 文件.bin")),
        std::fs::read(&small).unwrap()
    );

    // 2) 在线大文件：20MB 触发分片上传 + Range 下载。
    wait_connected(&a, "A").await;
    wait_connected(&b, "B").await;
    let large = source_dir.path().join("large-20mb.bin");
    write_random(&large, 20 * 1024 * 1024);
    let large_hash = crypto::sha256_hex(&std::fs::read(&large).unwrap());
    let large_task = a
        .send_file(&b_id, large.to_str().unwrap(), false)
        .await
        .expect("发送大文件");
    assert_eq!(large_task.upload_mode, "multipart");
    let offered = wait_offer(&b, Some(&large_task.task_id)).await;
    assert_eq!(offered, large_task.task_id);
    b.accept_file(&large_task.task_id, save_dir.path().to_str().unwrap())
        .await
        .expect("接收大文件");
    wait_task_done(&b, &large_task.task_id).await;
    let bytes = read(find_downloaded(save_dir.path(), "large-20mb.bin"));
    assert_eq!(bytes.len(), 20 * 1024 * 1024);
    assert_eq!(crypto::sha256_hex(&bytes), large_hash);

    // 3) 取消：发大文件后立即取消，本地与服务端都进入 canceled。
    let cancel_source = source_dir.path().join("cancel-me.bin");
    write_random(&cancel_source, 18 * 1024 * 1024);
    let cancel_task = a
        .send_file(&b_id, cancel_source.to_str().unwrap(), false)
        .await
        .expect("发送待取消文件");
    a.cancel_transfer(&cancel_task.task_id)
        .await
        .expect("取消任务");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let current = a
        .list_transfers()
        .expect("读取任务")
        .into_iter()
        .find(|t| t.task_id == cancel_task.task_id)
        .expect("取消任务存在");
    assert_eq!(current.status, "canceled", "取消后状态：{}", current.status);

    let _ = broadcast::channel::<u8>(1);
}
