import 'dart:io';

import 'package:flutter/material.dart';

import '../app_state.dart';
import '../models.dart';
import '../shortcut_installer.dart';

/// 设备列表页：本机信息、同组设备、在线状态、吊销与连接状态。
class DeviceListPage extends StatelessWidget {
  const DeviceListPage({super.key, required this.state});

  final AppState state;

  String get _connectionLabel => switch (state.connection) {
        'connected' => '已连接',
        'reconnecting' => '重连中…',
        'revoked' => '已吊销',
        _ => '未连接',
      };

  Color _connectionColor(BuildContext context) => switch (state.connection) {
        'connected' => Colors.green,
        'reconnecting' => Colors.orange,
        'revoked' => Theme.of(context).colorScheme.error,
        _ => Colors.grey,
      };

  Future<void> _confirmRevoke(BuildContext context, AppPeer peer) async {
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (context) => AlertDialog(
        title: const Text('吊销设备'),
        content: Text('确定吊销「${peer.name}」吗？\n'
            '被吊销设备会立即断线，且不能自动重连。'),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(context, false),
            child: const Text('取消'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(context, true),
            child: const Text('吊销'),
          ),
        ],
      ),
    );
    if (confirmed == true) {
      await state.revoke(peer.deviceId);
      if (!context.mounted) return;
      if (state.lastError != null) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(content: Text(state.lastError!)),
        );
      }
    }
  }

  Future<void> _installShortcuts(BuildContext context, bool install) async {
    final message = install
        ? await ShortcutInstaller.install()
        : await ShortcutInstaller.uninstall();
    if (!context.mounted) return;
    ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(message)));
  }

  @override
  Widget build(BuildContext context) {
    final identity = state.identity;
    final peers = state.peers
        .where((peer) => peer.deviceId != identity?.deviceId)
        .toList(growable: false);

    return Scaffold(
      appBar: AppBar(
        title: const Text('LanPulse'),
        actions: [
          IconButton(
            tooltip: '同步名册',
            onPressed: state.busy ? null : state.refresh,
            icon: const Icon(Icons.refresh),
          ),
          IconButton(
            tooltip: state.connected ? '断开连接' : '重新连接',
            onPressed: state.revoked || state.busy ? null : state.toggleConnection,
            icon: Icon(state.connected ? Icons.link_off : Icons.link),
          ),
          if (Platform.isLinux || Platform.isWindows)
            PopupMenuButton<String>(
              tooltip: '快捷发送集成',
              onSelected: (value) =>
                  _installShortcuts(context, value == 'install'),
              itemBuilder: (context) => const [
                PopupMenuItem(value: 'install', child: Text('安装右键菜单')),
                PopupMenuItem(value: 'uninstall', child: Text('卸载右键菜单')),
              ],
            ),
        ],
      ),
      body: RefreshIndicator(
        onRefresh: state.refresh,
        child: ListView(
          physics: const AlwaysScrollableScrollPhysics(),
          padding: const EdgeInsets.all(16),
          children: [
            Card(
              child: ListTile(
                leading: CircleAvatar(
                  backgroundColor: _connectionColor(context),
                  child: const Icon(Icons.smartphone, color: Colors.white),
                ),
                title: Text(identity?.name ?? '本机'),
                subtitle: Text(
                  '${identity?.platform ?? ''} · ${identity?.deviceId ?? ''}\n'
                  '分组 ${identity?.groupId ?? '-'} · 名册 v${identity?.rosterVersion ?? 0}',
                ),
                isThreeLine: true,
                trailing: Chip(
                  label: Text(_connectionLabel),
                  side: BorderSide(color: _connectionColor(context)),
                ),
              ),
            ),
            const SizedBox(height: 8),
            if (state.lastError != null)
              MaterialBanner(
                content: Text(state.lastError!),
                actions: [
                  TextButton(
                    onPressed: state.clearError,
                    child: const Text('知道了'),
                  ),
                ],
              ),
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 8),
              child: Text(
                '同组设备（${peers.length}）',
                style: Theme.of(context).textTheme.titleMedium,
              ),
            ),
            if (peers.isEmpty)
              const Padding(
                padding: EdgeInsets.all(24),
                child: Center(child: Text('暂无其他设备，注册第二台设备后会自动出现')),
              ),
            for (final peer in peers)
              Card(
                child: ListTile(
                  leading: CircleAvatar(
                    backgroundColor:
                        peer.online ? Colors.green : Colors.grey.shade400,
                    child: Icon(
                      peer.platform == 'android'
                          ? Icons.phone_android
                          : Icons.computer,
                      color: Colors.white,
                    ),
                  ),
                  title: Text(peer.name),
                  subtitle: Text(
                    '${peer.online ? '在线' : '离线'} · ${peer.deviceId}',
                  ),
                  trailing: peer.isActive
                      ? IconButton(
                          tooltip: '吊销',
                          onPressed: state.busy
                              ? null
                              : () => _confirmRevoke(context, peer),
                          icon: const Icon(Icons.person_remove_outlined),
                        )
                      : const Chip(label: Text('已吊销')),
                ),
              ),
          ],
        ),
      ),
    );
  }
}
