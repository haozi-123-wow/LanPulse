# LanPulse Flutter 客户端（Phase 1 + Phase 2）

注册引导、设备列表（在线/吊销/连接状态）、文件传输页（发送/接收/进度/暂停/取消）
以及桌面 `--send` 单实例、右键菜单安装、Android 分享接入的桥接代码。

## 前置条件

- Flutter 3.24+（Linux 桌面需 GTK 依赖；Android 需 NDK 与 Rust Android target）
- `flutter_rust_bridge_codegen`（v2）：`cargo install flutter_rust_bridge_codegen`
- 本机 Rust 工具链可编译 `../core`

## 生成 Rust 桥接代码

```bash
cd app
flutter pub get
flutter_rust_bridge_codegen generate   # 读取 flutter_rust_bridge.yaml，输出 lib/src/rust/
flutter run -d linux                   # 或 flutter run -d <android-device>
```

`pubspec.yaml` 已声明 `flutter_rust_bridge`、`flutter_secure_storage`、`path_provider`、`window_manager`。
`lib/core_api.dart` 是桥接层唯一入口；若生成代码的字段名与预期不同，只需调整该文件。

## 行为说明

- 首次注册：输入服务端地址、`DEPLOY_SECRET`、设备名 → 本地生成 32 字节 Ed25519 种子 →
  写入系统安全存储（Android Keystore / Windows DPAPI / Linux Secret Service）→
  `init_core` → 注册 → 建立 WSS。**DEPLOY_SECRET 只在内存中使用，不落盘。**
- 再次启动：从安全存储读取私钥、设备 ID、服务端地址，自动初始化并重连。
- 设备列表：本机信息 + 同组设备；在线状态来自 `presence_update`；吊销需二次确认；
  服务端吊销本机后显示「已吊销」并禁止重连（4003）。
- 事件：Rust 侧通过 FRB `StreamSink<String>` 推送 JSON（`kind` 区分），
  Dart 侧监听 `Stream<String>`，`AppState` 解析后刷新 UI。
- 服务端地址支持 `http://` 与 `https://`（Rust 侧 rustls，使用系统信任根证书；
  自签名证书会校验失败）。`https://` 对应 `wss://`。
- 修改服务器地址：设备页右上角「服务器地址」。同一服务器的域名变化可留空
  `DEPLOY_SECRET`；换到新服务器时填写部署密钥。切换失败会自动切回原地址，
  不会把不可用的地址写入安全存储。

## 交互功能（本轮）

- 设备页右上角「服务器地址」：三端均可切换服务端地址，保留本机身份。
- 传输页「选择文件」：Linux zenity/kdialog、Windows PowerShell 文件对话框、
  Android ACTION_OPEN_DOCUMENT；保留手动路径兜底。
- 桌面右键 `--send`：未运行时右下角小窗，已运行时主窗口右下角浮层；可设默认设备。
- 设备页「传输设置」：系统通知、全局自动接收、默认发送设备；长按设备可设置
  该设备自动接收。
- Android 冷启动分享由 Dart 主动 `getInitialSharedFiles` 拉取；选择文件与通知
  通过 `lanpulse/files`、`lanpulse/notify` 两个 MethodChannel。
- Linux 构建验证：`flutter analyze` 与 `flutter build linux --release` 已通过；
  Android/Windows 需在对应系统重新 `flutter pub get && flutter build`。

## Phase 2 传输

- 「传输」Tab：发起发送（选择目标设备 + 输入绝对路径）、待收任务接收、
  进度条、暂停/继续/取消；系统分享/右键菜单带入文件时自动切到该 Tab。
- `--send`：`lanpulse --send <file...>` 会先尝试连接已运行主进程
  （Linux Unix Socket；Windows 回环端口，见 `lib/single_instance.dart`），
  300ms 聚合多选文件后弹出目标设备确认。
- 右键菜单：设备页右上角菜单可安装/卸载 Linux 四类文件管理器菜单与
  Windows 经典右键注册表项。
- Android：`android/app/src/main/kotlin/.../MainActivity.kt` 解析
  `ACTION_SEND(_MULTIPLE)`，把 `content://` 流式拷贝到 `cacheDir/share_inbox/`
  后经 `MethodChannel("lanpulse/share")` 推给 Dart。
- Windows：`windows/` 目录为源码参考（`shell_ext`、`msix`、`share_target`），
  需在 `flutter create --platforms=windows .` 生成的工程中接入。

## 验证状态

- Linux：`flutter analyze` 无 error（仅 info 级弃用提示）、`flutter test` 通过、
  `flutter build linux --release` 成功；单实例转发已实测（第二次 `--send` 以 0 退出）。
- Android：需要 Android SDK/NDK 与 Rust Android target 构建，本机未验证；
  `MainActivity.kt` 的选择器、通知与分享代码为源码级交付。
- Windows：需要 Visual Studio C++ 工具链与 Windows SDK；COM DLL、MSIX、
  Toast 和文件对话框未在 Windows 实机验证。

## 右键发送排障（Linux）

- 升级后需在「设备」页右上角菜单重新执行「安装右键菜单」，旧脚本不会自动更新。
- 日志在 `~/.local/share/com.lanpulse.lanpulse_app/lanpulse/`：
  `quick_send.log` 依次应出现 `ipc: try connect`、`forwarded via`、
  `ipc received`、`overlay shown`；`rightclick-script.log` 记录脚本收到的文件。
- 若只有 `try connect` 没有 `forwarded`，说明主进程未运行或 socket 路径不一致；
  若出现 `overlay shown` 但看不到面板，检查主窗口是否被其他窗口完全遮挡。

## Phase 3 桌面行为

- 设备页会显示每个对端的连接方式：`局域网 12ms` 或 `WAN`。
- Windows/Linux 可关闭窗口后继续在后台运行：`传输设置` 中打开「关闭窗口后驻留后台」，
  关闭按钮会隐藏窗口；再次启动程序会唤起已有实例。退出请用「传输设置」里的
  「退出 LanPulse」。
- 设备页与传输页标题栏提供最小化按钮（Linux/Windows）。

> 后台驻留不是系统托盘：Linux 缺少 `ayatana-appindicator` 开发头文件，为避免破坏
> Linux 构建，本版本使用隐藏窗口 + 设置内退出。

## 构建 Linux 客户端（含 Rust 核心）

`flutter build linux` 不会自动编译/打包 `liblanpulse_core.so`。请使用：

```bash
cd app
./tool/build_linux.sh --package
```

脚本会依次执行 Flutter release 构建、`cargo build --release --lib`，并把
`core/target/release/liblanpulse_core.so` 复制到 `bundle/lib/` 后再打包。

## 近期交互改动

- **登录**：注册页底部「已有设备？登录」。LanPulse 没有账号密码，身份是设备私钥；
  本机密钥环已有私钥时只填服务器地址即可，换机器需粘贴设备 ID + 私钥。
  设备页「传输设置 → 导出身份」可复制凭据。
- **接收目录**：传输设置里可选自定义目录（Linux/Windows 为绝对路径，Android 为 SAF 目录）。
  Android 默认先下载到应用缓存，完成后通过 MediaStore 发布到系统下载目录
  `Download/LanPulse`，不会把文件留在 data 目录。
- **打开文件**：传输完成的卡片提供「打开」「打开所在文件夹」。
- **进度**：修复 LAN 传输进度写库状态为 `running` 导致进度条/状态异常的问题；
  完成时按 100% 展示。

## 开机自启

传输设置里有「开机自启」开关：

- **Linux**：写入 `~/.config/autostart/lanpulse.desktop`，执行
  `<当前程序路径> --autostart`；启动后主窗口隐藏，继续在后台接收文件。
  每次启动会刷新路径，移动安装目录后重新开关一次即可。
- **Windows**：写 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 的
  `LanPulse` 值，同样以 `--autostart` 启动并隐藏窗口。
- **Android**：打开开关会启用 `BootReceiver`（`RECEIVE_BOOT_COMPLETED`）。
  实际能否开机启动还取决于厂商的自启动管理；应用启动后会 `moveTaskToBack` 留在后台。
  该部分尚未在 Android 工具链编译验证。

关闭「关闭窗口后驻留后台」不影响开机自启；如果不需要后台，请同时关闭开机自启。

## 消息与链接

- 底部「消息」Tab：置顶「全设备群（传输助手）」，下面是 1v1 会话；未读显示角标。
- 设备页点击设备直接进入私聊；聊天支持文本、链接、图片、文件。
- 群文件上传到 COS 后写入消息，其他设备在消息里按需下载，不占用传输页；
  群发文件保留时长可在聊天页右上角或传输设置里选择（24h/7d/30d）。
- 链接消息只允许 `http/https`；打开前会再次校验 scheme、host、控制字符与长度。
  自动接收设备发来的实时链接（60 秒内）可按设置自动用默认浏览器打开；
  历史补拉、非自动接收设备、过期链接不会自动打开，通知点击在 Android 上直接进浏览器。
- Android 系统分享纯文本/链接：链接发送到默认目标（未设置则全设备群）；
  非链接文本复制到剪贴板并跳到消息页。冷启动文本由 Dart 主动拉取，不丢分享。
- 附件下载完成后可在气泡内「打开」「所在文件夹」；下载进度以事件驱动。
- 本机无 Android SDK / Windows 工具链，P5/P6 源码未实机编译；需 CI 验证。
