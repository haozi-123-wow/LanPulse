import 'package:flutter/material.dart';

import '../app_state.dart';
import '../models.dart';
import 'chat_page.dart';

/// 会话列表：置顶“全设备群（传输助手）”，其余为 1v1 私聊。
class ChatListPage extends StatefulWidget {
  const ChatListPage({super.key, required this.state});

  final AppState state;

  @override
  State<ChatListPage> createState() => _ChatListPageState();
}

class _ChatListPageState extends State<ChatListPage> {
  @override
  void initState() {
    super.initState();
    widget.state.addListener(_onChanged);
    widget.state.refreshChat();
  }

  @override
  void dispose() {
    widget.state.removeListener(_onChanged);
    super.dispose();
  }

  void _onChanged() {
    if (mounted) setState(() {});
  }

  @override
  Widget build(BuildContext context) {
    final conversations = widget.state.conversations;
    return Scaffold(
      appBar: AppBar(
        title: const Text('消息'),
        actions: [
          IconButton(
            tooltip: '刷新',
            onPressed: () => widget.state.refreshChat(),
            icon: const Icon(Icons.refresh),
          ),
        ],
      ),
      body: RefreshIndicator(
        onRefresh: widget.state.refreshChat,
        child: conversations.isEmpty
            ? ListView(
                children: const [
                  SizedBox(height: 120),
                  Center(child: Text('还没有会话，去设备页点一台设备开始聊天')),
                ],
              )
            : ListView.separated(
                itemCount: conversations.length,
                separatorBuilder: (_, __) => const Divider(height: 1),
                itemBuilder: (context, index) => _ConversationTile(
                    state: widget.state, item: conversations[index]),
              ),
      ),
    );
  }
}

class _ConversationTile extends StatelessWidget {
  const _ConversationTile({required this.state, required this.item});

  final AppState state;
  final AppConversation item;

  @override
  Widget build(BuildContext context) {
    final latest = item.lastMessage;
    final subtitle = latest == null
        ? (item.isGroup ? '把文件发给所有设备' : '开始聊天')
        : (latest.status == 'failed' ? '发送失败' : latest.content);
    return ListTile(
      leading: CircleAvatar(
        backgroundColor: item.isGroup
            ? Theme.of(context).colorScheme.primaryContainer
            : null,
        child: Icon(item.isGroup ? Icons.groups : Icons.person_outline),
      ),
      title: Text(item.title),
      subtitle: Text(
        subtitle,
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
      ),
      trailing: Column(
        mainAxisAlignment: MainAxisAlignment.center,
        crossAxisAlignment: CrossAxisAlignment.end,
        children: [
          Text(
            _formatTime(latest?.createdAt ?? item.updatedAt),
            style: Theme.of(context).textTheme.labelSmall,
          ),
          const SizedBox(height: 4),
          if (item.unreadCount > 0)
            Badge(label: Text('${item.unreadCount}'))
          else
            const SizedBox(height: 16),
        ],
      ),
      onTap: () {
        state.openChat(item.conversationId);
        Navigator.of(context).push(
          MaterialPageRoute<void>(
            builder: (_) => ChatPage(
              state: state,
              conversationId: item.conversationId,
              title: item.title,
            ),
          ),
        );
      },
    );
  }

  String _formatTime(int ms) {
    if (ms <= 0) return '';
    final at = DateTime.fromMillisecondsSinceEpoch(ms);
    final now = DateTime.now();
    if (at.year == now.year && at.month == now.month && at.day == now.day) {
      return '${at.hour.toString().padLeft(2, '0')}:${at.minute.toString().padLeft(2, '0')}';
    }
    return '${at.month}/${at.day}';
  }
}
