# Phase 3：局域网直连优先 完整详细设计文档

> 本文档是 [ARCHITECTURE.md](ARCHITECTURE.md) 中 **Phase 3（局域网直连优先）** 的可执行级详细设计，承接 [PHASE1_DESIGN.md](PHASE1_DESIGN.md) 与 [PHASE2_DESIGN.md](PHASE2_DESIGN.md)，覆盖局域网地址采集、双源发现与退避策略、自签名 TLS 指纹校验、Ed25519 直连握手、局域网高速文件传输及自动路由切换。

---

## 1. 阶段目标与边界

### 1.1 本阶段交付目标
1. **局域网 TLS 本地服务（Rust `core/src/lan/`）**：
   - 复用 Phase 1 已生成的自签名证书（`certs/lanpulse-cert.pem`、`lanpulse-key.pem`）与指纹 `cert_fp`，在三端启动本地 HTTPS/TLS 监听服务；
   - 局域网所有请求统一走 `Ed25519` 签名头验签 + 对端 `status == 'active'` 校验 + 防重放。
2. **双源局域网发现与退避状态机**：
   - **主路径（公网地址交换器）**：启动/切网时采集本机有效内网 IPv4 地址（过滤虚拟网卡）并调用 Phase 1 已有接口 `PUT /api/v1/devices/me/endpoints`，接收对端 `lan_endpoints_update`；
   - **兜底路径（UDP 局域网广播）**：无外网时通过签名 UDP 广播包发现同局域网已配对设备；
   - **退避探测**：启动/切网连发 2~3 次（间隔 2~3s），失败按 `10s → 30s → 60s → 120s` 退避；亮屏、切网、打开页面、收到地址更新时主动重置退避立即探测。
3. **自动路由选路与局域网高速传文件**：
   - 同局域网握手成功后自动将对端路由标记为 `LAN`（记录 RTT 延迟）；
   - 发文件时优先走局域网直连（HTTPS `Range` 分段拉取，无缝复用 Phase 2 下载校验与断点逻辑），局域网不可达或中断时平滑回退到 Phase 2 的腾讯云 COS 通道；
   - 收到 WSS `device_revoked` 时立即断开该设备的局域网连接并终止其局域网传输。
4. **前端通道指示与平台唤醒钩子（`app/`）**：
   - 设备卡片实时展示连接通道徽章：`LAN 直连 (3ms)` / `WAN 中转` / `离线`；
   - 接入 Android 切网/亮屏、Windows 休眠唤醒、Linux 窗口获焦触发局域网探测。

### 1.2 本阶段不做（留待 Phase 4）
- 相册扫描/缩略图流式代理、手机通知监听、电脑系统负载采集与远程锁屏（但本阶段预留局域网控制信令端点 `POST /lan/v1/message`，Phase 4 直接复用）。

---

## 2. 网卡采集与候选地址过滤规范

设备启动或网络变化时，Rust 枚举本机网卡并按以下规则筛选出最多 **4 个** 候选地址（上报给服务端 `PUT /api/v1/devices/me/endpoints`）：

1. **必须过滤掉的地址/网卡**：
   - 回环地址：`127.0.0.0/8`、`::1`
   - 链路本地地址：`169.254.0.0/16`、`fe80::/10`
   - 常见虚拟网卡名（忽略大小写匹配前缀）：`docker`、`br-`、`veth`、`virbr`、`vmnet`、`vboxnet`、`tun`、`tap`、`utun`、`wg`、`tailscale`、`wsl`、`hyper-v`
   - 常见默认容器网段：`172.17.0.0/16`
2. **优先级排序**（靠前优先探测）：
   1. `192.168.0.0/16`（家庭/小型办公最常见）
   2. `10.0.0.0/8`（公司内网常见）
   3. `172.16.0.0/12`（排除 `172.17.0.0/16`）
3. **监听端口策略**：
   - 默认尝试绑定固定端口 `47821`（方便防火墙放行）；若端口被占用则绑定 `0` 由系统分配随机端口，上报实际绑定的 `port`。

---

## 3. 双源局域网发现与退避策略

### 3.1 主路径：公网信令地址交换器
- 设备启动并绑定局域网端口后，调用 `PUT /api/v1/devices/me/endpoints` 上报 `cert_fp` 与 `lan_endpoints: [{ ip, port }]`。
- 服务端更新 MySQL 并通过 WSS 向同组在线设备推送 `lan_endpoints_update`。
- 对端收到 `lan_endpoints_update` 或同步名册后，更新本地 `peer_devices.lan_endpoints` 与 `cert_fp`，**立即触发一轮局域网探测**。

### 3.2 兜底路径：签名 UDP 广播（彻底断外网时生效）
- 监听与发送端口：UDP `47820`（开启 `SO_REUSEADDR`、`SO_BROADCAST`）。
- Android 端发送/监听广播前由原生侧按需短暂持有 `WifiManager.MulticastLock`（仅在探测窗口内持有，省电）。
- 广播报文（UTF-8 JSON，严格 < 512 字节）：
  ```json
  {
    "magic": "LP_DISCOVER_V1",
    "device_id": "dev-a",
    "port": 47821,
    "cert_fp": "<64-char hex>",
    "ts": 1796400000000,
    "nonce": "<32-char hex>",
    "sig": "<Base64 Ed25519 sig over DISCOVER\\n{device_id}\\n{port}\\n{cert_fp}\\n{ts}\\n{nonce}>"
  }
  ```
- **接收校验**：
  1. 忽略 `device_id == 本机`；
  2. 查本地 SQLite `peer_devices`，必须存在且 `status == 'active'`；
  3. 校验 `|now - ts| <= 120000ms` + 本地 nonce 防重放 + `Ed25519` 验签；
  4. 验签通过后，从 UDP 来源地址取出 `src_ip`，拼装候选端点 `{ ip: src_ip, port }` 触发 TLS 握手探测。

### 3.3 退避与主动触发状态机
每个活跃对端（`peer.status == 'active'`）独立维护探测调度器：
- **初始突击探测**：启动、切网、亮屏、打开 App 界面、收到 `lan_endpoints_update` 时，立即发起探测；若失败，间隔 **2.5s** 再重试最多 **2 次**（共 3 次）。
- **指数退避**：突击探测全部失败后进入退避序列：**`10s → 30s → 60s → 120s`**（之后稳定 120s）。
- **已连上保活**：处于 `LAN` 状态时，每 **30s** 发一次轻量 `GET /lan/v1/ping` 更新 RTT；连续 2 次失败则立刻降级为 `WAN` 并重新进入退避序列。

---

## 4. 局域网 TLS 指纹绑定与 Ed25519 握手

### 4.1 TLS 证书指纹 Pinning（零 CA 依赖）
- 服务端侧（每台设备的本地监听器）：使用 `tokio-rustls` 加载 `certs/lanpulse-cert.pem` 与 `lanpulse-key.pem` 启动 HTTPS 服务（基于 `hyper` / `axum`）。
- 客户端侧（探测与拉取对端）：为 `reqwest` / `tokio-rustls` 构造自定义 `ServerCertVerifier`：
  1. **跳过系统 CA 链与域名校验**（局域网 IP 变化且为自签名证书）；
  2. 计算对端证书原始 DER 的 `SHA-256` 小写 hex；
  3. 与本地 `peer_devices` 中该设备的 `cert_fp` 做常量时间比对，不一致则直接中止 TLS 握手（彻底防中间人劫持）。

### 4.2 多地址并行探测与双向 Ed25519 握手
- 当对端有多个候选 IP 时，**并行发起探测请求**（单次超时 `3000ms`），取最先返回 `200 OK` 的地址作为活跃 `LanRoute { ip, port, rtt_ms, last_ok_at }`，取消其余探测。
- 握手接口：`POST /lan/v1/handshake`
  - 请求头：复用 Phase 1 统一的 4 个 HTTP 鉴权头（`X-Device-Id`、`X-Timestamp`、`X-Nonce`、`X-Signature`，签名原文格式完全一致）。
  - 请求体：`{ "cert_fp": "<本机证书指纹>" }`
  - 被探测方校验：查本地 `peer_devices` 确认发起方 `status == 'active'` → 校验时间窗 ±120s → 防重放 → Ed25519 验签。
  - 响应体：`{ "ok": true, "data": { "device_id": "<被探测方ID>", "ts": 1796400000000, "nonce": "...", "sig": "<被探测方对对端nonce的签名>" } }`
  - 发起方验签响应 `sig`，完成**双向身份确认**。

### 4.3 吊销即时封堵
- 当本机收到 WSS `device_revoked(target_id)` 或本地拉黑某设备时：
  1. 立即从内存 `LanRouteTable` 移除 `target_id`；
  2. 立即取消所有与 `target_id` 相关的局域网进行中传输；
  3. 本地 HTTPS 鉴权中间件拒绝所有来自 `status != 'active'` 设备的请求（返回 `403 DEVICE_REVOKED`）。

---

## 5. 局域网直连端点与高速文件传输协议

每台设备的本地 HTTPS 服务暴露 4 个极简端点（全部强制 Ed25519 HTTP 签名头鉴权）：

| 端点 | 方法 | 用途 |
| --- | --- | --- |
| `/lan/v1/handshake` | `POST` | 双向 Ed25519 握手建连 |
| `/lan/v1/ping` | `GET` | 30s 保活与 RTT 测速 |
| `/lan/v1/message` | `POST` | 局域网直传统一业务 Envelope（与 WSS 格式 100% 一致，含 TTL 校验） |
| `/lan/v1/files/:task_id` | `GET` | 发送方暴露待发文件流，**支持 `HTTP Range: bytes=start-end`** |

### 5.1 局域网高速文件传输流程（Receiver-Pull，复用 Phase 2 下载器）
1. **选路**：发送方调用 `send_file(to_device_id, local_path, cleanup_source)` 时，先查 `RouteSelector`：
   - 若 `to_device_id` 当前存在健康 `LAN` 路由 → 走 **LAN 直连模式**（不经过公网服务端创建 COS 任务，零云流量成本！）；
   - 否则 → 直接走 Phase 2 的 **COS 模式**。
2. **发起直连任务**：
   - 发送方流式计算 `file_sha256`，生成 `task_id`，将任务与本地文件路径登记到本机 `LanFileRegistry`（并落本地 SQLite，`transport = "lan"`）；
   - 发送方通过 `POST https://<peer>/lan/v1/message`（若刚好瞬断则经 WSS 兜底）发送 `file_offer`：
     ```json
     {
       "task_id": "lan-task-uuid",
       "from_device_id": "dev-a",
       "file_name": "movie.mp4",
       "file_size": 1073741824,
       "file_sha256": "<64-char hex>",
       "transport": "lan",
       "lan_endpoints": [{ "ip": "192.168.1.10", "port": 47821 }]
     }
     ```
3. **接收方高速拉取**：
   - 接收方点击接收（或自动接收）后，直接复用 Phase 2 的 **磁盘预检 + `.part` 临时文件 + 2~4 并发 `Range` 分段下载器**，目标 URL 为 `https://<sender_ip>:<sender_port>/lan/v1/files/<task_id>`（带 Ed25519 签名头 + TLS 指纹校验）；
   - 下载完成校验 `SHA-256` 一致 → 重名编号原子落盘 → 向发送方发送 `file_completed`；
   - 发送方收到 `file_completed` 后注销 `LanFileRegistry` 映射，若 `cleanup_source == 1` 清理临时缓存。
4. **中断回退策略**：
   - 局域网传输中途若因离家/切到移动网络导致连接断开：任务标记为 `paused`（保留 `.part` 与已完成分块）并向 UI 推送「局域网已断开，可重连局域网继续，或一键切换为外网 COS 发送」。

---

## 6. Rust Core 与 Flutter 新增接口

### 6.1 `core/Cargo.toml` 新增依赖
- `tokio-rustls`、`rustls`、`rustls-pemfile`：本地 TLS 服务端与自定义指纹校验器
- `hyper` / `axum`（轻量）：本地 HTTPS 服务（支持 `Range` 流式读写）
- `if-addrs`（或 `local-ip-address`）：跨平台（Linux/Windows/Android）枚举网卡地址

### 6.2 新增 FRB 导出接口与事件
```rust
// 主动触发一轮局域网发现（亮屏、切网、打开页面、点击刷新时调用）
pub async fn trigger_lan_discovery() -> Result<(), CoreError>;

// 查询所有对端当前路由状态（LAN + RTT / WAN / Offline）
pub async fn get_peer_routes() -> Result<Vec<PeerRouteInfo>, CoreError>;
```
- 新增事件：`RouteChanged { device_id, mode: "lan" | "wan" | "offline", rtt_ms: Option<u32> }`。

### 6.3 三端系统唤醒与防火墙适配
- **Android**：`ConnectivityManager.NetworkCallback` 监听 Wi-Fi 切换 + `Intent.ACTION_SCREEN_ON` 广播 → 通过 MethodChannel 调用 `trigger_lan_discovery()`；探测时短暂申请 `MulticastLock`。
- **Windows**：监听 `WM_POWERBROADCAST`（休眠唤醒事件）触发 `trigger_lan_discovery()`；首次运行若被防火墙拦截，在设置页提供一键提示或 `netsh advfirewall` 放行说明。
- **Linux**：应用窗口获焦（`AppLifecycleState.resumed`）时触发 `trigger_lan_discovery()`；使用 UFW/firewalld 的用户在文档中注明放行 TCP `47821` / UDP `47820`。

---

## 7. 推荐开发顺序与验收清单

### 7.1 开发顺序
1. **Step 3.1**：网卡采集与虚拟网卡过滤 + 本地 TLS 服务端（`handshake` / `ping` / `message`）+ 自定义指纹 Pinning 客户端。
2. **Step 3.2**：双源发现（公网 `lan_endpoints_update` + 签名 UDP 广播）+ 退避状态机 + 路由表与 `RouteChanged` 事件。
3. **Step 3.3**：局域网 `/lan/v1/files/:task_id`（支持 `Range`）+ `RouteSelector` 自动选路 + 断网平滑回退。
4. **Step 3.4**：Flutter 设备卡片 `LAN/WAN` 徽章与延迟展示 + 三端切网/亮屏唤醒钩子。

### 7.2 Phase 3 验收测试用例（T23 ~ T30）

| 编号 | 测试场景 | 预期结果 |
| --- | --- | --- |
| **T23** | 两台设备接入同一 Wi-Fi 并启动 | 3 秒内自动完成 TLS 指纹校验与 Ed25519 握手，双方 UI 显示 `LAN 直连` 及 RTT |
| **T24** | 同局域网发送 200MB 大文件 | 自动走 `transport = "lan"`，跑满局域网带宽，**服务端 COS 零写入**，SHA-256 校验通过 |
| **T25** | 手机关闭 Wi-Fi 切 5G 后发送文件 | 探测失败自动切换为 `WAN 中转`，文件无缝走 Phase 2 COS 链路送达 |
| **T26** | 手机重新连回同一 Wi-Fi | `NetworkCallback` 触发立即探测，3 秒内自动切回 `LAN 直连` |
| **T27** | 伪造自签名证书（`cert_fp` 不匹配）中间人攻击 | TLS 握手阶段直接拒绝连接，绝不发送任何业务数据 |
| **T28** | 局域网直连期间，设备 A 吊销设备 B | B 收到 4003 且 A 立即断开与 B 的 LAN 连接，B 再次直连 A 返回 `403 DEVICE_REVOKED` |
| **T29** | 模拟断外网（关闭公网服务端），仅留同一局域网 | 签名 UDP 广播在 5 秒内互相发现并建立 TLS 直连，依然可以正常局域网互传文件 |
| **T30** | 目标不可达时的退避行为验证 | 按 `2.5s × 2 → 10s → 30s → 60s → 120s` 退避，不产生高频耗电扫描；手动触发立即重置 |
