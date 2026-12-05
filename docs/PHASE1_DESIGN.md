# Phase 1：底座与鉴权 完整详细设计文档

> 本文档是 [ARCHITECTURE.md](ARCHITECTURE.md) 中 **Phase 1（底座与鉴权）** 的可执行级详细设计，覆盖 Monorepo 初始化、MySQL 5.7 建表与事务、Rust ↔ Node.js 跨语言 Ed25519 签验规范、HTTP/WSS 接口契约、Rust Core 模块设计及验收清单。

---

## 1. 阶段目标与边界

### 1.1 本阶段交付目标
1. **仓库骨架**：建立 `server/`、`core/`、`app/`、`docs/` 的 Monorepo 结构与基础构建配置。
2. **服务端底座（Node.js + Fastify + `ws` + MySQL 5.7）**：
   - 数据库建表与启动自检；
   - 统一 `Ed25519` 验签中间件 + 时间戳窗口 + `nonce` 防重放缓存；
   - 设备注册（`DEPLOY_SECRET` 校验）、名册同步、内网候选地址上报、设备软吊销；
   - `WSS /ws` 鉴权、心跳保活、在线状态推送、名册增量追平、吊销实时踢下线与基础信令转发。
3. **共享核心库（Rust `core/`）**：
   - `Ed25519` 密钥生成与 HTTP/WSS 签名；
   - 自签名局域网 TLS 证书与 `cert_fp`（SHA-256 指纹）生成（为 Phase 3 预埋）；
   - 客户端本地 SQLite（`self_identity`、`peer_devices`）；
   - HTTP 注册/名册/吊销客户端 + WSS 长连接与断线重连状态机；
   - 导出给 Flutter 的 `flutter_rust_bridge` 接口与事件流。
4. **最小可联调前端（Flutter `app/`）**：
   - 首次注册引导页（输入服务端地址、`DEPLOY_SECRET`、设备名）；
   - 设备列表页（展示本机与同组设备、在线/离线状态、吊销操作、连接状态指示）。

### 1.2 本阶段不做（留待后续阶段）
- 腾讯云 COS 文件上传/下载与分块续传（Phase 2）
- 局域网 TLS 直连与 UDP 广播发现（Phase 3）
- 相册扫描、缩略图流式代理、通知监听、系统状态采集与远程锁屏（Phase 4）

---

## 2. 运行环境与环境变量配置

### 2.1 工具链要求
- **服务端**：Node.js 20+ LTS、MySQL 5.7.8+（支持 `JSON` 类型）
- **核心库**：Rust stable（1.78+）
- **客户端**：Flutter 3.24+、`flutter_rust_bridge_codegen`

### 2.2 服务端环境变量（`server/.env.example`）

```env
# 服务监听
HOST=0.0.0.0
PORT=8787
LOG_LEVEL=info

# 注册防滥用密钥（部署时设为高强度随机串，客户端严禁持久化）
DEPLOY_SECRET=change-me-to-a-long-random-secret
DEFAULT_GROUP_ID=default

# MySQL 5.7 连接配置
MYSQL_HOST=127.0.0.1
MYSQL_PORT=3306
MYSQL_USER=lanpulse
MYSQL_PASSWORD=your_password
MYSQL_DATABASE=lanpulse
MYSQL_POOL_LIMIT=10

# 鉴权与防重放参数
AUTH_TIME_WINDOW_MS=120000
NONCE_TTL_MS=300000
WS_AUTH_TIMEOUT_MS=5000
WS_HEARTBEAT_INTERVAL_MS=30000
WS_HEARTBEAT_TIMEOUT_MS=90000
```

---

## 3. MySQL 5.7 建表脚本与事务规范

### 3.1 初始化脚本（`server/sql/001_init.sql`）

```sql
CREATE DATABASE IF NOT EXISTS `lanpulse`
  DEFAULT CHARACTER SET utf8mb4
  DEFAULT COLLATE utf8mb4_unicode_ci;

USE `lanpulse`;

-- 1. 元数据表（按 group_id 维护单调递增的 roster_version）
CREATE TABLE IF NOT EXISTS `meta` (
  `meta_key` VARCHAR(64) NOT NULL,
  `meta_value` VARCHAR(255) NOT NULL,
  `updated_at` BIGINT UNSIGNED NOT NULL,
  PRIMARY KEY (`meta_key`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

-- 2. 设备表
CREATE TABLE IF NOT EXISTS `devices` (
  `device_id` VARCHAR(64) NOT NULL,
  `group_id` VARCHAR(64) NOT NULL DEFAULT 'default',
  `name` VARCHAR(128) NOT NULL,
  `platform` VARCHAR(16) NOT NULL,                -- 'android' | 'linux' | 'windows'
  `pubkey` VARCHAR(128) NOT NULL,                 -- Raw 32B Ed25519 公钥标准 Base64
  `cert_fp` VARCHAR(128) DEFAULT NULL,            -- 自签名证书 SHA-256 hex（小写 64 位）
  `capabilities` JSON NOT NULL,                   -- 如 ["file","gallery_host","notify_push"]
  `lan_endpoints` JSON DEFAULT NULL,              -- 如 [{"ip":"192.168.1.10","port":47821}]
  `status` VARCHAR(16) NOT NULL DEFAULT 'active', -- 'active' | 'revoked'
  `created_at` BIGINT UNSIGNED NOT NULL,
  `last_seen_at` BIGINT UNSIGNED NOT NULL,
  `revoked_at` BIGINT UNSIGNED DEFAULT NULL,
  `revoked_by` VARCHAR(64) DEFAULT NULL,
  PRIMARY KEY (`device_id`),
  KEY `idx_devices_group_status` (`group_id`, `status`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

-- 3. COS 中转任务表（提前建好，Phase 2 直接复用，避免二次迁移）
CREATE TABLE IF NOT EXISTS `transfer_tasks` (
  `task_id` VARCHAR(64) NOT NULL,
  `group_id` VARCHAR(64) NOT NULL,
  `from_device_id` VARCHAR(64) NOT NULL,
  `to_device_id` VARCHAR(64) NOT NULL,
  `file_name` VARCHAR(255) NOT NULL,
  `file_size` BIGINT UNSIGNED NOT NULL,
  `file_sha256` CHAR(64) NOT NULL,
  `cos_key` VARCHAR(512) NOT NULL,
  `upload_mode` VARCHAR(16) NOT NULL,
  `cos_upload_id` VARCHAR(255) DEFAULT NULL,
  `chunk_size` INT UNSIGNED DEFAULT NULL,
  `total_parts` INT UNSIGNED DEFAULT NULL,
  `status` VARCHAR(16) NOT NULL,
  `created_at` BIGINT UNSIGNED NOT NULL,
  `expires_at` BIGINT UNSIGNED NOT NULL,
  PRIMARY KEY (`task_id`),
  KEY `idx_tasks_to_status` (`to_device_id`, `status`),
  KEY `idx_tasks_group_status` (`group_id`, `status`),
  KEY `idx_tasks_expires_at` (`expires_at`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
```

### 3.2 `roster_version` 原子递增事务规范
每次**注册新设备**或**吊销设备**时，必须在同一个 InnoDB 事务中更新 `devices` 与 `meta`：

```sql
-- 事务内执行
INSERT INTO `meta` (`meta_key`, `meta_value`, `updated_at`)
VALUES (?, '1', ?)
ON DUPLICATE KEY UPDATE
  `meta_value` = CAST(CAST(`meta_value` AS UNSIGNED) + 1 AS CHAR),
  `updated_at` = VALUES(`updated_at`);

SELECT CAST(`meta_value` AS UNSIGNED) AS `roster_version`
FROM `meta`
WHERE `meta_key` = ?;
```
> `meta_key` 统一格式为 `roster_version:{group_id}`（默认 `roster_version:default`）。

---

## 4. 跨语言 Ed25519 签验与防重放规范

为避免 Rust（`ed25519-dalek`）与 Node.js（内置 `node:crypto`）在编码格式上出现不一致，严格约定以下字节级细节：

### 4.1 密钥与签名编码
- **公钥（`pubkey`）**：原始 32 字节 Ed25519 公钥，做标准 Base64 编码（无换行，固定 44 字符）。
- **签名（`signature`）**：原始 64 字节 Ed25519 签名，做标准 Base64 编码（无换行，固定 88 字符）。
- **Node.js 还原公钥方法**（关键避坑点：`node:crypto` 不直接接收 Raw 32 字节公钥，需拼接 12 字节 ASN.1 SPKI 前缀）：
  ```ts
  const ED25519_SPKI_PREFIX = Buffer.from('302a300506032b6570032100', 'hex');
  const rawPub = Buffer.from(pubkeyBase64, 'base64'); // 必须校验 length === 32
  const spkiDer = Buffer.concat([ED25519_SPKI_PREFIX, rawPub]);
  const keyObj = crypto.createPublicKey({ key: spkiDer, format: 'der', type: 'spki' });
  const ok = crypto.verify(null, Buffer.from(signingString, 'utf8'), keyObj, Buffer.from(sigBase64, 'base64'));
  ```

### 4.2 HTTP 请求签名规范
- **请求头**：
  - `X-Device-Id`: UUIDv4 字符串
  - `X-Timestamp`: Unix 毫秒时间戳字符串（如 `1796400000000`）
  - `X-Nonce`: 随机 16 字节小写 hex（32 字符）
  - `X-Signature`: Base64 Ed25519 签名
- **签名原文**（UTF-8，`\n` 连接，无尾随换行）：
  ```text
  {METHOD}\n{PATH_AND_QUERY}\n{TIMESTAMP}\n{NONCE}\n{BODY_SHA256_HEX}
  ```
  - `METHOD`：全大写（`GET` / `POST` / `PUT` / `DELETE`）。
  - `PATH_AND_QUERY`：以 `/` 开头的原始路径及查询串（如 `/api/v1/devices?since_version=3`，无 query 时不含 `?`）。
  - `BODY_SHA256_HEX`：请求体原始字节的 SHA-256 小写 hex；空 body 固定为 `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`。
- **Fastify 原始 Body 注意**：需在 Fastify 中保留 `rawBody` Buffer 用于计算哈希，防止 JSON 解析后重新序列化导致键序或空格变化。

### 4.3 WSS 握手签名规范（首帧鉴权）
为避免签名暴露在反向代理（Nginx/Caddy）的 URL 访问日志中，WSS 不在 URL Query 传签名，改为**建连后 5 秒内发送 `auth` 首帧**：
- **签名原文**：
  ```text
  WS_AUTH\n{DEVICE_ID}\n{TIMESTAMP}\n{NONCE}\n{ROSTER_VERSION}
  ```
- 超过 `WS_AUTH_TIMEOUT_MS`（默认 5000ms）未完成鉴权，服务端直接关闭连接（Close Code `4001`）。

### 4.4 验签与防重放校验顺序
服务端中间件按以下严格顺序执行，任一步失败立即拒绝：
1. 校验 4 个字段完整且格式合法（`timestamp` 为正整数，`nonce` 为 32 位 hex）。
2. 校验时间窗：`|server_now_ms - timestamp| <= AUTH_TIME_WINDOW_MS`（默认 `120000ms`），否则返回 `401 TIMESTAMP_EXPIRED`。
3. 查 `devices` 表获取设备记录：
   - 不存在 → `401 DEVICE_NOT_FOUND`
   - `status !== 'active'` → `403 DEVICE_REVOKED`
4. 查防重放缓存（Key 为 `${device_id}:${nonce}`）：
   - 已存在 → `401 NONCE_REPLAYED`
5. 用数据库中的 `pubkey` 验签：
   - 失败 → `401 INVALID_SIGNATURE`
6. 验签通过后将 `${device_id}:${nonce}` 写入内存 TTL 缓存（有效期 `NONCE_TTL_MS = 300000ms`，每 60s 惰性/定时清理过期项），并更新 `last_seen_at`（可节流为每 60s 写库一次，减少 DB 写压）。

---

## 5. 服务端 HTTP 与 WSS 接口契约

### 5.1 统一响应格式与错误码

**成功响应**：
```json
{
  "ok": true,
  "data": {}
}
```

**错误响应**：
```json
{
  "ok": false,
  "error": {
    "code": "DEVICE_REVOKED",
    "message": "Device has been revoked"
  }
}
```

| HTTP 状态码 | 错误码 `code` | 含义 |
| --- | --- | --- |
| `400` | `BAD_REQUEST` | 参数缺失或格式非法 |
| `401` | `INVALID_DEPLOY_SECRET` | 注册时部署密钥错误 |
| `401` | `TIMESTAMP_EXPIRED` | 时间戳超出 ±120s 窗口 |
| `401` | `NONCE_REPLAYED` | Nonce 重放攻击拦截 |
| `401` | `DEVICE_NOT_FOUND` | 设备未注册 |
| `401` | `INVALID_SIGNATURE` | Ed25519 签名无效 |
| `403` | `DEVICE_REVOKED` | 设备已被吊销 |
| `403` | `FORBIDDEN` | 跨组操作或无权操作目标设备 |
| `404` | `NOT_FOUND` | 目标资源不存在 |
| `409` | `DEVICE_ALREADY_EXISTS` | `device_id` 冲突 |

### 5.2 HTTP 接口明细

#### 1) 健康检查
- `GET /healthz`（免鉴权）
- 响应：`200 { "ok": true, "data": { "status": "up", "server_time_ms": 1796400000000 } }`（客户端启动时可用于检测时钟偏移）

#### 2) 设备首次注册
- `POST /api/v1/devices/register`（免设备签名，改校验 `deploy_secret` + **自签名证明私钥持有权**）
- 请求体：
  ```json
  {
    "deploy_secret": "xxx",
    "device_id": "550e8400-e29b-41d4-a716-446655440000",
    "name": "Haozi-Linux",
    "platform": "linux",
    "pubkey": "<Base64 32B Ed25519 pubkey>",
    "cert_fp": "<64-char hex sha256>",
    "capabilities": ["file", "gallery_view", "lock_target", "status_report"],
    "timestamp": 1796400000000,
    "nonce": "<32-char hex>",
    "proof_signature": "<Base64 Ed25519 sig over REGISTER\\n{device_id}\\n{pubkey}\\n{timestamp}\\n{nonce}>"
  }
  ```
- 校验逻辑：
  1. 常量时间比较 `crypto.timingSafeEqual` 校验 `deploy_secret`；
  2. 校验 `proof_signature`（防止有人代他人注册假公钥）；
  3. 事务写入 `devices` 并递增 `roster_version`；
  4. 通过 WSS 向同组其他在线设备广播 `roster_sync`。
- 响应：`201`
  ```json
  {
    "ok": true,
    "data": {
      "device_id": "550e8400-e29b-41d4-a716-446655440000",
      "group_id": "default",
      "roster_version": 2
    }
  }
  ```

#### 3) 拉取设备名册
- `GET /api/v1/devices?since_version=0`（需 Ed25519 鉴权）
- 说明：若服务端当前 `roster_version <= since_version`，返回 `changed: false` 与在线设备 ID 列表；否则返回同组完整设备名册（含 `active` 与 `revoked`，供客户端同步拉黑状态）。
- 响应：`200`
  ```json
  {
    "ok": true,
    "data": {
      "roster_version": 3,
      "changed": true,
      "online_device_ids": ["dev-1", "dev-2"],
      "devices": [
        {
          "device_id": "dev-1",
          "name": "Haozi-Linux",
          "platform": "linux",
          "pubkey": "...",
          "cert_fp": "...",
          "capabilities": ["file", "gallery_view", "lock_target", "status_report"],
          "lan_endpoints": [{"ip": "192.168.1.10", "port": 47821}],
          "status": "active",
          "last_seen_at": 1796400000000
        }
      ]
    }
  }
  ```

#### 4) 吊销设备
- `POST /api/v1/devices/:id/revoke`（需 Ed25519 鉴权）
- 校验逻辑：
  1. 目标设备必须与操作者在同一个 `group_id`；
  2. 若目标已是 `revoked`，幂等返回当前 `roster_version`；
  3. 事务更新 `status = 'revoked'`, `revoked_at = now`, `revoked_by = caller_id`，递增 `roster_version`；
  4. **立即向目标设备 WSS 发送 `device_revoked` 并以关闭码 `4003` 强制断开**；
  5. 向同组其他在线设备广播 `device_revoked`。
- 响应：`200 { "ok": true, "data": { "device_id": "...", "status": "revoked", "roster_version": 4 } }`

#### 5) 上报内网候选地址
- `PUT /api/v1/devices/me/endpoints`（需 Ed25519 鉴权）
- 请求体：
  ```json
  {
    "cert_fp": "<64-char hex>",
    "lan_endpoints": [
      { "ip": "192.168.1.10", "port": 47821 }
    ]
  }
  ```
- 动作：更新 `devices.lan_endpoints` 与 `cert_fp`，并通过 WSS 向同组其他在线设备推送 `lan_endpoints_update`。

---

### 5.3 WSS `/ws` 协议与关闭码

#### 1) 首帧鉴权（Client → Server）
```json
{
  "type": "auth",
  "device_id": "dev-1",
  "timestamp": 1796400000000,
  "nonce": "<32-char hex>",
  "roster_version": 2,
  "signature": "<Base64 Ed25519 sig>"
}
```

#### 2) 鉴权通过（Server → Client）
```json
{
  "type": "auth_ok",
  "server_time_ms": 1796400000000,
  "roster_version": 3,
  "online_device_ids": ["dev-1", "dev-2"]
}
```
> 若客户端上报的 `roster_version < server_roster_version`，服务端紧接着下发一条 `roster_sync` 帧；同时向同组其他在线设备广播 `presence_update`（`online: true`）。若同一 `device_id` 已有旧连接，踢掉旧连接（Close Code `4004`）。

#### 3) 业务信令 Envelope 转发（Client ↔ Server ↔ Client）
```json
{
  "id": "msg-uuid-v4",
  "type": "ping_peer",
  "from": "dev-1",
  "to": "dev-2",
  "ts": 1796400000000,
  "ttl_ms": 15000,
  "payload": {}
}
```
- 服务端校验：`from === 当前已鉴权 device_id`、`now - ts <= ttl_ms`、`to` 同组且 `active`。
- 若 `to` 在线则原样转发；若不在线则回发 `{ "type": "delivery_error", "ref_id": "msg-uuid-v4", "reason": "PEER_OFFLINE" }`。

#### 4) 心跳与关闭码
- 客户端每 30s 发 `{ "type": "ping", "ts": ... }`，服务端回 `{ "type": "pong", "ts": ... }`；服务端 90s 未收到任何消息则断开。
- **自定义 WebSocket Close Codes**：
  - `4001`: 鉴权超时或协议错误
  - `4002`: 鉴权失败（签名无效 / 时间戳过期 / 重放）
  - `4003`: 设备已被吊销（客户端收到后**停止重连**，清除本地激活态并提示用户）
  - `4004`: 同 `device_id` 新连接顶号踢出旧连接

---

## 6. Rust Core（`core/`）模块设计

### 6.1 核心依赖（`core/Cargo.toml`）
- 加密与证书：`ed25519-dalek`（开启 `rand_core`）、`rand`、`sha2`、`base64`、`hex`、`rcgen`
- 存储：`rusqlite`（开启 `bundled`，三端免系统 SQLite 版本差异）
- 异步与网络：`tokio`、`reqwest`（`rustls-tls`，避免 Android/Linux OpenSSL 交叉编译坑）、`tokio-tungstenite`（`rustls-tls-webpki-roots`）
- 协议与工具：`serde`、`serde_json`、`uuid`、`thiserror`、`tracing`

### 6.2 客户端本地 SQLite（Phase 1 表）
文件位置由 Flutter 传入应用私有目录（如 `<app_data_dir>/lanpulse.db`）：
- `self_identity(device_id, name, platform, pubkey, cert_fp, server_url, roster_version, status)`
- `peer_devices(device_id, name, platform, pubkey, cert_fp, capabilities, lan_endpoints, status, updated_at)`
- **私钥隔离原则**：SQLite **不存** Ed25519 私钥和 TLS 证书私钥。由 Flutter 通过 `flutter_secure_storage`（Android Keystore / Windows DPAPI / Linux Secret Service）读写，在 `init_core` 时注入 Rust 内存状态。

### 6.3 导出给 Flutter 的 FRB 接口（`core/src/api/mod.rs`）

```rust
// 1. 初始化核心库（注入数据目录、服务端 URL、或已有的私钥字节）
pub async fn init_core(config: CoreInitConfig) -> Result<IdentityInfo, CoreError>;

// 2. 首次注册设备（消费一次 deploy_secret，不落盘）
pub async fn register_device(req: RegisterRequest) -> Result<IdentityInfo, CoreError>;

// 3. 建立/断开 WSS 连接（内部自动退避重连：2s -> 5s -> 15s -> 30s；收到 4003 吊销码则停止重连）
pub async fn connect_ws() -> Result<(), CoreError>;
pub async fn disconnect_ws() -> Result<(), CoreError>;

// 4. 名册与吊销
pub async fn sync_roster() -> Result<Vec<PeerDevice>, CoreError>;
pub async fn list_local_peers() -> Result<Vec<PeerDevice>, CoreError>;
pub async fn revoke_device(target_device_id: String) -> Result<(), CoreError>;

// 5. 事件流（推送给 Flutter UI 刷新）
// 事件枚举：WsStateChanged(Connected/Reconnecting/Disconnected/Revoked)、RosterUpdated、PresenceChanged、PeerMessageReceived
pub fn subscribe_events(sink: StreamSink<CoreEvent>) -> Result<(), CoreError>;
```

---

## 7. 实施步骤与验收清单

### 7.1 推荐开发顺序
1. **Step 1.1（服务端基础）**：初始化 `server/`（Fastify + TypeScript + `mysql2` + `ws`），跑通 `001_init.sql`、`/healthz`、Ed25519 验签与防重放单元测试。
2. **Step 1.2（服务端业务）**：实现 `/register`、`/devices`、`/revoke`、`/me/endpoints` 与 `WSS /ws` 完整生命周期，编写端到端自动化集成测试（模拟两台设备注册、建连、互发信令、吊销秒踢）。
3. **Step 1.3（Rust Core）**：初始化 `core/`，实现 Ed25519 签验、本地 SQLite、HTTP/WSS 客户端，并用 Rust 集成测试直连真实 `server/` 验证跨语言签验 100% 互通。
4. **Step 1.4（Flutter 联调壳）**：初始化 `app/` 与 `flutter_rust_bridge`，做出注册页 + 设备列表页 + 吊销按钮，在 Linux 与 Android（或双实例）上完成真机联调。

### 7.2 Phase 1 验收测试用例

| 编号 | 测试场景 | 预期结果 |
| --- | --- | --- |
| **T1** | 使用错误 `DEPLOY_SECRET` 调用 `/register` | 返回 `401 INVALID_DEPLOY_SECRET`，数据库无写入 |
| **T2** | 使用正确 `DEPLOY_SECRET` 注册设备 A、B | 返回 `201`，`roster_version` 递增，双方均可在 `/devices` 看到彼此 |
| **T3** | 重放同一 `X-Nonce` 请求 | 第 1 次成功，第 2 次返回 `401 NONCE_REPLAYED` |
| **T4** | 伪造过期 `X-Timestamp`（超过 ±120s） | 返回 `401 TIMESTAMP_EXPIRED` |
| **T5** | 篡改请求体任一字节后发送 | 返回 `401 INVALID_SIGNATURE` |
| **T6** | 设备 A、B 建立 WSS 并互发测试 Envelope | 在线即时送达；发送过期 TTL 消息被服务端丢弃 |
| **T7** | 设备 A 在线吊销在线的设备 B | B 立刻收到 `device_revoked` 并被关闭码 `4003` 踢下线；B 再调任意 HTTP/WSS 均返回 `403 DEVICE_REVOKED` 且客户端不再自动重连 |
| **T8** | 设备 C 离线期间 B 被吊销，随后 C 上线 | C 在 `auth` 携带旧 `roster_version`，服务端立刻下发 `roster_sync`，C 本地 SQLite 将 B 标记为 `revoked` |
