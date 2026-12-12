import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../app_state.dart';
import '../file_picker_service.dart';
import '../link_actions.dart';
import '../models.dart';

/// 会话详情：文本/链接/图片/文件气泡、附件、链接打开与发送输入栏。
class ChatPage extends StatefulWidget {
  const ChatPage({
    super.key,
    required this.state,
    required this.conversationId,
    required this.title,
  });

  final AppState state;
  final String conversationId;
  final String title;

  @override
  State<ChatPage> createState() => _ChatPageState();
}

class _ChatPageState extends State<ChatPage> {
  final _input = TextEditingController();
  final _scroll = ScrollController();
  int _lastCount = 0;

  bool get _isGroup => widget.conversationId.startsWith('group:');

  @override
  void initState() {
    super.initState();
    widget.state.addListener(_onChanged);
    widget.state.openChat(widget.conversationId);
  }

  @override
  void dispose() {
    widget.state.removeListener(_onChanged);
    widget.state.closeChat();
    _input.dispose();
    _scroll.dispose();
    super.dispose();
  }

  void _onChanged() {
    if (!mounted) return;
    final count = widget.state.messagesFor(widget.conversationId).length;
    if (count > _lastCount &&
        widget.state.activeConversationId == widget.conversationId) {
      _lastCount = count;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (_scroll.hasClients) {
          _scroll.jumpTo(_scroll.position.maxScrollExtent);
        }
      });
      widget.state.markConversationRead(widget.conversationId);
    }
    setState(() {});
  }

  Future<void> _send() async {
    final text = _input.text;
    if (text.trim().isEmpty) return;
    _input.clear();
    await widget.state.sendChatText(widget.conversationId, text);
  }

  Future<void> _pickAndSend() async {
    try {
      final paths = await FilePickerService.pickFiles(allowMultiple: true);
      for (final path in paths) {
        // 群聊文件的保留时长按“这一次发送的这一个文件”选择，而不是整群统一设置。
        final ttlHours = _isGroup ? await _chooseFileTtl(path) : null;
        if (_isGroup && ttlHours == null) break; // 用户取消，剩余文件也不再发送
        await widget.state.sendChatAttachmentMessage(
          widget.conversationId,
          path,
          ttlHours: ttlHours,
        );
      }
    } on FilePickerUnavailable catch (error) {
      if (!mounted) return;
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text('$error')));
    } catch (error) {
      if (!mounted) return;
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text('选择文件失败：$error')));
    }
  }

  Future<int?> _chooseFileTtl(String path) async {
    final name = path.split(Platform.pathSeparator).last;
    final defaultHours = widget.state.settings.defaultBroadcastTtlHours;
    return showDialog<int>(
      context: context,
      builder: (context) => SimpleDialog(
        title: const Text('选择文件保留时长'),
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(24, 0, 24, 8),
            child: Text(
              name,
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
              style: Theme.of(context).textTheme.bodySmall,
            ),
          ),
          Padding(
            padding: const EdgeInsets.fromLTRB(24, 0, 24, 12),
            child: Text(
              '仅对本次发送的这个文件生效，到期后云端文件自动清理。',
              style: Theme.of(context).textTheme.bodySmall,
            ),
          ),
          SimpleDialogOption(
            onPressed: () => Navigator.pop(context, 24),
            child: Text(defaultHours == 24 ? '保留 24 小时（默认）' : '保留 24 小时'),
          ),
          SimpleDialogOption(
            onPressed: () => Navigator.pop(context, 168),
            child: Text(defaultHours == 168 ? '保留 7 天（默认）' : '保留 7 天'),
          ),
          SimpleDialogOption(
            onPressed: () => Navigator.pop(context, 720),
            child: Text(defaultHours == 720 ? '保留 30 天（默认）' : '保留 30 天'),
          ),
          Align(
            alignment: Alignment.centerRight,
            child: TextButton(
              onPressed: () => Navigator.pop(context),
              child: const Text('取消'),
            ),
          ),
        ],
      ),
    );
  }

  Future<void> _sendClipboard() async {
    final data = await Clipboard.getData(Clipboard.kTextPlain);
    final text = data?.text?.trim();
    if (text == null || text.isEmpty) return;
    await widget.state.sendChatText(widget.conversationId, text);
  }

  Future<void> _confirmLock(AppPeer peer) async {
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
    if (confirmed != true) return;
    final sent = await widget.state.sendRemoteLock(peer.deviceId);
    if (!mounted) return;
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        content: Text(
          sent ? '锁屏指令已发送' : (widget.state.lastError ?? '发送失败'),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final state = widget.state;
    final messages = state.messagesFor(widget.conversationId);
    final selfId = state.identity?.deviceId;
    String? peerId;
    if (!_isGroup) {
      for (final id in widget.conversationId.substring(3).split(':')) {
        if (id != selfId) {
          peerId = id;
          break;
        }
      }
    }
    final matches = peerId == null
        ? const <AppPeer>[]
        : state.peers.where((peer) => peer.deviceId == peerId).toList();
    final desktopPeer = matches.isEmpty || matches.first.platform == 'android'
        ? null
        : matches.first;
    _lastCount = messages.length;
    return Scaffold(
      appBar: AppBar(
        actions: <Widget>[
          if (desktopPeer != null && desktopPeer.online && desktopPeer.isActive)
            IconButton(
              tooltip: '远程锁屏',
              onPressed: () => _confirmLock(desktopPeer),
              icon: const Icon(Icons.lock_outline),
            ),
        ],
        title: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(widget.title),
            if (_isGroup)
              Text(
                '发送文件时可逐个选择保留时长',
                style: Theme.of(context).textTheme.labelSmall,
              ),
          ],
        ),
      ),
      body: Column(
        children: [
          Expanded(
            child: messages.isEmpty
                ? const Center(child: Text('还没有消息'))
                : ListView.builder(
                    controller: _scroll,
                    padding: const EdgeInsets.symmetric(vertical: 12),
                    itemCount: messages.length,
                    itemBuilder: (context, index) {
                      final message = messages[index];
                      return _MessageBubble(
                        state: state,
                        message: message,
                        mine: message.isMine(state.identity?.deviceId ?? ''),
                        conversationTitle: widget.title,
                      );
                    },
                  ),
          ),
          SafeArea(
            top: false,
            child: Padding(
              padding: const EdgeInsets.fromLTRB(8, 4, 8, 8),
              child: Row(
                crossAxisAlignment: CrossAxisAlignment.end,
                children: [
                  IconButton(
                    tooltip: '发送文件',
                    onPressed: _pickAndSend,
                    icon: const Icon(Icons.attach_file),
                  ),
                  IconButton(
                    tooltip: '发送剪贴板',
                    onPressed: _sendClipboard,
                    icon: const Icon(Icons.content_paste),
                  ),
                  Expanded(
                    child: TextField(
                      controller: _input,
                      minLines: 1,
                      maxLines: 4,
                      textInputAction: TextInputAction.newline,
                      decoration: const InputDecoration(
                        hintText: '输入消息或链接…',
                        border: OutlineInputBorder(),
                        isDense: true,
                      ),
                      onSubmitted: (_) => _send(),
                    ),
                  ),
                  const SizedBox(width: 4),
                  IconButton.filled(
                    tooltip: '发送',
                    onPressed: _send,
                    icon: const Icon(Icons.send),
                  ),
                ],
              ),
            ),
          ),
        ],
      ),
    );
  }
}

class _MessageBubble extends StatelessWidget {
  const _MessageBubble({
    required this.state,
    required this.message,
    required this.mine,
    required this.conversationTitle,
  });

  final AppState state;
  final AppMessage message;
  final bool mine;
  final String conversationTitle;

  @override
  Widget build(BuildContext context) {
    final colors = Theme.of(context).colorScheme;
    final progress = state.attachmentProgress[message.msgId];
    return Align(
      alignment: mine ? Alignment.centerRight : Alignment.centerLeft,
      child: Container(
        margin: const EdgeInsets.symmetric(horizontal: 12, vertical: 4),
        padding: const EdgeInsets.all(10),
        constraints: BoxConstraints(
          maxWidth: MediaQuery.of(context).size.width * 0.78,
        ),
        decoration: BoxDecoration(
          color:
              mine ? colors.primaryContainer : colors.surfaceContainerHighest,
          borderRadius: BorderRadius.circular(12),
        ),
        child: Column(
          crossAxisAlignment:
              mine ? CrossAxisAlignment.end : CrossAxisAlignment.start,
          children: [
            if (!mine)
              Padding(
                padding: const EdgeInsets.only(bottom: 2),
                child: Text(
                  conversationTitle,
                  style: Theme.of(context).textTheme.labelSmall,
                ),
              ),
            _content(context, progress),
            const SizedBox(height: 4),
            Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                Text(
                  _formatTime(message.createdAt),
                  style: Theme.of(context).textTheme.labelSmall,
                ),
                if (message.status == 'sending')
                  const Padding(
                    padding: EdgeInsets.only(left: 4),
                    child: SizedBox(
                      width: 10,
                      height: 10,
                      child: CircularProgressIndicator(strokeWidth: 1.5),
                    ),
                  ),
                if (message.status == 'failed')
                  const Padding(
                    padding: EdgeInsets.only(left: 4),
                    child:
                        Icon(Icons.error_outline, size: 14, color: Colors.red),
                  ),
              ],
            ),
          ],
        ),
      ),
    );
  }

  Widget _content(BuildContext context, double? progress) {
    switch (message.kind) {
      case 'link':
        return _linkCard(context);
      case 'image':
      case 'file':
        return _attachmentCard(context, progress);
      case 'control':
        return Row(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            const Icon(Icons.lock_outline, size: 16),
            const SizedBox(width: 6),
            Text(message.content == 'lock' ? '远程锁屏指令' : '控制指令'),
          ],
        );
      default:
        return SelectableText(message.content);
    }
  }

  Widget _linkCard(BuildContext context) {
    final safe = LinkActions.validateSafeUrl(message.url);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            const Icon(Icons.link, size: 18),
            const SizedBox(width: 4),
            Flexible(
              child: Text(
                message.title ?? message.content,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: const TextStyle(fontWeight: FontWeight.w600),
              ),
            ),
          ],
        ),
        const SizedBox(height: 2),
        Text(
          message.url ?? message.content,
          maxLines: 2,
          overflow: TextOverflow.ellipsis,
          style: Theme.of(context).textTheme.bodySmall,
        ),
        const SizedBox(height: 6),
        Wrap(
          spacing: 8,
          children: [
            FilledButton.tonalIcon(
              onPressed:
                  safe == null ? null : () => state.openChatLink(message),
              icon: const Icon(Icons.open_in_new, size: 16),
              label: Text(safe == null ? '不安全链接' : '打开'),
            ),
            TextButton(
              onPressed: () {
                Clipboard.setData(ClipboardData(text: message.url ?? ''));
              },
              child: const Text('复制链接'),
            ),
            if (message.autoOpened)
              const Padding(
                padding: EdgeInsets.only(top: 8),
                child: Text('已自动打开', style: TextStyle(fontSize: 11)),
              ),
          ],
        ),
      ],
    );
  }

  Widget _attachmentCard(BuildContext context, double? progress) {
    final downloaded = message.downloaded;
    final path = message.localPath;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(
              message.isImage ? Icons.image_outlined : Icons.insert_drive_file,
              size: 22,
            ),
            const SizedBox(width: 6),
            Flexible(
              child: Text(
                message.title ?? message.content,
                maxLines: 2,
                overflow: TextOverflow.ellipsis,
              ),
            ),
          ],
        ),
        if (downloaded && message.isImage && path != null)
          Padding(
            padding: const EdgeInsets.only(top: 6),
            child: Image.file(
              File(path),
              width: 220,
              fit: BoxFit.cover,
              errorBuilder: (_, __, ___) => const Text('图片无法预览'),
            ),
          ),
        const SizedBox(height: 6),
        if (!downloaded)
          Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              FilledButton.tonalIcon(
                onPressed: () => state.downloadChatAttachmentMessage(message),
                icon: const Icon(Icons.download, size: 16),
                label: Text(
                  message.downloadStatus == 'expired'
                      ? '已过期'
                      : message.downloadStatus == 'failed'
                          ? '重试下载'
                          : '下载',
                ),
              ),
              if (progress != null && message.downloadStatus == 'downloading')
                Padding(
                  padding: const EdgeInsets.only(left: 8),
                  child: SizedBox(
                    width: 80,
                    child: LinearProgressIndicator(value: progress),
                  ),
                ),
            ],
          )
        else
          Wrap(
            spacing: 6,
            children: [
              TextButton.icon(
                onPressed: () => state.openChatMessageFile(message),
                icon: const Icon(Icons.open_in_new, size: 16),
                label: const Text('打开'),
              ),
              TextButton.icon(
                onPressed: () => state.revealChatMessageFile(message),
                icon: const Icon(Icons.folder_open, size: 16),
                label: const Text('所在文件夹'),
              ),
            ],
          ),
        if (message.errorMessage != null)
          Text(
            message.errorMessage!,
            style: TextStyle(
                color: Theme.of(context).colorScheme.error, fontSize: 11),
          ),
      ],
    );
  }

  String _formatTime(int ms) {
    final at = DateTime.fromMillisecondsSinceEpoch(ms);
    return '${at.hour.toString().padLeft(2, '0')}:${at.minute.toString().padLeft(2, '0')}';
  }
}
