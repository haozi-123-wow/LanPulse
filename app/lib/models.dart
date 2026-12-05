/// UI 侧领域模型：与 FRB 生成的类型解耦，避免界面直接依赖生成代码。
library;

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
