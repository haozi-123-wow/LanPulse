# LanPulse 架构与协议设计文档

> 本文档为 LanPulse（Linux / Windows / Android 跨端协同工具）的落地实施基线，涵盖目录结构、鉴权与吊销、数据库表结构（服务端 MySQL 5.7 + 客户端 SQLite）、统一消息协议、API 清单、局域网路由及腾讯云 COS 分片流程。

---

## 1. 系统概述与核心原则

1. **统一身份与唯一鉴权**：每台设备本地生成 `Ed25519` 密钥对与 `device_id`。局域网直连、公网 HTTP/WSS 接口、COS 凭证签发统一使用 `device_id + timestamp + nonce + Ed25519 签名` 验签。
2. **传输层加密（不做 E2EE）**：
   - 端 ↔ 公网服务端：强制 HTTPS / WSS（TLS 1.2+）。
   - 端 ↔ 腾讯云 COS：私有桶 + HTTPS（可选开启服务端加密 SSE-COS）。
   - 局域网直连：TLS + 自签名证书指纹绑定（Certificate Pinning），无需 CA。
3. **局域网优先，公网兜底**：
   - 公网信令服务兼做“内网地址交换器”，并保留轻量化 UDP 广播作为无外网兜底。
   - 业务层统一使用同一套消息协议，不感知底层是 LAN 直连还是 WAN 中转。
4. **双端能力解耦**：通过设备 `capabilities` 字段区分手机端与桌面端能力（如 `file`、`gallery_host`、`gallery_view`、`notify_push`、`status_report`、`lock_target`），后续按能力细分功能。

---

## 2. Monorepo 目录结构

```text
LanPulse/
├── docs/
│   └── ARCHITECTURE.md          # 本文档
├── core/                        # Rust 共享核心库（通过 flutter_rust_bridge 暴露给三端）
│   ├── Cargo.toml
│   └── src/
│       ├── crypto/              # Ed25519 签验、自签名 TLS 证书生成与指纹校验、SHA-256
│       ├── protocol/            # 统一消息 Envelope、状态机、错误码
│       ├── storage/             # 客户端本地 SQLite（任务断点、对端设备、相册缓存）
│       ├── transport/           # LAN 发现/TLS 直连、WAN WSS 客户端、路由选路器
│       ├── transfer/            # 文件分块、断点续传、COS 预签名直传/分片上传
│       └── api/                 # flutter_rust_bridge 导出接口
├── app/                         # Flutter 跨平台 UI（Linux / Windows / Android）
│   ├── lib/
│   │   ├── features/            # 设备管理、文件传输、相册浏览、通知/状态、远程锁屏
│   │   └── bridge/              # FRB 生成绑定与原生平台通道封装
│   ├── android/                 # MediaStore 增量扫描、缩略图、NotificationListener、前台服务
│   ├── linux/                   # 系统托盘、状态采集、锁屏（loginctl / D-Bus / xdg-screensaver）
│   └── windows/                 # 系统托盘、状态采集、锁屏（LockWorkStation）、休眠唤醒监听
└── server/                      # Node.js 公网控制端（Fastify + ws + MySQL 5.7 / mysql2）
    ├── package.json
    ├── .env.example             # DEPLOY_SECRET、MYSQL_*、COS 密钥、桶名、单文件上限等
    └── src/
        ├── db/                  # MySQL 5.7 schema、连接池与查询封装
        ├── auth/                # Ed25519 验签中间件、时间戳窗口与 nonce 防重放缓存
        ├── routes/              # 设备注册/吊销、COS 预签名、流式缩略图中转
        ├── ws/                  # WSS 在线会话管理、信令转发、名册推送
        └── cos/                 # 腾讯云 COS 预签名与分片管理封装
```

---

## 3. 身份鉴权、注册防滥用与设备吊销

### 3.1 统一 Ed25519 签名规范

**HTTP 请求头**：
- `X-Device-Id`: 设备唯一 ID（UUIDv4）
- `X-Timestamp`: Unix 毫秒时间戳（允许偏差 `±120000ms`）
- `X-Nonce`: 随机 16 字节 hex（服务端内存 LRU/TTL 缓存 5 分钟防重放）
- `X-Signature`: Base64 编码的 Ed25519 签名

**签名原文拼接格式**（`\n` 分隔）：
```text
{METHOD}\n{PATH_AND_QUERY}\n{TIMESTAMP}\n{NONCE}\n{SHA256_HEX(BODY)}
```
> WSS 建连握手与局域网 TLS 握手复用同样字段：签名原文为 `HANDSHAKE\n{TARGET_ID_OR_SERVER}\n{TIMESTAMP}\n{NONCE}\n{CERT_FP}`。

### 3.2 注册防滥用（部署密钥）
- 服务端通过环境变量配置 `DEPLOY_SECRET`（及默认 `GROUP_ID`）。
- 首次注册设备时，请求体携带 `deploy_secret`（手动输入或通过已登录设备生成的短效二维码带入）。
- 服务端校验通过后写入设备公钥，**客户端注册成功后立即丢弃 `deploy_secret`，严禁本地持久化**。

### 3.3 设备解绑与吊销机制
- **软删除 + 名册版本号**：服务端不物理删除设备，将 `status` 置为 `revoked` 并令 `roster_version += 1`。
- **公网立即封堵**：
  1. 鉴权中间件拦截所有 `status != 'active'` 的设备，返回 `403 DEVICE_REVOKED`。
  2. 服务端立刻以关闭码 `4003` 踢掉目标设备当前活跃 WSS 连接，拒绝签发任何新 COS URL。
- **局域网协同封堵**：
  1. 吊销时服务端通过 WSS 向同组其他在线设备广播 `device_revoked`（携带最新 `roster_version`）。
  2. 其他端收到后更新本地 SQLite，若存在与被吊销设备的活跃局域网 TLS 连接则**立即断开**，后续拒绝握手。
  3. 离线设备重连 WSS 时携带本地 `roster_version`，若落后则全量拉取最新名册覆盖同步。
- **纯断网兜底**：本地 UI 支持直接“拉黑/移除”设备并立即拒绝局域网连接，恢复联网后再同步至服务端。
- **防自锁**：凭 `DEPLOY_SECRET` 始终可注册新设备接管，或直接操作服务器 MySQL 清理设备记录。

### 3.4 私钥安全存储
- Android：`Android Keystore` / `EncryptedSharedPreferences`
- Windows：DPAPI / Credential Manager
- Linux：Secret Service（`libsecret`），无桌面密钥环时回退至 `0600` 权限文件

---

## 4. 数据库表结构

### 4.1 服务端 MySQL 5.7（`lanpulse` 库）

> 严格兼容 **MySQL 5.7**：使用 `InnoDB` + `utf8mb4_unicode_ci`（不使用 8.0 专属排序规则），时间戳统一用 `BIGINT UNSIGNED` 存 Unix 毫秒，`JSON`/`TEXT` 字段不设 `DEFAULT`。

```sql
CREATE DATABASE IF NOT EXISTS `lanpulse`
  DEFAULT CHARACTER SET utf8mb4
  DEFAULT COLLATE utf8mb4_unicode_ci;

USE `lanpulse`;

-- 全局元数据（按 group_id 维护名册版本号）
CREATE TABLE `meta` (
  `meta_key` VARCHAR(64) NOT NULL,
  `meta_value` VARCHAR(255) NOT NULL,
  `updated_at` BIGINT UNSIGNED NOT NULL,
  PRIMARY KEY (`meta_key`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

-- 初始化：INSERT INTO `meta`(`meta_key`, `meta_value`, `updated_at`) VALUES ('roster_version:default', '1', 0);

-- 设备表
CREATE TABLE `devices` (
  `device_id` VARCHAR(64) NOT NULL,
  `group_id` VARCHAR(64) NOT NULL DEFAULT 'default',
  `name` VARCHAR(128) NOT NULL,
  `platform` VARCHAR(16) NOT NULL,               -- 'android' | 'linux' | 'windows'
  `pubkey` VARCHAR(128) NOT NULL,                -- Base64 Ed25519 公钥
  `cert_fp` VARCHAR(128) DEFAULT NULL,           -- 局域网自签名证书 SHA-256 指纹
  `capabilities` JSON NOT NULL,                  -- JSON 数组，如 ["file","gallery_host","notify_push"]
  `lan_endpoints` JSON DEFAULT NULL,             -- JSON 数组，如 [{"ip":"192.168.1.10","port":47821}]
  `status` VARCHAR(16) NOT NULL DEFAULT 'active',-- 'active' | 'revoked'
  `created_at` BIGINT UNSIGNED NOT NULL,
  `last_seen_at` BIGINT UNSIGNED NOT NULL,
  `revoked_at` BIGINT UNSIGNED DEFAULT NULL,
  `revoked_by` VARCHAR(64) DEFAULT NULL,
  PRIMARY KEY (`device_id`),
  KEY `idx_devices_group_status` (`group_id`, `status`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

-- COS 中转任务表（用于校验归属、路径隔离与清理）
CREATE TABLE `transfer_tasks` (
  `task_id` VARCHAR(64) NOT NULL,
  `group_id` VARCHAR(64) NOT NULL,
  `from_device_id` VARCHAR(64) NOT NULL,
  `to_device_id` VARCHAR(64) NOT NULL,
  `file_name` VARCHAR(255) NOT NULL,
  `file_size` BIGINT UNSIGNED NOT NULL,
  `file_sha256` CHAR(64) NOT NULL,
  `cos_key` VARCHAR(512) NOT NULL,               -- 严格限定 relay/{group_id}/{task_id}/{safe_name}
  `upload_mode` VARCHAR(16) NOT NULL,            -- 'single' | 'multipart'
  `cos_upload_id` VARCHAR(255) DEFAULT NULL,     -- 分片上传时的 UploadId
  `chunk_size` INT UNSIGNED DEFAULT NULL,        -- 分片大小（默认 8MB）
  `total_parts` INT UNSIGNED DEFAULT NULL,
  `status` VARCHAR(16) NOT NULL,                 -- 'init' | 'uploading' | 'ready' | 'completed' | 'aborted' | 'expired'
  `created_at` BIGINT UNSIGNED NOT NULL,
  `expires_at` BIGINT UNSIGNED NOT NULL,
  PRIMARY KEY (`task_id`),
  KEY `idx_tasks_to_status` (`to_device_id`, `status`),
  KEY `idx_tasks_group_status` (`group_id`, `status`),
  KEY `idx_tasks_expires_at` (`expires_at`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
```

### 4.2 客户端本地 SQLite（`core` 管理）

```sql
-- 本机身份元数据（私钥存系统安全存储，不存此表）
CREATE TABLE self_identity (
  device_id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  platform TEXT NOT NULL,
  pubkey TEXT NOT NULL,
  roster_version INTEGER NOT NULL DEFAULT 0
);

-- 对端设备名册缓存
CREATE TABLE peer_devices (
  device_id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  platform TEXT NOT NULL,
  pubkey TEXT NOT NULL,
  cert_fp TEXT,
  capabilities TEXT NOT NULL,
  lan_endpoints TEXT,
  status TEXT NOT NULL,              -- 'active' | 'revoked'
  updated_at INTEGER NOT NULL
);

-- 文件传输任务表（收发统一，支持断点续传与取消）
CREATE TABLE transfer_tasks (
  task_id TEXT PRIMARY KEY,
  direction TEXT NOT NULL,           -- 'send' | 'recv'
  peer_device_id TEXT NOT NULL,
  transport TEXT NOT NULL,           -- 'lan' | 'cos' | 'relay'
  file_name TEXT NOT NULL,
  local_path TEXT NOT NULL,          -- 接收方先写 .part 临时文件，校验后重命名
  file_size INTEGER NOT NULL,
  file_sha256 TEXT,
  chunk_size INTEGER NOT NULL,
  total_chunks INTEGER NOT NULL,
  status TEXT NOT NULL,              -- 'pending' | 'running' | 'paused' | 'done' | 'failed' | 'canceled'
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

-- 分块进度表（支持断点续传与 COS ETag 记录）
CREATE TABLE transfer_chunks (
  task_id TEXT NOT NULL,
  chunk_index INTEGER NOT NULL,      -- 从 1 开始，与 COS PartNumber 对齐
  byte_offset INTEGER NOT NULL,
  byte_length INTEGER NOT NULL,
  etag TEXT,                         -- COS 上传返回的 ETag
  status TEXT NOT NULL,              -- 'pending' | 'done'
  PRIMARY KEY (task_id, chunk_index)
);

-- 桌面端相册缓存索引 / 手机端增量扫描状态
CREATE TABLE gallery_cache (
  peer_device_id TEXT NOT NULL,
  media_id TEXT NOT NULL,
  file_name TEXT NOT NULL,
  mime_type TEXT NOT NULL,
  file_size INTEGER NOT NULL,
  taken_at INTEGER NOT NULL,
  modified_at INTEGER NOT NULL,
  thumb_local_path TEXT,
  PRIMARY KEY (peer_device_id, media_id)
);
```

---

## 5. 统一业务消息协议（LAN / WSS 共用）

所有控制信令、状态上报、通知推送与任务协商均使用统一的 JSON Envelope：

```json
{
  "id": "msg-uuid-v4",
  "type": "lock_screen",
  "from": "device-a-uuid",
  "to": "device-b-uuid",
  "ts": 1796400000000,
  "ttl_ms": 15000,
  "payload": {}
}
```

> **TTL 规则**：接收端或服务端收到消息时，若 `now - ts > ttl_ms` 直接丢弃，防止离线堆积的敏感控制指令在设备重新上线后误触发。

### 核心消息类型清单

| `type` | 方向 | 默认 `ttl_ms` | 说明 |
| --- | --- | --- | --- |
| `roster_sync` | Server → Client | `60000` | 下发最新设备列表、在线状态、候选内网地址与 `roster_version` |
| `device_revoked` | Server → Client | `0`（持久化追平） | 通知其他端立即吊销某设备并断开其局域网连接 |
| `lan_endpoints_update` | Client → Server → Peers | `60000` | 切网/启动时上报最新 `[{ip, port}]` 与 `cert_fp` |
| `status_report` | Client → Peers | `30000` | 手机电量/充电/网络/存储，或电脑 CPU/内存/锁屏状态（只覆盖最新快照） |
| `notification_push` | Android → Desktop | `60000` | 推送应用名、标题、正文（Android 端过滤进度条与高频静默通知） |
| `lock_screen` | Android → Desktop | `15000` | 远程锁屏指令（严格短 TTL） |
| `lock_screen_ack` | Desktop → Android | `15000` | 锁屏执行结果回执 |
| `file_offer` | Sender → Receiver | `86400000` | 发起文件传输（含 `task_id`、文件名、大小、SHA-256、通道类型 `lan`/`cos`） |
| `file_accept` / `file_cancel` | Receiver ↔ Sender | `86400000` | 接受/拒绝/取消传输 |
| `gallery_index_req` / `res` | Desktop ↔ Android | `30000` | 按 `since_modified_at` + 分页拉取手机相册增量索引 |
| `gallery_thumb_req` | Desktop → Android | `15000` | 请求手机推送缩略图（公网场景附带 `stream_id`） |
| `gallery_origin_req` | Desktop → Android | `30000` | 请求下载原图（手机端根据通道与大小返回 LAN URL、流式或触发 COS 任务） |

---

## 6. 局域网发现、路由与直连策略

1. **候选地址来源**：
   - **主路径**：公网 WSS 交换对端 `lan_endpoints`（上报前过滤 `127.0.0.1`、Docker `172.17.x.x`、WSL 等虚拟网卡，优先保留 `192.168.x.x` / `10.x.x.x` / `172.16-31.x.x`）。
   - **兜底路径**：局域网 UDP 广播（仅在公网不可达时辅助发现）。
2. **退避与触发时机**：
   - 启动 / 切网时连发 2~3 次探测（间隔 2~3s）。
   - 连续失败后按 `10s → 30s → 60s → 120s` 退避。
   - 亮屏、网络切换、用户打开 App 界面时主动重置退避并立即探测。
3. **局域网 TLS 建连**：
   - 对端有多个候选 IP 时并行发起 TCP+TLS 建连，取最先成功者。
   - 客户端跳过系统 CA 校验，严格比对服务端 TLS 证书 SHA-256 指纹与本地保存的 `cert_fp`。
   - TLS 建立后交换一次 `Ed25519` 签名握手包，校验对端 `status == 'active'`，通过即标记当前路由为 `LAN`。

---

## 7. 服务端 API 清单（Node.js Fastify + ws）

> 除 `POST /api/v1/devices/register` 外，其余所有接口均强制经过 `Ed25519` 验签与 `status == 'active'` 校验。

### 7.1 设备与名册
- `POST /api/v1/devices/register`：校验 `deploy_secret`，登记设备公钥、`capabilities`、`cert_fp`，递增 `roster_version`。
- `GET /api/v1/devices?since_version=N`：拉取最新设备名册（含在线状态与已吊销记录）。
- `POST /api/v1/devices/:id/revoke`：吊销目标设备、踢掉 WSS 并广播 `device_revoked`。
- `PUT /api/v1/devices/me/endpoints`：更新本机 `lan_endpoints` 与 `cert_fp`。

### 7.2 COS 文件中转（客户端无需腾讯云 SDK）
- `POST /api/v1/cos/upload/init`
  - 入参：`to_device_id`, `file_name`, `file_size`, `file_sha256`
  - 校验：单文件大小不超过服务端 `MAX_FILE_SIZE`；生成隔离路径 `relay/{group_id}/{task_id}/{safe_name}`。
  - 返回：
    - 若 `file_size < 16MB`：`mode = "single"` + 单次预签名 `PUT URL`（锁定 `Content-Length` 与有效期 15 分钟）。
    - 若 `file_size >= 16MB`：`mode = "multipart"` + `task_id` + `chunk_size`（默认 8MB）+ `total_parts`。
- `POST /api/v1/cos/upload/:task_id/parts`
  - 入参：`part_numbers: [1, 2, 3...]`（支持断点续传时按需申请剩余分片）。
  - 返回：对应分片的预签名 `PUT URL` 列表。
- `POST /api/v1/cos/upload/:task_id/complete`
  - 入参：`parts: [{ part_number, etag }]`（仅 multipart 需要）。
  - 动作：服务端调用 COS CompleteMultipartUpload，更新任务状态为 `ready`，返回确认。
- `POST /api/v1/cos/upload/:task_id/abort`：取消上传并清理 COS 未完成分片。
- `GET /api/v1/cos/download/:task_id`：校验当前设备为该任务接收方，返回带有效期的预签名 `GET URL`（支持 HTTP `Range` 断点续传）。
- `DELETE /api/v1/cos/tasks/:task_id`：接收方校验完 SHA-256 后主动触发删除 COS 对象（COS 桶同时配置 **3 天自动过期生命周期规则** 兜底）。

### 7.3 公网流式缩略图/小图代理（不走 COS、不落盘）
- `GET /api/v1/relay/stream/:stream_id`（桌面端拉取，带并发限流）
- `PUT /api/v1/relay/stream/:stream_id`（手机端收到 `gallery_thumb_req` 后推流，服务端内存管道直转给等待中的 `GET` 请求，超时 15s 自动关闭）

### 7.4 信令通道
- `WSS /ws`：连接 Query 或首帧携带 `Ed25519` 签名握手信息与本地 `roster_version`；负责在线状态维护、统一消息转发、心跳保活（30s）。

---

## 8. 文件传输与相册细节约定

1. **分块与续传**：
   - 局域网直连：提供轻量 HTTPS 文件端点，支持 `Range` 断点续传与 4MB~16MB 分块校验。
   - 外网 COS：`< 16MB` 单次预签名直传；`≥ 16MB` 按 8MB 分片并发上传（建议并发 3~4），每片完成记录 `etag` 至本地 `transfer_chunks` 表，中断后仅补传未完成分片。
2. **文件完整性与重名处理**：
   - 接收方先写入 `<target_dir>/.<name>.lanpulse.part`，全部接收并校验 `SHA-256` 一致后原子重命名。
   - 目标目录存在同名文件时自动追加序号（如 `photo (1).jpg`），不静默覆盖。
   - 下载前检查目标磁盘剩余空间。
3. **相册策略**：
   - Android 端基于 `MediaStore` 的 `DATE_MODIFIED` 增量扫描，按需生成 ~240px 宽 `WebP` 缩略图（10~20KB）并做本地 LRU 缓存。
   - 浏览缩略图：内网直连拉取，公网走 `/api/v1/relay/stream/:stream_id`（不走 COS）。
   - 拉取高清原图：内网直连；公网下小图（如 `< 4MB`）可走流式代理，大图复用 COS 传输流程。

---

## 9. 分阶段落地计划

| 阶段 | 核心交付 | 验收标准 |
| --- | --- | --- |
| **Phase 1：底座与鉴权** | Monorepo 骨架、`core` Ed25519 签验与本地 SQLite、`server` 设备注册/验签/防重放/吊销与 WSS | 三端可凭 `DEPLOY_SECRET` 注册、建立 WSS、互见设备名册；吊销后立刻断连且无法再请求 |
| **Phase 2：外网中转传文件** | `server` COS 单传与分片预签名接口、`core` 分块续传与校验、Flutter 传输列表 UI | 三端跨外网稳定互传小文件与 >100MB 大文件，支持中断续传、取消、校验与自动清理 |
| **Phase 3：局域网直连优先** | 内网地址交换器、退避探测、自签名 TLS 指纹校验与自动路由切换 | 同局域网自动切换 `LAN` 图标并高速直连，断内网平滑回退 `WAN/COS` |
| **Phase 4：协同能力接入** | Android 相册增量索引/缩略图/原图拉取、通知监听与电量上报、桌面端状态与远程锁屏 | 电脑端流畅浏览手机相册与通知、手机端查看电脑负载并一键锁屏（离线不误触发） |
