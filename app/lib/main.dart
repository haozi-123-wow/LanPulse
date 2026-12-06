import 'dart:io';

import 'package:flutter/material.dart';
import 'package:window_manager/window_manager.dart';

import 'app_state.dart';
import 'notification_service.dart';
import 'screens/home_page.dart';
import 'screens/register_page.dart';
import 'single_instance.dart';
import 'widgets/quick_send.dart';

final GlobalKey<NavigatorState> appNavigatorKey = GlobalKey<NavigatorState>();
final GlobalKey<ScaffoldMessengerState> appMessengerKey =
    GlobalKey<ScaffoldMessengerState>();

Future<void> main(List<String> args) async {
  WidgetsFlutterBinding.ensureInitialized();

  final sendIndex = args.indexOf('--send');
  final sendFiles = sendIndex >= 0
      ? args
          .skip(sendIndex + 1)
          .where((arg) => !arg.startsWith('-'))
          .map((path) => File(path).absolute.path)
          .where((path) => File(path).existsSync())
          .toList()
      : <String>[];

  // 已有主进程：把文件交给它，当前进程立即退出（避免多开抢 SQLite/顶号）。
  if (sendFiles.isNotEmpty && await SingleInstance.tryForward(sendFiles)) {
    exit(0);
  }

  final compact = sendFiles.isNotEmpty && !Platform.isAndroid;
  if (compact) {
    await _setupQuickWindow();
  }

  final state = AppState();
  NotificationService.fallback = (title, body) {
    final messenger = appMessengerKey.currentState;
    if (messenger == null) return;
    messenger.showSnackBar(SnackBar(content: Text('$title：$body')));
  };
  await state.bootstrap();
  await SingleInstance.listen((batch) {
    final paths = batch.where((path) => File(path).existsSync()).toList();
    if (paths.isEmpty) return;
    final context = appNavigatorKey.currentContext;
    if (context != null && state.bootstrapped) {
      QuickSendOverlay.show(context, state, paths);
    } else {
      state.enqueueShareFiles(paths);
    }
  });
  runApp(LanPulseApp(state: state, quickSendFiles: sendFiles));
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
              onClose: () => exit(0),
            );
          }
          return HomePage(state: state);
        },
      ),
    );
  }
}
