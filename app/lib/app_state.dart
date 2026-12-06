import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';
import 'dart:typed_data';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:path_provider/path_provider.dart';

import 'auto_start_service.dart';
import 'core_api.dart';
import 'file_picker_service.dart';
import 'models.dart';
import 'notification_service.dart';
import 'secure_store.dart';
import 'settings.dart';

/// 应用级状态：身份、名册、在线集合、连接状态。
class AppState extends ChangeNotifier {
  final SecureStore _store = SecureStore();

  AppIdentity? identity;
  List<AppPeer> peers = const [];
  Map<String, AppRoute> routes = const {};
  List<AppTransfer> transfers = const [];
  final Set<String> _online = <String>{};

  /// 系统分享/右键菜单带入、尚未选择目标设备的文件。
  final List<PendingShareFile> pendingShareFiles = <PendingShareFile>[];

  String connection = 'disconnected';
  String? lastError;
  bool busy = false;
  bool bootstrapped = false;

  AppSettings settings = const AppSettings();
  SettingsStore? _settingsStore;

  bool _listening = false;
  bool _refuseReconnect = false;

  /// 本机密钥环里是否已有身份（用于登录页提示）。
  bool hasStoredIdentity = false;
  String? storedServerUrl;
  String? storedDeviceId;

  /// Android 发布到系统下载/SAF 后 taskId -> content URI。
  final Map<String, String> publishedPaths = <String, String>{};
  final Set<String> _publishing = <String>{};

  /// 已通知过的任务状态，避免同一事件刷屏。
  final Set<String> _notifiedStates = <String>{};
  final Set<String> _downloadStarted = <String>{};

  bool get registered => identity?.isActive ?? false;
  bool get revoked => connection == 'revoked';
  bool get connected => connection == 'connected';

  static String get platform {
    if (Platform.isAndroid) return 'android';
    if (Platform.isWindows) return 'windows';
    if (Platform.isLinux) return 'linux';
    throw UnsupportedError('Phase 1 仅支持 android / linux / windows');
  }

  Future<String> _dataDir() async {
    final base = await getApplicationSupportDirectory();
    final dir = Directory('${base.path}/lanpulse');
    if (!dir.existsSync()) {
      await dir.create(recursive: true);
    }
    return dir.path;
  }

  /// 启动时恢复已有身份（私钥来自系统安全存储）。
  Future<void> bootstrap() async {
    try {
      _settingsStore = SettingsStore(await _dataDir());
      settings = await _settingsStore!.load();
      NotificationService.enabled = settings.notificationsEnabled;
      if (settings.autoStart) {
        unawaited(AutoStartService.setEnabled(true));
      }
      await NotificationService.requestPermission();
      final stored = await _store.read();
      hasStoredIdentity = stored != null;
      storedServerUrl = stored?.serverUrl;
      storedDeviceId = stored?.deviceId;
      if (stored == null) {
        return;
      }
      await CoreApi.ensureInitialized();
      identity = await CoreApi.initCore(
        dataDir: await _dataDir(),
        serverUrl: stored.serverUrl,
        deviceId: stored.deviceId,
        name: stored.name,
        platform: platform,
        privateKey: stored.privateKey,
      );
      _listen();
      if (identity!.status == 'revoked') {
        // 重启后仍要保留吊销状态，禁止自动重连。
        connection = 'revoked';
        _refuseReconnect = true;
      } else if (identity!.isActive) {
        await CoreApi.connectWs();
        await refresh();
        await refreshTransfers();
      }
    } catch (error) {
      lastError = '$error';
    } finally {
      bootstrapped = true;
      notifyListeners();
    }
  }

  /// 首次注册：复用/生成私钥 → 安全存储 → 初始化核心 → 服务端注册 → 建立 WSS。
  ///
  /// 重试语义：私钥与设备 ID 一旦生成就复用，避免 SQLite 中已保存的身份公钥
  /// 与 SecureStore 中新私钥失配；`init_core` 会按新地址重建核心实例。
  /// 返回错误文本；成功返回 null。
  Future<String?> register({
    required String serverUrl,
    required String deploySecret,
    required String name,
  }) async {
    if (busy) return '正在处理，请稍候';
    busy = true;
    lastError = null;
    notifyListeners();
    try {
      final stored = await _store.read();
      final random = Random.secure();
      final privateKey = stored?.privateKey ??
          Uint8List.fromList(
            List<int>.generate(32, (_) => random.nextInt(256)),
          );
      final deviceId = stored?.deviceId ??
          '${platform}-${List<String>.generate(
            8,
            (_) => random.nextInt(256).toRadixString(16).padLeft(2, '0'),
          ).join()}';

      await _store.write(StoredIdentity(
        privateKey: privateKey,
        deviceId: deviceId,
        serverUrl: serverUrl.trim(),
        name: name.trim(),
      ));
      await CoreApi.ensureInitialized();
      identity = await CoreApi.initCore(
        dataDir: await _dataDir(),
        serverUrl: serverUrl.trim(),
        deviceId: deviceId,
        name: name.trim(),
        platform: platform,
        privateKey: privateKey,
      );
      identity = await CoreApi.registerDevice(deploySecret);
      // init_core 可能重建了核心实例；旧订阅随旧事件通道关闭，这里重新订阅。
      _listening = false;
      _listen();
      await CoreApi.connectWs();
      await refresh();
      return null;
    } catch (error) {
      lastError = '$error';
      return lastError;
    } finally {
      busy = false;
      notifyListeners();
    }
  }

  /// 导出身份凭据（设备 ID + 私钥），用于换机登录。调用方负责安全展示。
  Future<Map<String, String>?> exportIdentity() async {
    final stored = await _store.read();
    if (stored == null) return null;
    return <String, String>{
      'deviceId': stored.deviceId,
      'privateKey': base64Encode(stored.privateKey),
      'serverUrl': stored.serverUrl,
      'name': stored.name,
    };
  }

  /// 登录已有设备：用本机或用户导入的私钥向服务端证明身份，不重新注册。
  Future<String?> login({
    required String serverUrl,
    String? deviceId,
    String? privateKeyBase64,
    String? name,
  }) async {
    if (busy) return '正在处理，请稍候';
    busy = true;
    lastError = null;
    notifyListeners();
    try {
      final stored = await _store.read();
      final keyText = (privateKeyBase64 ?? '').trim();
      final Uint8List privateKey;
      if (keyText.isNotEmpty) {
        final decoded = base64Decode(keyText);
        if (decoded.length != 32) {
          return '私钥必须是 32 字节 Ed25519 种子（Base64）';
        }
        privateKey = Uint8List.fromList(decoded);
      } else if (stored != null) {
        privateKey = stored.privateKey;
      } else {
        return '本机没有已保存的设备身份，请粘贴设备 ID 和私钥，或先注册';
      }
      final resolvedId = (deviceId ?? '').trim().isNotEmpty
          ? (deviceId ?? '').trim()
          : stored?.deviceId;
      if (resolvedId == null || resolvedId.isEmpty) {
        return '缺少设备 ID';
      }
      final resolvedName = (name ?? '').trim().isNotEmpty
          ? (name ?? '').trim()
          : (stored?.name ?? resolvedId);
      final normalized = serverUrl.trim().replaceAll(RegExp(r'/+$'), '');
      final uri = Uri.tryParse(normalized);
      if (uri == null ||
          !uri.hasAuthority ||
          (uri.scheme != 'http' && uri.scheme != 'https')) {
        return '请填写 http:// 或 https:// 开头的完整地址';
      }
      await CoreApi.ensureInitialized();
      identity = await CoreApi.initCore(
        dataDir: await _dataDir(),
        serverUrl: normalized,
        deviceId: resolvedId,
        name: resolvedName,
        platform: platform,
        privateKey: privateKey,
      );
      identity = await CoreApi.login();
      await _store.write(StoredIdentity(
        privateKey: privateKey,
        deviceId: resolvedId,
        serverUrl: normalized,
        name: identity?.name ?? resolvedName,
      ));
      hasStoredIdentity = true;
      storedServerUrl = normalized;
      storedDeviceId = resolvedId;
      _listening = false;
      _listen();
      _refuseReconnect = false;
      await CoreApi.connectWs();
      await refresh();
      await refreshTransfers();
      return null;
    } catch (error) {
      lastError = '$error';
      return lastError;
    } finally {
      busy = false;
      notifyListeners();
    }
  }

  /// 修改服务端地址：保留本机私钥与设备 ID，切换到新地址后重建 WSS。
  ///
  /// 同一服务器只更换域名时可以留空 [deploySecret]；换到新服务器时填写部署密钥。
  /// 若目标服务器已经登记过本机，注册返回 DEVICE_ALREADY_EXISTS，视为成功。
  /// 返回错误文本；成功返回 null。
  Future<String?> changeServer({
    required String serverUrl,
    required String deploySecret,
  }) async {
    if (busy) return '正在处理，请稍候';
    final text = serverUrl.trim();
    final uri = Uri.tryParse(text);
    if (uri == null ||
        !uri.hasAuthority ||
        (uri.scheme != 'http' && uri.scheme != 'https')) {
      return '请填写 http:// 或 https:// 开头的完整地址';
    }
    final normalized = text.replaceAll(RegExp(r'/+$'), '');
    final stored = await _store.read();
    if (stored == null) return '本机尚未注册，无法修改服务器地址';

    busy = true;
    lastError = null;
    notifyListeners();
    try {
      await CoreApi.disconnectWs();
      _online.clear();
      identity = await CoreApi.initCore(
        dataDir: await _dataDir(),
        serverUrl: normalized,
        deviceId: stored.deviceId,
        name: stored.name,
        platform: platform,
        privateKey: stored.privateKey,
      );
      _listening = false;
      _listen();

      final secret = deploySecret.trim();
      if (secret.isNotEmpty) {
        try {
          identity = await CoreApi.registerDevice(secret);
        } catch (error) {
          if (!'$error'.toUpperCase().contains('DEVICE_ALREADY_EXISTS')) {
            rethrow;
          }
          identity = await CoreApi.fetchIdentity();
        }
      } else {
        // 未提供密钥时，要求目标服务器已经认识本机（同服务器换域名场景）。
        await CoreApi.syncRoster();
        identity = await CoreApi.fetchIdentity();
      }

      await _store.write(StoredIdentity(
        privateKey: stored.privateKey,
        deviceId: stored.deviceId,
        serverUrl: normalized,
        name: stored.name,
      ));
      _refuseReconnect = false;
      await CoreApi.connectWs();
      await refresh();
      identity = await CoreApi.fetchIdentity();
      if (identity?.status == 'revoked' || connection == 'revoked') {
        connection = 'revoked';
        _refuseReconnect = true;
        lastError = '目标服务器已将本机吊销';
        return lastError;
      }
      lastError = null;
      return null;
    } catch (error) {
      lastError = '$error';
      // 失败时切回原地址，避免把不可用的地址留在安全存储里。
      try {
        identity = await CoreApi.initCore(
          dataDir: await _dataDir(),
          serverUrl: stored.serverUrl,
          deviceId: stored.deviceId,
          name: stored.name,
          platform: platform,
          privateKey: stored.privateKey,
        );
        _listening = false;
        _listen();
        await CoreApi.connectWs();
        await refresh();
      } catch (_) {
        // 恢复失败时保留错误信息，用户仍可在注册页重新配置。
      }
      return lastError;
    } finally {
      busy = false;
      notifyListeners();
    }
  }

  void _listen() {
    if (_listening) return;
    _listening = true;
    CoreApi.subscribe(_handleEvent);
  }

  void _handleEvent(Map<String, dynamic> event) {
    switch (event['kind']) {
      case 'ws_state_changed':
        connection = (event['state'] as String?) ?? 'disconnected';
        if (connection == 'revoked') {
          _refuseReconnect = true;
          lastError = '本机已被服务端吊销，不能重连';
        }
        break;
      case 'roster_updated':
        final rawDevices = event['devices'];
        if (rawDevices is List) {
          peers = rawDevices
              .whereType<Map>()
              .map((item) => AppPeer.fromRosterJson(
                    Map<String, dynamic>.from(item),
                  ))
              .map((peer) => peer.copyWith(online: _online.contains(peer.deviceId)))
              .toList(growable: false);
        }
        final version = event['roster_version'];
        final current = identity;
        if (current != null && version is int) {
          identity = current.copyWith(rosterVersion: version);
        }
        break;
      case 'route_changed':
        final routed = event['device_id'] as String? ?? '';
        if (routed.isNotEmpty) {
          final next = Map<String, AppRoute>.from(routes);
          next[routed] = AppRoute(
            deviceId: routed,
            mode: event['mode'] as String? ?? 'offline',
            rttMs: event['rtt_ms'] as int?,
          );
          routes = next;
          notifyListeners();
        }
      case 'presence_changed':
        final deviceId = event['device_id'] as String?;
        final online = event['online'] as bool? ?? false;
        if (deviceId == null) break;
        if (online) {
          _online.add(deviceId);
        } else {
          _online.remove(deviceId);
        }
        peers = peers
            .map((peer) => peer.deviceId == deviceId
                ? peer.copyWith(online: online)
                : peer)
            .toList(growable: false);
        break;
      case 'transfer_offered':
        final raw = event['task'];
        if (raw is Map) {
          final task = AppTransfer.fromJson(Map<String, dynamic>.from(raw));
          _upsertTransfer(task);
          final autoAccept =
              task.incoming && settings.shouldAutoAccept(task.peerDeviceId);
          final peerName = _peerName(task.peerDeviceId);
          _notify(
            '收到文件',
            autoAccept
                ? '已自动接收 ${task.fileName}（来自 $peerName）'
                : '$peerName 发来 ${task.fileName}，打开 LanPulse 确认接收',
          );
          if (autoAccept) {
            _downloadStarted.add(task.taskId);
            acceptTransfer(task.taskId);
          }
        }
        break;
      case 'transfer_progress':
        final taskId = event['task_id'] as String?;
        if (taskId != null) {
          transfers = transfers
              .map((task) => task.taskId == taskId
                  ? task.copyWith(
                      doneBytes: (event['done_bytes'] as num?)?.toInt(),
                    )
                  : task)
              .toList(growable: false);
          final task = _findTransfer(taskId);
          if (task != null &&
              task.incoming &&
              _downloadStarted.add(taskId)) {
            _notify('正在接收', task.fileName);
          }
        }
        break;
      case 'transfer_state_changed':
        final taskId = event['task_id'] as String?;
        if (taskId != null) {
          final previous = _findTransfer(taskId);
          final status = event['status'] as String?;
          transfers = transfers
              .map((task) => task.taskId == taskId
                  ? task.copyWith(
                      status: status,
                      localPath: event['local_path'] as String?,
                      errorMessage: event['error_message'] as String?,
                    )
                  : task)
              .toList(growable: false);
          final task = _findTransfer(taskId);
          if (task != null && status == 'done') {
            unawaited(_publishIfNeeded(task));
          }
          if (task != null && status != null && previous?.status != status) {
            final key = '$taskId:$status';
            if (_notifiedStates.add(key)) {
              if (status == 'done') {
                _notify(
                  task.incoming ? '接收完成' : '发送成功',
                  task.incoming
                      ? '已保存 ${task.fileName}'
                      : '${task.fileName} 已发送，等待对方接收',
                );
                _downloadStarted.remove(taskId);
              } else if (status == 'failed') {
                _notify(
                  task.incoming ? '接收失败' : '发送失败',
                  '${task.fileName}：${task.errorMessage ?? '未知错误'}',
                );
                _downloadStarted.remove(taskId);
              } else if (status == 'canceled') {
                _downloadStarted.remove(taskId);
              }
            }
          }
        }
        break;
      case 'peer_message_received':
        final msgType = event['msg_type'] as String?;
        final payload = event['payload'];
        final map = payload is Map
            ? Map<String, dynamic>.from(payload)
            : const <String, dynamic>{};
        final taskId = map['task_id'] as String?;
        final task = taskId == null ? null : _findTransfer(taskId);
        if (msgType == 'file_accepted') {
          _notify('对方同意接收', task?.fileName ?? '文件');
        } else if (msgType == 'file_completed') {
          _notify('对方已接收', task?.fileName ?? '文件');
        }
        break;
      case 'device_revoked':
        final deviceId = event['device_id'] as String?;
        if (deviceId == null) break;
        _online.remove(deviceId);
        peers = peers
            .map((peer) => peer.deviceId == deviceId
                ? peer.copyWith(status: 'revoked', online: false)
                : peer)
            .toList(growable: false);
        if (deviceId == identity?.deviceId) {
          connection = 'revoked';
          _refuseReconnect = true;
        }
        break;
      default:
        break;
    }
    notifyListeners();
  }

  AppTransfer? _findTransfer(String taskId) {
    for (final task in transfers) {
      if (task.taskId == taskId) return task;
    }
    return null;
  }

  String _peerName(String deviceId) {
    for (final peer in peers) {
      if (peer.deviceId == deviceId) return peer.name;
    }
    return deviceId;
  }

  void _notify(String title, String body) {
    if (!settings.notificationsEnabled) return;
    unawaited(NotificationService.show(title, body));
  }

  /// 设置变更后写盘并通知界面。
  Future<void> updateSettings(AppSettings next) async {
    settings = next;
    NotificationService.enabled = next.notificationsEnabled;
    notifyListeners();
    await _settingsStore?.save(next);
  }

  Future<void> setDefaultSendDevice(String? deviceId) async {
    await updateSettings(
      deviceId == null
          ? settings.copyWith(clearDefaultSendDevice: true)
          : settings.copyWith(defaultSendDeviceId: deviceId),
    );
  }

  Future<void> setAutoAcceptAll(bool enabled) async {
    await updateSettings(settings.copyWith(autoAcceptAll: enabled));
  }

  Future<void> setAutoAcceptPeer(String deviceId, bool enabled) async {
    final next = [...settings.autoAcceptPeers];
    if (enabled) {
      if (!next.contains(deviceId)) next.add(deviceId);
    } else {
      next.remove(deviceId);
    }
    await updateSettings(settings.copyWith(autoAcceptPeers: next));
  }

  Future<void> setCloseToBackground(bool enabled) async {
    await updateSettings(settings.copyWith(closeToBackground: enabled));
  }

  Future<void> refreshRoutes() async {
    try {
      final list = await CoreApi.getPeerRoutes();
      routes = {for (final route in list) route.deviceId: route};
    } catch (_) {
      // 服务端/核心不支持时保持空表。
    }
  }
  Future<void> setAutoStart(bool enabled) async {
    await updateSettings(settings.copyWith(autoStart: enabled));
    try {
      await AutoStartService.setEnabled(enabled);
    } catch (error) {
      lastError = '设置开机自启失败：$error';
      notifyListeners();
    }
  }

  Future<void> setNotificationsEnabled(bool enabled) async {
    await updateSettings(settings.copyWith(notificationsEnabled: enabled));
  }

  /// 读取本地传输任务（登录/切页时刷新）。
  Future<void> refreshTransfers() async {
    try {
      transfers = await CoreApi.listTransfers();
    } catch (error) {
      lastError = '$error';
    } finally {
      notifyListeners();
    }
  }

  /// 接收文件的落盘目录。
  ///
  /// - 桌面：用户自定义目录 > 系统下载目录 > 文档/LanPulse。
  /// - Android：先下载到应用缓存，完成后再通过 MediaStore/SAF 发布到
  ///   系统下载目录或用户选择的目录；不会把文件留在 data 目录里。
  Future<String> defaultSaveDir() async {
    if (Platform.isAndroid) {
      final base = await getApplicationSupportDirectory();
      final dir = Directory('${base.path}/lanpulse/incoming');
      if (!dir.existsSync()) {
        await dir.create(recursive: true);
      }
      return dir.path;
    }
    final custom = settings.saveDirectory?.trim();
    if (custom != null && custom.isNotEmpty) {
      final dir = Directory(custom);
      if (!dir.existsSync()) {
        await dir.create(recursive: true);
      }
      return dir.path;
    }
    final downloads = await getDownloadsDirectory();
    if (downloads != null) return downloads.path;
    final base = await getApplicationDocumentsDirectory();
    final dir = Directory('${base.path}/LanPulse');
    if (!dir.existsSync()) {
      await dir.create(recursive: true);
    }
    return dir.path;
  }

  /// 选择接收目录；Android 返回 content:// 目录 URI，桌面返回绝对路径。
  Future<String?> pickSaveDirectory() async {
    try {
      final picked = await FilePickerService.pickDirectory();
      if (picked == null || picked.isEmpty) return null;
      await updateSettings(settings.copyWith(saveDirectory: picked));
      return picked;
    } catch (error) {
      lastError = '$error';
      notifyListeners();
      return null;
    }
  }

  Future<void> resetSaveDirectory() async {
    await updateSettings(settings.copyWith(clearSaveDirectory: true));
  }

  /// 显示给用户的实际保存位置（Android 发布后是 content URI）。
  String displayPath(AppTransfer task) =>
      publishedPaths[task.taskId] ?? task.localPath;

  /// Android 接收完成后发布到系统下载目录/用户选择的 SAF 目录。
  Future<void> _publishIfNeeded(AppTransfer task) async {
    if (!Platform.isAndroid ||
        !task.incoming ||
        task.status != 'done' ||
        task.localPath.isEmpty ||
        task.localPath.startsWith('content://') ||
        publishedPaths.containsKey(task.taskId) ||
        !_publishing.add(task.taskId)) {
      return;
    }
    try {
      const channel = MethodChannel('lanpulse/files');
      final result = await channel.invokeMethod<String>('publishFile', {
        'sourcePath': task.localPath,
        'displayName': task.fileName,
        'treeUri': settings.saveDirectory,
      });
      if (result != null && result.isNotEmpty) {
        publishedPaths[task.taskId] = result;
        _notify('接收完成', '${task.fileName} 已保存到下载目录');
        notifyListeners();
      }
    } catch (error) {
      lastError = '保存到系统下载目录失败：$error';
    } finally {
      _publishing.remove(task.taskId);
    }
  }

  /// 发送一批文件（桌面右键/Android 分享可一次多个），返回创建的任务。
  Future<List<AppTransfer>> sendFiles(
    List<String> paths,
    String toDeviceId, {
    bool cleanupSource = false,
  }) async {
    final created = <AppTransfer>[];
    for (final path in paths) {
      try {
        final task = await CoreApi.sendFile(
          toDeviceId: toDeviceId,
          localPath: path,
          cleanupSource: cleanupSource,
        );
        _upsertTransfer(task);
        created.add(task);
      } catch (error) {
        lastError = '$error';
      }
    }
    if (created.isNotEmpty) {
      _notify('开始发送', '${created.length} 个文件');
    }
    notifyListeners();
    return created;
  }

  Future<void> acceptTransfer(String taskId) async {
    try {
      final task = await CoreApi.acceptFile(
        taskId: taskId,
        saveDir: await defaultSaveDir(),
      );
      _upsertTransfer(task);
    } catch (error) {
      lastError = '$error';
    }
    notifyListeners();
  }

  Future<void> pauseTransfer(String taskId) async {
    try {
      await CoreApi.pauseTransfer(taskId);
    } catch (error) {
      lastError = '$error';
    }
    notifyListeners();
  }

  Future<void> resumeTransfer(String taskId) async {
    try {
      await CoreApi.resumeTransfer(taskId);
    } catch (error) {
      lastError = '$error';
    }
    notifyListeners();
  }

  Future<void> cancelTransfer(String taskId) async {
    try {
      await CoreApi.cancelTransfer(taskId);
    } catch (error) {
      lastError = '$error';
    }
    notifyListeners();
  }

  void _upsertTransfer(AppTransfer task) {
    final next = [...transfers];
    final index = next.indexWhere((item) => item.taskId == task.taskId);
    if (index >= 0) {
      next[index] = task;
    } else {
      next.insert(0, task);
    }
    transfers = next;
  }

  /// 把系统分享带来的文件放入待发送队列（界面会自动切到传输页）。
  void enqueueShareFiles(List<String> paths, {bool cleanupSource = false}) {
    for (final path in paths) {
      pendingShareFiles.add(
        PendingShareFile(path: path, cleanupSource: cleanupSource),
      );
    }
    notifyListeners();
  }

  void clearPendingShareFiles() {
    pendingShareFiles.clear();
    notifyListeners();
  }

  Future<void> refresh() async {
    try {
      await CoreApi.syncRoster();
      await CoreApi.triggerLanDiscovery();
      await refreshRoutes();
      final local = await CoreApi.listLocalPeers();
      peers = local
          .map((peer) => peer.copyWith(online: _online.contains(peer.deviceId)))
          .toList(growable: false);
      lastError = null;
    } catch (error) {
      lastError = '$error';
    } finally {
      notifyListeners();
    }
  }

  Future<void> revoke(String deviceId) async {
    if (busy) return;
    busy = true;
    notifyListeners();
    try {
      await CoreApi.revokeDevice(deviceId);
      await refresh();
    } catch (error) {
      lastError = '$error';
    } finally {
      busy = false;
      notifyListeners();
    }
  }

  Future<void> toggleConnection() async {
    if (_refuseReconnect) return;
    try {
      if (connected) {
        await CoreApi.disconnectWs();
        connection = 'disconnected';
      } else {
        await CoreApi.connectWs();
      }
    } catch (error) {
      lastError = '$error';
    }
    notifyListeners();
  }

  void clearError() {
    lastError = null;
    notifyListeners();
  }
}
