/// UI 侧领域模型：与 FRB 生成的类型解耦，避免界面直接依赖生成代码。
library;

import 'dart:convert';
import 'dart:io';

class AppIdentity {
  const AppIdentity({
    required this.deviceId,
    required this.groupId,
    required this.name,
    required this.platform,
    required this.pubkey,
    required this.serverUrl,
    required this.rosterVersion,
    required this.status,
    this.certFp,
  });

  final String deviceId;
  final String groupId;
  final String name;
  final String platform;
  final String pubkey;
  final String? certFp;
  final String serverUrl;
  final int rosterVersion;
  final String status;

  bool get isActive => status == 'active';

  AppIdentity copyWith({int? rosterVersion, String? status}) => AppIdentity(
        deviceId: deviceId,
        groupId: groupId,
        name: name,
        platform: platform,
        pubkey: pubkey,
        certFp: certFp,
        serverUrl: serverUrl,
        rosterVersion: rosterVersion ?? this.rosterVersion,
        status: status ?? this.status,
      );
}

class AppPeer {
  const AppPeer({
    required this.deviceId,
    required this.name,
    required this.platform,
    required this.status,
    required this.online,
    this.capabilities = const [],
  });

  final String deviceId;
  final String name;
  final String platform;
  final String status;
  final bool online;
  final List<String> capabilities;

  bool get isActive => status == 'active';

  AppPeer copyWith({bool? online, String? status}) => AppPeer(
        deviceId: deviceId,
        name: name,
        platform: platform,
        status: status ?? this.status,
        online: online ?? this.online,
        capabilities: capabilities,
      );

  factory AppPeer.fromRosterJson(Map<String, dynamic> json) => AppPeer(
        deviceId: json['device_id'] as String,
        name: (json['name'] as String?) ?? '',
        platform: (json['platform'] as String?) ?? '',
        status: (json['status'] as String?) ?? 'active',
        online: false,
        capabilities: (json['capabilities'] as List<dynamic>? ?? const [])
            .whereType<String>()
            .toList(growable: false),
      );
}

/// 传输任务（收/发），字段与 Rust `TransferTaskInfo` 及 WSS 事件 JSON 对齐。
/// 当前设备到对端的首选路径（Phase 3）。
class AppRoute {
  const AppRoute({
    required this.deviceId,
    required this.mode,
    this.rttMs,
    this.ip,
    this.port,
  });

  final String deviceId;
  final String mode;
  final int? rttMs;
  final String? ip;
  final int? port;

  bool get isLan => mode == 'lan';

  factory AppRoute.fromJson(Map<String, dynamic> json) => AppRoute(
        deviceId:
            json['device_id'] as String? ?? json['deviceId'] as String? ?? '',
        mode: json['mode'] as String? ?? 'offline',
        rttMs: (json['rtt_ms'] as int?) ?? (json['rttMs'] as int?),
        ip: json['ip'] as String?,
        port: json['port'] as int?,
      );
}

class AppTransfer {
  const AppTransfer({
    required this.taskId,
    required this.direction,
    required this.peerDeviceId,
    required this.fileName,
    required this.fileSize,
    required this.doneBytes,
    required this.status,
    this.localPath = '',
    this.errorMessage,
    this.transport = 'cos',
    this.fileSha256 = '',
    this.createdAt = 0,
  });

  final String taskId;
  final String direction; // send | recv
  final String peerDeviceId;
  final String fileName;
  final int fileSize;
  final int doneBytes;
  final String
      status; // pending/uploading/ready/downloading/done/failed/canceled
  final String localPath;
  final String? errorMessage;
  final String transport;
  final String fileSha256;
  final int createdAt;

  bool get incoming => direction == 'recv';
  bool get finished =>
      status == 'done' || status == 'failed' || status == 'canceled';
  bool get active => status == 'uploading' || status == 'downloading';
  bool get waitingAccept => status == 'pending' || status == 'ready';
  double get progress {
    if (status == 'done') return 1.0;
    if (fileSize <= 0) return 0;
    return (doneBytes / fileSize).clamp(0.0, 1.0);
  }

  AppTransfer copyWith({
    int? doneBytes,
    String? status,
    String? localPath,
    String? errorMessage,
  }) =>
      AppTransfer(
        taskId: taskId,
        direction: direction,
        peerDeviceId: peerDeviceId,
        fileName: fileName,
        fileSize: fileSize,
        doneBytes: doneBytes ?? this.doneBytes,
        status: status ?? this.status,
        localPath: localPath ?? this.localPath,
        errorMessage: errorMessage ?? this.errorMessage,
        transport: transport,
        fileSha256: fileSha256,
        createdAt: createdAt,
      );

  factory AppTransfer.fromJson(Map<String, dynamic> json) => AppTransfer(
        taskId: (json['task_id'] as String?) ?? '',
        direction: (json['direction'] as String?) ?? 'recv',
        peerDeviceId: (json['peer_device_id'] as String?) ?? '',
        fileName: (json['file_name'] as String?) ?? '',
        fileSize: (json['file_size'] as num?)?.toInt() ?? 0,
        doneBytes: (json['done_bytes'] as num?)?.toInt() ?? 0,
        status: (json['status'] as String?) ?? 'pending',
        localPath: (json['local_path'] as String?) ?? '',
        errorMessage: json['error_message'] as String?,
        transport: (json['transport'] as String?) ?? 'cos',
        fileSha256: (json['file_sha256'] as String?) ?? '',
        createdAt: (json['created_at'] as num?)?.toInt() ?? 0,
      );
}

/// 由 Android 分享 / 桌面右键菜单带入的本地文件。
class PendingShareFile {
  const PendingShareFile({required this.path, this.cleanupSource = false});

  final String path;
  final bool cleanupSource;

  String get name => path.split(Platform.pathSeparator).last;
}

/// 一条聊天消息（与 Rust ChatMessageInfo 解耦）。
class AppMessage {
  const AppMessage({
    required this.msgId,
    required this.seq,
    required this.conversationId,
    required this.fromDeviceId,
    required this.toDeviceId,
    required this.kind,
    required this.content,
    this.url,
    this.title,
    this.openAction = false,
    this.taskId,
    this.meta = const {},
    this.localPath,
    this.downloadStatus = 'none',
    this.status = 'sent',
    this.autoOpened = false,
    required this.createdAt,
    this.read = false,
    this.errorMessage,
  });

  final String msgId;
  final int seq;
  final String conversationId;
  final String fromDeviceId;
  final String toDeviceId;
  final String kind;
  final String content;
  final String? url;
  final String? title;
  final bool openAction;
  final String? taskId;
  final Map<String, dynamic> meta;
  final String? localPath;
  final String downloadStatus;
  final String status;
  final bool autoOpened;
  final int createdAt;
  final bool read;
  final String? errorMessage;

  bool get isLink => kind == 'link';
  bool get isImage => kind == 'image' || _looksLikeImage(content);

  bool get hasAttachment =>
      (kind == 'image' || kind == 'file') && taskId != null;
  bool get downloaded => downloadStatus == 'done' && localPath != null;

  int get fileSize => (meta['file_size'] as num?)?.toInt() ?? 0;

  bool isMine(String selfId) => fromDeviceId == selfId;

  static bool _looksLikeImage(String name) {
    final lower = name.toLowerCase();
    return lower.endsWith('.png') ||
        lower.endsWith('.jpg') ||
        lower.endsWith('.jpeg') ||
        lower.endsWith('.gif') ||
        lower.endsWith('.webp');
  }

  AppMessage copyWith({
    int? seq,
    String? status,
    String? downloadStatus,
    String? localPath,
    String? errorMessage,
    bool? read,
    bool? autoOpened,
  }) =>
      AppMessage(
        msgId: msgId,
        seq: seq ?? this.seq,
        conversationId: conversationId,
        fromDeviceId: fromDeviceId,
        toDeviceId: toDeviceId,
        kind: kind,
        content: content,
        url: url,
        title: title,
        openAction: openAction,
        taskId: taskId,
        meta: meta,
        localPath: localPath ?? this.localPath,
        downloadStatus: downloadStatus ?? this.downloadStatus,
        status: status ?? this.status,
        autoOpened: autoOpened ?? this.autoOpened,
        createdAt: createdAt,
        read: read ?? this.read,
        errorMessage: errorMessage ?? this.errorMessage,
      );

  static Map<String, dynamic> _metaFromJson(Object? meta, Object? metaJson) {
    if (meta is Map) return Map<String, dynamic>.from(meta);
    if (metaJson is String && metaJson.isNotEmpty) {
      try {
        final decoded = jsonDecode(metaJson);
        if (decoded is Map) return Map<String, dynamic>.from(decoded);
      } catch (_) {}
    }
    return const <String, dynamic>{};
  }

  factory AppMessage.fromJson(Map<String, dynamic> json) => AppMessage(
        msgId: (json['msg_id'] as String?) ?? '',
        seq: (json['seq'] as num?)?.toInt() ?? 0,
        conversationId: (json['conversation_id'] as String?) ?? '',
        fromDeviceId: (json['from_device_id'] as String?) ?? '',
        toDeviceId: (json['to_device_id'] as String?) ?? '',
        kind: (json['kind'] as String?) ?? 'text',
        content: (json['content'] as String?) ?? '',
        url: json['url'] as String?,
        title: json['title'] as String?,
        openAction: json['open_action'] as bool? ?? false,
        taskId: json['task_id'] as String?,
        meta: _metaFromJson(json['meta'], json['meta_json']),
        localPath: json['local_path'] as String?,
        downloadStatus: (json['download_status'] as String?) ?? 'none',
        status: (json['status'] as String?) ?? 'sent',
        autoOpened: json['auto_opened'] as bool? ?? false,
        createdAt: (json['created_at'] as num?)?.toInt() ?? 0,
        read: json['read'] as bool? ?? false,
        errorMessage: json['error_message'] as String?,
      );
}

/// 会话摘要。
class AppConversation {
  const AppConversation({
    required this.conversationId,
    required this.isGroup,
    required this.peerDeviceId,
    required this.title,
    this.unreadCount = 0,
    this.lastMessage,
    this.updatedAt = 0,
  });

  final String conversationId;
  final bool isGroup;
  final String peerDeviceId;
  final String title;
  final int unreadCount;
  final AppMessage? lastMessage;
  final int updatedAt;
}
