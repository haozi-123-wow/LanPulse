import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../app_state.dart';
import '../link_actions.dart';
import 'chat_list_page.dart';
import 'device_list_page.dart';
import 'transfers_page.dart';

/// 主界面：设备 / 消息 / 传输三个 Tab；系统分享带入文件时自动切到传输页。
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
          final paths =
              (args['paths'] as List? ?? const []).whereType<String>().toList();
          if (paths.isNotEmpty) {
            unawaited(_acceptSharedFiles(
              paths,
              cleanupSource: args['cleanupSource'] == true,
            ));
          }
        }
      } else if (call.method == 'shareText') {
        final args = call.arguments;
        if (args is Map) {
          final text = args['text'] as String?;
          if (text != null && text.trim().isNotEmpty) {
            unawaited(_acceptSharedText(text));
          }
        }
      }
      return null;
    });
    // 先注册处理器再拉取：原生侧若在注册前 push 失败会把路径留在 pendingPaths。
    _pullInitialSharedFiles();
    _pullInitialSharedText();
    widget.state.addListener(_maybeSwitchToTransfers);
  }

  Future<void> _pullInitialSharedFiles() async {
    try {
      final paths =
          await _shareChannel.invokeListMethod<String>('getInitialSharedFiles');
      if (paths != null && paths.isNotEmpty) {
        await _acceptSharedFiles(paths, cleanupSource: true);
      }
    } on MissingPluginException {
      // 桌面/非 Android 平台没有这个通道方法。
    } catch (_) {
      // 拉取失败不影响主流程，下一次分享仍可进入。
    }
  }

  Future<void> _pullInitialSharedText() async {
    try {
      final texts =
          await _shareChannel.invokeListMethod<String>('getInitialSharedText');
      if (texts != null && texts.isNotEmpty) {
        for (final text in texts) {
          await _acceptSharedText(text);
        }
      }
    } on MissingPluginException {
      // 桌面平台没有这个通道方法。
    } catch (_) {}
  }

  /// Android 文本/链接分享：链接只能发到已注册的默认会话；纯文本退回复制。
  Future<void> _acceptSharedText(String raw) async {
    final state = widget.state;
    // 整段文本本身可能是 URL，也可能带标题/说明；能提取出安全链接就按链接发送。
    final url =
        LinkActions.validateSafeUrl(raw) ?? LinkActions.extractFirstUrl(raw);
    if (url == null) {
      await Clipboard.setData(ClipboardData(text: raw));
      if (mounted) {
        setState(() => _tab = 1);
        ScaffoldMessenger.of(context).showSnackBar(
          const SnackBar(content: Text('已复制分享文本，请在会话中粘贴发送')),
        );
      }
      return;
    }
    if (!state.registered) return;

    var conversation = state.groupConversationId;
    var title = '全部设备（群发）';
    final defaultId = state.settings.defaultSendDeviceId;
    if (defaultId != null && defaultId != AppState.groupTarget) {
      final peer = state.peers
          .where((item) => item.deviceId == defaultId && item.isActive)
          .toList();
      if (peer.isNotEmpty) {
        conversation = state.dmConversationId(peer.first.deviceId);
        title = peer.first.name;
      }
    }
    final sent = await state.sendChatText(conversation, url);
    if (!mounted) return;
    setState(() => _tab = 1);
    if (sent != null) {
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(content: Text('链接已发送到 $title')),
      );
    } else {
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(content: Text('链接发送失败，请查看消息页错误提示')),
      );
    }
  }

  /// 系统分享入口：默认目标有效时直发并退回原应用；否则立即让用户选设备。
  Future<void> _acceptSharedFiles(
    List<String> paths, {
    required bool cleanupSource,
  }) async {
    final state = widget.state;
    final direct = await state.tryDirectSendFiles(
      paths,
      cleanupSource: cleanupSource,
    );
    if (direct) {
      await _finishSharedSend(paths.length);
      return;
    }
    if (!state.registered) {
      state.enqueueShareFiles(paths, cleanupSource: cleanupSource);
      if (mounted) setState(() => _tab = 2);
      return;
    }

    // 没有默认设备时不再把用户扔到待发送卡片里“手动选择”，而是
    // 直接在分享当下弹出设备选择。
    final target = await _chooseShareTarget();
    if (target != null) {
      final created = await state.sendFiles(
        paths,
        target,
        cleanupSource: cleanupSource,
      );
      if (created.isNotEmpty) {
        await _finishSharedSend(created.length);
        return;
      }
    }
    state.enqueueShareFiles(paths, cleanupSource: cleanupSource);
    if (mounted) {
      setState(() => _tab = 2);
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(content: Text('文件已加入待发送列表，请在传输页选择设备')),
      );
    }
  }

  Future<void> _finishSharedSend(int count) async {
    try {
      await _shareChannel.invokeMethod<void>('finishQuickShare', {
        'message': '已开始发送 $count 个文件',
      });
    } on MissingPluginException {
      // 非 Android 平台没有原生 Toast/退回逻辑。
    }
  }

  /// 分享文件时即时选择目标；返回 null 表示取消并保留到待发送列表。
  Future<String?> _chooseShareTarget() async {
    final state = widget.state;
    final peers = state.peers.where((peer) => peer.isActive).toList()
      ..sort((a, b) => (b.online ? 1 : 0) - (a.online ? 1 : 0));
    final defaultId = state.settings.defaultSendDeviceId;
    return showModalBottomSheet<String>(
      context: context,
      isScrollControlled: true,
      builder: (sheetContext) => SafeArea(
        child: ConstrainedBox(
          constraints: BoxConstraints(
            maxHeight: MediaQuery.of(sheetContext).size.height * 0.7,
          ),
          child: ListView(
            shrinkWrap: true,
            children: <Widget>[
              const ListTile(
                title: Text('选择发送设备'),
                subtitle: Text('分享的文件会立即发送到所选设备'),
              ),
              if (state.registered)
                ListTile(
                  leading: const Icon(Icons.groups_outlined),
                  title: const Text('全部设备（群发）'),
                  subtitle: Text(
                    '文件保留 ${state.settings.defaultBroadcastTtlHours} 小时',
                  ),
                  onTap: () =>
                      Navigator.pop(sheetContext, AppState.groupTarget),
                ),
              for (final peer in peers)
                ListTile(
                  leading: Icon(
                    peer.platform == 'android'
                        ? Icons.phone_android
                        : Icons.computer,
                  ),
                  title: Text(
                    peer.name + (peer.deviceId == defaultId ? '（默认设备）' : ''),
                  ),
                  subtitle: Text(peer.online ? '在线' : '离线 · 走云端中转'),
                  onTap: () => Navigator.pop(sheetContext, peer.deviceId),
                ),
              ListTile(
                leading: const Icon(Icons.close),
                title: const Text('取消'),
                onTap: () => Navigator.pop(sheetContext),
              ),
            ],
          ),
        ),
      ),
    );
  }

  @override
  void dispose() {
    widget.state.removeListener(_maybeSwitchToTransfers);
    _shareChannel.setMethodCallHandler(null);
    super.dispose();
  }

  void _maybeSwitchToTransfers() {
    if (widget.state.pendingShareFiles.isNotEmpty && _tab != 2) {
      setState(() => _tab = 2);
    }
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      body: IndexedStack(
        index: _tab,
        children: [
          DeviceListPage(state: widget.state),
          ChatListPage(state: widget.state),
          TransfersPage(state: widget.state),
        ],
      ),
      bottomNavigationBar: NavigationBar(
        selectedIndex: _tab,
        onDestinationSelected: (index) => setState(() => _tab = index),
        destinations: [
          const NavigationDestination(icon: Icon(Icons.devices), label: '设备'),
          NavigationDestination(
            icon: Badge(
              isLabelVisible: widget.state.chatUnreadBadge > 0,
              label: Text('${widget.state.chatUnreadBadge}'),
              child: const Icon(Icons.chat_bubble_outline),
            ),
            label: '消息',
          ),
          const NavigationDestination(icon: Icon(Icons.swap_vert), label: '传输'),
        ],
      ),
    );
  }
}
