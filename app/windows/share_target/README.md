# Windows 系统共享接入说明

`share_target.cpp` 提供 `LanPulse::CollectShareTargetFiles()` 与
`WritePendingShare()`。当前仓库没有 Flutter 生成的 `windows/` 平台目录，
因此需要在 `flutter create --platforms=windows .` 生成的 runner 中手动接入：

```cpp
// windows/runner/main.cpp，在 FlutterWindow 创建前：
#include "../../share_target/share_target.cpp"

int APIENTRY wWinMain(...) {
  auto files = LanPulse::CollectShareTargetFiles();
  LanPulse::WritePendingShare(files);
  // ...原有 CreateAndShow / Run 逻辑
}
```

Dart 侧启动时读取 `%LOCALAPPDATA%\LanPulse\share_inbox\pending-share.json`
并调用 `AppState.enqueueShareFiles(paths, cleanupSource: true)`（可扩展
`single_instance.dart` 的同名读取函数）。

打包身份由 `..\msix\AppxManifest.xml` 提供；没有 Package Identity 时，
Windows 不会把应用显示在系统共享面板，也不会加载 Win11 一级右键菜单。
