import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:window_manager/window_manager.dart';

import '../app_state.dart';
import '../models.dart';
import '../shortcut_installer.dart';
import '../window_lifecycle.dart';
import 'chat_page.dart';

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

  Future<void> _changeServer(BuildContext context) async {
    final server = TextEditingController(text: state.identity?.serverUrl ?? '');
    final secret = TextEditingController();
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (dialogContext) => AlertDialog(
        title: const Text('服务器地址'),
        content: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            const Text('保存后会断开当前连接，并用同一设备身份连接新地址。'),
            TextField(
              controller: server,
              decoration: const InputDecoration(
                labelText: '服务端地址',
                hintText: 'https://lanpulse.example.com',
                prefixIcon: Icon(Icons.dns_outlined),
              ),
              keyboardType: TextInputType.url,
            ),
            TextField(
              controller: secret,
              obscureText: true,
              decoration: const InputDecoration(
                labelText: 'DEPLOY_SECRET（可选）',
                helperText: '仅换域名可留空；换新服务器需填写',
              ),
            ),
          ],
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(dialogContext, false),
            child: const Text('取消'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(dialogContext, true),
            child: const Text('保存'),
          ),
        ],
      ),
    );
    final serverText = server.text;
    final secretText = secret.text;
    server.dispose();
    secret.dispose();
    if (confirmed != true) return;
    final error = await state.changeServer(
      serverUrl: serverText,
      deploySecret: secretText,
    );
    if (!context.mounted) return;
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        content: Text(error == null ? '服务器地址已更新' : '切换失败：$error'),
      ),
    );
  }

  Future<void> _showPeerMenu(BuildContext context, AppPeer peer) async {
    final autoAccept = state.settings.shouldAutoAccept(peer.deviceId);
    final isDefault = state.settings.defaultSendDeviceId == peer.deviceId;
    final action = await showModalBottomSheet<String>(
      context: context,
      builder: (sheetContext) => SafeArea(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            ListTile(
              leading: const Icon(Icons.download_for_offline_outlined),
              title: Text(autoAccept ? '取消自动接收此设备' : '自动接收此设备的文件'),
              onTap: () => Navigator.pop(sheetContext, 'auto'),
            ),
            ListTile(
              leading: const Icon(Icons.send_outlined),
              title: Text(isDefault ? '取消默认发送设备' : '设为默认发送设备'),
              onTap: () => Navigator.pop(sheetContext, 'default'),
            ),
            if (peer.online && peer.isActive && peer.platform != 'android')
              ListTile(
                leading: const Icon(Icons.lock_outline),
                title: const Text('远程锁屏'),
                onTap: () => Navigator.pop(sheetContext, 'lock'),
              ),
            ListTile(
              leading:
                  Icon(Icons.block, color: Theme.of(context).colorScheme.error),
              title: const Text('吊销此设备'),
              onTap: () => Navigator.pop(sheetContext, 'revoke'),
            ),
          ],
        ),
      ),
    );
    if (action == 'auto') {
      await state.setAutoAcceptPeer(peer.deviceId, !autoAccept);
    } else if (action == 'default') {
      await state.setDefaultSendDevice(isDefault ? null : peer.deviceId);
    } else if (action == 'lock') {
      if (!context.mounted) return;
      await _confirmRemoteLock(context, peer);
    } else if (action == 'revoke') {
      if (!context.mounted) return;
      await _confirmRevoke(context, peer);
    }
  }

  Future<void> _confirmRemoteLock(BuildContext context, AppPeer peer) async {
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (dialogContext) => AlertDialog(
        title: const Text('远程锁屏'),
        content: Text('确定让 ${peer.name} 立即锁屏吗？'),
        actions: <Widget>[
          TextButton(
            onPressed: () => Navigator.pop(dialogContext, false),
            child: const Text('取消'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(dialogContext, true),
            child: const Text('锁屏'),
          ),
        ],
      ),
    );
    if (confirmed != true || !context.mounted) return;
    final sent = await state.sendRemoteLock(peer.deviceId);
    if (!context.mounted) return;
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        content: Text(sent ? '锁屏指令已发送' : (state.lastError ?? '发送失败')),
      ),
    );
  }

  Future<void> _openSettings(BuildContext context) async {
    final scrollController = ScrollController();
    try {
      await showDialog<void>(
        context: context,
        builder: (dialogContext) => StatefulBuilder(
          builder: (dialogContext, setDialogState) {
            final size = MediaQuery.sizeOf(dialogContext);
            // 小屏/窄窗时限制弹窗高度并给内容和按钮之间留出滚动空间，
            // 避免开关、下拉框和底部按钮互相叠在一起。
            final maxContentHeight =
                (size.height * 0.62).clamp(240.0, 560.0).toDouble();
            final dialogWidth =
                (size.width - 72).clamp(320.0, 420.0).toDouble();
            return AlertDialog(
              title: const Text('传输设置'),
              content: SizedBox(
                width: dialogWidth,
                child: ConstrainedBox(
                  constraints: BoxConstraints(maxHeight: maxContentHeight),
                  child: Scrollbar(
                    controller: scrollController,
                    thumbVisibility: true,
                    child: SingleChildScrollView(
                      controller: scrollController,
                      child: Column(
                        mainAxisSize: MainAxisSize.min,
                        children: <Widget>[
                          SwitchListTile(
                            contentPadding: EdgeInsets.zero,
                            title: const Text('系统通知'),
                            subtitle: const Text('发送、接收、对方同意接收时通知'),
                            value: state.settings.notificationsEnabled,
                            onChanged: (value) async {
                              await state.setNotificationsEnabled(value);
                              setDialogState(() {});
                            },
                          ),
                          SwitchListTile(
                            contentPadding: EdgeInsets.zero,
                            title: const Text('默认目标直接发送'),
                            subtitle: const Text(
                              '右键菜单与系统分享使用默认目标时不再弹确认面板；对端离线会走云端中转',
                            ),
                            value: state.settings.quickSendToDefaultDirectly,
                            onChanged: (value) async {
                              await state.setQuickSendToDefaultDirectly(value);
                              setDialogState(() {});
                            },
                          ),
                          SwitchListTile(
                            contentPadding: EdgeInsets.zero,
                            title: const Text('自动接收所有文件'),
                            subtitle: const Text('收到的文件和聊天附件直接下载到默认目录'),
                            value: state.settings.autoAcceptAll,
                            onChanged: (value) async {
                              await state.setAutoAcceptAll(value);
                              setDialogState(() {});
                            },
                          ),
                          SwitchListTile(
                            contentPadding: EdgeInsets.zero,
                            title: const Text('开机自启'),
                            subtitle: Text(
                              Platform.isAndroid
                                  ? '系统允许时开机后台启动；部分厂商需在系统自启动管理中放行'
                                  : '登录系统后自动在后台运行，不弹出窗口',
                            ),
                            value: state.settings.autoStart,
                            onChanged: (value) async {
                              await state.setAutoStart(value);
                              setDialogState(() {});
                            },
                          ),
                          if (Platform.isLinux || Platform.isWindows)
                            SwitchListTile(
                              contentPadding: EdgeInsets.zero,
                              title: const Text('关闭窗口后驻留后台'),
                              subtitle: const Text('关闭主窗口时继续接收文件；再次启动会唤醒窗口'),
                              value: state.settings.closeToBackground,
                              onChanged: (value) async {
                                await state.setCloseToBackground(value);
                                setDialogState(() {});
                              },
                            ),
                          ListTile(
                            contentPadding: EdgeInsets.zero,
                            leading: const Icon(Icons.download_outlined),
                            title: const Text('接收文件保存位置'),
                            subtitle: Text(
                              state.settings.saveDirectory ??
                                  (Platform.isAndroid
                                      ? '系统下载目录'
                                      : '系统下载目录（默认）'),
                              maxLines: 2,
                              overflow: TextOverflow.ellipsis,
                            ),
                            trailing: Row(
                              mainAxisSize: MainAxisSize.min,
                              children: <Widget>[
                                TextButton(
                                  onPressed: () async {
                                    final picked =
                                        await state.pickSaveDirectory();
                                    if (picked != null) setDialogState(() {});
                                  },
                                  child: const Text('选择'),
                                ),
                                IconButton(
                                  tooltip: '恢复默认',
                                  onPressed: () async {
                                    await state.resetSaveDirectory();
                                    setDialogState(() {});
                                  },
                                  icon: const Icon(Icons.restart_alt, size: 20),
                                ),
                              ],
                            ),
                          ),
                          DropdownButtonFormField<String>(
                            value: (state.settings.defaultSendDeviceId ==
                                            AppState.groupTarget &&
                                        state.identity?.isActive == true) ||
                                    state.peers.any((peer) =>
                                        peer.deviceId ==
                                        state.settings.defaultSendDeviceId)
                                ? state.settings.defaultSendDeviceId
                                : null,
                            decoration: const InputDecoration(
                              labelText: '默认发送目标',
                              isDense: true,
                            ),
                            items: <DropdownMenuItem<String>>[
                              const DropdownMenuItem<String>(
                                value: null,
                                child: Text('每次询问'),
                              ),
                              if (state.identity?.isActive == true)
                                const DropdownMenuItem<String>(
                                  value: AppState.groupTarget,
                                  child: Text('全部设备（群发）'),
                                ),
                              for (final peer in state.peers)
                                DropdownMenuItem<String>(
                                  value: peer.deviceId,
                                  child: Text(
                                    peer.online
                                        ? peer.name
                                        : '${peer.name}（离线）',
                                  ),
                                ),
                            ],
                            onChanged: (value) async {
                              await state.setDefaultSendDevice(value);
                              setDialogState(() {});
                            },
                          ),
                          DropdownButtonFormField<int>(
                            value: state.settings.defaultBroadcastTtlHours,
                            decoration: const InputDecoration(
                              labelText: '文件保留时长默认值',
                              helperText: '群聊发送时会逐个文件选择，可在此设置默认值',
                              isDense: true,
                            ),
                            items: const <DropdownMenuItem<int>>[
                              DropdownMenuItem(value: 24, child: Text('24 小时')),
                              DropdownMenuItem(value: 168, child: Text('7 天')),
                              DropdownMenuItem(value: 720, child: Text('30 天')),
                            ],
                            onChanged: (value) async {
                              if (value == null) return;
                              await state.setBroadcastTtlHours(value);
                              setDialogState(() {});
                            },
                          ),
                          SwitchListTile(
                            contentPadding: EdgeInsets.zero,
                            title: const Text('自动打开接收的链接'),
                            subtitle: const Text(
                                '收到单条 http/https 链接时直接打开；开启自动接收的设备也会自动打开'),
                            value: state.settings.autoOpenLinks,
                            onChanged: (value) async {
                              await state.setAutoOpenLinks(value);
                              setDialogState(() {});
                            },
                          ),
                        ],
                      ),
                    ),
                  ),
                ),
              ),
              actions: <Widget>[
                TextButton(
                  onPressed: () async {
                    final exported = await state.exportIdentity();
                    if (exported == null || !dialogContext.mounted) return;
                    final text = '设备 ID：${exported['deviceId']}\n'
                        '服务器：${exported['serverUrl']}\n'
                        '私钥：${exported['privateKey']}';
                    await showDialog<void>(
                      context: dialogContext,
                      builder: (context) => AlertDialog(
                        title: const Text('导出身份（请妥善保管）'),
                        content: SelectableText(text),
                        actions: <Widget>[
                          TextButton(
                            onPressed: () {
                              Clipboard.setData(ClipboardData(text: text));
                              Navigator.pop(context);
                            },
                            child: const Text('复制'),
                          ),
                          TextButton(
                            onPressed: () => Navigator.pop(context),
                            child: const Text('关闭'),
                          ),
                        ],
                      ),
                    );
                  },
                  child: const Text('导出身份'),
                ),
                if (Platform.isLinux || Platform.isWindows)
                  TextButton(
                    onPressed: quitApplication,
                    child: const Text('退出 LanPulse'),
                  ),
                TextButton(
                  onPressed: () => Navigator.pop(dialogContext),
                  child: const Text('关闭'),
                ),
              ],
            );
          },
        ),
      );
    } finally {
      scrollController.dispose();
    }
  }

  String _peerSubtitle(AppPeer peer) {
    final route = state.routes[peer.deviceId];
    final online = peer.online ? '在线' : '离线';
    if (route?.isLan == true) {
      final rtt = route?.rttMs;
      return '$online · 局域网${rtt == null ? '' : ' ${rtt}ms'} · ${peer.deviceId}';
    }
    if (peer.online && peer.isActive) {
      return '$online · WAN · ${peer.deviceId}';
    }
    return '$online · ${peer.deviceId}';
  }

  Future<void> _installShortcuts(BuildContext context, bool install) async {
    final message = install
        ? await ShortcutInstaller.install()
        : await ShortcutInstaller.uninstall();
    if (!context.mounted) return;
    ScaffoldMessenger.of(context)
        .showSnackBar(SnackBar(content: Text(message)));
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
            tooltip: '服务器地址',
            onPressed: state.busy ? null : () => _changeServer(context),
            icon: const Icon(Icons.dns_outlined),
          ),
          IconButton(
            tooltip: '传输设置',
            onPressed: () => _openSettings(context),
            icon: const Icon(Icons.tune),
          ),
          IconButton(
            tooltip: '同步名册',
            onPressed: state.busy ? null : state.refresh,
            icon: const Icon(Icons.refresh),
          ),
          IconButton(
            tooltip: state.connected ? '断开连接' : '重新连接',
            onPressed:
                state.revoked || state.busy ? null : state.toggleConnection,
            icon: Icon(state.connected ? Icons.link_off : Icons.link),
          ),
          if (Platform.isLinux || Platform.isWindows)
            IconButton(
              tooltip: '最小化',
              onPressed: () => windowManager.minimize(),
              icon: const Icon(Icons.minimize),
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
                  subtitle: Text(_peerSubtitle(peer)),
                  onTap: () {
                    final conversation = state.dmConversationId(peer.deviceId);
                    state.openChat(conversation);
                    Navigator.of(context).push(
                      MaterialPageRoute<void>(
                        builder: (_) => ChatPage(
                          state: state,
                          conversationId: conversation,
                          title: peer.name,
                        ),
                      ),
                    );
                  },
                  onLongPress: () => _showPeerMenu(context, peer),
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
