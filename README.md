# LanPulse

Linux / Windows / Android 跨端协同工具。当前完成 **Phase 1：底座与鉴权**。

## 目录

| 目录 | 内容 |
| --- | --- |
| `docs/` | 架构与 Phase 1 详细设计（协议、表结构、验收清单） |
| `server/` | Node.js 20 + Fastify + `ws` + MySQL 服务端 |
| `core/` | Rust 共享核心库（Ed25519、本地 SQLite、HTTP/WSS 客户端） |
| `app/` | Flutter 最小联调客户端（注册引导 + 设备列表 + 吊销） |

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

`npm test` 覆盖设计文档验收 T1–T8（真实 MySQL/MariaDB + 真实 WebSocket）：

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

## Rust 核心库

```bash
cd core
cargo test --lib                          # 签名串/证书/加解密单元测试
# 端到端（需先启动服务端；默认使用 .env 里的开发密钥与 127.0.0.1:8787）
cargo test --test integration_server -- --ignored
```

集成测试会创建 A/B/C 三个真实 `Core` 实例（临时目录 + SQLite），覆盖注册、
增量名册、WSS 鉴权、Envelope 投递、吊销踢下线、吊销后拒绝同步、旧名册设备上线追平。

可选环境变量：`LANPULSE_SERVER_URL`、`LANPULSE_DEPLOY_SECRET`。

## Flutter 客户端

需要 Flutter 3.24+ 与 `flutter_rust_bridge_codegen`，详见 [`app/README.md`](app/README.md)。
当前仓库已提交完整界面与桥接层代码，但**未在本环境编译运行**（本机无 Flutter SDK/GTK 工具链）。

## Phase 1 已知限制与偏差

- 本地验证数据库为 **MariaDB 11.8**（SQL 与 `server/sql/001_init.sql` 按 MySQL 5.7 兼容写法编写），
  未在真实 MySQL 5.7 上复测。
- 核心库按设计文档使用 `rustls`，但当前构建环境缺少 `cmake`/OpenSSL 头文件，
  Phase 1 以纯 `http://` / `ws://` 构建；核心库显式拒绝 `https://`，局域网 TLS 属 Phase 3。
- 本环境无 Flutter/FRB codegen，`app/lib/src/rust/*` 需在有 Flutter 的机器上生成；
  `subscribe_events` 以 JSON 字符串回调代替 `StreamSink<CoreEvent>`（语义一致，见 `core/src/api/mod.rs`）。
- 安全上比文档更严格：注册请求同样校验时间窗与 `nonce`；禁止吊销本机自身（返回 `FORBIDDEN`）。
- Ed25519 私钥与 TLS 证书私钥不写入 SQLite；证书文件位于应用数据目录 `certs/`（私钥 0600）。
