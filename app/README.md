# LanPulse Flutter 客户端

LanPulse 的跨平台图形界面客户端（支持 **Linux**、**Windows** 与 **Android**），通过 `flutter_rust_bridge` 调用 [`../core`](../core) 中的 Rust 共享核心库。

---

## 环境要求

- **Flutter** >= 3.24（Dart SDK >= 3.5）
- **Rust** 工具链（能够编译 `../core`）
- **`flutter_rust_bridge_codegen`** v2（仅在修改 Rust FFI 接口后需要重新生成绑定）：
  ```bash
  cargo install flutter_rust_bridge_codegen
  ```
- **平台依赖**：
  - **Linux**：GTK3 开发依赖（`libgtk-3-dev`、`libsecret-1-dev`、`clang`、`cmake`、`ninja-build`、`pkg-config`）
  - **Windows**：Visual Studio C++ 桌面开发工具链与 Windows SDK；打包安装程序需 Inno Setup 6
  - **Android**：Android SDK / NDK 及对应架构的 Rust target（如 `aarch64-linux-android`）

---

## 开发运行

```bash
cd app
flutter pub get

# 如修改了 core/src/api/mod.rs 中的导出接口，需重新生成桥接代码：
flutter_rust_bridge_codegen generate

# 运行客户端
flutter run -d linux      # 或 windows / <android-device-id>
```

> `lib/core_api.dart` 是 Dart 层访问 Rust 核心的统一封装入口；Rust 核心事件通过 FRB `StreamSink<String>` 以 JSON 格式推送给 `AppState`。

---

## 打包与分发

版本号规则：
- GitHub Actions 在 tag `vX.Y.Z` 上构建时，三个平台统一使用 tag 中的 `X.Y.Z`；
- 手动触发 Actions 时，可在 `version` 输入框指定（如 `0.2.0`，留空则读 `app/pubspec.yaml`）；
- 本地构建或手动触发留空时，读取 `app/pubspec.yaml` 的 `version`（去掉 `+build`）；
- Linux deb 的 `Version`、Windows Setup 的 `AppVersion`、APK/桌面端的 Flutter `--build-name` 都使用该版本号。

### Linux（便携版 + `.deb` 安装包）

`flutter build linux` 不会自动打包 `liblanpulse_core.so`，请使用仓库内置构建脚本：

```bash
cd app
./tool/build_linux.sh --package
```

构建产物：
- **便携版**（`.tar.gz`）：解压后直接运行 `bundle/lanpulse_app`；
- **Debian / Ubuntu 安装包**（`lanpulse_<version>_amd64.deb`）：安装至 `/opt/lanpulse`，并自动创建 `/usr/bin/lanpulse`、应用菜单项与图标。

如仅重新打包已有构建产物：

```bash
./tool/package_linux_deb.sh --skip-build
```

安装与卸载示例：

```bash
sudo apt install ./lanpulse_0.1.0_amd64.deb
sudo apt remove lanpulse
```

### Windows（便携版 + 安装包）

Windows 构建由 GitHub Actions 自动执行，安装包使用 Inno Setup 脚本 [`windows/installer/LanPulse.iss`](windows/installer/LanPulse.iss)：

- **便携版**：`lanpulse-windows-x64.zip`，解压后运行 `lanpulse_app.exe`；
- **安装版**：`LanPulse-Setup-x64.exe`，默认用户级安装至 `%LOCALAPPDATA%\Programs\LanPulse`（无需管理员权限）。

本地安装 Inno Setup 6 后可手动生成安装包：

```powershell
ISCC.exe /DMyAppVersion=0.1.0 app\windows\installer\LanPulse.iss
```

> 开源构建产物默认未附带商业代码签名证书，Windows SmartScreen 可能会提示未知发布者；正式对外分发建议使用 `signtool.exe` 签名。

---

## 平台特性说明

### 身份与安全存储
- 设备 Ed25519 私钥仅写入系统安全存储（Linux Secret Service / Windows DPAPI / Android Keystore），不写入 SQLite。
- 支持在「设备」页右上角随时更换服务端地址（切换失败自动回滚）；支持在「传输设置 → 导出身份」备份设备凭据以用于换机登录。

### 系统右键菜单与分享集成
- **Linux**：可在「设备」页右上角菜单一键安装/卸载右键菜单（支持 Nautilus、Dolphin、Thunar、Nemo，其中 Thunar 仅增量合并 LanPulse 动作，不覆盖原有自定义动作）。
- **Windows**：提供经典右键注册表脚本及 Shell Extension 源码（见 `windows/`）。
- **Android**：支持系统 `ACTION_SEND` / `ACTION_SEND_MULTIPLE` 分享文件、链接与纯文本；同时读取 `EXTRA_STREAM`、`ClipData`（相册/文件管理器常用）与 `content://` data，避免把文件误当成文本。设置默认发送目标后可后台直发并自动退回原应用；未设置默认设备时，分享当场弹出设备选择，不再要求手动粘贴到聊天框。
- **自动接收**：设置中开启「自动接收所有文件」或对某台设备单独开启后，收到文件、以及来自该设备的聊天附件都会自动下载；若下载启动失败会在通知中提示，传输页仍可手动重试。
- **单实例转发**：桌面端通过 `lanpulse --send <file...>` 触发时，若主进程已在运行则通过本地 IPC（Linux Unix Socket / Windows 回环端口）将文件交给主进程处理，避免多开争抢本地数据库。

### 接收目录与文件打开
- **桌面端**：默认保存至系统下载目录，可在设置中指定任意绝对路径。
- **Android**：默认下载完成后通过 MediaStore 发布至系统 `Download/LanPulse`，也支持通过 SAF 选择自定义目录。

### 后台驻留与开机自启
- **关闭窗口驻留后台（Linux / Windows）**：开启后关闭主窗口仅隐藏进程继续收发文件与消息，再次启动会唤起已有窗口；完整退出请在「传输设置」中点击「退出 LanPulse」。
- **开机自启**：
  - Linux：写入 `~/.config/autostart/lanpulse.desktop`（以 `--autostart` 静默启动）；
  - Windows：写入当前用户注册表 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`；
  - Android：启用 `BootReceiver`（具体开机拉起受各厂商系统自启动权限策略影响）。

---

## 常见问题排查（Linux 右键发送）

1. 升级客户端或移动安装路径后，请在「设备」页右上角菜单重新执行一次**「安装右键菜单」**。
2. 快捷发送链路日志位于 `~/.local/share/com.lanpulse.lanpulse_app/lanpulse/quick_send.log` 与 `rightclick-script.log`，可用于排查 IPC 转发与文件传参问题。
