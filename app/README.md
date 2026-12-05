# LanPulse Flutter 客户端（Phase 1）

最小联调客户端：首次注册引导页 + 设备列表页（在线状态 / 吊销 / 连接状态）。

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

`pubspec.yaml` 已声明 `flutter_rust_bridge`、`flutter_secure_storage`、`path_provider`。
`lib/core_api.dart` 是桥接层唯一入口；若生成代码的字段名与预期不同，只需调整该文件。

## 行为说明

- 首次注册：输入服务端地址、`DEPLOY_SECRET`、设备名 → 本地生成 32 字节 Ed25519 种子 →
  写入系统安全存储（Android Keystore / Windows DPAPI / Linux Secret Service）→
  `init_core` → 注册 → 建立 WSS。**DEPLOY_SECRET 只在内存中使用，不落盘。**
- 再次启动：从安全存储读取私钥、设备 ID、服务端地址，自动初始化并重连。
- 设备列表：本机信息 + 同组设备；在线状态来自 `presence_update`；吊销需二次确认；
  服务端吊销本机后显示「已吊销」并禁止重连（4003）。
- 事件：Rust 侧以 JSON 字符串回调（`kind` 区分），`AppState` 解析后刷新 UI。

## 未验证项

本仓库开发环境没有 Flutter SDK，因此以上代码未经 `flutter analyze` / 真机运行验证。
在具备 Flutter 的机器上首次生成桥接代码后，可能需要按生成签名修正 `lib/core_api.dart`。
