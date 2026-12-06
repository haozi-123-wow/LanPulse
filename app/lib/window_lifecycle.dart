import 'package:window_manager/window_manager.dart';

/// 是否由“退出 LanPulse”主动关闭窗口，用于跳过关闭到后台逻辑。
bool quittingApplication = false;

/// 桌面端退出：解除关闭拦截后真正关闭窗口。
Future<void> quitApplication() async {
  quittingApplication = true;
  try {
    await windowManager.setPreventClose(false);
    await windowManager.close();
  } catch (_) {
    await windowManager.destroy();
  }
}
