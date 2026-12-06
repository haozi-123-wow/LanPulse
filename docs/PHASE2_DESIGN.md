# Phase 2：外网中转传文件 完整详细设计文档

> 本文档是 [ARCHITECTURE.md](ARCHITECTURE.md) 中 **Phase 2（外网中转传文件）** 的可执行级详细设计，承接 [PHASE1_DESIGN.md](PHASE1_DESIGN.md)，覆盖腾讯云 COS 桶配置、服务端预签名与分片中转接口、客户端本地断点续传存储、Rust 传输引擎、**三端系统级快捷发送集成（Debian 右键菜单 / Windows 经典与 Win11 一级右键菜单 / Windows 系统共享 / Android 系统分享菜单）**、Flutter 传输界面及完整验收清单。

---

## 1. 阶段目标与边界

### 1.1 本阶段交付目标
1. **服务端 COS 中转能力（Node.js `server/`）**：
   - 接入腾讯云 COS（私有桶），所有凭证与签名逻辑 100% 收口在服务端，**客户端零腾讯云 SDK / STS 依赖**；
   - 实现 `< 16MB` 单次预签名直传与 `≥ 16MB` 分片上传（默认 8MB/片）完整生命周期接口；
   - 实现接收方离线任务拉取、预签名下载、收完校验后主动删除 COS 对象、取消/中止清理；
   - 严格校验设备归属、路径前缀隔离（`relay/{group_id}/{task_id}/`）与单文件大小上限。
2. **Rust 传输引擎（`core/`）**：
   - 在 `core/Cargo.toml` 为 `reqwest` 与 `tokio-tungstenite` 启用 `rustls` HTTPS/WSS 支持（访问腾讯云 COS HTTPS 域名必需）；
   - 新增本地 SQLite `transfer_tasks` 与 `transfer_chunks` 表，支持上传/下载断点续传；
   - 实现大文件流式 SHA-256 计算、分片并发上传（3 并发）、HTTP `Range` 分段下载与过期 URL 自动续签；
   - 实现目标目录磁盘空间预检、`.part` 临时文件原子落盘、重名自动追加序号；
   - 导出传输相关 FRB 接口与节流进度事件。
3. **三端系统级快捷发送与单实例集成（`app/` + 平台原生层）**：
   - **桌面端单实例 IPC**：统一支持 `lanpulse --send <file1> [file2 ...]`，主进程在线时通过本地 IPC 转发文件并唤起发送确认面板，杜绝多开抢 SQLite / WSS `4004` 顶号；
   - **Debian / Linux**：适配 GNOME (Nautilus)、KDE (Dolphin)、XFCE (Thunar)、Cinnamon (Nemo) 右键菜单，支持 App 内一键安装/卸载；
   - **Windows**：适配 Win10 经典右键菜单、**Win11 现代一级右键菜单（`IExplorerCommand`）** 以及 **Windows 系统共享目标（Share Target）**；
   - **Android**：注册系统 **分享菜单（Share Sheet，`ACTION_SEND` / `ACTION_SEND_MULTIPLE`）**，支持从相册/文件管理器/微信等 App 一键分享单文件或多文件给电脑。
4. **Flutter 传输 UI（`app/`）**：
   - 文件发送入口（选目标设备 + 选文件，支持系统右键/分享菜单直接带入文件列表）；
   - 传输任务列表（发送/接收状态、速度与百分比进度条、暂停/继续、取消、打开所在目录）；
   - 接收模式设置（手动确认接收 / 指定目录自动接收）。

### 1.2 本阶段不做（留待后续阶段）
- 局域网 TLS 直连传输与自动路由切换（Phase 3，但本阶段保留 `transport = "cos"` 字段以便无缝扩展）
- 端到端加密（已拍板不做 E2EE，依赖 HTTPS + COS 私有桶 + 可选 SSE-COS）
- 相册浏览与缩略图流式代理（Phase 4）

---

## 2. 腾讯云 COS 桶配置与环境变量

### 2.1 腾讯云 COS 控制台前置配置
1. **访问权限**：私有读写（严禁公有读/公有写）。
2. **生命周期规则（兜底清理，防客户端异常退出留垃圾）**：
   - 规则 1：前缀 `relay/`，对象创建 **3 天后自动删除**。
   - 规则 2：前缀 `relay/`，未完成的分片上传（Multipart Upload）**1 天后自动清理碎片**。
3. **子账号 CAM 最小权限策略**：仅授予该桶 `relay/*` 前缀的 `PutObject`、`GetObject`、`DeleteObject`、`InitiateMultipartUpload`、`UploadPart`、`CompleteMultipartUpload`、`AbortMultipartUpload` 权限。

### 2.2 服务端新增环境变量（追加至 `server/.env.example`）

```env
# ===== 腾讯云 COS 配置 =====
COS_SECRET_ID=your_cos_secret_id
COS_SECRET_KEY=your_cos_secret_key
COS_BUCKET=lanpulse-relay-1250000000
COS_REGION=ap-guangzhou
# 可选：若开启服务端加密（免费）
COS_SSE_AES256=true
# 可选：下载走自定义 CDN 域名（上传仍直连 COS 源站）
# COS_DOWNLOAD_DOMAIN=https://cdn.example.com

# ===== 文件传输策略 =====
# 单文件最大限制（默认 2GB = 2147483648 字节）
TRANSFER_MAX_FILE_SIZE=2147483648
# 单传与分片阈值（默认 16MB = 16777216 字节）
TRANSFER_MULTIPART_THRESHOLD=16777216
# 默认分片大小（默认 8MB = 8388608 字节，需满足 COS 1MB~5GB 范围且总片数 <= 10000）
TRANSFER_CHUNK_SIZE=8388608
# 预签名 URL 有效期（秒，默认 900s = 15 分钟）
TRANSFER_SIGN_EXPIRES_SEC=900
# 任务记录保留时长（毫秒，默认 72 小时，与 COS 生命周期对齐）
TRANSFER_TASK_TTL_MS=259200000
```

> **服务端依赖**：在 `server/package.json` 增加 `cos-nodejs-sdk-v5`；本地测试环境支持注入 `CosProvider` 接口的 Mock 实现，便于无外网时跑完整 E2E 自动化测试。

---

## 3. 数据库表结构（Phase 2）

### 3.1 服务端 MySQL 5.7（复用 Phase 1 的 `transfer_tasks`）
Phase 1 的 [001_init.sql](file:///home/haozi/文档/kaifa/LanPulse/server/sql/001_init.sql) 已创建 `transfer_tasks` 表。在 `server/sql/002_transfer_indexes.sql` 补充完成时间与发送方索引：

```sql
ALTER TABLE `transfer_tasks`
  ADD COLUMN `completed_at` BIGINT UNSIGNED DEFAULT NULL AFTER `expires_at`,
  ADD KEY `idx_tasks_from_status` (`from_device_id`, `status`);
```

> `cos_key` 严格由服务端生成，格式固定为：`relay/{group_id}/{task_id}/{safe_name}`。`safe_name` 对原文件名做路径清洗（剥离 `/`、`\`、`..`、控制字符，长度截断至 120 字节），杜绝路径穿越。

### 3.2 客户端本地 SQLite（`core/src/storage.rs` 增量建表）

```sql
-- 文件传输任务表（发送/接收统一）
CREATE TABLE IF NOT EXISTS transfer_tasks (
  task_id        TEXT PRIMARY KEY,
  direction      TEXT NOT NULL,            -- 'send' | 'recv'
  peer_device_id TEXT NOT NULL,
  transport      TEXT NOT NULL DEFAULT 'cos', -- 'cos' | 'lan'
  file_name      TEXT NOT NULL,
  local_path     TEXT NOT NULL,            -- 发送方为源路径；接收方为最终目标路径
  temp_path      TEXT,                     -- 接收方临时 .part 路径
  cleanup_source INTEGER NOT NULL DEFAULT 0, -- 1 表示 Android 分享缓存文件，传完/取消后自动清理
  file_size      INTEGER NOT NULL,
  file_sha256    TEXT NOT NULL,
  upload_mode    TEXT NOT NULL,            -- 'single' | 'multipart'
  chunk_size     INTEGER NOT NULL,
  total_chunks   INTEGER NOT NULL,
  done_bytes     INTEGER NOT NULL DEFAULT 0,
  status         TEXT NOT NULL,            -- 'pending' | 'running' | 'paused' | 'done' | 'failed' | 'canceled'
  error_message  TEXT,
  created_at     INTEGER NOT NULL,
  updated_at     INTEGER NOT NULL
);

-- 分块进度表（上传记录 COS ETag，下载记录已完成字节段）
CREATE TABLE IF NOT EXISTS transfer_chunks (
  task_id      TEXT NOT NULL,
  chunk_index  INTEGER NOT NULL,           -- 从 1 开始，与 COS PartNumber 对齐
  byte_offset  INTEGER NOT NULL,
  byte_length  INTEGER NOT NULL,
  etag         TEXT,                       -- 上传完成后 COS 响应头返回的 ETag
  status       TEXT NOT NULL DEFAULT 'pending', -- 'pending' | 'done'
  PRIMARY KEY (task_id, chunk_index)
);
```

---

## 4. 状态机与核心传输流程

### 4.1 服务端任务状态机
```text
init ──(multipart 申请分片)──► uploading ──(complete)──► ready ──(接收方收完删对象)──► completed
 │                                │                        │
 └──(single 直接 complete)────────┼────────────────────────┤
 │                                │                        │
 └──────────────(abort / cancel)──┴────────────────────────┴──► aborted
                                                           └──► expired（超过 expires_at）
```

### 4.2 小文件发送流程（`< 16MB`，`single`）
1. 发送方计算本地文件 `file_size` 与流式 `file_sha256`，落盘本地 `transfer_tasks`（`status = 'running'`）。
2. 调用 `POST /api/v1/cos/upload/init` → 服务端返回 `task_id`、`mode = "single"`、预签名 `put_url`（签名锁定 `Content-Length` 与 `x-cos-server-side-encryption`）。
3. Rust `reqwest` 流式 `PUT` 文件直传 COS（按 250ms 节流推送进度事件）。
4. 上传成功后调用 `POST /api/v1/cos/upload/:task_id/complete` → 服务端通过 COS `HeadObject` 校验对象存在且大小一致，置状态为 `ready`，并**通过 WSS 向接收方推送 `file_offer`**（若接收方离线，任务留在服务端 `ready` 队列，等其上线拉取）。

### 4.3 大文件分片与断点续传流程（`≥ 16MB`，`multipart`）
1. 发送方计算 `file_size`、`file_sha256`，调用 `POST /api/v1/cos/upload/init` → 服务端调 COS `InitiateMultipartUpload`，返回 `task_id`、`mode = "multipart"`、`chunk_size`（8MB）、`total_parts`。
2. 客户端在本地 `transfer_chunks` 生成 `1..=total_parts` 分片记录。
3. 客户端按批（每次最多 20 片）找出 `status == 'pending'` 的 `part_numbers`，调 `POST /api/v1/cos/upload/:task_id/parts` 获取对应预签名 `PUT URL`。
4. Rust 以 **3 并发** 读取对应偏移字节并 `PUT` 到 COS，每片成功后提取响应头 `ETag` 写入 `transfer_chunks(status='done', etag=...)`。
5. **中断/暂停续传**：重新启动任务时，查本地 `transfer_chunks` 中未完成的 `part_numbers`，重新向服务端申请新预签名 URL 继续上传。
6. 全部分片完成后，取出所有 `{ part_number, etag }` 调用 `POST /api/v1/cos/upload/:task_id/complete` → 服务端调 COS `CompleteMultipartUpload`，置状态为 `ready` 并推送 `file_offer`。

### 4.4 接收方下载、校验与清理流程
1. **发现待收文件**：
   - 在线时收到 WSS `file_offer`；
   - 启动/重连收到 `auth_ok` 后自动调用 `GET /api/v1/cos/tasks?direction=incoming&status=ready` 拉取离线期间堆积的待收任务。
   - 若用户开启了“默认目录自动接收”，则自动触发 `accept_file`；否则展示待收卡片由用户点「接收」或「拒绝」。
2. **预检与落盘准备**：
   - 检查目标目录可用磁盘空间（要求 `>= file_size + 32MB`）；
   - 创建临时文件 `<save_dir>/.<safe_name>.<task_id前8位>.lanpulse.part`；
   - 按 8MB 切分下载记录写入 `transfer_chunks`。
3. **断点下载**：
   - 调用 `GET /api/v1/cos/download/:task_id` 获取预签名 `GET URL`；
   - 按未完成分片以 2 并发发送 `GET` + `Range: bytes={start}-{end}`，按偏移写入 `.part`；
   - 若下载过程中遇 `403`（URL 15 分钟过期），自动重调 `GET /api/v1/cos/download/:task_id` 续签并无缝继续。
4. **校验、重名处理与清理**：
   - 全部完成后对 `.part` 计算整文件 `SHA-256`，与 `file_sha256` 比对：
     - 不一致：标记 `failed`，不覆盖目标文件，不删云端对象；
     - 一致：若目标路径已存在同名文件，自动递增为 `name (1).ext`、`name (2).ext`……然后原子 `rename` 落盘；
   - 落盘成功后调用 `DELETE /api/v1/cos/tasks/:task_id`：服务端删除 COS 对象，将任务置为 `completed`，并通过 WSS 向发送方推送 `file_completed`。

---

## 5. 服务端 HTTP API 契约（全部强制 Ed25519 鉴权）

### 5.1 新增错误码
| HTTP 状态码 | 错误码 `code` | 含义 |
| --- | --- | --- |
| `400` | `FILE_TOO_LARGE` | 超过 `TRANSFER_MAX_FILE_SIZE` |
| `400` | `INVALID_TASK_STATE` | 当前任务状态不允许该操作（如已取消/已完成） |
| `404` | `TASK_NOT_FOUND` | 任务不存在 |
| `410` | `TASK_EXPIRED` | 任务已超过有效期 |
| `502` | `COS_ERROR` | 腾讯云 COS 接口调用失败 |

### 5.2 接口明细

#### 1) 初始化上传：`POST /api/v1/cos/upload/init`
- 请求体：
  ```json
  {
    "to_device_id": "dev-b",
    "file_name": "video.mp4",
    "file_size": 104857600,
    "file_sha256": "<64-char hex>"
  }
  ```
- 校验：`to_device_id` 必须同组且 `status == 'active'`（且非本机）；`0 < file_size <= TRANSFER_MAX_FILE_SIZE`；`file_sha256` 为 64 位小写 hex。
- 响应（`201`）：
  - 单传模式（`file_size < 16MB`）：
    ```json
    {
      "ok": true,
      "data": {
        "task_id": "task-uuid",
        "upload_mode": "single",
        "put_url": "https://...",
        "required_headers": {
          "Content-Length": "1048576",
          "x-cos-server-side-encryption": "AES256"
        },
        "expires_at": 1796400900000
      }
    }
    ```
  - 分片模式（`file_size >= 16MB`）：
    ```json
    {
      "ok": true,
      "data": {
        "task_id": "task-uuid",
        "upload_mode": "multipart",
        "chunk_size": 8388608,
        "total_parts": 13,
        "expires_at": 1796659200000
      }
    }
    ```

#### 2) 批量申请分片预签名 URL：`POST /api/v1/cos/upload/:task_id/parts`
- 校验：仅 `from_device_id` 可调用；`upload_mode === 'multipart'`；状态为 `init` 或 `uploading`；单次最多申请 50 片；`1 <= part_number <= total_parts`。
- 请求体：`{ "part_numbers": [1, 2, 3, 4] }`
- 响应（`200`）：
  ```json
  {
    "ok": true,
    "data": {
      "task_id": "task-uuid",
      "parts": [
        { "part_number": 1, "put_url": "https://...", "expires_at": 1796400900000 }
      ]
    }
  }
  ```

#### 3) 完成上传：`POST /api/v1/cos/upload/:task_id/complete`
- 校验：仅 `from_device_id` 可调用；状态为 `init` 或 `uploading`。
- 请求体：`single` 模式 `{}`；`multipart` 模式 `{ "parts": [{ "part_number": 1, "etag": "\"abc...\"" }] }`。
- 动作：`single` 调 COS `HeadObject` 校验大小；`multipart` 调 COS `CompleteMultipartUpload`；更新状态为 `ready`，并通过 WSS 向 `to_device_id` 推送 `file_offer`。
- 响应：`200 { "ok": true, "data": { "task_id": "task-uuid", "status": "ready" } }`

#### 4) 中止/取消任务：`POST /api/v1/cos/tasks/:task_id/abort`
- 校验：`from_device_id` 或 `to_device_id` 均可调用。
- 动作：清理 COS 未完成分片（`AbortMultipartUpload`）或已上传对象（`DeleteObject`），状态置为 `aborted`，向对端推送 `file_cancel`。
- 响应：`200 { "ok": true, "data": { "task_id": "task-uuid", "status": "aborted" } }`

#### 5) 查询待收/历史任务（离线追平）：`GET /api/v1/cos/tasks`
- Query 参数：`direction=incoming|outgoing|all`（默认 `incoming`）、`status=ready|all`（默认 `ready`）、`limit=50`。
- 校验：仅返回 `group_id` 匹配且 `from_device_id == caller` 或 `to_device_id == caller` 的未过期记录。
- 响应：`200 { "ok": true, "data": { "tasks": [ ... ] } }`

#### 6) 申请预签名下载 URL：`GET /api/v1/cos/download/:task_id`
- 校验：仅 `to_device_id` 可调用；状态必须为 `ready` 且未过期。
- 响应：`200 { "ok": true, "data": { "task_id": "...", "get_url": "https://...", "file_size": 104857600, "file_sha256": "...", "expires_at": 1796400900000 } }`

#### 7) 收完确认并删除 COS 对象：`DELETE /api/v1/cos/tasks/:task_id`
- 校验：仅 `to_device_id` 可调用；状态为 `ready`（若已 `completed` 幂等返回成功）。
- 动作：调 COS `DeleteObject` 清理对象，更新状态为 `completed` 与 `completed_at`，向 `from_device_id` 推送 `file_completed`。
- 响应：`200 { "ok": true, "data": { "task_id": "...", "status": "completed" } }`

---

## 6. WSS 实时协作信令（复用 Phase 1 Envelope）

| `type` | 方向 | `ttl_ms` | `payload` 核心字段 |
| --- | --- | --- | --- |
| `file_offer` | Server → Receiver | `86400000` | `{ task_id, from_device_id, file_name, file_size, file_sha256, transport: "cos", expires_at }` |
| `file_cancel` | Server → Peer | `86400000` | `{ task_id, by_device_id, reason }` |
| `file_completed` | Server → Sender | `86400000` | `{ task_id, by_device_id, completed_at }` |

---

## 7. Rust Core（`core/`）模块与 FRB 接口设计

### 7.1 `core/Cargo.toml` 关键调整
- `reqwest` 开启 `rustls-tls` 与 `stream`（支持 `https://` 直连 COS 与流式大文件传输）。
- `tokio-tungstenite` 同步开启 `rustls-tls-webpki-roots`（一并打通公网 `https://` / `wss://` 域名）。

### 7.2 模块划分（`core/src/transfer/`）
- `mod.rs`：传输调度器 `TransferManager`，管理并发任务取消令牌、暂停/恢复与多文件入队。
- `uploader.rs`：流式 SHA-256 计算、单传 PUT、3 并发分片上传、失败分片指数退避重试（最多 3 次）；若 `cleanup_source == 1`，任务完成或取消后自动删除缓存源文件。
- `downloader.rs`：磁盘空间校验、`Range` 分段下载、403 自动续签 GET URL、整文件 SHA-256 校验、重名编号与原子 `rename`。
- `filename.rs`：安全文件名清洗与重名生成器（`report.pdf` → `report (1).pdf`）。

### 7.3 新增 FRB 导出接口（`core/src/api/mod.rs`）

```rust
// 发起发送单个或多个文件（cleanup_source 为 true 时，传完/取消后删除临时副本，供 Android 分享使用）
pub async fn send_file(
    to_device_id: String,
    local_path: String,
    cleanup_source: bool,
) -> Result<TransferTaskInfo, CoreError>;

// 接收并下载指定任务到指定目录
pub async fn accept_file(task_id: String, save_dir: String) -> Result<TransferTaskInfo, CoreError>;

// 暂停 / 恢复 / 取消任务
pub async fn pause_transfer(task_id: String) -> Result<(), CoreError>;
pub async fn resume_transfer(task_id: String) -> Result<(), CoreError>;
pub async fn cancel_transfer(task_id: String) -> Result<(), CoreError>;

// 拉取服务端待收离线任务并合并入本地列表
pub async fn sync_incoming_transfers() -> Result<Vec<TransferTaskInfo>, CoreError>;

// 查询本地全部传输任务
pub async fn list_transfers() -> Result<Vec<TransferTaskInfo>, CoreError>;
```

**新增核心事件（推送给 Flutter UI，进度按 250ms 节流）**：
- `TransferOffered { task: TransferTaskInfo }`
- `TransferProgress { task_id, done_bytes, total_bytes, speed_bps }`
- `TransferStateChanged { task_id, status, local_path, error_message }`

---

## 8. 三端系统级快捷发送集成（右键菜单 & 系统共享）

本节定义如何让用户在 **Debian、Windows（含 Win11）、Android** 三个平台的系统文件管理器或相册中，**无需先打开 LanPulse** 即可一键发起文件发送。

### 8.1 桌面端公共底座：单实例 IPC 与命令行协议
为防止右键多选或后台常驻时拉起多个进程（抢 SQLite 锁 + 触发 WSS `4004` 顶号），Linux 与 Windows 统一使用以下协议：

- **命令行格式**：`lanpulse --send <path1> [path2 ...]`
- **IPC 通道**：
  - Linux：Unix Domain Socket `$XDG_RUNTIME_DIR/lanpulse.sock`（无 `XDG_RUNTIME_DIR` 时回退 `/tmp/lanpulse-$UID.sock`，权限 `0600`）
  - Windows：Named Pipe `\\.\pipe\LanPulseSingleInstance-<Username>`
- **多选防抖聚合（300ms）**：Windows 经典右键菜单选中 N 个文件时，Explorer 会同时启动 N 个进程分别传 1 个路径。主进程收到首个 `--send` IPC 消息后，启动 **300ms 滑动聚合窗口**，把同一批到达的文件路径合并为一个发送批次，再弹出一次「选择目标设备」确认对话框（若同组仅有一台活跃目标设备且用户勾选“默认快速发送”，可直接开始传输）。
- **冷启动兼容**：若检测不到已有主进程，则正常启动主程序并在初始化完成后自动弹出发送对话框。

### 8.2 Debian / Linux 右键菜单集成（免 root）
在 Flutter 设置页提供「**安装 / 卸载文件管理器右键菜单**」开关，自动探测桌面环境并写入用户目录（全部免 `sudo`）：

| 桌面环境 / 文件管理器 | 写入路径 | 机制与说明 |
| --- | --- | --- |
| **GNOME（Nautilus）一级菜单** | `~/.local/share/nautilus-python/extensions/lanpulse_send.py` | 若检测到系统已装 `python3-nautilus`，注册一级右键菜单「通过 LanPulse 发送」，支持多选，调用 `lanpulse --send ...` |
| **GNOME（Nautilus）零依赖降级** | `~/.local/share/nautilus/scripts/通过LanPulse发送` | 未装 `python3-nautilus` 时自动降级写入可执行脚本，读取 `$NAUTILUS_SCRIPT_SELECTED_FILE_PATHS`，位于「右键 → 脚本」 |
| **KDE Plasma（Dolphin）** | `~/.local/share/kio/servicemenus/lanpulse-send.desktop`（KDE 5 兼容 `kservices5/ServiceMenus/`） | 原生一级右键菜单，`MimeType=application/octet-stream;all/allfiles;`，`Exec=lanpulse --send %F` |
| **XFCE（Thunar）** | `~/.config/Thunar/uca.xml` | 追加自定义动作，`command` 为 `lanpulse --send %F`，匹配所有文件 |
| **Cinnamon（Nemo）** | `~/.local/share/nemo/actions/lanpulse-send.nemo_action` | 原生一级右键菜单，`Selection=notnone`，`Exec=lanpulse --send %F` |

### 8.3 Windows 右键菜单（Win10 经典 + Win11 现代一级）与 Windows 系统共享

Windows 端分为**无打包身份（免打包便携版）**与**有打包身份（MSIX / Sparse Package，解锁 Win11 现代菜单与系统共享）**两层：

1. **Win10 / Win11 经典右键菜单（便携版即开即用，免管理员）**：
   - 在 App 设置页提供一键注册/卸载，写入当前用户注册表：
     ```text
     HKCU\Software\Classes\*\shell\LanPulseSend
       (Default) = "通过 LanPulse 发送"
       Icon      = "<lanpulse.exe路径>,0"
     HKCU\Software\Classes\*\shell\LanPulseSend\command
       (Default) = "\"<lanpulse.exe路径>\" --send \"%1\""
     ```
   - 同时可选在 `%APPDATA%\Microsoft\Windows\SendTo\` 创建「发送到 → LanPulse」快捷方式作为补充。

2. **Win11 现代一级右键菜单（无需点“显示更多选项”）**：
   - Win11 现代上下文菜单强制要求 **Package Identity** + COM `IExplorerCommand` 实现。
   - 在 `app/windows/shell_ext/` 新增轻量 C++ COM DLL（`LanPulseShellExt.dll`），实现 `IExplorerCommand`：
     - `GetTitle()` 返回 `"通过 LanPulse 发送"`；
     - `GetIcon()` 返回主程序图标资源；
     - `Invoke(IShellItemArray* psiItemArray, ...)` 一次性枚举全部选中文件，通过 Named Pipe 直接推送给主进程（或拉起 `lanpulse.exe --send ...`），**天然支持多选且只触发一次**。
   - 在 `AppxManifest.xml` 中注册 `desktop4:FileExplorerContextMenus`（针对 `ItemType="*"` 绑定该 COM CLSID）。

3. **Windows 系统共享目标（Share Target，右键 → 共享 / 照片应用共享）**：
   - 在同一份 `AppxManifest.xml` 中声明共享目标扩展：
     ```xml
     <uap:Extension Category="windows.shareTarget">
       <uap:ShareTarget Description="通过 LanPulse 发送到其他设备">
         <uap:SupportedFileTypes>
           <uap:SupportsAnyFileType />
         </uap:SupportedFileTypes>
         <uap:DataFormat>StorageItems</uap:DataFormat>
       </uap:ShareTarget>
     </uap:Extension>
     ```
   - 在 `app/windows/runner/` Win32 入口检测 `ShareTargetActivated` 激活参数（通过 WinRT `ShareOperation`）：
     - 从 `ShareOperation.Data.GetStorageItemsAsync()` 提取所有 `IStorageFile.Path`（若来源是内存虚拟文件无磁盘路径，则流式落盘到 `%LOCALAPPDATA%\LanPulse\share_inbox\` 并标记 `cleanup_source = true`）；
     - 推送至主窗口的「选择目标设备发送」页面，并调用 `ShareOperation.ReportCompleted()` 关闭系统共享浮层。

4. **Windows 打包说明**：
   - 使用 Flutter `msix` 打包（或非打包 EXE 配合 `Sparse Package` 稀疏包 + `Add-AppxPackage -ExternalLocation` 注册）赋予应用 Package Identity，一次性同时点亮 **Win11 一级右键菜单** 与 **Windows 系统共享**。开发自用阶段提供一键生成自签名开发证书与安装脚本（`app/windows/scripts/install_msix_dev.ps1`）。

### 8.4 Android 系统分享菜单（Share Sheet）
在 `app/android/` 实现系统级分享接收，支持从相册、微信、QQ、文件管理器等任意 App 点击「分享 → LanPulse」：

1. **Manifest 声明（`app/android/app/src/main/AndroidManifest.xml`）**：
   - `MainActivity` 设置 `android:launchMode="singleTask"`，避免重复启动多实例；
   - 添加两条 `intent-filter`：
     - `android.intent.action.SEND`（`CATEGORY_DEFAULT`，`mimeType="*/*"`）
     - `android.intent.action.SEND_MULTIPLE`（`CATEGORY_DEFAULT`，`mimeType="*/*"`）
2. **原生 Intent 解析与 `content://` 落盘桥接（Kotlin `MainActivity.kt`）**：
   - 在 `onCreate` 与 `onNewIntent` 中解析 `Intent.EXTRA_STREAM`（单 `Uri` 或 `ArrayList<Uri>`）；
   - 通过 `ContentResolver` 查询 `OpenableColumns.DISPLAY_NAME` 获取真实文件名，流式拷贝至应用私有缓存 `<cacheDir>/share_inbox/<uuid>/<display_name>`（在后台 IO 线程执行，避免大视频阻塞主线程）；
   - 通过 Flutter `MethodChannel("lanpulse/share")` 将本地路径列表（附 `cleanupSource = true`）推送给 Dart 层，自动跳转到「选择目标设备发送」确认页；
   - 文件上传完成或取消后，Rust 端根据 `cleanup_source = 1` 自动删除缓存副本，防止占用手机存储；App 启动时亦清理超过 24 小时的残留 `share_inbox/` 缓存。

---

## 9. 开发实施顺序与验收清单

### 9.1 推荐开发顺序
1. **Step 2.1（服务端 COS 层与接口）**：实现 `CosProvider`（真实 `cos-nodejs-sdk-v5` + 内存 Mock）、7 个 COS 路由、MySQL `002_transfer_indexes.sql`、WSS 通知与服务端 E2E 测试。
2. **Step 2.2（Rust Core TLS + 传输引擎）**：启用 `rustls`、新增本地 SQLite 传输表、实现单传/分片上传器、Range 断点下载器、重名处理、源缓存清理与 Rust ↔ Node 集成测试。
3. **Step 2.3（Flutter 传输 UI）**：新增文件传输 Tab（发起发送、待收提示、自动/手动接收设置、进度条、暂停/继续/取消）。
4. **Step 2.4（三端系统级快捷发送）**：
   - 桌面端 `--send` 单实例 IPC（Linux Unix Socket + Windows Named Pipe + 300ms 多选聚合）；
   - Debian 桌面右键菜单一键安装/卸载；
   - Windows 经典右键 + Win11 `IExplorerCommand` DLL + `ShareTarget` + MSIX 开发构建脚本；
   - Android `ACTION_SEND` / `ACTION_SEND_MULTIPLE` + `content://` 缓存拷贝与 MethodChannel 桥接。

### 9.2 Phase 2 验收测试用例（T9 ~ T22）

| 编号 | 测试场景 | 预期结果 |
| --- | --- | --- |
| **T9** | 跨设备发送小文件（如 2MB） | 走 `single` 模式直传 COS，接收方下载校验 SHA-256 一致，落盘后 COS 对象被主动删除，服务端任务置为 `completed` |
| **T10** | 跨设备发送大文件（如 50MB~120MB） | 走 `multipart` 模式（8MB/片，3 并发），`complete` 成功合并，接收方下载后 SHA-256 逐字节一致 |
| **T11** | 上传中途暂停/强杀进程后重启恢复 | 从本地 `transfer_chunks` 跳过已完成分片，仅补传剩余分片并成功合并 |
| **T12** | 下载中途断网/暂停后恢复 | 通过 HTTP `Range` 续写 `.part` 文件，不重头下载，最终校验通过 |
| **T13** | 接收方离线期间发送文件，随后接收方上线 | 上线调用 `sync_incoming_transfers` 拿到 `ready` 任务，正常下载并触发清理 |
| **T14** | 上传中或待收时取消传输 | 调用 `abort`，COS 未完成分片或对象被清理，双方任务均变为 `canceled` |
| **T15** | 目标目录已存在同名文件 | 自动重命名为 `xxx (1).ext`，不覆盖原文件 |
| **T16** | 越权测试：设备 C 请求下载 A 发给 B 的任务 | 返回 `403 FORBIDDEN`，拒绝签发 `get_url` |
| **T17** | 超限测试：上传超过 `TRANSFER_MAX_FILE_SIZE` 的文件 | `init` 直接拦截返回 `400 FILE_TOO_LARGE` |
| **T18** | 篡改测试：下载内容与 `file_sha256` 不符 | 客户端报错标记 `failed`，不覆盖目标文件，不触发 `DELETE` 清理 |
| **T19** | Debian 文件管理器右键多选文件 → 「通过 LanPulse 发送」 | 主进程在后台时无新进程顶号（不触发 4004），主窗口直接弹出发送页并带入全部选中文件 |
| **T20** | Windows 11 右键文件（一级菜单）与经典右键多选文件 | 一级菜单直接可见「通过 LanPulse 发送」；多选文件经单实例 IPC 聚合成单次发送确认 |
| **T21** | Windows 右键 → 共享 / 照片应用共享 → 选择 LanPulse | 系统共享目标中出现 LanPulse，选中后自动带入文件到发送确认页并正常上传 |
| **T22** | Android 相册单选/多选图片 → 系统分享 → LanPulse | 正确解析 `content://` URI 并保留原文件名上传；上传完成或取消后自动清理 `share_inbox/` 缓存 |
