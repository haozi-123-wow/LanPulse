# LanPulse

跨平台自托管设备协同工具（Linux · Windows · Android），支持局域网 TLS 直连优先、云端 COS 离线中转、全设备消息同步与跨端链接直达浏览器。

![Platforms](https://img.shields.io/badge/Platform-Linux%20%7C%20Windows%20%7C%20Android-2F6FED)
![Rust Core](https://img.shields.io/badge/Core-Rust-orange)
![Flutter](https://img.shields.io/badge/Client-Flutter%203.24%2B-02569B)
![Node.js Server](https://img.shields.io/badge/Server-Node.js%2020%20%7C%20Fastify%20%7C%20MySQL-339933)

---

## 简介

**LanPulse** 是一个面向个人多设备场景的自托管跨端协同工具，采用 **Flutter + Rust 核心库 + Node.js 信令与中转服务** 架构，解决手机与多台电脑之间高效传文件、发消息、同步链接的痛点。

无需账号密码体系，每台设备在本地生成独立的 `Ed25519` 密钥对作为身份凭据；同局域网自动协商直连，跨网络或目标设备离线时自动回退云端对象存储中转，兼顾速度、可靠性与隐私可控。

---

## 核心特性

- **局域网直连优先，云端 COS 自动兜底**
  - 同局域网通过 UDP 广播与服务端地址交换自动发现设备，基于自签名 TLS 证书指纹固定（Certificate Pinning）建立加密直连，支持分片并发、Range 断点续传与 SHA-256 完整性校验。
  - 跨外网或目标设备离线时，无缝回退至腾讯云 COS 预签名中转（客户端无需集成云厂商 SDK）；对端上线后自动拉取或手动刷新追平。
- **全设备消息同步与群发**
  - 内置置顶的「全设备群（传输助手）」与 1v1 单设备私聊，服务端统一分配全局递增序号 `seq`，支持多设备实时推送与离线增量追平。
  - 支持发送文字、链接、图片与文件；群发附件仅上传 1 份至 COS（上传时可选 24h / 7d / 30d 保留时长），组内多台设备可同时并发下载或按规则自动保存。
- **跨设备链接直达浏览器**
  - 仅允许安全的 `http://` / `https://` 协议，前后端双重校验。
  - 开启「默认接受」后，电脑端收到实时链接（60 秒时效门控）自动调用默认浏览器打开；Android 端弹出高优先级通知，点击一步直达手机默认浏览器。
- **三端系统级快捷集成**
  - 支持 Linux（Nautilus / Dolphin / Thunar / Nemo）与 Windows 右键发送，以及 Android 系统分享（文件、链接、文本）。
  - 支持配置默认发送目标（全设备群或指定设备）实现一键直发，支持桌面后台驻留、开机自启与自定义接收目录。
- **零密码设备鉴权与即时吊销**
  - 所有 HTTP、WSS 与局域网请求统一使用 `Ed25519` 签名 + 时间窗 + `nonce` 防重放校验。
  - 私钥仅存放于系统安全存储（Android Keystore / Windows DPAPI / Linux Secret Service），不落库；支持随时吊销任意设备并实时踢下线。

---

## 系统架构

```mermaid
flowchart LR
    subgraph Clients["三端客户端 (Flutter UI + Rust Core)"]
        A["Android"]
        L["Linux"]
        W["Windows"]
    end

    A <-->|"LAN: TLS + 证书指纹固定 + Ed25519"| L
    L <-->|"LAN: Range 分片直传"| W

    Clients <-->|"HTTPS / WSS (Ed25519 签名)"| S["Node.js 控制端 (Fastify + ws)"]
    S <--> DB[("MySQL 5.7+ / MariaDB")]
    Clients <-->|"预签名直传 / 分片 / 并发下载"| COS[("腾讯云 COS 私有桶")]
    S -. "签发短效预签名 URL & 过期清理" .-> COS
```

### 仓库目录

| 目录 | 说明 |
| --- | --- |
| [`app/`](app/) | Flutter 跨平台客户端（Linux / Windows / Android）、系统分享与右键菜单集成、打包脚本 |
| [`core/`](core/) | Rust 共享核心库（Ed25519 鉴权、SQLite 持久化、WSS 客户端、COS 传输引擎、LAN TLS 直连），通过 `flutter_rust_bridge` 暴露给 Flutter |
| [`server/`](server/) | Node.js 20 + TypeScript + Fastify + `ws` 服务端（设备名册、消息同步、WSS 广播、COS 预签名与定时清理） |
| [`docs/`](docs/) | 系统架构、通信协议与各阶段详细设计文档 |
| [`.github/workflows/`](.github/workflows/) | Linux / Windows / Android 多端自动构建与打包流水线 |

---

## 快速开始

### 1. 部署服务端

#### 环境要求
- **Node.js** >= 20
- **MySQL** 5.7+ 或 **MariaDB** 10.3+
- （可选）**腾讯云 COS** 私有存储桶（未配置凭证时默认启用本地内存 Mock COS，仅用于开发测试）

#### 安装与启动

```bash
# 1. 安装依赖
npm install

# 2. 准备环境变量配置
cp server/.env.example server/.env
# 请编辑 server/.env，至少修改 DEPLOY_SECRET、MYSQL_* 与 COS_*（生产环境）

# 3. 执行数据库建表迁移
npm run migrate

# 4. 构建并启动服务（开发调试可使用 npm run dev）
npm run build
npm start

# 5. 健康检查
curl http://127.0.0.1:8787/healthz
```

> **生产部署建议**：服务端默认监听 `0.0.0.0:8787`（明文 HTTP/WS）。生产环境请通过 Nginx / Caddy 等反向代理配置有效 TLS 证书，对外暴露 `https://` 与 `wss://`（客户端 Rust TLS 引擎会校验系统受信任 CA 证书）。

#### 核心环境变量

完整配置项见 [`server/.env.example`](server/.env.example)：

| 变量 | 说明 | 默认值 |
| --- | --- | --- |
| `HOST` / `PORT` | 服务监听地址与端口 | `0.0.0.0` / `8787` |
| `DEPLOY_SECRET` | 新设备首次注册校验密钥（**部署时务必替换为高强度随机串**） | — |
| `MYSQL_HOST` / `MYSQL_PORT` / `MYSQL_USER` / `MYSQL_PASSWORD` / `MYSQL_DATABASE` | MySQL 连接配置 | `127.0.0.1` / `3306` / `lanpulse` |
| `COS_PROVIDER` | 对象存储提供方：`cos`（生产）或留空凭证自动回退 `mock`（开发） | `cos` |
| `COS_SECRET_ID` / `COS_SECRET_KEY` / `COS_BUCKET` / `COS_REGION` | 腾讯云 COS 私有桶凭证与区域 | — |
| `COS_DOWNLOAD_DOMAIN` | 可选自定义 CDN 下载域名（需开启全部参数回源与 Range 回源） | 未启用 |
| `TRANSFER_MAX_FILE_SIZE` | 单文件上传上限（字节） | `2147483648`（2 GB） |
| `TRANSFER_MAX_BROADCAST_TTL_HOURS` | 群发附件 COS 保留时长上限（小时） | `720`（30 天） |

---

### 2. 获取与安装客户端

#### 方式一：使用 CI 预构建产物

仓库的 GitHub Actions 工作流（[`.github/workflows/build-clients.yml`](.github/workflows/build-clients.yml)）支持构建以下平台产物：

- **Linux (x64)**：`lanpulse-linux-amd64.deb`（Debian/Ubuntu 安装包）与 `lanpulse-linux-x64.tar.gz`（便携版）
- **Windows (x64)**：`LanPulse-Setup-x64.exe`（安装版）与 `lanpulse-windows-x64.zip`（便携版）
- **Android**：APK 安装包

#### 方式二：从源码构建客户端

客户端构建环境要求与详细命令（含 Rust 核心库编译、`flutter_rust_bridge` 代码生成、Linux/Windows/Android 打包步骤）请参阅 [`app/README.md`](app/README.md)。

```bash
# 示例：构建并打包 Linux 客户端（自动编译 Rust 核心库）
cd app
./tool/build_linux.sh --package
```

---

### 3. 首次连接与使用

1. 在任意设备上打开 LanPulse，填写**服务端地址**（如 `https://lanpulse.example.com`）、服务端配置的 **`DEPLOY_SECRET`** 与**设备名称**完成注册。
   - `DEPLOY_SECRET` 仅用于首次注册校验，客户端绝不落盘持久化。
   - 已有设备换机或重装时，可在「传输设置 → 导出身份」备份凭据，在登录页直接导入。
2. 注册第二台设备后，设备列表自动同步并展示各设备的连接状态（`局域网 RTT` 或 `WAN`）。
3. 在「传输设置」中按需开启：
   - **默认发送目标**：设为「全设备群」或某台常用设备，实现右键/系统分享一键直发；
   - **自动接收**：全局或针对单台可信设备开启，自动下载文件并启用实时链接自动打开；
   - **右键菜单 / 开机自启 / 关闭窗口驻留后台**。

---

## 开发与测试

### 服务端测试

```bash
# 初始化测试数据库并运行全部单元与端到端测试
MYSQL_DATABASE=lanpulse_test npm run migrate
TEST_MYSQL_DATABASE=lanpulse_test npm test

# 类型检查
npm run typecheck
```

### Rust 核心库测试

```bash
cd core

# 单元测试（签名、证书指纹、加解密等）
cargo test --lib

# 集成测试（需先在 127.0.0.1:8787 启动 Mock COS 模式的服务端）
cargo test --test integration_server -- --ignored --test-threads=1
cargo test --test transfer_server -- --ignored
cargo test --test lan_server -- --ignored
```

> 调试提示：客户端支持通过环境变量 `LANPULSE_DISABLE_LAN=1` 临时禁用局域网直连，强制全部传输走 COS，便于排查跨网路由问题。

### Flutter 客户端检查

```bash
cd app
flutter pub get
flutter analyze
flutter test
```

---

## 安全说明

- **身份与防重放**：所有认证接口与局域网请求均校验 `X-Device-Id`、`X-Timestamp`（默认 ±120 秒窗口）、`X-Nonce`（5 分钟防重放缓存）与 `Ed25519` 签名。
- **私钥隔离**：设备 Ed25519 私钥仅存系统安全存储，不写入本地 SQLite；局域网自签证书私钥权限限定为 `0600`。
- **传输加密**：公网端到服务端强制走 HTTPS / WSS（生产环境），局域网直连使用 TLS + 证书 SHA-256 指纹固定，COS 私有桶支持开启 `COS_SSE_AES256` 服务端加密。
- **链接安全**：跨设备自动打开链接严格限制仅允许 `http://` 与 `https://` 协议，拒绝危险 URI Scheme，且仅对 60 秒内的实时消息生效，防止离线历史消息轰炸。

---

## 设计文档索引

| 文档 | 内容 |
| --- | --- |
| [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) | 总体架构、鉴权规范、数据库 Schema 与统一消息协议 |
| [`docs/PHASE1_DESIGN.md`](docs/PHASE1_DESIGN.md) | Phase 1：统一身份鉴权、设备名册、WSS 会话与吊销机制 |
| [`docs/PHASE2_DESIGN.md`](docs/PHASE2_DESIGN.md) | Phase 2：COS 预签名分片传输、断点续传与三端快捷发送 |
| [`docs/PHASE3_DESIGN.md`](docs/PHASE3_DESIGN.md) | Phase 3：局域网 UDP 发现、TLS 指纹直连与自动回退 |
| [`docs/MESSAGING_LINK_QUICKSEND_DESIGN.md`](docs/MESSAGING_LINK_QUICKSEND_DESIGN.md) | 跨设备消息同步、全设备群发、链接直达与默认目标直发设计 |
| [`docs/PHASE4_DESIGN.md`](docs/PHASE4_DESIGN.md) | Phase 4（规划中）：手机相册浏览、通知同步与远程锁屏 |

---

## 路线图

- [x] **Phase 1**：Ed25519 统一身份鉴权、设备名册同步与实时吊销
- [x] **Phase 2**：腾讯云 COS 预签名分片中转、断点续传与三端系统级分享/右键发送
- [x] **Phase 3**：局域网自动发现、TLS 证书指纹直连与桌面后台驻留
- [x] **消息与协同增强**：全设备群与 1v1 私聊同步、群发 COS 附件（可选保留时长）、链接安全直达浏览器、默认目标一键直发
- [ ] **Phase 4**：手机相册增量浏览与原图拉取、通知同步、设备状态上报与远程锁屏
