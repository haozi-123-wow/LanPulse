# Phase 4：协同能力接入 完整详细设计文档

> 本文档是 [ARCHITECTURE.md](ARCHITECTURE.md) 中 **Phase 4（协同能力接入）** 的可执行级详细设计，承接 Phase 1~3，覆盖 **手机相册浏览与原图拉取**、**手机状态与通知同步**、**电脑状态与远程锁屏**、**服务端流式小图代理** 及 **三端后台保活与能力声明对齐**。

---

## 1. 阶段目标与边界

### 1.1 本阶段交付目标
1. **能力声明对齐（打破 Phase 1 硬编码）**：
   - 注册/更新时按平台自动声明 `capabilities`：
     - Android：`["file", "gallery_host", "notify_push", "status_report"]`
     - Linux / Windows：`["file", "gallery_view", "lock_target", "status_report"]`
   - UI 根据对端 `capabilities` 动态展示「相册」「通知」「远程锁屏」「设备状态」入口。
2. **手机相册浏览与原图拉取（`gallery_host` ↔ `gallery_view`）**：
   - Android 端基于 `MediaStore` 增量建索引 + 按需生成 ~240px 宽 `WebP` 缩略图 + 本地 LRU 缓存；
   - **缩略图不走 COS**：局域网直连手机 HTTPS 端点拉取；跨外网走服务端**流式内存管道中转**（不落盘、带并发与大小限流）；
   - **高清原图拉取**：内网直连手机；外网 `< 4MB` 可走流式代理，`≥ 4MB` 自动复用 Phase 2 COS 任务。
3. **手机状态与通知同步（Android → Desktop）**：
   - 手机上报电量、充电状态、网络类型、剩余存储空间；
   - Android `NotificationListenerService` 捕获应用通知并推送到桌面端，自动过滤进度条、常驻媒体、群组摘要等高频噪声，支持按包名黑/白名单配置；
   - 桌面端弹出系统原生通知并在 App 内保留近期通知记录。
4. **电脑状态与远程锁屏（Desktop ↔ Android）**：
   - 桌面端上报 CPU/内存/磁盘占用与当前锁屏状态；
   - 手机端一键发送 `lock_screen`（严格 `ttl_ms = 15000`，离线绝不补发），桌面端调用系统锁屏 API（Linux 多桌面降级适配、Windows `LockWorkStation`）并回发 `lock_screen_ack`；
   - 桌面端补齐系统托盘最小化常驻与开机自启；Android 补齐前台服务与权限引导页。

---

## 2. 服务端新增：流式 HTTP 中转代理（不走 COS、不落盘）

用于跨外网场景下，桌面端快速拉取手机缩略图（10~20KB）及小尺寸原图（`< 4MB`），避免为碎小请求频繁走 COS。

### 2.1 新增环境变量（追加至 `server/.env.example`）
```env
# ===== 流式小图代理配置 =====
RELAY_STREAM_MAX_BYTES=4194304          # 单流上限 4MB（缩略图通常 10~20KB）
RELAY_STREAM_TIMEOUT_MS=15000           # 等待配对或传输超时 15s
RELAY_STREAM_MAX_CONCURRENT_PER_USER=6  # 同组最大并发流数，保护小带宽 VPS
```

### 2.2 接口契约（均需 Ed25519 鉴权）
1. **桌面端拉取流**：`GET /api/v1/relay/stream/:stream_id`
   - 校验：`stream_id` 为 UUIDv4；同组当前活跃流未超 `RELAY_STREAM_MAX_CONCURRENT_PER_USER`。
   - 行为：在服务端内存 `StreamRelayHub` 注册一个等待槽位（超时 15s，超时返回 `504 GATEWAY_TIMEOUT`）；当手机端 `PUT` 到达时，将手机请求体直接 `stream.pipe()` 到桌面响应，透传 `Content-Type` 与 `Content-Length`，**零磁盘落地**。
2. **手机端推送流**：`PUT /api/v1/relay/stream/:stream_id`
   - 校验：`stream_id` 必须已由同组另一台设备在等待（或先到等待最多 5s）；`Content-Length <= RELAY_STREAM_MAX_BYTES`（超过直接返回 `413 PAYLOAD_TOO_LARGE`）。
   - 行为：流式传输完毕后立即销毁内存槽位，返回 `200 { "ok": true }`。

> **安全边界**：`stream_id` 强绑定 `group_id` 与发起方 `device_id`，跨组或未配对请求直接 `403` / `404`。

---

## 3. 模块一：手机相册浏览与原图拉取

### 3.1 Android 端媒体索引与缩略图缓存
- **权限**：Android 13+ 申请 `READ_MEDIA_IMAGES` / `READ_MEDIA_VIDEO`；Android 12 及以下申请 `READ_EXTERNAL_STORAGE`。
- **增量扫描（`GalleryIndexer.kt`）**：
  - 查询 `MediaStore.Images.Media.EXTERNAL_CONTENT_URI`（按需包含 Video），条件 `DATE_MODIFIED >= since_modified_at`，按 `DATE_MODIFIED DESC, _ID DESC` 分页（默认 `limit = 100`）；
  - 提取字段：`media_id`（`_ID`）、`file_name`、`mime_type`、`file_size`、`width`、`height`、`taken_at`、`modified_at`、`bucket_name`（相册目录名）。
- **缩略图按需生成**：
  - 优先调 `ContentResolver.loadThumbnail(uri, Size(240, 240), null)`（Android 10+），编码为质量 `75` 的 **WebP**（约 10~20KB）；
  - 写入手机端 `<cacheDir>/gallery_thumbs/<media_id>_<modified_at>.webp`，配 **200MB LRU** 清理策略，避免重复解码。

### 3.2 索引同步与缩略图拉取协议
1. **拉取增量索引**（统一 Envelope，优先走 LAN，降级走 WSS）：
   - `gallery_index_req`：`{ "since_modified_at": 0, "offset": 0, "limit": 100, "bucket": null }`
   - `gallery_index_res`：`{ "items": [...], "has_more": true, "server_cursor": 1796400000 }`
   - 桌面端落盘本地 SQLite `gallery_cache`（见 [ARCHITECTURE.md](ARCHITECTURE.md) §4.2），同时做缩略图本地磁盘缓存（LRU 500MB），已缓存的缩略图秒开不再请求手机。
2. **拉取缩略图**：
   - **当前为 `LAN` 路由**：桌面端直接请求手机本地 HTTPS 端点：
     `GET https://<phone_ip>:<port>/lan/v1/gallery/thumb/:media_id`（6 并发，带 Ed25519 签名头）。
   - **当前为 `WAN` 路由**：桌面端生成 `stream_id`，并发最多 **4 路**：
     1. 发起 `GET /api/v1/relay/stream/:stream_id`；
     2. 同时通过 WSS 向手机发 `gallery_thumb_req { stream_id, media_id }`（`ttl_ms = 15000`）；
     3. 手机收到后读取/生成 WebP 缩略图，调用 `PUT /api/v1/relay/stream/:stream_id` 推流。
3. **拉取高清原图**：
   - 桌面端发送 `gallery_origin_req { media_id, stream_id }`：
     - **LAN 路由**：手机返回 `mode = "lan"`，桌面端直接 `GET https://<phone_ip>:<port>/lan/v1/gallery/origin/:media_id`（复用 `Range` 下载器 + SHA-256 校验）。
     - **WAN 路由且原图 `< 4MB`**：手机直接通过 `PUT /api/v1/relay/stream/:stream_id` 推原图流。
     - **WAN 路由且原图 `≥ 4MB`**：手机自动调起 Phase 2 `send_file()` 走 COS 传输，向桌面端下发 `file_offer` 正常下载与清理。

---

## 4. 模块二：手机状态与通知同步（Android → Desktop）

### 4.1 手机状态上报（`status_report`）
- **上报字段**：
  ```json
  {
    "role": "mobile",
    "battery_pct": 82,
    "charging": true,
    "network_type": "wifi",
    "wifi_ssid": "Home-5G",
    "storage_free_bytes": 48318382080,
    "storage_total_bytes": 274877906944
  }
  ```
- **上报节流策略**：电量变化 ≥ 2%、充电状态变化、网络类型切换时主动上报，其余每 **60s** 最多上报 1 次；服务端与桌面端均只保留最新快照，不存历史库。

### 4.2 通知监听与噪声过滤（`LanPulseNotificationService.kt`）
- 继承 `android.service.notification.NotificationListenerService`。
- **内置硬过滤规则**（防刷屏与省电）：
  1. 忽略本应用自身（`com.lanpulse.lanpulse_app`）发出的前台服务通知；
  2. 忽略常驻/不可清除通知（`FLAG_ONGOING_EVENT`、`FLAG_NO_CLEAR`）；
  3. 忽略进度条通知（`extras.getInt(EXTRA_PROGRESS_MAX) > 0` 或 `EXTRA_PROGRESS_INDETERMINATE == true`）；
  4. 忽略群组摘要空壳通知（`FLAG_GROUP_SUMMARY`）；
  5. 忽略标题与正文均为空的通知；
  6. 同一 `(package_name, title, text)` 在 **3 秒内**去重。
- **用户可配过滤**：手机端设置页支持“应用通知同步开关（黑名单/白名单模式）”，默认拦截系统级噪声包（如 `android`、`com.android.systemui`）。
- **消息结构（`notification_push`，`ttl_ms = 60000`）**：
  ```json
  {
    "notif_id": "uuid",
    "package_name": "com.tencent.mm",
    "app_name": "微信",
    "title": "张三",
    "text": "晚上一起吃饭吗",
    "posted_at": 1796400000000
  }
  ```
- **桌面端展现**：
  - 优先通过 LAN（无 LAN 走 WSS）实时接收；
  - 触发系统原生通知（Linux 调 D-Bus `org.freedesktop.Notifications` / `local_notifier`；Windows 调 Toast Notification）；
  - 同步写入 App 内内存通知列表（保留最近 100 条，支持一键清空与点击复制内容，例如验证码）。

---

## 5. 模块三：电脑状态与远程锁屏（Desktop ↔ Android）

### 5.1 电脑状态上报（`status_report`）
Rust 使用 `sysinfo` crate 采集轻量系统指标（每 30s 上报一次，或手机打开设备详情页时发 `status_query` 按需立即回报）：
```json
{
  "role": "desktop",
  "cpu_usage_pct": 18.4,
  "mem_used_bytes": 6871947673,
  "mem_total_bytes": 17179869184,
  "disk_free_bytes": 120000000000,
  "uptime_secs": 14520,
  "screen_locked": false
}
```

### 5.2 远程锁屏（`lock_screen` / `lock_screen_ack`）
- **安全与时效铁律**：
  1. `ttl_ms` 强制 **`15000`（15 秒）**，服务端与桌面端双重校验 `now - ts <= 15000`，超时直接静默丢弃，**杜绝离线补发导致第二天开机莫名锁屏**；
  2. 仅同组且 `status == 'active'` 的设备可发起，且目标端必须具备 `lock_target` 能力（支持在桌面端设置里关闭「允许远程锁屏」开关）。
- **跨平台锁屏实现（`core/src/system/lock.rs`）**：
  - **Windows**：直接 FFI 调用 `user32.dll` 的 `LockWorkStation()`（同步立即生效，兼容 Win10/Win11）。
  - **Linux（Wayland + X11 全桌面降级探测链）**：按以下顺序依次尝试，命中成功即返回执行方式：
    1. `loginctl lock-session`（systemd 标准，GNOME / KDE / Sway / Hyprland 通用首选）；
    2. D-Bus `org.freedesktop.ScreenSaver.Lock`（KDE / 标准桌面）；
    3. D-Bus `org.gnome.ScreenSaver.Lock`（旧版 GNOME）；
    4. `xdg-screensaver lock`（XFCE / X11 通用兜底）。
- **执行回执（`lock_screen_ack`，`ttl_ms = 15000`）**：
  `{ "ref_id": "<原消息id>", "ok": true, "method": "loginctl", "error": null }`
  手机端收到回执后 Toast 提示「已锁屏」或具体失败原因。

---

## 6. 后台常驻、托盘与权限引导

### 6.1 Android 后台保活与权限引导页
- **前台服务（`LanPulseForegroundService.kt`）**：
  - Android 14+ 在 `AndroidManifest.xml` 声明 `android:foregroundServiceType="connectedDevice|dataSync"` 及对应权限；
  - 展示低打扰常驻通知（显示当前连接态：`局域网直连` / `外网在线`）。
- **一站式权限检查页**：在手机端设置里清晰列出 4 项开关与一键跳转系统设置：
  1. 通知使用权（`ACTION_NOTIFICATION_LISTENER_SETTINGS`）
  2. 照片与视频读取权限（相册浏览用）
  3. 发送通知权限（Android 13+ `POST_NOTIFICATIONS`，前台服务通知用）
  4. 忽略电池优化（防国产 ROM 杀后台导致 WSS/通知断连）

### 6.2 Linux / Windows 桌面端常驻与托盘
- **系统托盘（`tray_manager` / `window_manager`）**：点击窗口关闭按钮时隐藏到系统托盘（不退出进程，保持 WSS/LAN 在线以接收文件和锁屏指令）；托盘菜单提供「显示主窗口」「连接状态」「退出 LanPulse」。
- **开机自启（可选开关）**：
  - Linux：写入 `~/.config/autostart/lanpulse.desktop`（附加 `--minimized` 静默启动到托盘）；
  - Windows：写入 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\LanPulse`。

---

## 7. 推荐开发顺序与验收清单

### 7.1 开发顺序
1. **Step 4.1（能力对齐 + 电脑状态与远程锁屏）**：去掉 `capabilities` 硬编码，落地 `sysinfo` 状态采集、Linux/Windows 锁屏与 `lock_screen` 15s TTL 闭环、桌面系统托盘与开机自启。
2. **Step 4.2（手机状态与通知同步）**：落地 Android 前台服务、电量/网络/存储上报、`NotificationListenerService`（含噪声过滤与包名配置）、桌面端原生弹窗与通知列表。
3. **Step 4.3（服务端流式代理 + 手机相册）**：落地 `/api/v1/relay/stream/:stream_id`、Android `MediaStore` 增量索引与 WebP 缩略图缓存、桌面端瀑布流相册页（内网直连 / 外网流式缩略图 / 原图分级拉取）。

### 7.2 Phase 4 验收测试用例（T31 ~ T40）

| 编号 | 测试场景 | 预期结果 |
| --- | --- | --- |
| **T31** | 三端重新注册查看名册 `capabilities` | 手机自动带 `gallery_host`/`notify_push`，电脑自动带 `gallery_view`/`lock_target`，UI 自动按能力渲染入口 |
| **T32** | 手机端点击「远程锁屏」（电脑在线） | 1 秒内 Linux/Windows 锁屏生效，手机收到 `lock_screen_ack(ok: true)` |
| **T33** | 电脑离线时手机点「远程锁屏」，30 秒后电脑上线 | 超过 15s TTL 的锁屏指令被丢弃，电脑上线后**不会**被锁屏 |
| **T34** | 手机收到微信/短信通知 | 电脑 2 秒内弹出系统原生通知并在通知列表展示；点击可一键复制正文 |
| **T35** | 手机后台下载文件产生高频进度条通知 | 被 `NotificationListenerService` 自动过滤，电脑端无刷屏弹窗 |
| **T36** | 手机插拔充电器 / 电量变化 | 电脑端设备卡片实时刷新电量与充电图标；手机端实时看到电脑 CPU/内存占用 |
| **T37** | 同局域网电脑端打开手机相册（1000+ 张图） | 增量分页加载流畅，缩略图直连手机 HTTPS 拉取并本地缓存，二次打开秒出 |
| **T38** | 跨外网电脑端浏览手机相册缩略图 | 走 `/api/v1/relay/stream/:stream_id` 流式内存代理，**COS 桶零写入、服务端零落盘** |
| **T39** | 跨外网在相册点击下载 2MB 小图 vs 15MB 大原图 | 2MB 走流式代理直接保存；15MB 自动切 COS 传输流程，收完校验 SHA-256 并自动清理 COS |
| **T40** | 桌面端关闭窗口后由手机发文件或锁屏 | 桌面端在系统托盘常驻存活，正常接收文件与响应锁屏指令 |
