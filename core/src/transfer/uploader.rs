use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::header::{CONTENT_LENGTH, CONTENT_TYPE, ETAG};

use super::{Progress, TaskControl, TransferManager};
use crate::error::CoreError;
use crate::http_client::PartUrl;

const MAX_ATTEMPTS: usize = 3;

/// 小文件单次 PUT：边读边传，带 250ms 进度事件。
pub(crate) async fn run_single(
    manager: Arc<TransferManager>,
    task_id: String,
    put_url: String,
    headers: BTreeMap<String, String>,
    control: Arc<TaskControl>,
) {
    let result = upload_single(&manager, &task_id, &put_url, &headers, &control).await;
    finish(manager, task_id, result, &control).await;
}

async fn upload_single(
    manager: &Arc<TransferManager>,
    task_id: &str,
    put_url: &str,
    headers: &BTreeMap<String, String>,
    control: &TaskControl,
) -> Result<(), CoreError> {
    let task = manager
        .storage
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_transfer_task(task_id)?
        .ok_or_else(|| CoreError::InvalidArgument("任务不存在".into()))?;

    let progress = Arc::new(Progress::new(
        Arc::clone(manager),
        task_id.to_string(),
        "uploading",
        task.file_size,
        0,
    ));
    let data = tokio::fs::read(&task.local_path)
        .await
        .map_err(|e| CoreError::InvalidArgument(format!("读取文件失败：{e}")))?;
    if data.len() as u64 != task.file_size {
        return Err(CoreError::Protocol("文件在发送过程中被修改".into()));
    }

    let mut request = manager
        .api
        .http()
        .put(put_url)
        .header(CONTENT_LENGTH, data.len())
        .header(CONTENT_TYPE, "application/octet-stream")
        .body(data);
    for (name, value) in headers {
        // 预签名要求的 Content-Length 已由 reqwest 按实际 body 长度生成，
        // 再追加一次会让 Node/Fastify 以「Malformed HTTP」直接 400。
        if name.eq_ignore_ascii_case("content-length") {
            continue;
        }
        request = request.header(name.as_str(), value.as_str());
    }

    let mut cancel_rx = control.cancel_rx();
    let response = tokio::select! {
        _ = cancel_rx.changed() => return Err(CoreError::Cancelled),
        response = request.send() => response.map_err(|e| CoreError::Network(format!("上传失败：{e}")))?,
    };
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(CoreError::Network(format!(
            "上传失败：HTTP {} {}",
            status.as_u16(),
            body.chars().take(300).collect::<String>()
        )));
    }
    // 上传期间用户可能已取消：此时对象虽已落盘，也不得再宣告任务成功。
    if control.is_cancelled() {
        return Err(CoreError::Cancelled);
    }
    // 对象已落在 COS，需要通知服务端把任务置为 ready（Mock COS 也走同一流程）。
    manager.api.transfer_complete(task_id, &[]).await?;
    progress.add(task.file_size);
    progress.finish();
    Ok(())
}

/// 大文件分片上传：3 并发、ETag 落库、403 自动续签、可暂停/取消。
pub(crate) async fn run_multipart(
    manager: Arc<TransferManager>,
    task_id: String,
    control: Arc<TaskControl>,
) {
    let result = upload_multipart(&manager, &task_id, &control).await;
    finish(manager, task_id, result, &control).await;
}

async fn upload_multipart(
    manager: &Arc<TransferManager>,
    task_id: &str,
    control: &Arc<TaskControl>,
) -> Result<(), CoreError> {
    let task = {
        let storage = manager.storage.lock().unwrap_or_else(|e| e.into_inner());
        storage
            .get_transfer_task(task_id)?
            .ok_or_else(|| CoreError::InvalidArgument("任务不存在".into()))?
    };
    let initial_done = manager
        .storage
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .transfer_done_bytes(task_id)?;
    let progress = Arc::new(Progress::new(
        Arc::clone(manager),
        task_id.to_string(),
        "uploading",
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
        control.wait_if_paused().await;
        check_cancel(control)?;

        let urls = manager.api.transfer_parts(task_id, batch).await?;
        let mut urls: BTreeMap<u32, PartUrl> = urls
            .into_iter()
            .map(|part| (part.part_number, part))
            .collect();

        let mut stream = futures_util::stream::iter(batch.iter().copied())
            .map(|index| {
                let manager = Arc::clone(manager);
                let task = task.clone();
                let progress = Arc::clone(&progress);
                let control = Arc::clone(control);
                let url = urls.remove(&index);
                async move {
                    let mut url = url;
                    upload_part(&manager, &task, index, &mut url, &progress, &control).await
                }
            })
            .buffer_unordered(super::UPLOAD_CONCURRENCY);
        while let Some(result) = stream.next().await {
            result?;
        }
    }

    control.wait_if_paused().await;
    check_cancel(control)?;
    let etags = manager
        .storage
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .transfer_chunk_etags(task_id)?;
    if etags.len() != task.total_chunks as usize {
        return Err(CoreError::Protocol(format!(
            "分片数量不完整：{} / {}",
            etags.len(),
            task.total_chunks
        )));
    }
    manager.api.transfer_complete(task_id, &etags).await?;
    progress.finish();
    Ok(())
}

async fn upload_part(
    manager: &Arc<TransferManager>,
    task: &crate::models::TransferTaskInfo,
    index: u32,
    url: &mut Option<PartUrl>,
    progress: &Arc<Progress>,
    control: &Arc<TaskControl>,
) -> Result<(), CoreError> {
    let offset = (index as u64 - 1) * task.chunk_size;
    let length = std::cmp::min(task.chunk_size, task.file_size.saturating_sub(offset));
    let path = task.local_path.clone();
    let data = tokio::task::spawn_blocking(move || {
        super::read_range(std::path::Path::new(&path), offset, length)
    })
    .await
    .map_err(|e| CoreError::Internal(format!("读取分片失败：{e}")))??;

    let mut attempts = 0usize;
    loop {
        control.wait_if_paused().await;
        check_cancel(control)?;
        attempts += 1;
        let put_url = match url.as_ref() {
            Some(part) => part.put_url.clone(),
            None => {
                let refreshed = manager.api.transfer_parts(&task.task_id, &[index]).await?;
                let part = refreshed
                    .into_iter()
                    .next()
                    .ok_or_else(|| CoreError::Protocol("续签未返回分片 URL".into()))?;
                *url = Some(part.clone());
                part.put_url
            }
        };
        let response = manager
            .api
            .http()
            .put(&put_url)
            .header(CONTENT_LENGTH, data.len())
            .header(CONTENT_TYPE, "application/octet-stream")
            .body(data.clone())
            .send()
            .await;

        match response {
            Ok(response) if response.status().is_success() => {
                let etag = response
                    .headers()
                    .get(ETAG)
                    .and_then(|v| v.to_str().ok())
                    .map(ToOwned::to_owned)
                    .ok_or_else(|| CoreError::Protocol("COS 未返回 ETag".into()))?;
                manager
                    .storage
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .mark_transfer_chunk_done(&task.task_id, index, Some(&etag))?;
                progress.add(data.len() as u64);
                return Ok(());
            }
            Ok(response) if response.status().as_u16() == 403 => {
                *url = None;
                if attempts >= MAX_ATTEMPTS {
                    return Err(CoreError::Network("分片 URL 续签后仍被拒绝".into()));
                }
            }
            Ok(response) => {
                if attempts >= MAX_ATTEMPTS {
                    return Err(CoreError::Network(format!(
                        "分片上传失败：HTTP {}",
                        response.status().as_u16()
                    )));
                }
                tokio::time::sleep(Duration::from_millis(300 * attempts as u64)).await;
            }
            Err(error) => {
                if attempts >= MAX_ATTEMPTS {
                    return Err(CoreError::Network(format!("分片上传失败：{error}")));
                }
                tokio::time::sleep(Duration::from_millis(300 * attempts as u64)).await;
            }
        }
    }
}

fn check_cancel(control: &TaskControl) -> Result<(), CoreError> {
    if *control.cancel_tx.borrow() {
        Err(CoreError::Cancelled)
    } else {
        Ok(())
    }
}

/// 统一收尾：完成/取消/失败都要落库、推事件、清理控制句柄。
async fn finish(
    manager: Arc<TransferManager>,
    task_id: String,
    result: Result<(), CoreError>,
    _control: &TaskControl,
) {
    let task = manager
        .storage
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_transfer_task(&task_id)
        .ok()
        .flatten();
    let done = task.as_ref().map(|t| t.file_size).unwrap_or(0);
    match result {
        Ok(()) => {
            // 用户取消后，后台上传仍可能自然完成；状态以取消为准，不能回写成 done。
            if task.as_ref().map(|t| t.status.as_str()) != Some("done")
                && manager
                    .get(&task_id)
                    .ok()
                    .flatten()
                    .map(|t| t.status == "canceled")
                    .unwrap_or(false)
            {
                manager.finish_control(&task_id);
                return;
            }
            let _ = manager.update_state(&task_id, "done", done, None);
            if let Some(task) = &task {
                if task.peer_device_id == "*" {
                    manager.post_upload_message(task).await;
                }
                manager.cleanup_source(task);
            }
        }
        Err(CoreError::Cancelled) => {
            let done = task.as_ref().map(|t| t.done_bytes).unwrap_or(0);
            let _ = manager.api.transfer_abort(&task_id).await;
            let _ = manager.update_state(&task_id, "canceled", done, Some("已取消"));
            if let Some(task) = &task {
                manager.cleanup_source(task);
            }
        }
        Err(error) => {
            let done = task.as_ref().map(|t| t.done_bytes).unwrap_or(0);
            let _ = manager.update_state(&task_id, "failed", done, Some(&error.to_string()));
        }
    }
    manager.finish_control(&task_id);
}
