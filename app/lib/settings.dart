import 'dart:convert';
import 'dart:io';

/// 本地偏好设置（不包含任何密钥）。
class AppSettings {
  const AppSettings({
    this.defaultSendDeviceId,
    this.autoAcceptAll = false,
    this.autoAcceptPeers = const [],
    this.notificationsEnabled = true,
    this.closeToBackground = true,
    this.saveDirectory,
    this.autoStart = false,
  });

  /// 右键/分享发送时默认选中的设备。
  final String? defaultSendDeviceId;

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

  bool shouldAutoAccept(String deviceId) =>
      autoAcceptAll || autoAcceptPeers.contains(deviceId);

  AppSettings copyWith({
    String? defaultSendDeviceId,
    bool clearDefaultSendDevice = false,
    bool? autoAcceptAll,
    List<String>? autoAcceptPeers,
    bool? notificationsEnabled,
    bool? closeToBackground,
    String? saveDirectory,
    bool clearSaveDirectory = false,
    bool? autoStart,
  }) {
    return AppSettings(
      defaultSendDeviceId: clearDefaultSendDevice
          ? null
          : (defaultSendDeviceId ?? this.defaultSendDeviceId),
      autoAcceptAll: autoAcceptAll ?? this.autoAcceptAll,
      autoAcceptPeers: autoAcceptPeers ?? this.autoAcceptPeers,
      notificationsEnabled: notificationsEnabled ?? this.notificationsEnabled,
      closeToBackground: closeToBackground ?? this.closeToBackground,
      saveDirectory:
          clearSaveDirectory ? null : (saveDirectory ?? this.saveDirectory),
      autoStart: autoStart ?? this.autoStart,
    );
  }

  factory AppSettings.fromJson(Map<String, dynamic> json) {
    final peers = json['autoAcceptPeers'];
    return AppSettings(
      defaultSendDeviceId: json['defaultSendDeviceId'] as String?,
      autoAcceptAll: json['autoAcceptAll'] as bool? ?? false,
      autoAcceptPeers: peers is List
          ? peers.whereType<String>().toList(growable: false)
          : const [],
      notificationsEnabled: json['notificationsEnabled'] as bool? ?? true,
      closeToBackground: json['closeToBackground'] as bool? ?? true,
      saveDirectory: json['saveDirectory'] as String?,
      autoStart: json['autoStart'] as bool? ?? false,
    );
  }

  Map<String, dynamic> toJson() => <String, dynamic>{
        'defaultSendDeviceId': defaultSendDeviceId,
        'autoAcceptAll': autoAcceptAll,
        'autoAcceptPeers': autoAcceptPeers,
        'notificationsEnabled': notificationsEnabled,
        'closeToBackground': closeToBackground,
        'saveDirectory': saveDirectory,
        'autoStart': autoStart,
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
