import 'package:flutter/material.dart';

import '../app_state.dart';
import '../models.dart';

/// 文件传输页：发起发送、待收确认、进度、暂停/继续/取消。
class TransfersPage extends StatelessWidget {
  const TransfersPage({super.key, required this.state});

  final AppState state;

  @override
  Widget build(BuildContext context) {
    final activePeers = state.peers
        .where((peer) => peer.isActive && peer.online)
        .toList(growable: false);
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
        const SnackBar(content: Text('当前没有在线设备')),
      );
      return;
    }
    final pathController = TextEditingController();
    String? target = peers.first.deviceId;
    final submitted = await showDialog<bool>(
      context: context,
      builder: (context) => AlertDialog(
        title: const Text('发送文件'),
        content: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            DropdownButtonFormField<String>(
              initialValue: target,
              decoration: const InputDecoration(labelText: '目标设备'),
              items: [
                for (final peer in peers)
                  DropdownMenuItem(
                    value: peer.deviceId,
                    child: Text('${peer.name}（${peer.platform}）'),
                  ),
              ],
              onChanged: (value) => target = value,
            ),
            TextField(
              controller: pathController,
              decoration: const InputDecoration(
                labelText: '文件绝对路径',
                hintText: '/home/me/照片.jpg',
              ),
            ),
          ],
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(context, false),
            child: const Text('取消'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(context, true),
            child: const Text('发送'),
          ),
        ],
      ),
    );
    if (submitted == true && target != null) {
      final paths = pathController.text
          .split('\n')
          .map((line) => line.trim())
          .where((line) => line.isNotEmpty)
          .toList();
      await state.sendFiles(paths, target!);
    }
    pathController.dispose();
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
                    initialValue:
                        peers.isEmpty ? null : (_target ?? peers.first.deviceId),
                    decoration: const InputDecoration(labelText: '目标设备'),
                    items: [
                      for (final peer in peers)
                        DropdownMenuItem(
                          value: peer.deviceId,
                          child: Text(peer.name),
                        ),
                    ],
                    onChanged: (value) => setState(() => _target = value),
                  ),
                ),
                const SizedBox(width: 8),
                FilledButton(
                  onPressed: peers.isEmpty
                      ? null
                      : () async {
                          final paths = state.pendingShareFiles
                              .map((file) => file.path)
                              .toList();
                          await state.sendFiles(
                              paths, _target ?? peers.first.deviceId);
                          state.clearPendingShareFiles();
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
            LinearProgressIndicator(value: task.progress),
            const SizedBox(height: 4),
            Text(
              '${_bytes(task.doneBytes)} / ${_bytes(task.fileSize)}'
              '${task.localPath.isNotEmpty && task.status == 'done' ? '  ·  ${task.localPath}' : ''}',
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
