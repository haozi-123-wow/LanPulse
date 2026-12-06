# LanPulse Phase 3 实现报告：局域网直连

> 对应设计：`docs/PHASE3_DESIGN.md`。范围：本地 HTTPS、UDP 发现、路由与 COS 回退、LAN 文件直传、桌面端后台驻留/最小化。

## 1. 交付内容

| 模块 | 文件 | 说明 |
| --- | --- | --- |
| LAN 服务端 | `core/src/lan/server.rs` | 47821 端口（占用时随机端口）本地 HTTPS；`/lan/v1/handshake`、`/ping`、`/message`、`/files/:task_id`（Range 分片） |
| TLS/证书固定 | `core/src/lan/tls.rs` | 复用 Phase 1 自签证书；客户端仅比对名册里的 `cert_fp`，不依赖系统 CA |
| 请求鉴权 | `core/src/lan/auth.rs` | 复用 Phase 1 四签名头；时间窗 + nonce + Ed25519，响应携带本机签名 |
| 发现 | `core/src/lan/discovery.rs` | 网卡过滤、UDP 47820 广播、TCP/TLS 探测与 RTT、2.5s×2→10/30/60/120s 退避、已连路由 30s ping |
| 文件直传 | `core/src/lan/download.rs` | 接收方拉取；8MB Range 分片、2 并发、`.part` 续传、SHA-256 校验、唯一重命名、取消清理 |
| 路由管理 | `core/src/lan/mod.rs` | 路由表、文件登记表、`file_offer`/`file_cancel`/`file_completed`；有 LAN 路由优先直连，失败回退 COS |
| Core/FRB | `core/src/core.rs`、`core/src/api/mod.rs` | 自动启动 LAN、上报 `lan_endpoints`、`trigger_lan_discovery`、`get_peer_routes`、`RouteChanged` 事件 |
| 桌面端 | `app/lib/*` | 设备页显示「局域网 RTT」/WAN；Windows 关闭窗口驻留后台（设置内退出、二次启动唤起已有窗口）；Linux/Windows 最小化按钮 |
| 服务端 | `server/src/routes/devices.ts` | 端点上报后递增名册版本并广播 `roster_sync`，保证后连接的设备也能拿到 LAN 端口 |

## 2. 本轮修复的关键问题

| 问题 | 根因 | 处理 |
| --- | --- | --- |
| LAN 测试一直等待路由 | 发现循环会探测本机自己，且服务端端点快照可能清空本地非空 endpoints | 发现过滤自身；`upsert_peers` 保留非空 endpoints；`lan_endpoints_update` 更新本地名册 |
| 后连接设备拿不到 LAN 端口 | `PUT /devices/me/endpoints` 只广播在线帧，不递增版本；后连接/离线设备增量同步返回 `changed:false` | 端点上报后 `bumpRosterVersion` + `broadcastRosterSync` |
| `sync_roster` 卡死、`WouldBlock` | `handle_frame` 把 `storage()` 作为 `match` scrutinee，std Mutex guard 活到整个 match，分支内再次加锁 | 先取值再匹配，禁止跨 await 持有 storage guard |
| 下载请求 `error sending request` | 接收方把**自己的** `cert_fp` 用作对端的证书固定 | 从本地名册取 `peer.cert_fp` 构造下载上下文 |
| reqwest 构造失败 | `use_preconfigured_tls` 不接受 `Arc<ClientConfig>` | 传入克隆后的 `ClientConfig` |
| UDP 相互触发导致空转 | 两个实例互相收到广播后立即再广播 | 广播 5 秒节流、接收超时 5 秒 |
| COS 测试被 LAN 抢走 | 本机同时具备 LAN 条件，传输自动走直连 | 测试设置 `LANPULSE_DISABLE_LAN=1` 强制 COS；运行时可用同变量排障 |

## 3. 验收对照

| 编号 | 结论 | 说明 |
| --- | --- | --- |
| T23 LAN 3 秒发现/握手 | 通过（本机双 Core） | 探测 RTT 约 11–63ms；UDP 广播发现 + TCP/TLS 握手 |
| T24 200MB 走 LAN 零 COS | 部分验证 | 自动化传 12MB（`transport=lan`、内容一致）；200MB 未跑，避免拖慢测试 |
| T25 切网回退 WAN | 代码完成 | 连续两次 ping 失败清路由；恢复由发现循环重连 |
| T26 重连切回 LAN | 代码完成 | 收到 `lan_endpoints_update`/名册变化触发发现 |
| T27 伪造证书拒绝 | 通过（实现层） | 客户端只信任名册 `cert_fp`，验证失败即拒绝 |
| T28 吊销断开 | 代码完成 | `device_revoked` 清路由、取消任务，本地 HTTPS 拒绝非 active 对端 |
| T29 断外网 UDP 发现 | 手工验证 | 广播发现不依赖服务端；需同网段放行 UDP 47820 |
| T30 退避曲线 | 代码完成 | 2.5s×2 → 10/30/60/120s；有路由时 30s ping |

## 4. 验证结果（本机）

```bash
# 服务端
cd server && TEST_MYSQL_DATABASE=lanpulse_test npm test   # 31/31

# Rust
cd core
cargo test --lib                                          # 6/6
cargo test --test transfer_server -- --ignored            # 1/1（COS 14.25s）
cargo test --test lan_server -- --ignored                 # 1/1（LAN 12MB 4.06s）
cargo test --test integration_server -- --ignored --test-threads=1  # 4/4（95.54s）

# Flutter
cd app && flutter analyze && flutter test && flutter build linux --release
```

Flutter：`flutter analyze` 0 error（16 条 info），`flutter test` 3/3，Linux release 构建成功。

## 5. 未验证 / 已知限制

- 只在单机双 `Core` 上验证 LAN（回环网卡过滤后走 `192.168.1.13`），未在两台真实设备间测试。
- Windows COM 右键扩展、MSIX ShareTarget、Android `MainActivity` 仍为源码，未在对应工具链构建/实机验证。
- Windows「关闭驻留后台」使用窗口隐藏 + 设置内退出，不提供系统托盘图标（Linux 缺 appindicator 开发头，避免破坏构建）。
- UDP 广播在部分企业 Wi-Fi/防火墙下会被拦截；此时退化为服务端名册 endpoints 探测。
- 真实腾讯云 COS 仍未用正式凭证验证（全部测试使用 Mock）。

## 6. 复现步骤

```bash
# 1. 数据库（本机开发环境）
cd .devtools && LD_LIBRARY_PATH=$PWD/rootfs/usr/lib/x86_64-linux-gnu \
  ./mariadb/bin/mariadbd --no-defaults --basedir=$PWD/mariadb \
  --datadir=$PWD/mysql-data --port=3307 &

# 2. 服务端
cd server && MYSQL_DATABASE=lanpulse_test npx tsx src/index.ts

# 3. 测试
cd core && cargo test --lib
cargo test --test lan_server -- --ignored
cargo test --test integration_server -- --ignored --test-threads=1

# 4. 桌面端
cd app && flutter run -d linux
```


## 4. 客户端交互补充（2026-12-06）

- 新增登录流程：`GET /api/v1/devices/me`（Ed25519 签名）+ 客户端「登录已有设备」页；
  身份仍是设备私钥，没有账号密码；设置页可导出设备 ID/私钥用于换机。
- 接收目录：新增 `saveDirectory` 设置。桌面使用绝对路径；Android 使用 SAF 目录 URI，
  默认通过 MediaStore 发布到 `Download/LanPulse`，不再保存在应用 data 目录。
- 传输完成卡片新增「打开」「打开所在文件夹」。
- 修复 LAN 下载进度把任务状态写成 `running` 的问题，进度写库保持 `downloading`/`uploading`。
- 校验：服务端测试 31/31，Flutter analyze 0 error、test 3/3、Linux release 构建通过。
