import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart';

import '../app_state.dart';
import '../models.dart';

/// 快捷发送面板：右键/系统分享后选择目标设备并发送。
///
/// 同一个面板用于桌面右下角独立小窗和主窗口内的浮层。
class QuickSendPanel extends StatefulWidget {
  const QuickSendPanel({
    super.key,
    required this.state,
    required this.files,
    required this.onClose,
    this.compact = false,
    this.autoSend = false,
    this.onAllFinished,
  });

  final AppState state;
  final List<String> files;
  final VoidCallback onClose;
  final bool compact;
  final bool autoSend;
  final VoidCallback? onAllFinished;

  @override
  State<QuickSendPanel> createState() => _QuickSendPanelState();
}

class _QuickSendPanelState extends State<QuickSendPanel> {
  final List<AppTransfer> _sent = <AppTransfer>[];
  String? _target;
  bool _makeDefault = false;
  bool _sending = false;
  bool _closed = false;
  Timer? _poll;

  @override
  void initState() {
    super.initState();
    _target = _initialDevice();
    _makeDefault =
        _target != null && widget.state.settings.defaultSendDeviceId == _target;
    widget.state.addListener(_onStateChanged);
    if (widget.autoSend) {
      // 等首帧渲染出进度条后再发送，避免用户看到空白小窗。
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) unawaited(_send());
      });
    }
  }

  @override
  void dispose() {
    widget.state.removeListener(_onStateChanged);
    _poll?.cancel();
    super.dispose();
  }

  String? _initialDevice() {
    final defaultId = widget.state.settings.defaultSendDeviceId;
    final candidates = widget.state.peers.where((peer) => peer.isActive);
    final canGroup = widget.state.identity?.isActive == true;
    if (defaultId == AppState.groupTarget && canGroup) {
      return AppState.groupTarget;
    }
    if (defaultId != null &&
        candidates.any((peer) => peer.deviceId == defaultId)) {
      return defaultId;
    }
    if (candidates.isNotEmpty) return candidates.first.deviceId;
    return canGroup ? AppState.groupTarget : null;
  }

  void _onStateChanged() {
    if (!mounted) return;
    setState(() {});
    _maybeFinish();
  }

  void _maybeFinish() {
    if (_sent.isEmpty || _closed) return;
    final allDone = _sent.every((created) {
      final task = _task(created.taskId);
      return task == null ||
          task.status == 'done' ||
          task.status == 'completed' ||
          task.status == 'failed' ||
          task.status == 'canceled';
    });
    if (!allDone) return;
    _closed = true;
    _poll?.cancel();
    // 让用户看到完成/失败状态，再关闭窗口。
    _poll = Timer(const Duration(milliseconds: 1500), () {
      if (!mounted) return;
      widget.onAllFinished?.call();
      widget.onClose();
    });
  }

  AppTransfer? _task(String taskId) {
    for (final task in widget.state.transfers) {
      if (task.taskId == taskId) return task;
    }
    return null;
  }

  Future<void> _send() async {
    final target = _target;
    if (target == null || _sending) return;
    setState(() {
      _sending = true;
      widget.state.clearError();
    });
    if (_makeDefault) {
      await widget.state.setDefaultSendDevice(target);
    }
    final created = await widget.state.sendFiles(widget.files, target);
    if (!mounted) return;
    setState(() {
      _sending = false;
      _sent
        ..clear()
        ..addAll(created);
    });
    _maybeFinish();
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final peers = widget.state.peers.where((peer) => peer.isActive).toList();
    final canGroup = widget.state.identity?.isActive == true;
    final target = _target != null &&
            (widget.state.peers.any((peer) => peer.deviceId == _target) ||
                _target == AppState.groupTarget)
        ? _target
        : (peers.isEmpty
            ? (canGroup ? AppState.groupTarget : null)
            : peers.first.deviceId);
    final error = widget.state.lastError;
    return SizedBox(
      width: widget.compact ? 420 : 380,
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: <Widget>[
            Row(
              children: <Widget>[
                Icon(Icons.send_rounded, color: theme.colorScheme.primary),
                const SizedBox(width: 8),
                Expanded(
                  child: Text(
                    '发送 ${widget.files.length} 个文件',
                    style: theme.textTheme.titleMedium,
                  ),
                ),
                IconButton(
                  tooltip: '关闭',
                  onPressed: widget.onClose,
                  icon: const Icon(Icons.close, size: 20),
                ),
              ],
            ),
            const SizedBox(height: 4),
            Flexible(
              child: ListView(
                shrinkWrap: true,
                children: <Widget>[
                  ...widget.files.map(
                    (path) => Padding(
                      padding: const EdgeInsets.symmetric(vertical: 2),
                      child: Text(
                        _fileName(path),
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: theme.textTheme.bodySmall,
                      ),
                    ),
                  ),
                ],
              ),
            ),
            const SizedBox(height: 12),
            if (peers.isEmpty && !canGroup)
              Text(
                '没有可用的接收设备（已吊销或名册未同步）。',
                style: TextStyle(color: theme.colorScheme.error),
              )
            else
              DropdownButtonFormField<String>(
                value: target,
                decoration: const InputDecoration(
                  labelText: '发送到',
                  border: OutlineInputBorder(),
                  isDense: true,
                ),
                items: <DropdownMenuItem<String>>[
                  if (canGroup)
                    const DropdownMenuItem<String>(
                      value: AppState.groupTarget,
                      child: Text('全部设备（群发）'),
                    ),
                  for (final peer in peers)
                    DropdownMenuItem<String>(
                      value: peer.deviceId,
                      child: Text(
                        peer.online ? peer.name : '${peer.name}（离线）',
                        overflow: TextOverflow.ellipsis,
                      ),
                    ),
                ],
                onChanged: _sending
                    ? null
                    : (value) => setState(() => _target = value),
              ),
            CheckboxListTile(
              contentPadding: EdgeInsets.zero,
              dense: true,
              value: _makeDefault,
              onChanged: _sending
                  ? null
                  : (value) => setState(() => _makeDefault = value ?? false),
              title: const Text('设为默认发送设备'),
              controlAffinity: ListTileControlAffinity.leading,
            ),
            if (error != null && error.isNotEmpty)
              Padding(
                padding: const EdgeInsets.only(bottom: 8),
                child: Text(
                  error,
                  style: TextStyle(color: theme.colorScheme.error),
                ),
              ),
            if (_sent.isNotEmpty) ...<Widget>[
              const Divider(),
              ..._sent.map((created) {
                final task = _task(created.taskId) ?? created;
                return Padding(
                  padding: const EdgeInsets.symmetric(vertical: 4),
                  child: Row(
                    children: <Widget>[
                      Expanded(
                        child: Text(
                          task.fileName,
                          overflow: TextOverflow.ellipsis,
                          style: theme.textTheme.bodySmall,
                        ),
                      ),
                      const SizedBox(width: 8),
                      Text(task.status, style: theme.textTheme.labelSmall),
                      const SizedBox(width: 8),
                      SizedBox(
                        width: 80,
                        child: LinearProgressIndicator(
                          value: task.status == 'done' ? 1 : task.progress,
                        ),
                      ),
                    ],
                  ),
                );
              }),
            ],
            const SizedBox(height: 8),
            Row(
              children: <Widget>[
                TextButton(onPressed: widget.onClose, child: const Text('取消')),
                const Spacer(),
                FilledButton.icon(
                  onPressed: peers.isEmpty || _sending || _sent.isNotEmpty
                      ? null
                      : _send,
                  icon: _sending
                      ? const SizedBox(
                          width: 16,
                          height: 16,
                          child: CircularProgressIndicator(strokeWidth: 2),
                        )
                      : const Icon(Icons.send),
                  label: Text(_sent.isNotEmpty ? '已发送' : '发送'),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }

  String _fileName(String path) {
    final parts = path.split(RegExp(r'[\\/]'));
    return parts.isEmpty ? path : parts.last;
  }
}

/// 桌面 `--send` 启动的独立小窗内容。
class QuickSendPage extends StatelessWidget {
  const QuickSendPage({
    super.key,
    required this.state,
    required this.files,
    required this.onClose,
    this.autoSend = false,
  });

  final AppState state;
  final List<String> files;
  final VoidCallback onClose;
  final bool autoSend;

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      body: SafeArea(
        child: Center(
          child: AnimatedBuilder(
            animation: state,
            builder: (context, _) => QuickSendPanel(
              state: state,
              files: files,
              compact: true,
              autoSend: autoSend,
              onClose: onClose,
              onAllFinished: onClose,
            ),
          ),
        ),
      ),
    );
  }
}

/// 主窗口已运行时，在右下角弹出的非模态浮层。
class QuickSendOverlay {
  static OverlayEntry? _entry;

  static void showOn(
    OverlayState overlay,
    AppState state,
    List<String> files,
  ) {
    _entry?.remove();
    late OverlayEntry entry;
    entry = OverlayEntry(
      builder: (overlayContext) => Positioned(
        right: 16,
        bottom: 16,
        child: Material(
          elevation: 12,
          borderRadius: BorderRadius.circular(16),
          clipBehavior: Clip.antiAlias,
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 400, maxHeight: 480),
            child: AnimatedBuilder(
              animation: state,
              builder: (context, _) => QuickSendPanel(
                state: state,
                files: files,
                onClose: () {
                  entry.remove();
                  if (_entry == entry) _entry = null;
                },
              ),
            ),
          ),
        ),
      ),
    );
    _entry = entry;
    overlay.insert(entry);
  }

  /// 便捷入口：从任意有 Overlay 祖先的 context 显示。
  static bool show(BuildContext context, AppState state, List<String> files) {
    final overlay = Overlay.maybeOf(context, rootOverlay: true);
    if (overlay == null) return false;
    showOn(overlay, state, files);
    return true;
  }

  static void hide() {
    _entry?.remove();
    _entry = null;
  }
}

/// 判断某个路径是否是普通文件（选择器和分享都会做一层过滤）。
bool isRegularFile(String path) {
  try {
    return File(path).existsSync();
  } catch (_) {
    return false;
  }
}
