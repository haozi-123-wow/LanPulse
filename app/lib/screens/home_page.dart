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
    // 先注册处理器再拉取：原生侧若在注册前 push 失败会把路径留在 pendingPaths。
    _pullInitialSharedFiles();
    widget.state.addListener(_maybeSwitchToTransfers);
  }

  Future<void> _pullInitialSharedFiles() async {
    try {
      final paths = await _shareChannel.invokeListMethod<String>('getInitialSharedFiles');
      if (paths != null && paths.isNotEmpty) {
        widget.state.enqueueShareFiles(paths, cleanupSource: true);
        setState(() => _tab = 1);
      }
    } on MissingPluginException {
      // 桌面/非 Android 平台没有这个通道方法。
    } catch (_) {
      // 拉取失败不影响主流程，下一次分享仍可进入。
    }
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
