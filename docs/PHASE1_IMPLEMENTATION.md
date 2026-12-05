# Phase 1 实现与验收记录

> 对应设计：[PHASE1_DESIGN.md](PHASE1_DESIGN.md)、[ARCHITECTURE.md](ARCHITECTURE.md)

## 1. 交付内容

### 1.1 `server/`（Node.js + Fastify + ws + MySQL）

| 模块 | 文件 | 说明 |
| --- | --- | --- |
| 配置 | `server/src/config.ts` | 全部环境变量、默认值、生产环境拒绝默认密钥 |
| 建表 | `server/sql/001_init.sql`、`server/scripts/migrate.ts` | `meta`、`devices`、`transfer_tasks`；启动自检 `db/schema.ts` |
| 签名 | `server/src/auth/canonical.ts` | HTTP/WSS/注册三种签名原文、Raw 32B 公钥、Ed25519 验签、常量时间比较 |
| 防重放 | `server/src/auth/nonce.ts` | TTL 缓存 + 定期清理 |
| HTTP 鉴权 | `server/src/auth/http.ts` | 头校验 → 时间窗 → 设备状态 → nonce → 验签 |
| 接口 | `server/src/routes/*.ts` | 健康检查、注册、名册、吊销、内网地址上报 |
| WSS | `server/src/ws/hub.ts` | 5s 鉴权、心跳、在线状态、名册追平、信令转发、吊销踢下线、顶号 |
| 启动 | `server/src/app.ts`、`server/src/index.ts` | 统一错误包、优雅关闭、启动前建表自检 |

### 1.2 `core/`（Rust 共享核心库）

| 模块 | 文件 | 说明 |
| --- | --- | --- |
| 密码学 | `core/src/crypto.rs` | Ed25519 生成/签名/验签、SHA-256、三种签名原文、自签名证书与 `cert_fp` |
| 本地存储 | `core/src/storage.rs` | `self_identity`、`peer_devices`；**私钥不落库** |
| HTTP 客户端 | `core/src/http_client.rs` | 统一签名、错误包解析、注册/名册/吊销/地址上报 |
| WSS 客户端 | `core/src/core.rs` | 鉴权、心跳、2s→5s→15s→30s 退避、4003 停止重连、事件广播 |
| FFI 边界 | `core/src/api/mod.rs` | `init_core` 等 9 个接口 + 事件订阅 |
| 集成测试 | `core/tests/integration_server.rs` | 真实 Rust 核心 ↔ Node 服务端 ↔ 真实 SQLite |

### 1.3 `app/`（Flutter 最小客户端）

- 注册引导页：服务端地址、`DEPLOY_SECRET`（仅内存使用）、设备名；
- 设备列表页：本机信息、同组设备在线状态、吊销二次确认、连接状态与名册版本；
- 私钥写入 `flutter_secure_storage`，以 32 字节种子注入 `init_core`；
- 桥接层集中在 `app/lib/core_api.dart`，界面与生成的 FRB 类型解耦。

## 2. 验证记录

环境：Node.js 26.13.1、Rust 1.100.1、MariaDB 11.8.10（本地替代 MySQL 5.7）。

| 命令 | 结果 |
| --- | --- |
| `cd server && npm run typecheck` | 通过 |
| `TEST_MYSQL_DATABASE=lanpulse_test npm test` | **20 passed / 0 failed**（单元 11 + 端到端 T1–T9） |
| `cd server && npm run build` | 通过，生成 `dist/` |
| `cd core && cargo test --lib` | **3 passed / 0 failed** |
| `cd core && cargo test --test integration_server -- --ignored` | **4 passed**（真实核心 ↔ 真实服务端，含 95s 心跳保活） |

集成测试覆盖链路：

1. A、C 注册，C 同步到旧版本名册后保持离线；
2. B 注册，A 同步到 A/B/C 完整名册（版本递增）；
3. A、B 建立 WSS，A → B 发送业务信令，载荷逐字节一致；
4. A 吊销 B：B 收到 `device_revoked` 后连接以 4003 关闭，`sync_roster` 返回 `Revoked`；
5. C 以旧名册版本上线：`auth_ok` 后收到 `roster_sync`，本地 SQLite 中 B 变为 `revoked`；
6. A 上报内网候选地址成功（Phase 3 预埋）；
7. A 静默心跳 95s（服务端 90s 超时）后仍能发送信令，证明 30s 心跳生效；
8. B 后上线时从 `auth_ok.online_device_ids` 收到 A 的在线事件；
9. B 被吊销后以同一私钥、全新本地状态重连，收到 `DEVICE_REVOKED` 并落盘 `revoked`。

## 2.1 实测反馈修复记录

| 级别 | 问题 | 修复 |
| --- | --- | --- |
| P0 | 客户端不发心跳，空闲 90s 被服务端踢下线 | `core/src/core.rs` 每 30s 发送 `ping`；新增 95s 集成测试 |
| P0 | 吊销状态被 `Disconnected` 覆盖，重启丢失 | `ws_loop` 不再覆盖 `Revoked`；`Core::init` 从 SQLite 初始化 `revoked` |
| P0 | 注册失败后重试锁死（`OnceLock` + 新私钥失配） | `api::init_core` 可重建核心；App 重试复用已存私钥与 `device_id` |
| P1 | `auth_ok.online_device_ids` 被忽略 | 鉴权成功后逐个发出 `PresenceChanged{online:true}` |
| P1 | 心跳超时踢人不广播离线 | `hub.ts` 先 `terminate()`，由 `onClosed` 统一删会话并广播；新增 T9 |
| P1 | 被吊销设备重连时 `DEVICE_REVOKED` 被当作普通鉴权失败 | `auth_error` 识别 `DEVICE_REVOKED` 返回 `Revoked` 并落盘 |



## 3. 与设计文档的偏差

| 项 | 偏差 | 原因 |
| --- | --- | --- |
| 数据库 | 本地用 MariaDB 11.8 验证 | 环境无 root，无法安装 MySQL 5.7；SQL 按 5.7 兼容写法 |
| TLS | 核心库未启用 `rustls`，只支持 `http://` / `ws://` | 构建环境无 cmake/OpenSSL 头文件；TLS 属 Phase 3 |
| FRB | 未生成 `flutter_rust_bridge` 绑定 | 环境无 Flutter SDK/codegen；事件以 JSON 字符串回调替代 `StreamSink` |
| 注册安全 | 注册额外校验时间窗与 nonce | 防止注册报文重放（比文档更严格） |
| 吊销安全 | 禁止吊销本机自身 | 避免误操作，与文档“同组设备”不冲突 |
| 私钥存储 | 证书 PEM 存应用数据目录（私钥 0600） | 文档要求私钥不进 SQLite；证书文件便于 Phase 3 使用 |

## 4. 未验证项

- `app/` 未经 `flutter analyze`、未在 Linux/Android 真机运行（无 Flutter SDK / GTK / NDK）；
- 未在真实 MySQL 5.7 上执行迁移与并发测试；
- 未做大并发与弱网测试（心跳已做单连接 95s 保活验证）；
- 局域网 TLS 直连、UDP 发现、COS 传输等属后续 Phase。

## 5. 复现步骤

```bash
# 服务端
npm install
cp server/.env.example server/.env   # 配置 MYSQL_* 与 DEPLOY_SECRET
npm run migrate
npm run dev

# 服务端测试
MYSQL_DATABASE=lanpulse_test npm run migrate
TEST_MYSQL_DATABASE=lanpulse_test npm test

# Rust 核心
cd core
cargo test --lib
cargo test --test integration_server -- --ignored   # 需服务端已启动
```
