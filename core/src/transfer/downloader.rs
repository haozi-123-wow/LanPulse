use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::header::RANGE;

use super::{filename, Progress, TaskControl, TransferManager};
use crate::crypto;
use crate::error::CoreError;
use crate::models::TransferTaskInfo;

const MAX_ATTEMPTS: usize = 3;

/// Range 断点下载：2 并发、403 自动续签、完成后校验 SHA-256 再原子改名。
pub(crate) async fn run(manager: Arc<TransferManager>, task_id: String, control: Arc<TaskControl>) {
    let result = download(&manager, &task_id, &control).await;
    let task = manager
        .storage
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_transfer_task(&task_id)
        .ok()
        .flatten();
    match result {
        Ok(()) => {
            let _ = manager.update_state(
                &task_id,
                "done",
                task.as_ref().map(|t| t.file_size).unwrap_or(0),
                None,
            );
        }
        Err(CoreError::Cancelled) => {
            // 接收方取消：删除 .part 并通知服务端 abort（同时删除 COS 对象、告知发送方），
            // 否则云端残留文件，下次上线还会重新收到 file_offer。
            if let Some(temp) = task.as_ref().and_then(|t| t.temp_path.clone()) {
                let _ = tokio::fs::remove_file(&temp).await;
            }
            if let Err(error) = manager.api.transfer_abort(&task_id).await {
                tracing::warn!(%error, "取消下载时服务端 abort 失败");
            }
            let done = task.as_ref().map(|t| t.done_bytes).unwrap_or(0);
            let _ = manager.update_state(&task_id, "canceled", done, Some("已取消"));
        }
        Err(error) => {
            let done = task.as_ref().map(|t| t.done_bytes).unwrap_or(0);
            let _ = manager.update_state(&task_id, "failed", done, Some(&error.to_string()));
        }
    }
    manager.finish_control(&task_id);
}

async fn download(
    manager: &Arc<TransferManager>,
    task_id: &str,
    control: &Arc<TaskControl>,
) -> Result<(), CoreError> {
    let task = manager
        .storage
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_transfer_task(task_id)?
        .ok_or_else(|| CoreError::InvalidArgument("任务不存在".into()))?;
    let temp = task
        .temp_path
        .as_ref()
        .ok_or_else(|| CoreError::Protocol("接收任务缺少临时文件路径".into()))?
        .clone();

    prepare_temp_file(&temp, task.file_size).await?;
    let info = manager.api.transfer_download_info(task_id).await?;
    let url = Arc::new(StdMutex::new(info.get_url));

    let initial_done = manager
        .storage
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .transfer_done_bytes(task_id)?;
    let progress = Arc::new(Progress::new(
        Arc::clone(manager),
        task_id.to_string(),
        "downloading",
        task.file_size,
        initial_done,
    ));

    let mut pending = manager
        .storage
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pending_transfer_chunks(task_id)?;
    pending.sort_unstable();

    for batch in pending.chunks(super::PARTS_BATCH) {
        let mut stream = futures_util::stream::iter(batch.iter().copied())
            .map(|index| {
                let manager = Arc::clone(manager);
                let task = task.clone();
                let temp = temp.clone();
                let url = Arc::clone(&url);
                let progress = Arc::clone(&progress);
                let control = Arc::clone(control);
                async move {
                    download_chunk(&manager, &task, index, &temp, &url, &progress, &control).await
                }
            })
            .buffer_unordered(super::DOWNLOAD_CONCURRENCY);
        while let Some(result) = stream.next().await {
            result?;
        }
    }

    control.wait_if_paused().await;
    if *control.cancel_tx.borrow() {
        return Err(CoreError::Cancelled);
    }

    let temp_for_hash = temp.clone();
    let actual = tokio::task::spawn_blocking(move || super::sha256_file(Path::new(&temp_for_hash)))
        .await
        .map_err(|e| CoreError::Internal(format!("校验任务失败：{e}")))??;
    if !actual.eq_ignore_ascii_case(&task.file_sha256) {
        return Err(CoreError::Protocol(format!(
            "文件校验失败：期望 {}，实际 {actual}",
            task.file_sha256
        )));
    }

    let target = if task.local_path.is_empty() {
        let dir = Path::new(&temp).parent().unwrap_or(Path::new("."));
        filename::unique_target(dir, &task.file_name)
    } else {
        let target = PathBuf::from(&task.local_path);
        if target.exists() {
            let dir = target.parent().unwrap_or(Path::new("."));
            filename::unique_target(dir, &task.file_name)
        } else {
            target
        }
    };
    tokio::fs::rename(&temp, &target)
        .await
        .map_err(|e| CoreError::Internal(format!("重命名临时文件失败：{e}")))?;
    {
        let storage = manager.storage.lock().unwrap_or_else(|e| e.into_inner());
        storage.set_transfer_paths(task_id, &target.to_string_lossy(), None)?;
    }
    let _ = manager.api.transfer_delete(task_id).await;
    progress.finish();
    manager.update_state(task_id, "done", task.file_size, None)?;
    Ok(())
}

async fn prepare_temp_file(path: &str, file_size: u64) -> Result<(), CoreError> {
    let file = tokio::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path)
        .await
        .map_err(|e| CoreError::InvalidArgument(format!("创建临时文件失败：{e}")))?;
    let metadata = file
        .metadata()
        .await
        .map_err(|e| CoreError::Internal(format!("读取临时文件失败：{e}")))?;
    if metadata.len() != file_size {
        file.set_len(file_size)
            .await
            .map_err(|e| CoreError::Internal(format!("预分配临时文件失败：{e}")))?;
    }
    Ok(())
}

async fn download_chunk(
    manager: &Arc<TransferManager>,
    task: &TransferTaskInfo,
    index: u32,
    temp: &str,
    url: &Arc<StdMutex<String>>,
    progress: &Arc<Progress>,
    control: &Arc<TaskControl>,
) -> Result<(), CoreError> {
    let offset = (index as u64 - 1) * task.chunk_size;
    let length = std::cmp::min(task.chunk_size, task.file_size.saturating_sub(offset));
    let end = offset + length - 1;

    let mut attempts = 0usize;
    loop {
        control.wait_if_paused().await;
        if *control.cancel_tx.borrow() {
            return Err(CoreError::Cancelled);
        }
        attempts += 1;
        let current = url.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let response = manager
            .api
            .http()
            .get(&current)
            .header(RANGE, format!("bytes={offset}-{end}"))
            .send()
            .await;

        match response {
            Ok(response) if response.status().as_u16() == 403 => {
                let refreshed = manager.api.transfer_download_info(&task.task_id).await?;
                *url.lock().unwrap_or_else(|e| e.into_inner()) = refreshed.get_url;
                if attempts >= MAX_ATTEMPTS {
                    return Err(CoreError::Network("下载 URL 续签后仍被拒绝".into()));
                }
            }
            Ok(response) if response.status().is_success() => {
                let data = response
                    .bytes()
                    .await
                    .map_err(|e| CoreError::Network(format!("读取分片响应失败：{e}")))?;
                if data.len() as u64 != length {
                    if attempts >= MAX_ATTEMPTS {
                        return Err(CoreError::Network(format!(
                            "分片长度不符：期望 {length}，实际 {}",
                            data.len()
                        )));
                    }
                    tokio::time::sleep(Duration::from_millis(300 * attempts as u64)).await;
                    continue;
                }
                let path = temp.to_string();
                let bytes = data.to_vec();
                tokio::task::spawn_blocking(move || -> Result<(), CoreError> {
                    let mut file = std::fs::OpenOptions::new().write(true).open(&path)?;
                    file.seek(SeekFrom::Start(offset))?;
                    file.write_all(&bytes)?;
                    file.flush()?;
                    Ok(())
                })
                .await
                .map_err(|e| CoreError::Internal(format!("写入分片失败：{e}")))??;
                manager
                    .storage
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .mark_transfer_chunk_done(
                        &task.task_id,
                        index,
                        Some(&crypto::sha256_hex(&data)),
                    )?;
                progress.add(length);
                return Ok(());
            }
            Ok(response) => {
                if attempts >= MAX_ATTEMPTS {
                    return Err(CoreError::Network(format!(
                        "下载分片失败：HTTP {}",
                        response.status().as_u16()
                    )));
                }
                tokio::time::sleep(Duration::from_millis(300 * attempts as u64)).await;
            }
            Err(error) => {
                if attempts >= MAX_ATTEMPTS {
                    return Err(CoreError::Network(format!("下载分片失败：{error}")));
                }
                tokio::time::sleep(Duration::from_millis(300 * attempts as u64)).await;
            }
        }
    }
}
