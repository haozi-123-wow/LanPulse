# LanPulse 功能扩展改动流程（实施计划）

> 依据：`docs/MESSAGING_LINK_QUICKSEND_DESIGN.md` v2。
> 本文只做实施拆解，不改变设计文档中的产品结论。
> 核心原则：**控制面走服务端 MySQL + WSS，数据面走 COS；1v1 文件仍 LAN 优先、COS 兜底。**

## 实施状态（2026-12-11）

- **P1 已完成**：默认目标直发、离线设备可选、`--send`/右键/分享/窄窗口接入、刷新追平、Android Toast/退回。
- **P2 代码已完成**：`messages` 表/API、WSS `chat_message`、幂等 `msg_id`、群发 `to_device_id="*"` 与 `ttl_hours`、群发 COS 下载/ack、过期清理定时器。**服务端测试尚未运行**（按用户要求由用户自测）。
- **P3 代码已完成**：Core `send_broadcast_file`、群发完成后写入 `group:<gid>` 消息、Flutter 群发目标/保留时长/各发送入口。已做 `cargo check`、`flutter analyze`；未打包。
- **P4 代码已完成**：本地 `chat_messages`/`chat_last_seq`、消息同步与实时接收、文本/链接/文件消息发送、群附件上传写消息、附件按需下载与进度事件、FRB 绑定。`cargo check --all-targets` 通过；集成测试未运行（用户自测）。
- **P5 代码已完成**：消息 Tab/未读角标、会话列表、聊天气泡（文本/链接/图片/文件）、附件下载/打开/所在文件夹、群发保留时长、剪贴板、链接安全校验与实时自动打开。`flutter analyze` 0 error；测试/打包未运行。
- **P6 代码已完成（Android 源码；本机无 SDK 未编译）**：`shareText`/`getInitialSharedText`、无文件的 `ACTION_SEND` 文本、`showLink` 高优先级渠道 + `PendingIntent`、冷启动文本暂存；Windows/Linux 现有 `--send`/右键/单实例/通知链路复用，链接打开统一走 `LinkActions`。Windows 源码仍需 CI 编译。
- **P7 未执行**：数据库迁移、全量测试、打包、三端手工矩阵（按约定由用户执行）。

## 0. 对原文档 Phase A–E 的调整

原文档按功能分为 A–E 五个阶段。实际落地时有一个依赖必须先拆开：

- **Phase A 的“默认发给全设备群”依赖服务端支持 `to_device_id="*"` 和 `ttl_hours`**，这属于 Phase B。
- 因此把 Phase A 拆成：
  - **A1**：只做“默认发给指定设备”的直发、离线设备可选、刷新追平、Android Toast/退回。
  - **A2**：等 B 完成后补“全设备群”默认目标与群发附件直发。

推荐顺序：

```
P0 基线/决策
 → P1（A1）默认设备直发 + 离线 COS + 刷新追平
 → P2（B）服务端 messages + COS 群发
 → P3（A2）全设备群默认直发
 → P4（C）Rust 消息同步/附件/FRB
 → P5（D）Flutter 消息 UI + 链接自动打开
 → P6（E）三端原生入口收尾
 → P7 全量回归/文档/打包
```

这样每一步都能独立验收，不会出现“UI 已允许选全设备群、服务端却拒绝 `*`”的中间态。

## 1. P1（A1）：默认发送设备直发 + 离线设备 COS

### 1.1 配置与判定

- `app/lib/settings.dart`
  - 保留 `defaultSendDeviceId`。
  - 新增 `quickSendToDefaultDirectly`（默认 `true`）。
  - 新增 `defaultBroadcastTtlHours`（默认 `24`），P1 先存值不启用。
- `app/lib/app_state.dart`
  - 新增 `resolveDefaultSendTarget()`：
    - 具体设备：存在于 `peers` 且 `isActive`，**不要求在线**。
    - 默认目标被吊销/不存在：返回不可用，入口回退到选择 UI 并提示。
  - 新增 `directSendFiles(files)` / 统一入口，避免每个入口重复判断。

### 1.2 四个入口

| 入口 | 改动 |
| --- | --- |
| 桌面主进程 IPC | `main.dart`：默认目标有效时不再 `QuickSendOverlay.showOn`、不再拉起主窗口，直接 `sendFiles` + 系统通知；否则回退浮层。 |
| 桌面 `--send` 冷启动 | `main.dart` + `quick_send.dart`：默认目标有效时 `QuickSendPage` 自动触发发送，显示紧凑进度，全部终态 1.5s 后退出；否则停留在选择界面。 |
| Android 系统分享 | `home_page.dart`/`transfers_page.dart`：bootstrap + 名册就绪后判断默认目标，直发时 `finishQuickShare(Toast)` + `moveTaskToBack(true)`；未直发才进入 `_PendingShareCard`。 |
| 传输页 `+` | 仍保留手动选择；默认目标只作为初始选中。 |

### 1.3 当前离线设备发送

- `app/lib/screens/transfers_page.dart`
  - `activePeers` 过滤从 `peer.online` 改为 `peer.isActive && peer.deviceId != self`。
  - 下拉按在线优先，离线显示 `（离线 · 云端中转）`。
- **服务端无需改动**（已核对）：
  - 离线只是 WSS presence，`devices.status` 仍是 `active`；现有 `/cos/upload/init` 的
    `status === 'active'` 校验不会拒绝离线设备。不要把校验放宽到 `revoked`。
  - 发送完成提示区分在线/离线。
- `app/lib/screens/transfers_page.dart` 的 `_PendingShareCard`：手动回退时透传 `cleanupSource`。
- `app/lib/app_state.dart::refreshTransfers()`：
  - 先 `CoreApi.syncIncomingTransfers()`（忽略离线异常），再 `listTransfers()`。
- Rust：`ws_session` auth_ok 后已有 `sync_incoming()`，确认保留；`TransferManager::sync_incoming` 已按 task_id 幂等。

### 1.4 验收门（P1）

- Linux：设置默认设备 → 右键文件 → 不弹窗、直接上传/发送、通知可见。
- Android：系统分享文件 → 直发后 Toast + 回到原应用；默认目标不可用时回退选择界面。
- 对端离线：发送仍成功，传输页显示“云端中转”，对端上线自动追平。
- 刷新传输页能拉取服务端 `ready` 任务，不产生重复任务。
- `flutter analyze` 0 error；现有 server/core/LAN 测试保持通过。

## 2. P2（B）：服务端消息 + COS 群发

### 2.1 迁移与配置

- 新增 `server/sql/003_messages.sql`（按设计文档建表）。
- `server/src/config.ts`
  - `TRANSFER_MAX_BROADCAST_TTL_HOURS`（默认 720）。
  - 消息分页上限、清理间隔（默认 60s）。
- 迁移脚本已支持按文件名顺序执行，`003` 自动生效。

### 2.2 消息 API

新增 `server/src/db/messages.ts`、`server/src/routes/messages.ts`：

- `POST /api/v1/messages`
  - 校验 `msg_id` 幂等、`conversation_id` 归属、`to_device_id`（`*` 或同组 active）、`task_id` 归属/ready、kind/url/title/content 长度。
  - 插入后拿 `seq`，群发 `broadcastToGroup`，私聊 `notifyDevice('chat_message')`。
- `GET /api/v1/messages?after_seq=N&limit=200`
  - 可见性：`group_id` + `(to='*' OR from=me OR to=me)`，按 `seq ASC`，返回 `has_more/latest_seq`。
- `DELETE /api/v1/messages/:msg_id`：P2 暂不实现，避免范围膨胀；留接口占位。

WSS 帧：`chat_message`，payload 即消息行；群发不含 `from` 自己，私聊只发对端。

### 2.3 COS 群发扩展

`server/src/routes/transfers.ts` + `server/src/db/tasks.ts`：

- `/cos/upload/init`
  - 允许 `to_device_id="*"`；`ttl_hours` 可选，服务端校验 `1..maxBroadcastTtlHours`，`expires_at` 用它计算。
  - 目标为 `*` 时跳过单设备存在性校验。
- `GET /cos/download/:task_id`
  - `to_device_id="*"`：同组任意 `status='active'` 设备可申请；仍校验未过期、ready。
- `DELETE /cos/tasks/:task_id`（当前下载完成后的 ack）
  - 1v1：保持“下载完成即删除 COS 对象、置 completed”。
  - 群发：**不删除对象、不置 completed**，仅返回 ok；由过期清理统一处理。
- `GET /cos/tasks`（供 Rust `sync_incoming`）
  - 保持只返回 `to_device_id = me`，**不把群发任务混入传输页**；群附件通过消息单独下载。
- 启动时注册清理循环：`expires_at <= now` 的 ready/uploading 任务 → `deleteObject`/abort → `expired`；`unref()`，测试可注入短间隔。

### 2.4 服务端测试

- 消息：幂等、seq 递增、分页、群发/私聊可见性、非参与者不可见、task_id 校验。
- 群发：init `*` + ttl、过期、同组任意设备下载、非本组拒绝、DELETE 不删对象、清理后 expired。
- 鉴权：未签名/吊销设备全部 401/403。

### 2.5 验收门（P2）

- `TEST_MYSQL_DATABASE=lanpulse_test npm test` 全绿（现有 31 + 新增）。
- 用 curl/测试脚本可完成“上传群文件 → 发消息 → 两台设备先后取 URL 下载”。
- 无真实 COS 时 Mock provider 全链路通过。

## 3. P3（A2）：全设备群默认直发

- `AppSettings.defaultSendDeviceId` 支持 `"__group__"`。
- 设备页默认目标下拉置顶「全设备群（所有设备同步）」。
- `resolveDefaultSendTarget()` 对 `"__group__"`：本机已注册且 active 即有效。
- 发送文件到群：`POST /cos/upload/init { to_device_id:"*", ttl_hours: defaultBroadcastTtlHours }`，完成后发送 `kind=file` 的 `POST /messages`；不再发 1v1 `file_offer`。
- 设置页增加默认群发保留时长（24h/7d/30d），与 `defaultBroadcastTtlHours` 同步。
- 验收：右键/系统分享默认群 → 一传多下；离线设备上线后从消息/通知拉取。

## 4. P4（C）：Rust Core 消息与附件

### 4.1 本地存储

`core/src/storage.rs`：

- 新建 `chat_messages`（字段与设计文档一致）。
- `self_identity_meta` 增加 `chat_last_seq`，单调 `max`。
- 方法：`upsert_chat_message`、`list_chat_messages`、`list_conversations`、`set_chat_last_seq`、`get_chat_last_seq`、`mark_read`、`mark_auto_opened`、`update_attachment_state/path`。

### 4.2 HTTP/模型/事件

- `core/src/http_client.rs`：`send_message`、`list_messages(after_seq)`。
- `core/src/models.rs`：`ChatMessageInfo`、`ChatConversationInfo`。
- `core/src/events.rs`：
  - `ChatMessageReceived { message, is_realtime }`
  - `ChatAttachmentProgress { msg_id, done, total }`
  - `ChatAttachmentStateChanged { msg_id, download_status, local_path, error }`

### 4.3 Core 行为

- `Core::init`/`login` 后 `sync_chat_messages()`：循环 `GET /messages?after_seq` 直到 `has_more=false`；每页写库、更新 `chat_last_seq`、发 `ChatMessageReceived(is_realtime=false)`。
- WSS `chat_message` 帧：写库 + `is_realtime=true` 事件；`chat_last_seq=max`。
- `send_chat_message`：调 `POST /messages`，写本地 `status=sent`，失败标 failed 可重试。
- `send_chat_attachment`：
  - 调 `TransferManager` 上传到 `to="*"` + ttl；**需新增 broadcast 模式**，上传完成不向单设备发 `file_offer`。
  - 上传成功后 `POST /messages`（kind=image/file, task_id）。
- `download_chat_attachment(msg_id, save_dir)`：
  - 读本地消息的 task_id；`GET /cos/download/:task_id` 取信息；
  - 在本地建 transfer task（direction incoming, to='*'，状态 ready）→ 复用 `TransferManager::accept_file` 下载到 save_dir；
  - 进度转成 `ChatAttachmentProgress`；完成后更新消息 `local_path/download_status=done`，发 state 事件；失败/过期置 failed/expired。
- `sync_incoming()` 不改变：只追 1v1 传输任务，群附件不进传输页。

### 4.4 FRB

- 重新生成：`send_chat_message`、`send_chat_attachment`、`download_chat_attachment`、`sync_chat_messages`、`list_chat_conversations`、`list_chat_messages`、`mark_conversation_read`、`mark_message_auto_opened`。
- 保持现有 StreamSink 事件桥，新增三种事件 JSON。

### 4.5 验收门（P4）

- 两台 Core 集成测试：群消息实时、离线补拉、私聊不可见、seq 幂等、附件上传→另一台下载→SHA 一致、群任务重复下载不删对象。
- `cargo test --lib`、`cargo test --test transfer_server`、`lan_server`、`integration_server` 全绿。

## 5. P5（D）：Flutter 消息 UI 与链接自动打开

### 5.1 UI

- `home_page.dart`：底部 3 Tab（设备/消息/传输），消息未读角标。
- 新增 `chat_list_page.dart`：置顶「全设备群（传输助手）」，1v1 会话列表。
- 新增 `chat_page.dart`：
  - 文本/链接/图片/文件气泡；
  - 附件下载/打开/打开所在文件夹；
  - 输入栏、附件（图片/文件）、COS 保留时长选择（群发）、剪贴板发送。
- `app_state.dart`：消息列表、未读、发送、下载、标记已读、附件事件合并。
- 设备页点击设备进入 1v1；聊天列表长按置顶/免打扰可后置。

### 5.2 链接安全与行为

- 新建 `app/lib/link_actions.dart`：
  - `validateSafeUrl`：非空、≤4096、无控制字符、`Uri.tryParse`、scheme 严格 http/https、`hasAuthority && host.isNotEmpty`。
  - Linux `xdg-open(url)`；Windows 用 `url_launcher` 或 `rundll32 url.dll,FileProtocolHandler`，禁止 `cmd /c start`。
- 收到 `kind=link && open_action`：
  - 双重校验失败 → 降级 text，不打开。
  - `settings.shouldAutoAccept(from)` 为否 → 仅展示/通知。
  - 仅 `is_realtime && now-ts <= 60s && auto_opened=0` 才自动打开；打开后调 `mark_message_auto_opened` 幂等。
  - 历史追平绝不自动打开。
- 发送端识别：Android `EXTRA_TEXT` 提取首个合法 http(s) URL；聊天输入整条为单个 URL 才自动 open_action；文字夹杂 URL 仅可点。

### 5.3 验收门（P5）

- `flutter analyze` 0 error、`flutter test` 全绿；新增 LinkActions 单测（javascript:/data:/file:/大小写/恶意字符）。
- Linux：发链接 → 对端默认接受 → 默认浏览器打开；重复消息不重复开；离线补拉不开。
- Android：通知点击直达浏览器（需原生 PendingIntent）。

## 6. P6（E）：三端原生入口收尾

- Android `MainActivity.kt`：
  - `lanpulse/share` 新增 `shareText`/`getInitialSharedText`/`finishQuickShare`。
  - `handleIntent` 支持 `ACTION_SEND` 无 `EXTRA_STREAM` 的 `EXTRA_TEXT`/`EXTRA_SUBJECT`。
  - `lanpulse/notify` 新增 `showLink`：校验 scheme、高优先级渠道 `lanpulse_links`、`PendingIntent.getActivity(ACTION_VIEW, FLAG_IMMUTABLE)`。
  - 冷启动分享文本暂存，Dart 初始化后主动拉取。
- Windows：确认 `--send` 参数、注册表/Explorer 命令；链接打开用 `url_launcher`/ShellExecute，禁止 shell 拼接。
- Linux：确认右键菜单、`--send`、最小化/后台/开机自启不受影响。
- Android 构建需 CI（本机无 SDK）；Windows 源码需 CI 编译。

## 7. P7：回归、迁移与发布

1. 数据库：`lanpulse`/`lanpulse_test` 执行 `001`+`002`+`003`；检查唯一键/索引。
2. 服务端：`npm run typecheck`、`npm test`、`npm run build`。
3. Core：lib + 4 组集成测试（串行）。
4. Flutter：`flutter analyze`、`flutter test`、`tool/build_linux.sh --package`。
5. 手工矩阵：
   - Linux：右键直发默认设备、离线、消息、链接、最小化/后台/自启。
   - Android：分享文件/文本、直发 Toast/退回、通知链接、下载目录、打开文件。
   - Windows：右键、单实例、通知、链接。
6. 更新 `README.md`、`docs/PHASE*_IMPLEMENTATION.md`、`app/README.md`；记录 Android/Windows 未实机项。

## 8. 风险与需要确认的决策

1. **群文件生命周期**：单设备下载后不删，直到 `ttl_hours` 过期清理；发送方是否允许提前撤销？（建议 P2 不做，留后续）
2. **群消息保留**：messages 表是否永久保留？建议先保留，后续加按 group 清理任务。
3. **自动下载范围**：离线补拉的群附件是否也自动下载？建议是，但只对 `shouldAutoAccept(from)`；若存储紧张可加大小上限。
4. **默认全设备群**：群发文件必须选保留时长；默认值取设置里的 `defaultBroadcastTtlHours`。
5. **消息删除**：P2 只做发送/拉取，删除推迟，避免权限与 UI 范围膨胀。
6. **Android 后台/链接**：通知点击打开浏览器不依赖 app 存活；但自动接收附件仍受系统后台限制。
7. **`conversation_id`**：使用真实 `group:<group_id>`，不要用文档示例里的 `group:default`；私聊 `dm:<min>:<max>`。

## 9. 建议的第一个提交范围（可直接开工）

如果按最小可验收切片，建议第一个 PR 只做 **P1（A1）**：

- `settings.dart`、`app_state.dart`、`main.dart`、`quick_send.dart`、`home_page.dart`、`transfers_page.dart`、`device_list_page.dart`、`MainActivity.kt`；
- `server/src/routes/transfers.ts` 的离线目标校验放宽；
- 不改数据库、不改协议；
- 交付后立刻可验证“右键默认设备直发 + 手机分享直发 + 离线设备 COS”。

确认后我按本文顺序开始改代码，每个阶段完成后先跑该阶段验收门，再进入下一阶段。
