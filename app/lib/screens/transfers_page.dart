import 'dart:io';

import 'package:flutter/material.dart';
import 'package:window_manager/window_manager.dart';

import '../app_state.dart';
import '../file_actions.dart';
import '../file_picker_service.dart';
import '../models.dart';

/// 文件传输页：发起发送、待收确认、进度、暂停/继续/取消。
class TransfersPage extends StatelessWidget {
  const TransfersPage({super.key, required this.state});

  final AppState state;

  @override
  Widget build(BuildContext context) {
    // 离线设备也要能选：文件会先上传 COS，对端上线后自动追平。
    final activePeers = state.peers
        .where((peer) =>
            peer.isActive && peer.deviceId != state.identity?.deviceId)
        .toList()
      ..sort((a, b) => (b.online ? 1 : 0).compareTo(a.online ? 1 : 0));
    return Scaffold(
      appBar: AppBar(
        title: const Text('文件传输'),
        actions: [
          IconButton(
            tooltip: '刷新任务',
            onPressed: state.refreshTransfers,
            icon: const Icon(Icons.refresh),
          ),
          IconButton(
            tooltip: '发送文件',
            onPressed: () => _showSendDialog(context, activePeers),
            icon: const Icon(Icons.add),
          ),
          if (Platform.isLinux || Platform.isWindows)
            IconButton(
              tooltip: '最小化',
              onPressed: () => windowManager.minimize(),
              icon: const Icon(Icons.minimize),
            ),
        ],
      ),
      body: RefreshIndicator(
        onRefresh: state.refreshTransfers,
        child: ListView(
          padding: const EdgeInsets.all(12),
          children: [
            if (state.pendingShareFiles.isNotEmpty)
              _PendingShareCard(state: state, peers: activePeers),
            if (state.transfers.isEmpty)
              const Padding(
                padding: EdgeInsets.all(48),
                child: Center(child: Text('还没有传输任务')),
              ),
            for (final task in state.transfers)
              _TransferCard(state: state, task: task),
          ],
        ),
      ),
    );
  }

  Future<void> _showSendDialog(
    BuildContext context,
    List<AppPeer> peers,
  ) async {
    if (peers.isEmpty) {
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(content: Text('当前没有可用设备')),
      );
      return;
    }
    await showDialog<void>(
      context: context,
      builder: (context) => _SendDialog(state: state, peers: peers),
    );
  }
}

class _SendDialog extends StatefulWidget {
  const _SendDialog({required this.state, required this.peers});

  final AppState state;
  final List<AppPeer> peers;

  @override
  State<_SendDialog> createState() => _SendDialogState();
}

class _SendDialogState extends State<_SendDialog> {
  final TextEditingController _manual = TextEditingController();
  final List<String> _files = <String>[];
  late String? _target;
  bool _makeDefault = false;
  bool _picking = false;

  @override
  void initState() {
    super.initState();
    final defaultId = widget.state.settings.defaultSendDeviceId;
    final canGroup = widget.state.identity?.isActive == true;
    if (defaultId == AppState.groupTarget && canGroup) {
      _target = AppState.groupTarget;
    } else if (widget.peers.any((peer) => peer.deviceId == defaultId)) {
      _target = defaultId;
    } else if (widget.peers.isNotEmpty) {
      _target = widget.peers.first.deviceId;
    } else {
      _target = canGroup ? AppState.groupTarget : null;
    }
    _makeDefault = defaultId != null && defaultId == _target;
  }

  @override
  void dispose() {
    _manual.dispose();
    super.dispose();
  }

  Future<void> _pick() async {
    setState(() => _picking = true);
    try {
      final picked = await FilePickerService.pickFiles();
      if (!mounted) return;
      setState(() {
        for (final path in picked) {
          if (!_files.contains(path)) _files.add(path);
        }
      });
    } catch (error) {
      if (!mounted) return;
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(content: Text('$error')),
      );
    } finally {
      if (mounted) setState(() => _picking = false);
    }
  }

  void _addManual() {
    final paths = _manual.text
        .split('\n')
        .map((line) => line.trim())
        .where((line) => line.isNotEmpty);
    setState(() {
      for (final path in paths) {
        if (!_files.contains(path)) _files.add(path);
      }
      _manual.clear();
    });
  }

  Future<void> _submit() async {
    if (_files.isEmpty || _target == null) return;
    if (_makeDefault) {
      await widget.state.setDefaultSendDevice(_target);
    }
    final navigator = Navigator.of(context);
    await widget.state.sendFiles(List<String>.from(_files), _target!);
    if (mounted) navigator.pop();
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: const Text('发送文件'),
      content: SizedBox(
        width: 440,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: <Widget>[
            DropdownButtonFormField<String>(
              value: _target,
              decoration: const InputDecoration(labelText: '发送到'),
              items: <DropdownMenuItem<String>>[
                if (widget.state.identity?.isActive == true)
                  const DropdownMenuItem<String>(
                    value: AppState.groupTarget,
                    child: Text('全部设备（群发）'),
                  ),
                for (final peer in widget.peers)
                  DropdownMenuItem<String>(
                    value: peer.deviceId,
                    child: Text(
                      peer.online
                          ? '${peer.name}（${peer.platform}）'
                          : '${peer.name}（离线 · 云端中转）',
                    ),
                  ),
              ],
              onChanged: (value) => setState(() => _target = value),
            ),
            const SizedBox(height: 8),
            Row(
              children: <Widget>[
                FilledButton.tonalIcon(
                  onPressed: _picking ? null : _pick,
                  icon: _picking
                      ? const SizedBox(
                          width: 16,
                          height: 16,
                          child: CircularProgressIndicator(strokeWidth: 2),
                        )
                      : const Icon(Icons.folder_open),
                  label: const Text('选择文件'),
                ),
                const SizedBox(width: 8),
                Text(
                  _files.isEmpty ? '还没有选择文件' : '已选 ${_files.length} 个',
                ),
              ],
            ),
            if (_files.isNotEmpty)
              ConstrainedBox(
                constraints: const BoxConstraints(maxHeight: 160),
                child: ListView(
                  shrinkWrap: true,
                  children: <Widget>[
                    for (final path in _files)
                      ListTile(
                        dense: true,
                        leading: const Icon(Icons.insert_drive_file, size: 18),
                        title: Text(
                          path.split(RegExp(r'[\\/]')).last,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                        ),
                        subtitle: Text(
                          path,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                        ),
                        trailing: IconButton(
                          tooltip: '移除',
                          icon: const Icon(Icons.close, size: 18),
                          onPressed: () => setState(() => _files.remove(path)),
                        ),
                      ),
                  ],
                ),
              ),
            ExpansionTile(
              tilePadding: EdgeInsets.zero,
              title: const Text('手动输入路径（兜底）'),
              children: <Widget>[
                TextField(
                  controller: _manual,
                  minLines: 1,
                  maxLines: 3,
                  decoration: const InputDecoration(
                    hintText: '每行一个绝对路径',
                  ),
                ),
                Align(
                  alignment: Alignment.centerRight,
                  child: TextButton(
                    onPressed: _addManual,
                    child: const Text('加入列表'),
                  ),
                ),
              ],
            ),
            CheckboxListTile(
              contentPadding: EdgeInsets.zero,
              dense: true,
              value: _makeDefault,
              onChanged: (value) =>
                  setState(() => _makeDefault = value ?? false),
              title: const Text('设为默认发送设备'),
              controlAffinity: ListTileControlAffinity.leading,
            ),
          ],
        ),
      ),
      actions: <Widget>[
        TextButton(
          onPressed: () => Navigator.pop(context),
          child: const Text('取消'),
        ),
        FilledButton(
          onPressed: _files.isEmpty ? null : _submit,
          child: const Text('发送'),
        ),
      ],
    );
  }
}

class _PendingShareCard extends StatefulWidget {
  const _PendingShareCard({required this.state, required this.peers});

  final AppState state;
  final List<AppPeer> peers;

  @override
  State<_PendingShareCard> createState() => _PendingShareCardState();
}

class _PendingShareCardState extends State<_PendingShareCard> {
  String? _target;

  @override
  Widget build(BuildContext context) {
    final peers = widget.peers;
    final state = widget.state;
    final defaultId = state.settings.defaultSendDeviceId;
    final canGroup = state.identity?.isActive == true;
    final targets = <String>[
      if (canGroup) AppState.groupTarget,
      for (final peer in peers) peer.deviceId,
    ];
    final preferred = defaultId == AppState.groupTarget && canGroup
        ? AppState.groupTarget
        : (peers.isEmpty ? null : peers.first.deviceId);
    final selected =
        _target != null && targets.contains(_target) ? _target : preferred;
    return Card(
      color: Theme.of(context).colorScheme.secondaryContainer,
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              '待发送：${state.pendingShareFiles.length} 个文件',
              style: Theme.of(context).textTheme.titleSmall,
            ),
            const SizedBox(height: 8),
            for (final file in state.pendingShareFiles.take(5))
              Text(file.name, maxLines: 1, overflow: TextOverflow.ellipsis),
            const SizedBox(height: 8),
            Row(
              children: [
                Expanded(
                  child: DropdownButtonFormField<String>(
                    value: selected,
                    decoration: const InputDecoration(labelText: '目标设备'),
                    items: [
                      if (canGroup)
                        const DropdownMenuItem<String>(
                          value: AppState.groupTarget,
                          child: Text('全部设备（群发）'),
                        ),
                      for (final peer in peers)
                        DropdownMenuItem<String>(
                          value: peer.deviceId,
                          child: Text(
                            peer.online ? peer.name : '${peer.name}（离线 · 云端中转）',
                          ),
                        ),
                    ],
                    onChanged: (value) => setState(() => _target = value),
                  ),
                ),
                const SizedBox(width: 8),
                FilledButton(
                  onPressed: selected == null
                      ? null
                      : () async {
                          await state.sendPendingShareFiles(selected!);
                        },
                  child: const Text('发送'),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }
}

class _TransferCard extends StatelessWidget {
  const _TransferCard({required this.state, required this.task});

  final AppState state;
  final AppTransfer task;

  @override
  Widget build(BuildContext context) {
    final lanSending = !task.incoming &&
        task.transport == 'lan' &&
        task.status == 'uploading' &&
        task.doneBytes == 0;
    final canAccept = task.incoming && task.waitingAccept;
    final canPause = task.active && task.status != 'downloading';
    final canResume = task.status == 'paused';
    final canCancel = !task.finished && task.status != 'done';
    return Card(
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                Icon(task.incoming ? Icons.download : Icons.upload),
                const SizedBox(width: 8),
                Expanded(
                  child: Text(
                    task.fileName,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
                Text(_statusText(task.status)),
              ],
            ),
            const SizedBox(height: 8),
            LinearProgressIndicator(
              value: lanSending ? null : task.progress,
            ),
            const SizedBox(height: 4),
            Text(
              '${_bytes(task.progress >= 1 ? task.fileSize : task.doneBytes)} / ${_bytes(task.fileSize)}'
              '  ·  ${(task.progress * 100).toStringAsFixed(0)}%'
              '${task.localPath.isNotEmpty && task.status == 'done' ? '  ·  ${state.displayPath(task)}' : ''}',
              style: Theme.of(context).textTheme.bodySmall,
            ),
            if (task.errorMessage != null)
              Text(
                task.errorMessage!,
                style: TextStyle(color: Theme.of(context).colorScheme.error),
              ),
            Wrap(
              spacing: 8,
              children: [
                if (canAccept)
                  FilledButton(
                    onPressed: () => state.acceptTransfer(task.taskId),
                    child: const Text('接收'),
                  ),
                if (canPause)
                  OutlinedButton(
                    onPressed: () => state.pauseTransfer(task.taskId),
                    child: const Text('暂停'),
                  ),
                if (canResume)
                  OutlinedButton(
                    onPressed: () => state.resumeTransfer(task.taskId),
                    child: const Text('继续'),
                  ),
                if (canCancel)
                  TextButton(
                    onPressed: () => state.cancelTransfer(task.taskId),
                    child: const Text('取消'),
                  ),
                if (task.status == 'done' &&
                    state.displayPath(task).isNotEmpty) ...<Widget>[
                  TextButton.icon(
                    onPressed: () =>
                        FileActions.openFile(state.displayPath(task)),
                    icon: const Icon(Icons.open_in_new, size: 16),
                    label: const Text('打开'),
                  ),
                  TextButton.icon(
                    onPressed: () =>
                        FileActions.openFolder(state.displayPath(task)),
                    icon: const Icon(Icons.folder_open, size: 16),
                    label: const Text('打开所在文件夹'),
                  ),
                ],
              ],
            ),
          ],
        ),
      ),
    );
  }

  static String _statusText(String status) => switch (status) {
        'pending' => '待接收',
        'ready' => '待接收',
        'uploading' => '上传中',
        'running' => '传输中',
        'downloading' => '下载中',
        'paused' => '已暂停',
        'done' => '已完成',
        'canceled' => '已取消',
        'failed' => '失败',
        _ => status,
      };

  static String _bytes(int value) {
    if (value >= 1024 * 1024 * 1024) {
      return '${(value / (1024 * 1024 * 1024)).toStringAsFixed(2)} GB';
    }
    if (value >= 1024 * 1024) {
      return '${(value / (1024 * 1024)).toStringAsFixed(1)} MB';
    }
    if (value >= 1024) return '${(value / 1024).toStringAsFixed(0)} KB';
    return '$value B';
  }
}
