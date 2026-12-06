//! 局域网接收：并发 Range 下载、断点续传、SHA-256 校验与原子落盘。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};

use super::auth::signed_headers;
use super::{LanContext, LAN_DOWNLOAD_CHUNK, LAN_DOWNLOAD_CONCURRENCY};
use crate::crypto;
use crate::error::CoreError;
use crate::models::TransferTaskInfo;
use crate::transfer::filename;
use crate::transfer::{sha256_file, TaskControl};

pub async fn run(context: Arc<LanContext>, task: TransferTaskInfo, control: Arc<TaskControl>) {
    let task_id = task.task_id.clone();
    let result = download(&context, &task, &control).await;
    match result {
        Ok(()) => {
            if control.is_cancelled() {
                cleanup_temp(&task);
                context.transfers.update_state(
                    &task_id,
                    "canceled",
                    task.file_size,
                    Some("已取消"),
                );
            } else {
                context
                    .transfers
                    .emit_progress(&task_id, task.file_size, task.file_size, 0);
                context
                    .transfers
                    .emit_state(&task_id, "done", Some(task.local_path.clone()), None);
                let _ = context
                    .transfers
                    .update_state(&task_id, "done", task.file_size, None);
                let payload = json!({
                    "task_id": task_id,
                    "file_name": task.file_name,
                    "file_size": task.file_size,
                    "file_sha256": task.file_sha256,
                });
                let _ = send_notice(&context, "file_completed", payload).await;
            }
        }
        Err(CoreError::Cancelled) => {
            cleanup_temp(&task);
            context
                .transfers
                .update_state(&task_id, "canceled", task.done_bytes, Some("已取消"));
            let payload = json!({"task_id": task_id});
            let _ = send_notice(&context, "file_cancel", payload).await;
        }
        Err(error) => {
            tracing::warn!(task = %task_id, %error, "局域网接收失败");
            context.transfers.update_state(
                &task_id,
                "failed",
                task.done_bytes,
                Some(&error.to_string()),
            );
            context.transfers.emit_state(
                &task_id,
                "failed",
                Some(task.local_path.clone()),
                Some(error.to_string()),
            );
        }
    }
    context.transfers.finish_control(&task_id);
}

async fn download(
    context: &Arc<LanContext>,
    task: &TransferTaskInfo,
    control: &Arc<TaskControl>,
) -> Result<(), CoreError> {
    let temp = task
        .temp_path
        .as_ref()
        .ok_or_else(|| CoreError::InvalidArgument("缺少临时文件路径".into()))?;
    let target = PathBuf::from(&task.local_path);
    let pending = context
        .transfers
        .storage
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pending_transfer_chunks(&task.task_id)?;
    let initial = context
        .transfers
        .storage
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .transfer_done_bytes(&task.task_id)?;
    let progress = Arc::new(crate::transfer::Progress::new(
        Arc::clone(&context.transfers),
        task.task_id.clone(),
        "downloading",
        task.file_size,
        initial,
    ));

    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(temp)
        .map_err(|e| CoreError::Storage(format!("创建临时文件失败：{e}")))?;
    file.set_len(task.file_size)
        .map_err(|e| CoreError::Storage(format!("预分配临时文件失败：{e}")))?;
    drop(file);

    let client = crate::lan::tls::pinned_http_client(&context.cert_fp, Duration::from_secs(30))?;
    let cancelled = control.cancel_rx();
    let pending = Arc::new(tokio::sync::Mutex::new(pending.into_iter()));
    let mut handles = Vec::new();

    for _ in 0..LAN_DOWNLOAD_CONCURRENCY {
        let context = Arc::clone(context);
        let task = task.clone();
        let control = Arc::clone(control);
        let progress = Arc::clone(&progress);
        let client = client.clone();
        let temp = PathBuf::from(temp);
        let pending = Arc::clone(&pending);
        let mut cancel_rx = control.cancel_rx();
        handles.push(tokio::spawn(async move {
            loop {
                if *cancel_rx.borrow_and_update() || control.is_cancelled() {
                    return Err(CoreError::Cancelled);
                }
                control.wait_if_paused().await;
                let index = { pending.lock().await.next() };
                let Some(index) = index else {
                    return Ok::<(), CoreError>(());
                };
                let offset = (index as u64 - 1) * LAN_DOWNLOAD_CHUNK;
                let length = std::cmp::min(LAN_DOWNLOAD_CHUNK, task.file_size - offset);
                let path = format!("/lan/v1/files/{}", task.task_id);
                let headers = signed_headers(&context.device_id, &context.key, "GET", &path, b"");
                let mut request = client
                    .get(format!("{}{}", context.base_url, path))
                    .header("range", format!("bytes={offset}-{}", offset + length - 1));
                for (name, value) in headers {
                    request = request.header(name, value);
                }
                let response = tokio::select! {
                    _ = cancel_rx.changed() => return Err(CoreError::Cancelled),
                    result = request.send() => result.map_err(|e| CoreError::Network(format!("局域网下载失败：{e}")))?,
                };
                if !response.status().is_success() && response.status().as_u16() != 206 {
                    return Err(CoreError::Network(format!(
                        "局域网下载返回 {}",
                        response.status()
                    )));
                }
                let bytes = response
                    .bytes()
                    .await
                    .map_err(|e| CoreError::Network(format!("读取局域网数据失败：{e}")))?;
                if bytes.len() as u64 != length {
                    return Err(CoreError::Protocol(format!(
                        "分片长度不符：期望 {length}，收到 {}",
                        bytes.len()
                    )));
                }
                let mut file = tokio::fs::OpenOptions::new()
                    .write(true)
                    .open(&temp)
                    .await
                    .map_err(|e| CoreError::Storage(format!("打开临时文件失败：{e}")))?;
                file.seek(std::io::SeekFrom::Start(offset))
                    .await
                    .map_err(|e| CoreError::Storage(format!("定位临时文件失败：{e}")))?;
                file.write_all(&bytes)
                    .await
                    .map_err(|e| CoreError::Storage(format!("写入临时文件失败：{e}")))?;
                context
                    .transfers
                    .storage
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .mark_transfer_chunk_done(&task.task_id, index, None)?;
                progress.add(bytes.len() as u64);
            }
        }));
    }

    for handle in handles {
        match handle.await {
            Ok(Ok(())) => {}
            Ok(Err(CoreError::Cancelled)) => return Err(CoreError::Cancelled),
            Ok(Err(error)) => return Err(error),
            Err(error) => return Err(CoreError::Internal(format!("下载任务失败：{error}"))),
        }
    }
    if *cancelled.borrow() {
        return Err(CoreError::Cancelled);
    }

    let temp_owned = Path::new(temp).to_path_buf();
    let actual = tokio::task::spawn_blocking(move || sha256_file(&temp_owned))
        .await
        .map_err(|e| CoreError::Internal(format!("哈希任务失败：{e}")))??;
    if !actual.eq_ignore_ascii_case(&task.file_sha256) {
        let _ = std::fs::remove_file(temp);
        return Err(CoreError::Protocol("文件校验失败：SHA-256 不一致".into()));
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| CoreError::Storage(format!("创建保存目录失败：{e}")))?;
    }
    std::fs::rename(temp, &target)
        .map_err(|e| CoreError::Storage(format!("重命名文件失败：{e}")))?;
    let _ = filename::unique_target;
    Ok(())
}

async fn send_notice(
    context: &Arc<LanContext>,
    msg_type: &str,
    payload: Value,
) -> Result<(), CoreError> {
    let body = json!({
        "id": uuid::Uuid::new_v4().to_string(),
        "type": msg_type,
        "from": context.device_id,
        "to": context.peer_id,
        "ts": crypto::now_ms(),
        "ttl_ms": 0,
        "payload": payload,
    })
    .to_string();
    let path = "/lan/v1/message";
    let headers = signed_headers(
        &context.device_id,
        &context.key,
        "POST",
        path,
        body.as_bytes(),
    );
    let client = crate::lan::tls::pinned_http_client(&context.cert_fp, Duration::from_secs(10))?;
    let mut request = client
        .post(format!("{}{}", context.base_url, path))
        .header("content-type", "application/json")
        .body(body);
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let response = request
        .send()
        .await
        .map_err(|e| CoreError::Network(format!("局域网消息失败：{e}")))?;
    if !response.status().is_success() {
        return Err(CoreError::Network(format!(
            "局域网消息返回 {}",
            response.status()
        )));
    }
    Ok(())
}

fn cleanup_temp(task: &TransferTaskInfo) {
    if let Some(temp) = &task.temp_path {
        let _ = std::fs::remove_file(temp);
    }
}
