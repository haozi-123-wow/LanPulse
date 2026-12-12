import 'dart:convert';
import 'dart:io';

/// 本地偏好设置（不包含任何密钥）。
class AppSettings {
  const AppSettings({
    this.defaultSendDeviceId,
    this.quickSendToDefaultDirectly = true,
    this.defaultBroadcastTtlHours = 24,
    this.autoAcceptAll = false,
    this.autoAcceptPeers = const [],
    this.notificationsEnabled = true,
    this.closeToBackground = true,
    this.saveDirectory,
    this.autoStart = false,
    this.autoOpenLinks = true,
    this.allowRemoteLock = true,
  });

  /// 右键/分享发送时默认选中的设备；`__group__` 表示全设备群（P3 启用）。
  final String? defaultSendDeviceId;

  /// 默认目标有效时，右键菜单/系统分享不再弹确认面板，直接发送。
  final bool quickSendToDefaultDirectly;

  /// 群发文件默认保留小时数（P3 启用）。
  final int defaultBroadcastTtlHours;

  /// 是否自动接收所有设备的文件。
  final bool autoAcceptAll;

  /// 自动接收的设备白名单。
  final List<String> autoAcceptPeers;

  /// 是否发送系统通知。
  final bool notificationsEnabled;

  /// 桌面端关闭窗口时是否隐藏到后台继续运行。
  final bool closeToBackground;

  /// 接收文件的保存目录；null 表示默认（桌面下载目录 / 手机下载目录）。
  /// Android 上可能是 SAF 目录 URI（content://...）。
  final String? saveDirectory;

  /// 开机自启。
  final bool autoStart;

  /// 收到“自动接收设备”的实时链接时，直接用默认浏览器打开。
  final bool autoOpenLinks;

  /// 允许同组其他设备通过聊天指令锁屏本机（仅桌面端执行）。
  final bool allowRemoteLock;

  bool shouldAutoAccept(String deviceId) =>
      autoAcceptAll || autoAcceptPeers.contains(deviceId);

  AppSettings copyWith({
    String? defaultSendDeviceId,
    bool clearDefaultSendDevice = false,
    bool? quickSendToDefaultDirectly,
    int? defaultBroadcastTtlHours,
    bool? autoAcceptAll,
    List<String>? autoAcceptPeers,
    bool? notificationsEnabled,
    bool? closeToBackground,
    String? saveDirectory,
    bool clearSaveDirectory = false,
    bool? autoStart,
    bool? autoOpenLinks,
    bool? allowRemoteLock,
  }) {
    return AppSettings(
      defaultSendDeviceId: clearDefaultSendDevice
          ? null
          : (defaultSendDeviceId ?? this.defaultSendDeviceId),
      quickSendToDefaultDirectly:
          quickSendToDefaultDirectly ?? this.quickSendToDefaultDirectly,
      defaultBroadcastTtlHours:
          defaultBroadcastTtlHours ?? this.defaultBroadcastTtlHours,
      autoAcceptAll: autoAcceptAll ?? this.autoAcceptAll,
      autoAcceptPeers: autoAcceptPeers ?? this.autoAcceptPeers,
      notificationsEnabled: notificationsEnabled ?? this.notificationsEnabled,
      closeToBackground: closeToBackground ?? this.closeToBackground,
      saveDirectory:
          clearSaveDirectory ? null : (saveDirectory ?? this.saveDirectory),
      autoStart: autoStart ?? this.autoStart,
      autoOpenLinks: autoOpenLinks ?? this.autoOpenLinks,
      allowRemoteLock: allowRemoteLock ?? this.allowRemoteLock,
    );
  }

  factory AppSettings.fromJson(Map<String, dynamic> json) {
    final peers = json['autoAcceptPeers'];
    return AppSettings(
      defaultSendDeviceId: json['defaultSendDeviceId'] as String?,
      quickSendToDefaultDirectly:
          json['quickSendToDefaultDirectly'] as bool? ?? true,
      defaultBroadcastTtlHours:
          (json['defaultBroadcastTtlHours'] as num?)?.toInt() ?? 24,
      autoAcceptAll: json['autoAcceptAll'] as bool? ?? false,
      autoAcceptPeers: peers is List
          ? peers.whereType<String>().toList(growable: false)
          : const [],
      notificationsEnabled: json['notificationsEnabled'] as bool? ?? true,
      closeToBackground: json['closeToBackground'] as bool? ?? true,
      saveDirectory: json['saveDirectory'] as String?,
      autoStart: json['autoStart'] as bool? ?? false,
      autoOpenLinks: json['autoOpenLinks'] as bool? ?? true,
      allowRemoteLock: json['allowRemoteLock'] as bool? ?? true,
    );
  }

  Map<String, dynamic> toJson() => <String, dynamic>{
        'defaultSendDeviceId': defaultSendDeviceId,
        'quickSendToDefaultDirectly': quickSendToDefaultDirectly,
        'defaultBroadcastTtlHours': defaultBroadcastTtlHours,
        'autoAcceptAll': autoAcceptAll,
        'autoAcceptPeers': autoAcceptPeers,
        'notificationsEnabled': notificationsEnabled,
        'closeToBackground': closeToBackground,
        'saveDirectory': saveDirectory,
        'autoStart': autoStart,
        'autoOpenLinks': autoOpenLinks,
        'allowRemoteLock': allowRemoteLock,
      };
}

/// 设置文件位于应用数据目录 `lanpulse/settings.json`。
class SettingsStore {
  SettingsStore(String dataDir) : _file = File('$dataDir/settings.json');

  final File _file;

  Future<AppSettings> load() async {
    try {
      if (!await _file.exists()) return const AppSettings();
      final raw = await _file.readAsString();
      if (raw.trim().isEmpty) return const AppSettings();
      final decoded = jsonDecode(raw);
      if (decoded is Map) {
        return AppSettings.fromJson(Map<String, dynamic>.from(decoded));
      }
    } catch (_) {
      // 设置损坏时回退默认值，不影响启动。
    }
    return const AppSettings();
  }

  Future<void> save(AppSettings settings) async {
    await _file.parent.create(recursive: true);
    final temp = File('${_file.path}.tmp');
    await temp.writeAsString(jsonEncode(settings.toJson()), flush: true);
    await temp.rename(_file.path);
  }
}
