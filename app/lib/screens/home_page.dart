import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../app_state.dart';
import 'device_list_page.dart';
import 'transfers_page.dart';

/// 主界面：设备与传输两个 Tab；系统分享/右键菜单带入文件时自动切到传输页。
class HomePage extends StatefulWidget {
  const HomePage({super.key, required this.state});

  final AppState state;

  @override
  State<HomePage> createState() => _HomePageState();
}

class _HomePageState extends State<HomePage> {
  static const _shareChannel = MethodChannel('lanpulse/share');
  int _tab = 0;

  @override
  void initState() {
    super.initState();
    _shareChannel.setMethodCallHandler((call) async {
      if (call.method == 'shareFiles') {
        final args = call.arguments;
        if (args is Map) {
          final paths = (args['paths'] as List? ?? const [])
              .whereType<String>()
              .toList();
          if (paths.isNotEmpty) {
            widget.state.enqueueShareFiles(
              paths,
              cleanupSource: args['cleanupSource'] == true,
            );
            setState(() => _tab = 1);
          }
        }
      }
      return null;
    });
    widget.state.addListener(_maybeSwitchToTransfers);
  }

  @override
  void dispose() {
    widget.state.removeListener(_maybeSwitchToTransfers);
    _shareChannel.setMethodCallHandler(null);
    super.dispose();
  }

  void _maybeSwitchToTransfers() {
    if (widget.state.pendingShareFiles.isNotEmpty && _tab != 1) {
      setState(() => _tab = 1);
    }
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      body: IndexedStack(
        index: _tab,
        children: [
          DeviceListPage(state: widget.state),
          TransfersPage(state: widget.state),
        ],
      ),
      bottomNavigationBar: NavigationBar(
        selectedIndex: _tab,
        onDestinationSelected: (index) => setState(() => _tab = index),
        destinations: const [
          NavigationDestination(icon: Icon(Icons.devices), label: '设备'),
          NavigationDestination(icon: Icon(Icons.swap_vert), label: '传输'),
        ],
      ),
    );
  }
}
