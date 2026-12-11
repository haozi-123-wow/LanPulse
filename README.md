# LanPulse

Linux / Windows / Android 跨端协同工具。当前完成 **Phase 1：底座与鉴权**、**Phase 2：COS 中转文件传输 + 三端快捷发送**、**Phase 3：局域网直连 + 桌面后台驻留**，以及**消息/链接/群发扩展（P1–P6）**。

## 目录

| 目录 | 内容 |
| --- | --- |
| `docs/` | 架构、Phase 1/2/3 详细设计与实现报告 |
| `server/` | Node.js 20 + Fastify + `ws` + MySQL 服务端 |
| `core/` | Rust 共享核心库（Ed25519、本地 SQLite、HTTP/WSS、COS 断点传输、LAN TLS 直连） |
| `app/` | Flutter 客户端（注册/设备/传输、系统文件选择器、通知、三端分享） |

## 快速开始（服务端）

```bash
npm install
cp server/.env.example server/.env        # 至少修改 DEPLOY_SECRET 与 MYSQL_*
npm run migrate                           # 建表（连接 MYSQL_DATABASE）
npm run dev                               # http://0.0.0.0:8787
curl http://127.0.0.1:8787/healthz
```

测试库与测试：

```bash
MYSQL_DATABASE=lanpulse_test npm run migrate
TEST_MYSQL_DATABASE=lanpulse_test npm test
```

`npm test` 覆盖设计文档验收 T1–T8、心跳超时广播回归 T9，Phase 2 的 8 个 COS 用例，以及 3 个 CDN 域名单元测试（共 31 个）：

| 用例 | 断言 |
| --- | --- |
| T1 | 错误 `DEPLOY_SECRET` → 401，且不写库 |
| T2 | A、B 注册后名册版本递增、互相可见，`since_version` 相等时 `changed:false` |
| T3 | `nonce` 重放 → 401 `NONCE_REPLAYED` |
| T4 | 时间戳超出窗口 → 401 `TIMESTAMP_EXPIRED` |
| T5 | 请求体被篡改 → 401 `INVALID_SIGNATURE` |
| T6 | WSS 双向投递；过期 TTL 静默丢弃；离线返回 `PEER_OFFLINE` |
| T7 | 吊销在线设备 → `device_revoked` + 4003，后续请求 403，重连仍 4003 |
| T8 | 离线设备带旧名册上线 → `auth_ok` 后收到 `roster_sync` |
| T9 | 静默设备心跳超时被踢 → 同组在线设备收到 `presence_update{online:false}` |

## Phase 2：文件传输

设计与实现报告：[PHASE2_DESIGN.md](docs/PHASE2_DESIGN.md)、
[PHASE2_IMPLEMENTATION.md](docs/PHASE2_IMPLEMENTATION.md)。

```bash
# 未配置 COS 凭证时服务端自动使用 Mock COS；配置后走真实私有桶
COS_SECRET_ID=... COS_SECRET_KEY=... COS_BUCKET=... COS_REGION=... npm run dev
# 可选：下载走自定义 CDN 域名，签名参数原样保留，详见实现报告
# COS_DOWNLOAD_DOMAIN=https://cdn.example.com

cd core
# 先启动服务端（Mock COS，127.0.0.1:8787）
cargo test --test transfer_server -- --ignored
```

- 服务端 7 个预签名接口，客户端不接触腾讯云 SDK。
- Rust 引擎：分片/单传、ETag 断点、Range 下载、403 续签、SHA-256 校验、
  `.part` 原子落盘、重名编号、暂停/继续/取消、分享缓存清理。
- Flutter 传输 Tab、系统文件选择器、自动接收/默认发送设备设置、系统通知；
  设备页可随时更换服务器地址（保留本机身份）。
- 桌面右键 `lanpulse --send`：未运行时在右下角弹出独立小窗，已运行时在主窗口
  右下角显示非模态浮层，可选择目标设备并设为默认；Linux/Windows/Android
  系统右键与分享入口源码详见 `app/` 与实现报告。

## Phase 3：局域网直连

设计与实现报告：[PHASE3_DESIGN.md](docs/PHASE3_DESIGN.md)、
[PHASE3_IMPLEMENTATION.md](docs/PHASE3_IMPLEMENTATION.md)。

- 本地 HTTPS（47821）+ 自签证书指纹固定；请求复用 Phase 1 Ed25519 签名。
- UDP 47820 广播发现 + TCP/TLS 探测 RTT；失败退避 2.5s×2 → 10/30/60/120s。
- 有 LAN 路由时文件走本地 Range 分片直传（8MB × 2 并发、断点续传、SHA-256），
  失败或断网自动回退 COS。
- 设备页显示「局域网 RTT」；桌面端关闭窗口可选驻留后台，设置内退出，
  二次启动会唤起已有实例；Linux/Windows 提供最小化按钮。

```bash
cd core
# 先启动服务端（Mock COS，127.0.0.1:8787）
cargo test --test lan_server -- --ignored          # LAN 12MB 直传
cargo test --test integration_server -- --ignored --test-threads=1
```

排障变量：`LANPULSE_DISABLE_LAN=1` 可临时关闭 LAN 直连，强制全部走 COS。

## 消息、链接与群发

设计与实施计划：[MESSAGING_LINK_QUICKSEND_DESIGN.md](docs/MESSAGING_LINK_QUICKSEND_DESIGN.md)、
[MESSAGING_LINK_QUICKSEND_PLAN.md](docs/MESSAGING_LINK_QUICKSEND_PLAN.md)。

- 服务端 `messages` 表 + 签名 API + WSS `chat_message`：群聊、私聊、离线补拉、幂等 `msg_id`。
- Core 本地 `chat_messages` 缓存、未读、附件按需下载；消息事件经 FRB StreamSink 推给 Flutter。
- Flutter 新增「消息」Tab、会话列表与聊天气泡，支持文本、链接、图片/文件、下载/打开/所在文件夹、
  群文件保留时长与剪贴板发送；设备页点击设备进入私聊。
- 链接仅允许 http/https，前后端双重校验；自动接收设备的实时链接可在 60 秒内自动打开，
  历史补拉不打开；Android 通知点击直达浏览器。
- 群发文件：`to_device_id="*"` + `ttl_hours`，上传完成后写入群消息，接收端按需从 COS 下载。

本批 P4–P6 只做代码与静态检查（`server tsc`、`cargo check --all-targets`、`flutter analyze`
均通过），集成测试、打包与三端实机矩阵由用户执行。

## Rust 核心库

```bash
cd core
cargo test --lib                          # 签名串/证书/加解密单元测试
# 端到端（需先启动服务端；默认使用 .env 里的开发密钥与 127.0.0.1:8787）
# 集成测试共享测试库，必须串行执行
cargo test --test integration_server -- --ignored --test-threads=1
```

集成测试会创建真实 `Core` 实例（临时目录 + SQLite），覆盖注册、增量名册、
WSS 鉴权、Envelope 投递、吊销踢下线、吊销后拒绝同步、旧名册设备上线追平；
另外覆盖 30s 心跳跨过服务端 90s 空闲超时（约 95s）、后上线设备从 `auth_ok`
补齐初始在线集合、本地状态丢失后用同一私钥重连被吊销设备仍能识别 `DEVICE_REVOKED`。

可选环境变量：`LANPULSE_SERVER_URL`、`LANPULSE_DEPLOY_SECRET`；
`LANPULSE_WS_HEARTBEAT_MS` 可缩短心跳周期（默认 30000ms，测试用）。

## Flutter 客户端

需要 Flutter 3.24+ 与 `flutter_rust_bridge_codegen`，详见 [`app/README.md`](app/README.md)。
当前仓库已提交完整界面与桥接层代码，但**未在本环境编译运行**（本机无 Flutter SDK/GTK 工具链）。

## Phase 2 已知限制

- 本机没有真实腾讯云 COS 凭证，真实桶的预签名/分片/下载未实测；自动化测试全部使用
  Mock COS（与真实 COS 相同的 HTTP/Range/ETag 语义）。
- Flutter UI 已在本机通过 `flutter analyze` 与 `flutter build linux --release`；Android/Windows 原生集成、COM DLL/MSIX 仍需目标系统构建验证。
- Windows 单实例使用回环端口而非设计中的 Named Pipe；Linux 使用 Unix Socket。
- Linux 右键菜单安装 Thunar 动作时只合并/删除 LanPulse 自己的 `<action>`，不会覆盖用户已有配置。
- 断点续传与磁盘不足等 T19–T22 场景有实现但未全部自动化。

## Phase 1 已知限制与偏差

- 本地验证数据库为 **MariaDB 11.8**（SQL 与 `server/sql/001_init.sql` 按 MySQL 5.7 兼容写法编写），
  未在真实 MySQL 5.7 上复测。
- Phase 2 已为核心库启用 `rustls`（ring provider，无需 cmake/OpenSSL），
  `https://` / `wss://` 可用；服务端本身仍未内置 TLS 证书。局域网直连已在 Phase 3 实现（本地自签 TLS + 指纹固定）。
- 本环境无 Flutter/FRB codegen，`app/lib/src/rust/*` 需在有 Flutter 的机器上生成；
  `subscribe_events` 以 JSON 字符串回调代替 `StreamSink<CoreEvent>`（语义一致，见 `core/src/api/mod.rs`）。
- 安全上比文档更严格：注册请求同样校验时间窗与 `nonce`；禁止吊销本机自身（返回 `FORBIDDEN`）。
- Ed25519 私钥与 TLS 证书私钥不写入 SQLite；证书文件位于应用数据目录 `certs/`（私钥 0600）。
