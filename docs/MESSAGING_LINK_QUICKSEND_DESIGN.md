# LanPulse 功能扩展与体验优化设计文档

> **版本**：v2（架构定稿版）
> **覆盖范围**：
> 1. **改动一**：修复“已设置默认发送设备仍需手动选设备/二次确认”的流程（支持默认发给「全设备群」或「指定设备」，Android 分享直发后自动 `moveTaskToBack` + Toast）；
> 2. **改动二**：支持向离线设备发送文件走 COS 中转，对端上线后自动/手动主动拉取；
> 3. **功能一**：服务端统一同步的消息系统（**默认全设备群 + 可选 1v1 私聊**，支持文字、链接、图片、文件；群发图片/文件走 COS 一传多下，**上传时可选 COS 保留时长**，开启默认接受的设备自动下载保存）；
> 4. **功能二**：跨设备发送链接自动打开（电脑直接调默认浏览器，手机通知栏点击直达默认浏览器；强依赖“默认接受”，**严格仅允许 `http://` / `https://`**）。

---

## 1. 现有架构分析与问题根因

### 1.1 可直接复用的基础设施

| 模块 | 现有代码 | 可复用能力 | 需补齐项 |
| --- | --- | --- | --- |
| **统一信令 Envelope** | `server/src/ws/protocol.ts` | `{ id, type, from, to, ts, ttl_ms, payload }` | 新增 `chat_message` 广播推送帧 |
| **WSS 在线会话** | `server/src/ws/hub.ts` | 已有 `broadcastToGroup(groupId, exceptDeviceId, frame)` 与单设备推送 `notifyDevice` | 结合服务端 `messages` 表实现落库后实时推送 + 离线 `after_seq` 增量追平 |
| **COS 文件中转** | `server/src/routes/transfers.ts`, `core/src/core.rs`, `core/src/transfer/mod.rs` | 底层已支持 COS 单文件/分片上传、预签名下载、上线 `sync_incoming` | ① Flutter UI 放开离线设备过滤并补齐手动刷新追平；② 服务端支持 `to_device_id = "*"` 群发一传多下、上传时指定 `ttl_hours`、群发任务按过期时间清理而非单设备下完即删 |
| **默认接受策略** | `app/lib/settings.dart` | `AppSettings.shouldAutoAccept(deviceId)`（全局或按设备白名单） | 扩展复用到群/私聊的链接自动打开与图片/文件自动保存 |
| **Android 原生桥接** | `app/android/app/src/main/kotlin/com/lanpulse/lanpulse_app/MainActivity.kt` | 已有 `lanpulse/share`、`lanpulse/files`、`lanpulse/notify` | 补齐 `EXTRA_TEXT` 文本/链接分享、带 `ACTION_VIEW` `PendingIntent` 的链接通知、Toast + `moveTaskToBack` |

### 1.2 两个核心痛点的精确根因

1. **为什么设置了默认发送设备还要手动选设备？**
   - `defaultSendDeviceId` 目前只用作下拉框初始预选值，所有入口仍强制停留在确认界面：
     - 桌面主进程 IPC（`app/lib/main.dart`）：无条件弹出 `QuickSendOverlay` 并拉起主窗口；
     - 桌面独立小窗 `--send`（`app/lib/widgets/quick_send.dart`）：打开窗口后等待人工点“发送”；
     - Android 系统分享（`app/lib/screens/home_page.dart`、`app/lib/screens/transfers_page.dart`）：切到传输页显示 `_PendingShareCard` 等人工点“发送”（且 `_PendingShareCard` 遗漏传递 `cleanupSource`，会导致分享缓存残留）。
2. **为什么设备离线时手机无法发文件走 COS？**
   - `app/lib/screens/transfers_page.dart` 硬编码了：
     ```dart
     final activePeers = state.peers
         .where((peer) => peer.isActive && peer.online)
         .toList(growable: false);
     ```
     直接把所有离线设备隐藏了，导致手机端无论是点 `+` 还是系统分享，只要电脑离线就选不到目标设备。
   - 同时 `app/lib/app_state.dart` 的 `refreshTransfers()` 仅查本地 SQLite `listTransfers()`，未调用 `CoreApi.syncIncomingTransfers()`，导致用户手动刷新时不会从服务端拉取离线 COS 待收任务。

---

## 2. 改动一：默认发送目标“一键直发”

### 2.1 策略与配置

- `AppSettings` 扩展：
  - `defaultSendDeviceId: String?`：既可存某个具体设备的 `deviceId`，也可存特殊常量 `"__group__"`（代表**全设备群**）；
  - `quickSendToDefaultDirectly: bool = true`（设置页文案：“使用默认发送目标时直接发送（右键菜单与系统分享不弹窗确认）”）；
  - `defaultBroadcastTtlHours: int = 24`（快捷直发给全设备群时使用的默认 COS 文件保留时长，可选 `24` / `168`(7天) / `720`(30天)）。
- 统一判定方法：`AppState.resolveDefaultSendTarget()`：
  - 若为 `"__group__"`：只要本机已注册且处于活跃态即有效；
  - 若为具体设备 ID：存在于 `peers` 且 `peer.isActive == true` 即有效（**不要求 `peer.online == true`**，离线时文件走 COS，消息走服务端同步）。
- 在 `app/lib/screens/device_list_page.dart` 的长按设备菜单中新增 **「设为默认发送设备 / 取消默认发送设备」**，并在设置页的“默认发送目标”下拉框中置顶提供 **「全设备群（所有设备同步）」** 选项。

### 2.2 各入口直发流程

```mermaid
flowchart TD
    A["外部触发发送<br/>(桌面右键 / Android 系统分享)"] --> B{"quickSendToDefaultDirectly == true<br/>且默认目标有效 (全设备群或 active 设备)?"}
    B -- "否" --> C["回退到现有目标选择 UI<br/>(若默认设备已吊销则提示不可用)"]
    B -- "是" --> D{"入口类型"}
    D -- "桌面主进程 IPC" --> E["不拉起主窗口、不弹浮层<br/>直接后台发送<br/>发系统通知反馈状态"]
    D -- "桌面 --send 冷启动" --> F["QuickSendPage 自动触发 _send()<br/>展示紧凑进度条，全部完成后 1.5s 自动退出"]
    D -- "Android 系统分享<br/>(文件 / 文本 / 链接)" --> G["等待 bootstrap + 本地名册就绪<br/>自动发送 (透传 cleanupSource: true)<br/>原生弹 Toast + moveTaskToBack(true) 退回原应用"]
```

### 2.3 Android 原生支持（Toast + 自动退回原应用）

在 `MainActivity.kt` 的 `lanpulse/share` 新增方法 `finishQuickShare(message: String)`：

```kotlin
"finishQuickShare" -> {
    val msg = call.argument<String>("message") ?: "已开始发送"
    Toast.makeText(applicationContext, msg, Toast.LENGTH_SHORT).show()
    moveTaskToBack(true)
    result.success(null)
}
```

- **冷启动竞态保障**：Android 分享冷启动时，先暂存待发文件/文本，待 `AppState.bootstrap()` 加载完本地 `peers` 缓存后立即执行直发判断，避免误渲染 `_PendingShareCard`。
- **修复既有缺陷**：`_PendingShareCard` 回退手动发送时，按 `PendingShareFile.cleanupSource` 正确透传清理标志。

---

## 3. 改动二：离线设备 COS 中转与上线主动拉取

### 3.1 发送端改造（允许向离线设备发文件）

1. **放开离线设备过滤**：
   - `app/lib/screens/transfers_page.dart` 将 `activePeers` 改为：
     ```dart
     final activePeers = state.peers
         .where((peer) => peer.isActive && peer.deviceId != state.identity?.deviceId)
         .toList(growable: false);
     ```
     下拉选项按在线优先排序，离线设备明确标注：`${peer.name}（离线 · 云端中转）`。
2. **传输通道自动选择**（已有能力复用）：
   - 1v1 发文件且对端离线时，Rust `Core::send_file` 检测不到 LAN 路由，自动走 `TransferManager::send_file` 上传至腾讯云 COS，服务端置为 `ready`。
   - 发送完成后通知文案区分在线/离线：对端离线时提示 `已上传至云端，待 <设备名> 上线后自动拉取`。

### 3.2 接收端改造（上线自动追平 + 手动下拉主动拉取）

| 触发时机 | 动作 | 开启“默认接受”时 | 未开启“默认接受”时 |
| --- | --- | --- | --- |
| **1. WSS 建连/重连成功** | Rust `ws_session` 自动调用 `sync_incoming()` + `sync_messages()` | 自动触发 `acceptTransfer` 从 COS 拉取并落盘 + 通知“接收完成” | 传输页显示“待接收”卡片 + 通知“收到离线文件” |
| **2. 传输页下拉/点击刷新** | `app_state.dart` `refreshTransfers()` 改为先调 `CoreApi.syncIncomingTransfers()`（忽略断网异常），再 `listTransfers()` | 立即补拉遗漏任务并自动下载 | 刷新出服务端 `ready` 的待接收任务 |

> `sync_incoming()`（`core/src/transfer/mod.rs`）已按 `task_id` 做本地 SQLite 幂等去重，重复调用不会产生重复下载。

---

## 4. 功能一：服务端统一同步的消息与群发系统（全设备群 + 1v1 私聊）

### 4.1 架构原则：控制面走服务器，数据面走 COS

- **消息流（文字、链接、图片/文件元数据）统一走服务端 MySQL + WSS 广播**：
  - 服务端作为**单一事实来源（Source of Truth）**，按 `group_id` 维护全局单调递增序号 `seq`；
  - 任意设备上线后凭本地 `last_seq` 一次增量拉取即可完整同步所有群消息与私聊消息，换新设备也可恢复近期历史；
  - 单条消息仅几百字节，对服务器带宽与存储压力极低。
- **群发图片/文件本体走 COS（一传多下）**：
  - 发送方只需上传 **1 份**到 COS，并**在上传时选择保留时长**（如 `24 小时` / `7 天` / `30 天`）；
  - 同组所有其他设备均可同时并发从 COS 下载（开启默认接受的设备自动后台下载保存；未开启的设备在聊天窗口随时点按下载）。
  - 1v1 传输页仍保留局域网直连（LAN 优先 + COS 兜底）用于点对点超大文件极速传输。

### 4.2 统一会话模型（全设备群 + 可选 1v1 私聊）

用 `conversation_id` 统一承载两类会话：

| 会话类型 | `conversation_id` 格式 | 可见范围 | 典型场景 |
| --- | --- | --- | --- |
| **全设备群（默认置顶）** | `group:<group_id>` | 同组全部 `active` 设备 | 类似微信“文件传输助手”，发文字/链接/图片/文件，多台电脑手机同步可见、同时下载 |
| **1v1 单设备私聊** | `dm:<min_device_id>:<max_device_id>` | 仅参与的两台设备 | 只想让特定某台电脑打开链接或单独接收某文件，不打扰其他设备 |

### 4.3 服务端 MySQL 5.7 表结构与 COS 群发改造

#### 1. 新增消息表：`server/sql/003_messages.sql`

```sql
CREATE TABLE IF NOT EXISTS `messages` (
  `seq`             BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
  `msg_id`          VARCHAR(64) NOT NULL,
  `group_id`        VARCHAR(64) NOT NULL,
  `conversation_id` VARCHAR(160) NOT NULL,         -- 'group:<gid>' 或 'dm:<id1>:<id2>'
  `from_device_id`  VARCHAR(64) NOT NULL,
  `to_device_id`    VARCHAR(64) NOT NULL,          -- '*' 表示全设备群，否则为目标 device_id
  `kind`            VARCHAR(16) NOT NULL,          -- 'text' | 'link' | 'image' | 'file'
  `content`         TEXT NOT NULL,                 -- 正文文本或文件名描述（上限 16KB）
  `url`             VARCHAR(4096) DEFAULT NULL,    -- kind='link' 时的安全 http(s) URL
  `title`           VARCHAR(255) DEFAULT NULL,     -- 链接标题或图片/文件展示名
  `open_action`     TINYINT(1) NOT NULL DEFAULT 0, -- 链接是否期望对端触发打开动作
  `task_id`         VARCHAR(64) DEFAULT NULL,      -- kind='image'|'file' 时关联的 transfer_tasks.task_id
  `meta_json`       TEXT DEFAULT NULL,             -- 扩展元数据（如 file_size, mime_type, width, height, expires_at）
  `created_at`      BIGINT UNSIGNED NOT NULL,
  PRIMARY KEY (`seq`),
  UNIQUE KEY `uk_messages_msg_id` (`msg_id`),
  KEY `idx_messages_group_seq` (`group_id`, `seq`),
  KEY `idx_messages_conv_seq` (`conversation_id`, `seq`),
  KEY `idx_messages_created` (`created_at`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
```

#### 2. 现有 `transfer_tasks` 表扩展支持群发 COS（`server/src/routes/transfers.ts`）

- **`POST /api/v1/cos/upload/init` 扩展**：
  - 允许 `to_device_id = "*"`（表示同组全员可下载的群发附件）；
  - 新增可选参数 `ttl_hours: number`（**由用户上传时选择**，如 `24` / `168` / `720`，默认 `24`；服务端校验 `1 <= ttl_hours <= config.transfer.maxBroadcastTtlHours`，默认上限可配 `720` 即 30 天）；
  - 计算 `expires_at = now + ttl_hours * 3600 * 1000` 写入 `transfer_tasks`。
- **下载鉴权放开（`GET /api/v1/cos/download/:task_id/url`）**：
  - 当 `task.to_device_id === "*"` 时，允许**同组任意 `active` 设备**（`device.group_id === task.group_id`）申请预签名下载 URL，实现多设备并发下载。
- **清理策略区分（`POST /api/v1/cos/download/:task_id/ack` 与定时清理）**：
  - 1v1 任务（`to_device_id !== "*"`）：维持原逻辑，目标设备确认下载完成后立即 `deleteObject` 释放 COS 空间；
  - **群发任务（`to_device_id === "*"`）**：单设备下载完成**不删除 COS 对象**，保持 `status = 'ready'` 供其他设备继续下载，直到 `expires_at` 到期后由服务端定时任务统一 `deleteObject` 并置为 `expired`。

### 4.4 服务端消息 API 与实时同步流程

所有接口强制经过 `app.httpAuth.handler`（Ed25519 验签 + `status === 'active'`）：

1. **`POST /api/v1/messages`**（发送文字 / 链接 / 图片 / 文件消息）
   - 入参：`{ msg_id, conversation_id, to_device_id, kind, content, url?, title?, open_action?, task_id?, meta? }`
   - 校验：
     - `conversation_id` 合法且归属当前 `group_id`（若为 `dm:...` 则必须包含本机 `device_id` 且对端为同组 `active` 设备）；
     - 若携带 `task_id`，校验该 `transfer_task` 存在、归属同组且状态为 `ready`；
     - `msg_id` 幂等去重（若已存在直接返回原记录，防止弱网重试产生重复消息）。
   - 行为：写入 `messages` 表拿到全局递增 `seq`，随后：
     - 若 `to_device_id === "*"`：通过 `wsHub.broadcastToGroup(group_id, from_device_id, frame)` 实时推送给同组所有其他在线设备；
     - 若为 1v1 私聊：通过 `wsHub.notifyDevice(to_device_id, 'chat_message', ...)` 推送给对端（若在线）；
     - 返回 `{ seq, msg_id, created_at }`。
2. **`GET /api/v1/messages?after_seq=N&limit=200`**（增量同步）
   - 查询当前设备有权限看到的全部消息：`group_id = me.group_id AND seq > after_seq AND (to_device_id = '*' OR from_device_id = me OR to_device_id = me) ORDER BY seq ASC LIMIT 200`。
   - 返回 `{ items: [...], has_more: boolean, latest_seq: number }`。
3. **`DELETE /api/v1/messages/:msg_id`**（可选，仅允许删除自己发出的消息或同组清理）。

```mermaid
sequenceDiagram
    participant Phone as 手机 (发送方)
    participant COS as 腾讯云 COS
    participant Srv as Node.js Server + MySQL
    participant PC1 as 电脑 A (在线 + 默认接受)
    participant PC2 as 电脑 B (离线)

    Note over Phone: 在「全设备群」选图/文件，选择保留时长 7天
    Phone->>Srv: POST /api/v1/cos/upload/init { to_device_id: "*", ttl_hours: 168 }
    Srv-->>Phone: task_id + COS 预签名上传 URL
    Phone->>COS: 直传文件 (仅上传 1 份)
    Phone->>Srv: POST /api/v1/cos/upload/:task_id/complete
    Phone->>Srv: POST /api/v1/messages { conversation_id: "group:default", to: "*", kind: "file", task_id }
    Srv->>Srv: INSERT messages (生成 seq=42)
    Srv-->>Phone: 200 { seq: 42 }
    Srv->>PC1: WSS 实时广播 chat_message (seq=42)
    PC1->>PC1: 写入本地 SQLite，更新 last_seq=42
    PC1->>COS: 开启默认接受 -> 自动并发拉取并保存到默认目录
    Note over PC2,Srv: 几小时后电脑 B 开机上线
    PC2->>Srv: GET /api/v1/messages?after_seq=38
    Srv-->>PC2: 返回 seq 39..42
    PC2->>PC2: 写入本地 SQLite，更新 last_seq=42
    PC2->>COS: 若开启默认接受 -> 自动从 COS 拉取保存；否则聊天中点击随时下载
```

### 4.5 客户端本地 SQLite & Rust Core 接口

#### 本地 SQLite 新增表（`core/src/storage.rs`）

```sql
CREATE TABLE IF NOT EXISTS chat_messages (
    msg_id          TEXT PRIMARY KEY,
    seq             INTEGER NOT NULL DEFAULT 0,
    conversation_id TEXT NOT NULL,               -- 'group:<gid>' | 'dm:<id1>:<id2>'
    from_device_id  TEXT NOT NULL,
    to_device_id    TEXT NOT NULL,               -- '*' | target device_id
    kind            TEXT NOT NULL,               -- 'text' | 'link' | 'image' | 'file'
    content         TEXT NOT NULL,
    url             TEXT,
    title           TEXT,
    open_action     INTEGER NOT NULL DEFAULT 0,
    task_id         TEXT,                        -- 关联 COS 附件任务 ID
    meta_json       TEXT,                        -- file_size / mime_type / expires_at 等
    local_path      TEXT,                        -- 下载保存后的本地路径或 Android content:// URI
    download_status TEXT NOT NULL DEFAULT 'none',-- 'none' | 'downloading' | 'done' | 'failed' | 'expired'
    status          TEXT NOT NULL DEFAULT 'sent',-- 'sending' | 'sent' | 'failed'
    auto_opened     INTEGER NOT NULL DEFAULT 0,  -- 链接是否已自动打开过（幂等）
    created_at      INTEGER NOT NULL,
    read_at         INTEGER
);

CREATE INDEX IF NOT EXISTS idx_chat_conv_seq
    ON chat_messages (conversation_id, seq DESC, created_at DESC);
```

- 在 `self_identity_meta` 中记录 `chat_last_seq`，每次收到实时消息或追平消息后单调更新 `chat_last_seq = max(chat_last_seq, seq)`。

#### FRB 导出接口与事件（`core/src/api/mod.rs`, `core/src/events.rs`）

- API：
  - `send_chat_message(conversation_id, to_device_id, kind, content, url, title, open_action)`
  - `send_chat_attachment(conversation_id, to_device_id, local_path, kind, ttl_hours, cleanup_source)`（封装 COS 上传 + 发送带 `task_id` 的消息）
  - `download_chat_attachment(msg_id, save_dir)`（从 COS 拉取群/私聊中的图片或文件附件，完成后更新 `local_path` 与 `download_status`）
  - `sync_chat_messages()`（按 `chat_last_seq` 循环拉取直至 `has_more == false`）
  - `list_chat_conversations()` / `list_chat_messages(conversation_id, limit, before_seq)` / `mark_conversation_read(conversation_id)` / `mark_message_auto_opened(msg_id)`
- `CoreEvent` 新增：
  - `ChatMessageReceived { message: ChatMessageInfo, is_realtime: bool }`
  - `ChatAttachmentProgress { msg_id: String, done_bytes: u64, total_bytes: u64 }`
  - `ChatAttachmentStateChanged { msg_id: String, download_status: String, local_path: Option<String>, error_message: Option<String> }`

### 4.6 Flutter 消息 UI 设计

1. **底部导航**：扩展为 3 个 Tab——**设备 / 消息 / 传输**（消息 Tab 显示总未读角标）。
2. **消息会话列表（`ChatListPage`）**：
   - **置顶固定项：「全设备群（传输助手）」**，展示群内所有设备数、最新一条消息摘要与未读数；
   - 下方列出已产生对话的 1v1 单设备私聊会话（也可从「设备」Tab 点击任意设备直接发起 1v1 私聊）。
3. **对话详情页（`ChatPage`）**：
   - **文本气泡**：长按复制、内联 URL 可点；
   - **链接富卡片**：标题/域名/URL +「打开」与「复制」按钮 + 已自动打开标识；
   - **图片气泡**：已下载则直接渲染本地缩略图（点击大图预览/系统打开），未下载则展示占位卡片 + 文件大小 + 剩余有效期 +「下载」按钮；
   - **文件气泡**：文件名、大小、**COS 剩余保留时间**（如“6 天后过期”）、进度条、「下载」/「打开」/「打开所在文件夹」按钮；
   - **输入工具栏**：
     - 文本输入框（桌面 `Enter` 发送 / `Shift+Enter` 换行）；
     - 附件按钮（选图片 / 选文件）：在「全设备群」发送图片或文件时，弹出或内嵌轻量 **COS 保留时长选择器**（`24 小时` / `7 天` / `30 天`，默认选中设置里的偏好值）；
     - 剪贴板快捷发送按钮。

---

## 5. 功能二：跨设备发送链接自动打开 / 手机通知直达浏览器

### 5.1 URL 识别与严格安全白名单（仅 `http://` / `https://`）

#### 发送端识别规则

| 入口 | `kind` | `open_action` | 处理方式 |
| --- | --- | --- | --- |
| Android 系统分享 `ACTION_SEND` (`text/plain`) | 提取出合法 `http(s)` URL 时为 `"link"`，否则 `"text"` | `true`（仅 link） | 从 `EXTRA_TEXT` 智能提取首个 `http(s)://...` URL，`EXTRA_SUBJECT` 或非 URL 文案作 `title` |
| 聊天输入框发送**纯单个 URL**（trim 后整条是合法 `http(s)` URL） | `"link"` | `true` | 视为显式发链接 |
| 聊天输入框发送**普通文本或文字夹杂 URL** | `"text"` | `false` | 不自动打断对方，气泡内可手动点击 |

#### 接收端安全校验（Dart + 原生双重校验）

`LinkActions.validateSafeUrl(String raw)` 必须全部满足，否则降级为普通文本、绝不自动打开：

1. `raw.isNotEmpty && raw.length <= 4096`；
2. 不含 `\r`、`\n`、`\0` 或其他 ASCII 控制字符；
3. `Uri.tryParse(raw)` 成功，且 `uri.scheme.toLowerCase()` **严格为 `'http'` 或 `'https'`**；
4. `uri.hasAuthority && uri.host.isNotEmpty`。

### 5.2 接收端行为矩阵（含群发与私聊）

```mermaid
flowchart TD
    R["收到 chat_message<br/>(from != self_device_id)"] --> K{"消息类型"}
    K -- "kind == 'image' 或 'file'" --> F1{"开启了默认接受?<br/>settings.shouldAutoAccept(from)"}
    F1 -- "是" --> F2["自动调用 download_chat_attachment<br/>从 COS 下载并保存到默认目录<br/>完成后通知"]
    F1 -- "否" --> F3["仅入消息列表 + 通知<br/>用户在聊天窗口手动点击下载"]

    K -- "kind == 'link' && open_action == true" --> V{"双重校验通过?<br/>仅 http:// / https://"}
    V -- "否" --> X["降级为普通文本，不打开"]
    V -- "是" --> A{"开启了默认接受?<br/>settings.shouldAutoAccept(from)"}
    A -- "否" --> M["不自动打开<br/>仅入消息列表 + 普通通知"]
    A -- "是" --> T{"auto_opened == 0 且<br/>is_realtime && now - ts <= 60s?"}
    T -- "否 (离线历史追平)" --> H["仅入消息列表，避免开机轰炸浏览器"]
    T -- "是" --> P{"平台"}
    P -- "Linux / Windows" --> D["直接调用默认浏览器打开 URL<br/>标记 auto_opened = 1<br/>发系统通知提示来源设备"]
    P -- "Android" --> N["发高优先级链接通知 (lanpulse_links)<br/>PendingIntent 直绑 ACTION_VIEW<br/>点击直接调用手机默认浏览器"]
```

### 5.3 各端实现要点

1. **Linux 桌面端**（新建 `app/lib/link_actions.dart`）：
   - `Process.start('xdg-open', <String>[url])`（参数数组传递，不经 shell，无注入风险）。
2. **Windows 桌面端**：
   - **禁止使用 `cmd /c start`**（URL 含 `&`、`^`、`|`、`%` 会截断参数且有命令注入风险）。
   - 使用 `Process.start('rundll32.exe', <String>['url.dll,FileProtocolHandler', url])` 或引入 `url_launcher`（底层 `ShellExecuteW`）。
3. **Android 端通知点击直达默认浏览器**（`MainActivity.kt`）：
   - 创建高优先级渠道 `lanpulse_links`（`IMPORTANCE_HIGH`），支持横幅弹出。
   - `lanpulse/notify` 新增 `showLink(title, body, url)`：Kotlin 侧再次校验 `uri.scheme == "http" || uri.scheme == "https"`，构造 `Intent(Intent.ACTION_VIEW, Uri.parse(url))` + `FLAG_ACTIVITY_NEW_TASK`，包装为 `PendingIntent.getActivity(..., FLAG_UPDATE_CURRENT or FLAG_IMMUTABLE)` 绑定到通知，点击通知**一步直达系统默认浏览器**（即使 LanPulse 在后台或进程已被回收也可用）。
4. **Android 端系统分享文本/链接入口**：
   - 扩展 `MainActivity.handleIntent`：当 `ACTION_SEND` 且 `EXTRA_STREAM` 为空时，读取 `EXTRA_TEXT` 与 `EXTRA_SUBJECT`，经 `lanpulse/share`（`shareText` / `getInitialSharedText`）交给 Dart，结合 §2 直发逻辑与 `finishQuickShare`（Toast + `moveTaskToBack(true)`），实现“手机浏览器点分享 -> 瞬间退回浏览器 -> 电脑默认浏览器直接打开网页”的无缝闭环。

---

## 6. 分阶段实施顺序与影响文件清单

| 阶段 | 交付内容 | 主要涉及文件 |
| --- | --- | --- |
| **Phase A（体验修复与离线 COS 打通）** | 默认目标直发（支持全设备群/指定设备）+ Android `moveTaskToBack` & Toast + 放开离线设备 COS 发送 + 刷新主动追平 | `app/lib/settings.dart`, `app/lib/app_state.dart`, `app/lib/main.dart`, `app/lib/widgets/quick_send.dart`, `app/lib/screens/home_page.dart`, `app/lib/screens/transfers_page.dart`, `app/lib/screens/device_list_page.dart`, `app/android/.../MainActivity.kt` |
| **Phase B（服务端统一消息 & COS 群发）** | 服务端 `messages` 表与 3 个消息 API + `transfers.ts` 扩展 `to_device_id="*"` 与 `ttl_hours` 可选保留时长 + 过期定时清理 | `server/sql/003_messages.sql`, `server/src/db/messages.ts`, `server/src/routes/messages.ts`, `server/src/routes/transfers.ts`, `server/src/config.ts`, `server/src/app.ts` |
| **Phase C（Rust Core 同步 & 附件拉取）** | Rust `chat_messages` 表、`chat_last_seq` 增量追平、发送消息/群附件上传/附件并发下载、FRB API 与事件 | `core/src/storage.rs`, `core/src/models.rs`, `core/src/events.rs`, `core/src/http_client.rs`, `core/src/core.rs`, `core/src/api/mod.rs` |
| **Phase D（消息 UI + 链接自动打开）** | 底部「消息」Tab（置顶全设备群 + 1v1 私聊）、上传时 COS 保留时长选择器、图片/文件自动下载保存、链接 `http/https` 安全打开与 Android 分享文本闭环 | `app/lib/link_actions.dart`, `app/lib/notification_service.dart`, `app/lib/screens/home_page.dart`, `app/lib/screens/chat_list_page.dart`, `app/lib/screens/chat_page.dart`, `app/lib/app_state.dart`, `app/android/.../MainActivity.kt` |
