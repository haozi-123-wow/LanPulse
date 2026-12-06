# LanPulse Phase 2 实现与验证报告

> 对应设计：[PHASE2_DESIGN.md](PHASE2_DESIGN.md)。本文记录实际落地内容、
> 验证结果、已知偏差与待验证项。验证环境为 Linux + MariaDB 11.8 + Mock COS
> （真实 COS 需要用户自有桶与密钥）。

## 1. 交付物

| 模块 | 文件 | 说明 |
| --- | --- | --- |
| 服务端 | `server/src/cos/types.ts`、`mock.ts`、`real.ts`、`index.ts` | `CosProvider` 抽象；真实实现使用 `cos-nodejs-sdk-v5` 预签名；Mock 实现内存对象 + 真实 HTTP PUT/GET/Range |
| 服务端 | `server/src/routes/transfers.ts` | 7 个 COS 中转接口（init/parts/complete/abort/list/download/delete） |
| 服务端 | `server/src/routes/mock-cos.ts` | Mock 预签名 URL 的本地 PUT/GET 入口，仅在 `provider=mock` 时注册 |
| 服务端 | `server/src/db/tasks.ts`、`server/sql/002_transfer_indexes.sql` | 任务查询、`completed_at` 与 `idx_tasks_from_status` 索引 |
| 服务端 | `server/src/ws/hub.ts` | `notifyDevice()` 向单个在线设备推送 `file_offer`/`file_cancel`/`file_completed` |
| Rust 核心 | `core/src/transfer/*` | 流式 SHA-256、单传、3 并发分片、ETag 断点、Range 下载、403 续签、磁盘预检、`.part` 原子落盘、重名编号、暂停/继续/取消、源缓存清理 |
| Rust 核心 | `core/src/storage.rs` | 本地 `transfer_tasks` / `transfer_chunks`（WAL，私有键不落库） |
| Rust 核心 | `core/src/api/mod.rs` | `send_file`/`accept_file`/`pause_transfer`/`resume_transfer`/`cancel_transfer`/`sync_incoming_transfers`/`list_transfers` 与传输事件 |
| Flutter | `app/lib/screens/transfers_page.dart` | 传输 Tab：发起、待收、进度、暂停/继续/取消、分享批次发送 |
| Flutter | `app/lib/screens/home_page.dart` | 设备/传输双 Tab；系统分享带入文件时自动切换 |
| Flutter | `app/lib/single_instance.dart` | `lanpulse --send` 单实例 IPC + 300ms 多选聚合 |
| Flutter | `app/lib/shortcut_installer.dart` | Linux 四类文件管理器菜单、Windows 经典右键的一键安装/卸载 |
| Android | `app/android/app/src/main/kotlin/.../MainActivity.kt` | `ACTION_SEND(_MULTIPLE)`、`content://` 流式拷贝、`MethodChannel("lanpulse/share")`、24h 缓存清理 |
| Android | `app/android/app/src/main/AndroidManifest.xml` | 分享 intent-filter、`singleTask` |
| Windows | `app/windows/shell_ext/*` | Win11 `IExplorerCommand` COM 壳 |
| Windows | `app/windows/msix/AppxManifest.xml` | Package Identity + ShareTarget + 右键菜单扩展注册 |
| Windows | `app/windows/share_target/*` | 共享激活的 WinRT 落盘辅助 |
| Windows | `app/windows/scripts/install_msix_dev.ps1`、`classic_send.reg` | 开发证书/MSIX 安装、经典菜单注册 |

## 2. 接口与协议

7 个接口均在 `/api/v1` 下，全部使用 Phase 1 的 Ed25519 签名鉴权：

```text
POST   /api/v1/cos/upload/init
POST   /api/v1/cos/upload/{task_id}/parts
POST   /api/v1/cos/upload/{task_id}/complete
POST   /api/v1/cos/tasks/{task_id}/abort
GET    /api/v1/cos/tasks?direction=incoming|outgoing|all&status=ready|all&limit=1..100
GET    /api/v1/cos/download/{task_id}
DELETE /api/v1/cos/tasks/{task_id}
```

- 对象键固定 `relay/{group_id}/{task_id}/{safe_name}`；文件名清洗路径、`..`、
  控制字符并截断到 120 字节。
- 状态机 `init → uploading → ready → completed / aborted / expired`；
  下载前校验 `ready`、归属与同组。
- 单传返回预签名 PUT + `required_headers`；分片返回 `upload_mode=multipart`、
  `chunk_size`、`total_parts` 与每片预签名 URL。
- **协议补充**：`complete` 后服务端向接收方推 `file_offer`（TTL 24h），
  任务置 `ready`；`abort` 推 `file_cancel`；`DELETE` 推 `file_completed`。
  接收方上线时用 `GET /cos/tasks?direction=incoming&status=ready` 追平，
  离线任务因此不会丢。

## 3. 验证结果（本机实测）

| 项目 | 命令 | 结果 |
| --- | --- | --- |
| 服务端类型检查 | `cd server && npm run typecheck` | 通过 |
| 服务端完整 E2E | `TEST_MYSQL_DATABASE=lanpulse_test npm test` | **31/31 通过**（Phase 1 20 + Phase 2 COS 8 + CDN 域名 3） |
| Phase 2 服务端用例 | `npm run test:e2e -- transfer` | T9/T10/T13/T14/T16/T16b/T17/T18 通过 |
| Rust 单元测试 | `cd core && cargo test --lib` | **6/6 通过** |
| Rust 传输集成测试 | `cargo test --test transfer_server -- --ignored` | **1/1 通过**（离线小文件 + 20MB 分片 + 取消，约 15s） |
| Rust Phase 1 集成测试 | `cargo test --test integration_server -- --ignored --test-threads=1` | 4/4 通过（须串行，避免共享测试库事务互相竞争） |
| Flutter 静态检查 | `cd app && flutter analyze` | 0 error（14 条 info 级弃用提示） |
| Flutter 测试 | `flutter test` | **3/3 通过**（设置持久化、自动接收匹配、启动占位） |
| Linux 客户端构建 | `flutter build linux --release` | 成功：`app/build/linux/x64/release/bundle/lanpulse_app` |
| 编译 | `cargo build --all-targets` | 无警告 |

服务端 Phase 2 用例覆盖：

- **T9** 2MB 单传全链路（init → PUT → complete → file_offer → download →
  下载后 `DELETE` 清理 COS 对象）；文件名含中文/空格被清洗。
- **T10** 20MB 触发 3 分片 multipart，逐字节一致。
- **T13** 接收方离线，上线后 `GET /cos/tasks` 拉到 ready 任务。
- **T14** 取消上传：服务端 abort、清理 COS、向对端推 `file_cancel`。
- **T16** 越权：同组 C 也不能下载 A→B 的任务（403）。
- **T16b** 越权：接收方 B 不能对 A→B 的任务申请分片 URL 或触发合并（403）。
- **T17** 超过 `TRANSFER_MAX_FILE_SIZE` 在 init 阶段拦截。
- **T18** 未完成不能下载；删除幂等。

Rust 传输集成测试（`core/tests/transfer_server.rs`）实际覆盖了
「A 离线发送小文件 → B 上线拉取并接收校验」「在线 20MB 分片上传 + 接收方
下载校验 SHA-256」「18MB 任务取消后状态为 canceled」三条路径，服务端使用
Mock COS（与真实 COS 相同的预签名/分片/Range HTTP 语义）。

### 3.1 实测问题修复记录

| 级别 | 问题 | 修复 |
| --- | --- | --- |
| P0 | 真实 COS 方法取出后丢失 `this`，运行时 `TypeError` | `fn.call(this.cos, …)` 调用 SDK 方法 |
| P0 | `/parts`、`/complete` 只校验同组，接收方/同组设备可越权 | 新增 `requireSender()`，仅 `from_device_id` 可操作；T16b 回归 |
| P1 | 暂停中取消任务永远醒不来，不 abort、句柄泄漏 | `TaskControl::signal_cancel()`：先写取消标记、解除暂停、唤醒等待；带单元测试 |
| P1 | 接收方取消下载不 abort、不删 `.part`，云端残留且会再次出现 | `downloader` 取消分支删除临时文件并调用 `transfer_abort` |
| P1 | 收到对端 `file_cancel` 只改数据库，后台仍继续跑 | `on_file_cancel` 先 `signal_cancel` 打断后台上传/下载 |
| P1 | 真实 COS 合并分片未按 PartNumber 升序，可能失败 | `parseParts()` 返回前 `sort((a,b)=>a.part_number-b.part_number)` |
| P1 | Thunar 菜单覆盖用户 `uca.xml`，卸载直接删文件；命令写死 `lanpulse` | 用带标记的 `<action>` 合并/只删本段；所有 Linux 命令改用 `Platform.resolvedExecutable` |
| P1 | Win11 COM 扩展写 Named Pipe，与 Flutter 回环端口不一致；`GetIcon(nullptr)` 取到 explorer 图标 | COM 统一启动 DLL 同目录的 `lanpulse.exe --send`，由 exe 转发；图标用同一路径 |
| P1 | Android 冷启动分享早于 Dart 注册回调而丢失 | 原生缓存 `pendingPaths`，Dart 初始化后主动 `getInitialSharedFiles` 拉取 |

### 3.2 客户端发送、通知与自动接收（本轮新增）

- **服务器地址入口**：设备页右上角「服务器地址」对话框，Linux/Android/Windows
  共用；保留本机私钥与 device_id，只切换 `server_url`，换到同一服务端的新域名
  可不填 `DEPLOY_SECRET`，换新服务器需填写。切换成功会把旧服务器的名册清空并
  重置 roster_version，失败自动回滚旧地址。
- **系统文件选择器**：传输页「选择文件」按平台调用 zenity/kdialog（Linux）、
  PowerShell WinForms（Windows）、ACTION_OPEN_DOCUMENT（Android）；保留手动
  输入路径作为兜底。Android 选择 `content://` 后会复制到应用缓存再发送。
- **右下角快捷发送**：桌面右键 `lanpulse --send`。主进程未运行时创建
  448×380、置顶、右下角、不可缩放的小窗；主进程已运行时通过单实例 IPC 转发，
  在主窗口右下角弹出非模态浮层，不改变主窗口大小。面板可选择目标设备、
  勾选「设为默认发送设备」，发送完成 1.5 秒后自动关闭。
- **默认设置**：`settings.json` 持久化默认发送设备、全局自动接收、
  按设备自动接收白名单、系统通知开关；设备卡片长按可切换该设备的自动接收。
- **系统通知**：Linux `notify-send`、Windows PowerShell Toast、Android
  NotificationChannel；覆盖开始上传、上传完成、对方同意接收、对方已接收、
  收到文件、开始接收、接收完成、失败。平台通知不可用时回退 App 内 SnackBar。
- **协议补充**：接收方首次成功请求 `GET /api/v1/cos/download/:task_id` 时，
  服务端给发送方推送 `file_accepted`（含 `task_id`、`file_name`），每任务只推一次。
- **未验证项**：Windows Toast/COM、Android 选择器与通知需在目标系统实机验证；
  Linux 已通过 `flutter analyze` 与 `flutter build linux --release`。

### 3.3 Linux 右键发送无反应修复

实测「右键发送没有反应」的根因有两个，均已修复：

1. `QuickSendOverlay.show` 原来用 `Overlay.of(appNavigatorKey.currentContext)`。
   Navigator 的 context 不是 Overlay 的后代，`Overlay.of` 返回 null 并抛
   `Null check operator used on a null value`，浮层根本没有插入。现在改为
   `QuickSendOverlay.showOn(appNavigatorKey.currentState!.overlay, ...)`，
   `show(context)` 仅作为兼容入口并返回是否成功。
2. 主进程收到 IPC 后先 `await windowManager.show()/focus()` 再显示浮层，
   窗口管理器卡住时整条链路停住。现在先插入浮层，再异步置前，并对
   `show/focus` 各加 500ms 超时。

排障日志（反馈问题时附带）：

- `~/.local/share/com.lanpulse.lanpulse_app/lanpulse/quick_send.log`：
  `ipc: try connect ...`、`forwarded via ...`、`ipc received=...`、
  `overlay shown`。出现 `overlay shown` 说明浮层已插入。
- `~/.local/share/com.lanpulse.lanpulse_app/lanpulse/rightclick-script.log`：
  Nautilus 脚本实际传入的文件数与启动命令。

升级客户端后需要重新执行设备页菜单中的「安装右键菜单」，让脚本更新为带日志、
`nohup` 分离的版本；旧安装文件不会被自动覆盖。

## 4. 关键实现说明

- **Mock COS**：未配置 `COS_SECRET_*` 时自动使用，预签名 URL 指向
  `{本机}/mock-cos/{token}`，token 绑定操作、对象键、uploadId、分片号与过期
  时间；PUT/GET 走真实 HTTP，支持 Range 206/416 与 ETag，因此 Rust 传输引擎
  的代码路径与真实 COS 一致。
- **真实 COS**：`COS_PROVIDER=cos` 时用 `cos-nodejs-sdk-v5` 的
  `getObjectUrl` 签名（Method/Expires/Headers/Query，可选 SSE-AES256）；
  服务端校验 HeadObject 的 size，分片 complete 使用 SDK 原生接口。
- **上传**：小文件一次 PUT；大文件按 8MB 切片、3 并发、失败重试 3 次；
  403 时重新申请分片 URL；每片 ETag 落 SQLite，重启后从缺口继续。
- **下载**：2 并发 Range 写临时 `.part` 文件，403 时重新获取下载 URL；
  完成后流式 SHA-256 校验，唯一重命名后原子落盘，再 `DELETE` 服务端任务。
- **暂停/取消**：`TaskControl` 用 `watch` 通道即时打断请求，取消会 abort
  服务端任务并清理 `cleanup_source` 标记的分享缓存；已取消状态不会被后台上传
  的完成回调覆盖。
- **TLS**：`reqwest` 启用 `rustls-tls`（ring provider，无需 cmake），
  `server_url` 现支持 `https://`，WSS 自动对应 `wss://`；本地开发默认 `http://`。
- **系统代理**：客户端显式 `.no_proxy()`，避免 `HTTP_PROXY=127.0.0.1:7897`
  之类代理破坏局域网直连。
- **自定义 CDN 下载域名**：可选配置 `COS_DOWNLOAD_DOMAIN=https://cdn.example.com`。
  上传仍直连 COS 源站；下载时先用源站域名生成带签名的 URL，再只替换域名，
  完整保留路径与 `q-sign-algorithm/q-signature` 等查询参数，客户端无需改动。
  腾讯云 CDN 侧需把回源 Host 设为 `<bucket>.cos.<region>.myqcloud.com`，开启
  “全部参数回源”（不要过滤参数）和 Range 分片回源，私有桶签名即可继续生效。
  未配置时行为不变。

## 5. 已知偏差与未验证项（如实说明）

| 项 | 状态 |
| --- | --- |
| 真实腾讯云 COS | 代码路径已实现，但本环境无用户凭证，未对真实桶验证 |
| Flutter UI | FRB 代码已生成；Linux 已执行 `flutter analyze` 与 `flutter build linux --release` 并成功 |
| Android 原生 | Manifest 与 `MainActivity.kt` 为源码交付，未在设备/模拟器构建验证 |
| Windows 集成 | COM DLL、MSIX、ShareTarget、注册表脚本未在 Windows 上编译/安装验证 |
| 单实例 IPC | Linux 使用 Unix Domain Socket；Windows 用 127.0.0.1 回环端口（Dart 无原生 Named Pipe），端口写入 `%LOCALAPPDATA%\LanPulse\ipc-port`，与设计的 Named Pipe 不同；COM 扩展已统一拉起同目录 exe，由 exe 负责转发 |
| 桌面右键菜单 | Linux 写入四类文件管理器配置并保留 Thunar 原有 uca.xml；Windows 经典菜单用 `reg add`；均需在目标桌面实机验证 |
| 系统代理 | 为保证局域网/COS 直连，客户端忽略系统代理；需要代理出网的环境需另行配置 |
| T19–T22 | 设计中的断点续传强杀、磁盘不足、SHA 篡改、三端右键实测未全部自动化；断点恢复逻辑有实现但未在 CI 中制造进程中断 |

## 6. 复现步骤

```bash
# 1) 数据库（本仓库开发用便携 MariaDB）
./.devtools/mariadb/bin/mariadbd --no-defaults \
  --basedir=./.devtools/mariadb --datadir=./.devtools/mysql-data \
  --port=3307 --bind-address=127.0.0.1 \
  --socket=./.devtools/run/mysql.sock --pid-file=./.devtools/run/mysql.pid \
  --log-error=./.devtools/run/mysql.err &

# 2) 迁移
cd server && MYSQL_PORT=3307 npm run migrate

# 3) 服务端（Mock COS）
MYSQL_DATABASE=lanpulse_test npx tsx src/index.ts

# 4) 服务端测试
TEST_MYSQL_DATABASE=lanpulse_test npm test

# 5) Rust 测试（服务端需在 8787 运行）
cd ../core
export RUSTUP_HOME=../.devtools/rustup CARGO_HOME=../.devtools/cargo
export PATH="$PWD/../.devtools/cargo/bin:$PATH"
cargo test --lib
cargo test --test transfer_server -- --ignored
cargo test --test integration_server -- --ignored --test-threads=1
```
