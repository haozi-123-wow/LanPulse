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
import 'file_actions.dart';
import 'file_picker_service.dart';
import 'link_actions.dart';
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

  /// 会话 id -> 本地消息（按 seq/时间升序）。
  final Map<String, List<AppMessage>> _messages = <String, List<AppMessage>>{};
  List<AppConversation> conversations = const [];

  /// 附件下载进度：msg_id -> 0..1。
  final Map<String, double> attachmentProgress = <String, double>{};

  /// 当前打开的会话（用于未读与通知抑制）。
  String? activeConversationId;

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

  /// 正在尝试自动接收的任务，避免 refresh 与 WSS 事件重复触发。
  final Set<String> _autoAcceptAttempts = <String>{};

  /// 已自动下载的聊天附件，避免同步与实时事件重复拉取。
  final Set<String> _autoDownloadedAttachments = <String>{};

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
        try {
          await AutoStartService.setEnabled(true);
        } catch (error) {
          lastError = '恢复开机自启失败：$error';
        }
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
              .map((peer) =>
                  peer.copyWith(online: _online.contains(peer.deviceId)))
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
          if (autoAccept &&
              !_downloadStarted.contains(task.taskId) &&
              _autoAcceptAttempts.add(task.taskId)) {
            _downloadStarted.add(task.taskId);
            unawaited(
              acceptTransfer(task.taskId, automatic: true).whenComplete(
                () => _autoAcceptAttempts.remove(task.taskId),
              ),
            );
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
          if (task != null && task.incoming && _downloadStarted.add(taskId)) {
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
      case 'chat_message_received':
        final raw = event['message'];
        if (raw is Map) {
          final message = AppMessage.fromJson(Map<String, dynamic>.from(raw));
          final realtime = event['is_realtime'] as bool? ?? false;
          _upsertMessage(message);
          unawaited(refreshChatConversations());
          if (message.fromDeviceId != identity?.deviceId) {
            unawaited(_maybeHandleRemoteLock(message, realtime: realtime));
            unawaited(_maybeAutoOpenLink(message, realtime: realtime));
            if (_shouldAutoDownloadChatAttachment(message, realtime)) {
              unawaited(downloadChatAttachmentMessage(message));
            }
            if (realtime &&
                activeConversationId != message.conversationId &&
                settings.notificationsEnabled) {
              final safeLink = LinkActions.validateSafeUrl(message.url);
              if (message.kind == 'link' && safeLink != null) {
                unawaited(NotificationService.showLink(
                  '新链接 · ${_peerName(message.fromDeviceId)}',
                  _messagePreview(message),
                  safeLink,
                ));
              } else {
                _notify('新消息', _messagePreview(message));
              }
            }
          }
        }
        break;
      case 'chat_attachment_progress':
        final msgId = event['msg_id'] as String?;
        final done = (event['done_bytes'] as num?)?.toInt() ?? 0;
        final total = (event['total_bytes'] as num?)?.toInt() ?? 0;
        if (msgId != null && total > 0) {
          attachmentProgress[msgId] = (done / total).clamp(0.0, 1.0);
        }
        break;
      case 'chat_attachment_state_changed':
        final msgId = event['msg_id'] as String?;
        if (msgId == null) break;
        final status = event['download_status'] as String? ?? 'failed';
        final path = event['local_path'] as String?;
        _updateMessage(
          msgId,
          (message) => message.copyWith(
            downloadStatus: status,
            localPath: path,
            errorMessage: event['error_message'] as String?,
          ),
        );
        if (status != 'downloading') {
          attachmentProgress.remove(msgId);
        }
        if (status == 'done' && settings.notificationsEnabled) {
          _notify('附件已下载', path ?? '聊天附件');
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

  /// 当前默认发送目标；无效（未设置/已吊销）时返回 null。
  ///
  /// 具体设备要求仍在名册且 active；`__group__` 是本机已注册时的群发哨兵。
  static const String groupTarget = '__group__';

  String? resolveDefaultSendTarget() {
    final id = settings.defaultSendDeviceId;
    if (id == null || id.isEmpty) return null;
    if (id == groupTarget) {
      return identity?.isActive == true ? groupTarget : null;
    }
    for (final peer in peers) {
      if (peer.deviceId == id && peer.isActive) return id;
    }
    return null;
  }

  String? defaultSendTargetName() {
    final id = resolveDefaultSendTarget();
    if (id == null) return null;
    if (id == groupTarget) return '全部设备（群发）';
    for (final peer in peers) {
      if (peer.deviceId == id) return peer.name;
    }
    return id;
  }

  /// 外部入口（右键/系统分享）尝试按默认目标直接发送。
  ///
  /// 返回 true 表示已进入发送流程；false 表示调用方应回退到手动选择界面。
  Future<bool> tryDirectSendFiles(
    List<String> paths, {
    bool cleanupSource = false,
  }) async {
    if (!settings.quickSendToDefaultDirectly) return false;
    final target = resolveDefaultSendTarget();
    if (target == null) return false;
    final created = await sendFiles(
      paths,
      target,
      cleanupSource: cleanupSource,
      notify: false,
    );
    if (created.isNotEmpty) {
      final name = defaultSendTargetName() ?? target;
      var online = false;
      for (final peer in peers) {
        if (peer.deviceId == target) {
          online = peer.online;
          break;
        }
      }
      final suffix = target == groupTarget
          ? '（群发到同组全部设备）'
          : (online ? '' : '（对端离线，将走云端中转）');
      _notify('已开始发送', '${created.length} 个文件 → $name$suffix');
    }
    return created.isNotEmpty;
  }

  Future<void> setBroadcastTtlHours(int hours) async {
    final next = hours < 1 ? 1 : (hours > 720 ? 720 : hours);
    await updateSettings(settings.copyWith(defaultBroadcastTtlHours: next));
  }

  Future<void> setQuickSendToDefaultDirectly(bool enabled) async {
    await updateSettings(
      settings.copyWith(quickSendToDefaultDirectly: enabled),
    );
  }

  Future<void> setAutoAcceptAll(bool enabled) async {
    await updateSettings(settings.copyWith(autoAcceptAll: enabled));
    _scheduleAutoAccept();
  }

  Future<void> setAutoAcceptPeer(String deviceId, bool enabled) async {
    final next = [...settings.autoAcceptPeers];
    if (enabled) {
      if (!next.contains(deviceId)) next.add(deviceId);
    } else {
      next.remove(deviceId);
    }
    await updateSettings(settings.copyWith(autoAcceptPeers: next));
    _scheduleAutoAccept();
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
    try {
      // 先落地自启动文件/注册表，成功后再持久化开关；失败时开关保持原值，
      // 避免“界面显示已开启、系统里其实没写进去”。
      await AutoStartService.setEnabled(enabled);
    } catch (error) {
      lastError = '设置开机自启失败：$error';
      notifyListeners();
      return;
    }
    await updateSettings(settings.copyWith(autoStart: enabled));
  }

  Future<void> setNotificationsEnabled(bool enabled) async {
    await updateSettings(settings.copyWith(notificationsEnabled: enabled));
  }

  /// 读取本地传输任务（登录/切页时刷新）。
  Future<void> refreshTransfers() async {
    try {
      // 先向服务端追平离线中转任务；断网/离线时忽略，只刷新本地缓存。
      try {
        await CoreApi.syncIncomingTransfers();
      } catch (_) {}
      transfers = await CoreApi.listTransfers();
      _scheduleAutoAccept();
    } catch (error) {
      lastError = '$error';
    } finally {
      notifyListeners();
    }
  }

  /// 对已经落库但还没被自动接收的任务补一次机会。
  ///
  /// WSS 事件在应用被系统挂起、或订阅重建的瞬间可能丢失；只依赖
  /// `transfer_offered` 会出现“设置里开了自动接收，却仍停在待接收”的现象。
  void _scheduleAutoAccept() {
    for (final task in transfers) {
      if (!task.incoming || !task.waitingAccept) continue;
      if (!settings.shouldAutoAccept(task.peerDeviceId)) continue;
      if (!_autoAcceptAttempts.add(task.taskId)) continue;
      unawaited(
        acceptTransfer(task.taskId, automatic: true).whenComplete(
          () => _autoAcceptAttempts.remove(task.taskId),
        ),
      );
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
    bool notify = true,
  }) async {
    final created = <AppTransfer>[];
    final broadcast = toDeviceId == groupTarget;
    for (final path in paths) {
      try {
        final task = broadcast
            ? await CoreApi.sendBroadcastFile(
                localPath: path,
                ttlHours: settings.defaultBroadcastTtlHours,
                cleanupSource: cleanupSource,
              )
            : await CoreApi.sendFile(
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
    if (created.isNotEmpty && notify) {
      _notify(
        broadcast ? '开始群发' : '开始发送',
        '${created.length} 个文件${broadcast ? '（同组全部设备）' : ''}',
      );
    }
    notifyListeners();
    return created;
  }

  /// 手动回退路径：按每个 pending 文件的 cleanupSource 逐个发送。
  Future<List<AppTransfer>> sendPendingShareFiles(String toDeviceId) async {
    final pending = [...pendingShareFiles];
    final created = <AppTransfer>[];
    // 同一批分享文件清理语义一致；按 true/false 分组，避免通知刷屏。
    final cleanup = pending.where((file) => file.cleanupSource).toList();
    final keep = pending.where((file) => !file.cleanupSource).toList();
    if (keep.isNotEmpty) {
      created.addAll(
        await sendFiles(
          keep.map((file) => file.path).toList(),
          toDeviceId,
        ),
      );
    }
    if (cleanup.isNotEmpty) {
      created.addAll(
        await sendFiles(
          cleanup.map((file) => file.path).toList(),
          toDeviceId,
          cleanupSource: true,
        ),
      );
    }
    if (created.isNotEmpty) {
      clearPendingShareFiles();
    }
    notifyListeners();
    return created;
  }

  Future<bool> acceptTransfer(String taskId, {bool automatic = false}) async {
    try {
      final task = await CoreApi.acceptFile(
        taskId: taskId,
        saveDir: await defaultSaveDir(),
      );
      _upsertTransfer(task);
      notifyListeners();
      return true;
    } catch (error) {
      lastError = '$error';
      if (automatic) _downloadStarted.remove(taskId);
      final key = 'auto-accept-failed:$taskId';
      if (automatic && _notifiedStates.add(key)) {
        _notify('自动接收失败', '可稍后在传输页手动点击接收：$error');
      }
      notifyListeners();
      return false;
    }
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
  // ---------- P5 聊天 ----------

  String get groupConversationId => 'group:${identity?.groupId ?? ''}';

  String dmConversationId(String peerId) {
    final self = identity?.deviceId ?? '';
    final ids = <String>[self, peerId]..sort();
    return 'dm:${ids[0]}:${ids[1]}';
  }

  List<AppMessage> messagesFor(String conversationId) =>
      List<AppMessage>.unmodifiable(
        _messages[conversationId] ?? const <AppMessage>[],
      );

  int get totalUnread =>
      conversations.fold(0, (sum, item) => sum + item.unreadCount);

  int get chatUnreadBadge => totalUnread > 99 ? 99 : totalUnread;

  void _upsertMessage(AppMessage message) {
    final list = _messages.putIfAbsent(
      message.conversationId,
      () => <AppMessage>[],
    );
    final index = list.indexWhere((item) => item.msgId == message.msgId);
    if (index >= 0) {
      list[index] = message;
    } else {
      list.add(message);
    }
    list.sort((a, b) {
      if (a.seq > 0 && b.seq > 0) return a.seq.compareTo(b.seq);
      return a.createdAt.compareTo(b.createdAt);
    });
  }

  void _updateMessage(String msgId, AppMessage Function(AppMessage) update) {
    for (final entry in _messages.entries) {
      final index = entry.value.indexWhere((item) => item.msgId == msgId);
      if (index >= 0) {
        entry.value[index] = update(entry.value[index]);
        return;
      }
    }
  }

  Future<void> refreshChatConversations() async {
    try {
      conversations = await CoreApi.listChatConversations();
      notifyListeners();
    } catch (error) {
      lastError = '$error';
    }
  }

  Future<void> refreshChat() async {
    try {
      await CoreApi.syncChatMessages();
      await refreshChatConversations();
      lastError = null;
    } catch (error) {
      lastError = '$error';
      notifyListeners();
    }
  }

  /// 打开会话：拉本地缓存、标记已读。
  Future<void> openChat(String conversationId) async {
    activeConversationId = conversationId;
    try {
      final loaded = await CoreApi.listChatMessages(
        conversationId: conversationId,
      );
      final merged = <String, AppMessage>{
        for (final item in _messages[conversationId] ?? const <AppMessage>[])
          item.msgId: item,
        for (final item in loaded) item.msgId: item,
      };
      _messages[conversationId] = merged.values.toList()
        ..sort((a, b) => a.seq > 0 && b.seq > 0
            ? a.seq.compareTo(b.seq)
            : a.createdAt.compareTo(b.createdAt));
      await markConversationRead(conversationId);
    } catch (error) {
      lastError = '$error';
    }
    notifyListeners();
  }

  void closeChat() {
    activeConversationId = null;
  }

  Future<void> markConversationRead(String conversationId) async {
    try {
      await CoreApi.markConversationRead(conversationId);
      final list = _messages[conversationId];
      if (list != null) {
        for (var i = 0; i < list.length; i++) {
          list[i] = list[i].copyWith(read: true);
        }
      }
      await refreshChatConversations();
    } catch (error) {
      lastError = '$error';
    }
  }

  /// 向一台桌面设备发送「锁屏」控制消息。
  Future<bool> sendRemoteLock(String deviceId) async {
    final matches = peers.where((item) => item.deviceId == deviceId).toList();
    final peer = matches.isEmpty ? null : matches.first;
    if (peer == null ||
        !peer.online ||
        !peer.isActive ||
        peer.platform == 'android') {
      lastError = '只能对在线电脑发送锁屏指令';
      notifyListeners();
      return false;
    }
    try {
      final message = await CoreApi.sendChatMessage(
        conversationId: dmConversationId(deviceId),
        toDeviceId: deviceId,
        kind: 'control',
        content: 'lock',
      );
      _upsertMessage(message);
      await refreshChatConversations();
      notifyListeners();
      return true;
    } catch (error) {
      lastError = '发送锁屏指令失败：$error';
      notifyListeners();
      return false;
    }
  }

  Future<AppMessage?> sendChatText(String conversationId, String text) async {
    final content = text.trim();
    if (content.isEmpty || identity == null) return null;
    final isGroup = conversationId.startsWith('group:');
    final to = isGroup ? '*' : _peerOfConversation(conversationId);
    if (to == null) {
      lastError = '无法确定私聊对端';
      notifyListeners();
      return null;
    }
    // 整条输入是单个 URL 时按链接发送，允许接收端自动打开。
    final safeUrl = LinkActions.validateSafeUrl(content);
    try {
      final message = safeUrl != null
          ? await CoreApi.sendChatMessage(
              conversationId: conversationId,
              toDeviceId: to,
              kind: 'link',
              content: content,
              url: safeUrl,
              title: _linkTitle(safeUrl),
              openAction: true,
            )
          : await CoreApi.sendChatMessage(
              conversationId: conversationId,
              toDeviceId: to,
              kind: 'text',
              content: content,
            );
      _upsertMessage(message);
      await refreshChatConversations();
      notifyListeners();
      return message;
    } catch (error) {
      lastError = '$error';
      notifyListeners();
      await openChat(conversationId);
      return null;
    }
  }

  Future<void> sendChatAttachmentMessage(
    String conversationId,
    String path, {
    int? ttlHours,
    bool cleanupSource = false,
  }) async {
    final isGroup = conversationId.startsWith('group:');
    final to = isGroup ? '*' : _peerOfConversation(conversationId);
    if (to == null) return;
    try {
      await CoreApi.sendChatAttachment(
        conversationId: conversationId,
        toDeviceId: to,
        localPath: path,
        ttlHours:
            isGroup ? (ttlHours ?? settings.defaultBroadcastTtlHours) : null,
        cleanupSource: cleanupSource,
      );
      if (settings.notificationsEnabled) {
        _notify('正在发送', path.split(Platform.pathSeparator).last);
      }
      notifyListeners();
    } catch (error) {
      lastError = '$error';
      notifyListeners();
    }
  }

  /// 附件是否应因“自动接收”设置而自动下载。
  ///
  /// 实时消息立即处理；离线补拉的历史消息只处理最近 10 分钟的，避免一登录
  /// 就把群里所有历史附件全部下载。
  bool _shouldAutoDownloadChatAttachment(AppMessage message, bool realtime) {
    if (!message.hasAttachment || message.downloaded) return false;
    if (message.downloadStatus == 'downloading') return false;
    if (!settings.shouldAutoAccept(message.fromDeviceId)) return false;
    if (!realtime) {
      final age = DateTime.now().millisecondsSinceEpoch - message.createdAt;
      if (age > 10 * 60 * 1000) return false;
    }
    return _autoDownloadedAttachments.add(message.msgId);
  }

  Future<void> downloadChatAttachmentMessage(AppMessage message) async {
    try {
      final dir = await defaultSaveDir();
      final updated = await CoreApi.downloadChatAttachment(
        msgId: message.msgId,
        saveDir: dir,
      );
      _upsertMessage(updated);
      notifyListeners();
    } catch (error) {
      lastError = '$error';
      _autoDownloadedAttachments.remove(message.msgId);
      notifyListeners();
    }
  }

  Future<void> openChatMessageFile(AppMessage message) async {
    if (message.localPath == null || message.localPath!.isEmpty) return;
    final path = publishedPaths[message.taskId] ?? message.localPath!;
    await FileActions.openFile(path);
  }

  Future<void> revealChatMessageFile(AppMessage message) async {
    if (message.localPath == null || message.localPath!.isEmpty) return;
    final path = publishedPaths[message.taskId] ?? message.localPath!;
    await FileActions.openFolder(path);
  }

  Future<void> openChatLink(AppMessage message) async {
    final safe = LinkActions.validateSafeUrl(message.url);
    if (safe == null) {
      lastError = '链接不安全或格式不正确';
      notifyListeners();
      return;
    }
    final opened = await LinkActions.open(safe);
    if (!opened) {
      lastError = '没有可用的浏览器打开链接';
    }
    notifyListeners();
  }

  /// 手机通过聊天发来的锁屏指令：只接受实时消息，避免离线补拉时一登录
  /// 就被旧指令锁屏；只支持固定的 lock 动作，不接受任意命令。
  Future<void> _maybeHandleRemoteLock(
    AppMessage message, {
    required bool realtime,
  }) async {
    if (!realtime ||
        message.kind != 'control' ||
        message.content.trim() != 'lock') {
      return;
    }
    if (!settings.allowRemoteLock) {
      _notify('远程锁屏已忽略', '本机已关闭“允许同组设备远程锁屏”');
      return;
    }
    if (!Platform.isLinux && !Platform.isWindows) return;
    var ok = false;
    try {
      if (Platform.isLinux) {
        var result = await Process.run('loginctl', <String>['lock-session']);
        ok = result.exitCode == 0;
        if (!ok) {
          result = await Process.run('xdg-screensaver', <String>['lock']);
          ok = result.exitCode == 0;
        }
      } else {
        final result = await Process.run('rundll32.exe', <String>[
          'user32.dll,LockWorkStation',
        ]);
        ok = result.exitCode == 0;
      }
    } catch (_) {
      ok = false;
    }
    _notify(
      ok ? '电脑已锁屏' : '远程锁屏失败',
      '来自 ${_peerName(message.fromDeviceId)}',
    );
  }

  Future<void> _maybeAutoOpenLink(
    AppMessage message, {
    required bool realtime,
  }) async {
    if (!settings.autoOpenLinks &&
        !settings.shouldAutoAccept(message.fromDeviceId)) {
      return;
    }
    if (message.kind != 'link' || !message.openAction || message.autoOpened) {
      return;
    }
    if (message.fromDeviceId == identity?.deviceId) return;
    // 实时消息立即打开；离线补拉只补开最近 5 分钟的，避免一上线弹出一堆旧链接。
    if (!realtime) {
      final age = DateTime.now().millisecondsSinceEpoch - message.createdAt;
      if (age > 5 * 60 * 1000) return;
    }
    final safe = LinkActions.validateSafeUrl(message.url);
    if (safe == null) return;
    if (!await LinkActions.open(safe)) {
      if (settings.notificationsEnabled) {
        _notify('链接需要手动打开', message.url ?? message.content);
      }
      return;
    }
    try {
      await CoreApi.markMessageAutoOpened(message.msgId);
      _updateMessage(
        message.msgId,
        (item) => item.copyWith(autoOpened: true),
      );
      notifyListeners();
    } catch (_) {}
  }

  Future<void> setAutoOpenLinks(bool enabled) async {
    await updateSettings(settings.copyWith(autoOpenLinks: enabled));
  }

  Future<void> setAllowRemoteLock(bool enabled) async {
    await updateSettings(settings.copyWith(allowRemoteLock: enabled));
  }

  String? _peerOfConversation(String conversationId) {
    if (!conversationId.startsWith('dm:')) return null;
    String? fromMessage;
    for (final item in _messages[conversationId] ?? const <AppMessage>[]) {
      if (item.fromDeviceId.isNotEmpty &&
          item.fromDeviceId != identity?.deviceId) {
        fromMessage = item.fromDeviceId;
      }
    }
    if (fromMessage != null) return fromMessage;
    final parts = conversationId.substring(3).split(':');
    if (parts.length != 2) return null;
    final self = identity?.deviceId;
    if (parts[0] == self) return parts[1];
    if (parts[1] == self) return parts[0];
    return null;
  }

  String _linkTitle(String url) {
    final uri = Uri.tryParse(url);
    return uri?.host.isNotEmpty == true ? uri!.host : '链接';
  }

  String _messagePreview(AppMessage message) {
    switch (message.kind) {
      case 'link':
        return message.title ?? message.content;
      case 'image':
        return '[图片] ${message.content}';
      case 'file':
        return '[文件] ${message.content}';
      case 'control':
        return '[远程锁屏指令]';
      default:
        return message.content;
    }
  }
}
