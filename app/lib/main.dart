import 'dart:io';

import 'package:flutter/material.dart';

import 'app_state.dart';
import 'screens/home_page.dart';
import 'screens/register_page.dart';
import 'single_instance.dart';

Future<void> main(List<String> args) async {
  WidgetsFlutterBinding.ensureInitialized();

  final sendIndex = args.indexOf('--send');
  final sendFiles = sendIndex >= 0
      ? args.skip(sendIndex + 1).where((arg) => !arg.startsWith('-')).map(
            (path) => File(path).absolute.path,
          ).toList()
      : <String>[];

  // 已有主进程：把文件交给它，当前进程立即退出（避免多开抢 SQLite/顶号）。
  if (sendFiles.isNotEmpty && await SingleInstance.tryForward(sendFiles)) {
    exit(0);
  }

  final state = AppState();
  await state.bootstrap();
  if (sendFiles.isNotEmpty) {
    state.enqueueShareFiles(sendFiles);
    await SingleInstance.listen((batch) {
      state.enqueueShareFiles(batch);
    });
  } else {
    await SingleInstance.listen((batch) {
      state.enqueueShareFiles(batch);
    });
  }
  runApp(LanPulseApp(state: state));
}

class LanPulseApp extends StatelessWidget {
  const LanPulseApp({super.key, required this.state});

  final AppState state;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      title: 'LanPulse',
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
          return state.registered
              ? HomePage(state: state)
              : RegisterPage(state: state);
        },
      ),
    );
  }
}
