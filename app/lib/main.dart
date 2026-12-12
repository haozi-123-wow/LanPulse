import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:window_manager/window_manager.dart';

import 'app_state.dart';
import 'notification_service.dart';
import 'screens/home_page.dart';
import 'screens/register_page.dart';
import 'single_instance.dart';
import 'window_lifecycle.dart';
import 'widgets/quick_send.dart';

final GlobalKey<NavigatorState> appNavigatorKey = GlobalKey<NavigatorState>();
final GlobalKey<ScaffoldMessengerState> appMessengerKey =
    GlobalKey<ScaffoldMessengerState>();

Future<void> main(List<String> args) async {
  WidgetsFlutterBinding.ensureInitialized();
  _logQuickSend('start args=$args');

  final autostart = args.contains('--autostart');
  final sendIndex = args.indexOf('--send');
  final sendFiles = sendIndex >= 0
      ? args
          .skip(sendIndex + 1)
          .where((arg) => !arg.startsWith('-'))
          .map((path) => File(path).absolute.path)
          .where((path) => File(path).existsSync())
          .toList()
      : <String>[];

  // 无文件启动时只唤醒已有实例（Windows/Linux 后台常驻）。
  if (sendFiles.isEmpty) {
    final forwarded =
        await SingleInstance.tryForward(const [], show: !autostart);
    if (forwarded) {
      exit(0);
    }
  }

  // 已有主进程：把文件交给它，当前进程立即退出（避免多开抢 SQLite/顶号）。
  if (sendFiles.isNotEmpty && await SingleInstance.tryForward(sendFiles)) {
    _logQuickSend('forwarded files=$sendFiles');
    exit(0);
  }
  _logQuickSend('no running instance, files=$sendFiles');

  final compact = sendFiles.isNotEmpty && !Platform.isAndroid;
  if (compact) {
    try {
      await _setupQuickWindow();
    } catch (error) {
      _logQuickSend('quick window setup failed: $error');
    }
  }

  final state = AppState();
  NotificationService.fallback = (title, body) {
    final messenger = appMessengerKey.currentState;
    if (messenger == null) return;
    messenger.showSnackBar(SnackBar(content: Text('$title：$body')));
  };
  await state.bootstrap();
  if (!Platform.isAndroid && !compact) {
    await _setupMainWindow(state);
    if (autostart) {
      _logQuickSend('autostart: reveal main window');
      try {
        if (Platform.isLinux) {
          // Linux 没有托盘入口；隐藏窗口后用户会以为“没自启动”。
          // 自启动时显示并最小化，至少保留任务栏入口；Windows 仍静默驻留。
          await windowManager.show();
          await windowManager.minimize();
        } else {
          await windowManager.hide();
        }
      } catch (error) {
        _logQuickSend('autostart window state failed: $error');
      }
    }
  }
  await SingleInstance.listen((batch) async {
    final paths = batch.where((path) => File(path).existsSync()).toList();
    _logQuickSend('ipc received=${batch.length} existing=${paths.length}');
    if (paths.isEmpty) return;
    // 默认目标直发：不弹浮层、不抢焦点，后台发送后用系统通知反馈。
    if (state.bootstrapped && await state.tryDirectSendFiles(paths)) {
      _logQuickSend('direct sent to default target');
      return;
    }
    final overlay = appNavigatorKey.currentState?.overlay;
    if (overlay != null && state.bootstrapped) {
      QuickSendOverlay.showOn(overlay, state, paths);
      _logQuickSend('overlay shown');
      // 浮层先插入；置前失败/超时不能阻塞发送面板。
      unawaited(_raiseWindow());
    } else {
      state.enqueueShareFiles(paths);
      NotificationService.show(
          'LanPulse', '收到 ${paths.length} 个文件，请在传输页选择设备发送');
      _logQuickSend(
          'queued pending share (overlay=$overlay bootstrapped=${state.bootstrapped})');
    }
  }, onShow: () async {
    _logQuickSend('show requested by second launch');
    if (compact) return;
    try {
      await windowManager.show();
      await windowManager.focus();
    } catch (error) {
      _logQuickSend('show failed: $error');
    }
  });
  runApp(LanPulseApp(state: state, quickSendFiles: sendFiles));
}

/// 主窗口：关闭时按设置隐藏到后台；再次启动由 IPC 唤醒。
Future<void> _setupMainWindow(AppState state) async {
  await windowManager.ensureInitialized();
  await windowManager.setPreventClose(true);
  // 默认 1000x700 已能放下设备页和聊天双栏；再窄于 760 会让设置/聊天控件重叠。
  await windowManager.setMinimumSize(const Size(760, 540));
  windowManager.addListener(_MainWindowListener(state));
}

class _MainWindowListener extends WindowListener {
  _MainWindowListener(this.state);

  final AppState state;

  @override
  void onWindowClose() async {
    if (quittingApplication) return;
    if (state.settings.closeToBackground) {
      if (Platform.isLinux) {
        // Linux 没有托盘入口，closeToBackground 不能用 hide，否则窗口再也找不回来。
        _logQuickSend('window close -> minimize (linux)');
        await windowManager.minimize();
      } else {
        _logQuickSend('window close -> hide to background');
        await windowManager.hide();
      }
    } else {
      await quitApplication();
    }
  }
}

/// 把主窗口带到前台；窗口管理器卡住时最多等 1 秒，不影响浮层。
Future<void> _raiseWindow() async {
  if (Platform.isAndroid) return;
  try {
    await windowManager.show().timeout(const Duration(milliseconds: 500));
    await windowManager.focus().timeout(const Duration(milliseconds: 500));
  } catch (error) {
    _logQuickSend('focus failed: $error');
  }
}

/// 记录右键发送链路，便于用户反馈“右键没反应”时定位。
void _logQuickSend(String message) {
  if (Platform.isAndroid) return;
  try {
    final home = Platform.environment['HOME'];
    if (home == null) return;
    final dir = Directory(
      '$home/.local/share/com.lanpulse.lanpulse_app/lanpulse',
    );
    dir.createSync(recursive: true);
    File('${dir.path}/quick_send.log').writeAsStringSync(
      '${DateTime.now().toIso8601String()} $message\n',
      mode: FileMode.append,
      flush: true,
    );
  } catch (_) {
    // 日志失败不能影响发送。
  }
}

/// 右键发送独立小窗：无边框感、置顶、右下角、不可调整大小。
Future<void> _setupQuickWindow() async {
  await windowManager.ensureInitialized();
  const options = WindowOptions(
    size: Size(448, 380),
    minimumSize: Size(400, 320),
    maximumSize: Size(560, 560),
    center: false,
    alwaysOnTop: true,
    skipTaskbar: false,
    title: 'LanPulse 发送',
  );
  await windowManager.waitUntilReadyToShow(options, () async {
    await windowManager.setResizable(false);
    await windowManager.setAlignment(Alignment.bottomRight);
    await windowManager.setAlwaysOnTop(true);
    await windowManager.show();
    await windowManager.setSize(const Size(448, 380));
    await windowManager.focus();
  });
}

class LanPulseApp extends StatelessWidget {
  const LanPulseApp({
    super.key,
    required this.state,
    this.quickSendFiles = const <String>[],
  });

  final AppState state;
  final List<String> quickSendFiles;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      title: 'LanPulse',
      navigatorKey: appNavigatorKey,
      scaffoldMessengerKey: appMessengerKey,
      debugShowCheckedModeBanner: false,
      theme: ThemeData(
        colorScheme: ColorScheme.fromSeed(seedColor: const Color(0xFF2F6FED)),
        useMaterial3: true,
      ),
      home: AnimatedBuilder(
        animation: state,
        builder: (context, _) {
          if (!state.bootstrapped) {
            return const Scaffold(
              body: Center(child: CircularProgressIndicator()),
            );
          }
          if (!state.registered) {
            return RegisterPage(state: state);
          }
          if (quickSendFiles.isNotEmpty) {
            return QuickSendPage(
              state: state,
              files: quickSendFiles,
              autoSend: state.settings.quickSendToDefaultDirectly &&
                  state.resolveDefaultSendTarget() != null,
              onClose: () => exit(0),
            );
          }
          return HomePage(state: state);
        },
      ),
    );
  }
}
