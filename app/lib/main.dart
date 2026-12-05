import 'package:flutter/material.dart';

import 'app_state.dart';
import 'screens/device_list_page.dart';
import 'screens/register_page.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  final state = AppState();
  await state.bootstrap();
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
              ? DeviceListPage(state: state)
              : RegisterPage(state: state);
        },
      ),
    );
  }
}
