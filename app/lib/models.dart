/// UI 侧领域模型：与 FRB 生成的类型解耦，避免界面直接依赖生成代码。
library;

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
        deviceId: json['device_id'] as String? ??
            json['deviceId'] as String? ??
            '',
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
  final String status; // pending/uploading/ready/downloading/done/failed/canceled
  final String localPath;
  final String? errorMessage;
  final String transport;
  final String fileSha256;
  final int createdAt;

  bool get incoming => direction == 'recv';
  bool get finished => status == 'done' || status == 'failed' || status == 'canceled';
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
