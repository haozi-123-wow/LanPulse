import 'dart:async';
import 'dart:io';
import 'dart:math';
import 'dart:typed_data';

import 'package:flutter/foundation.dart';
import 'package:path_provider/path_provider.dart';

import 'core_api.dart';
import 'models.dart';
import 'secure_store.dart';

/// 应用级状态：身份、名册、在线集合、连接状态。
class AppState extends ChangeNotifier {
  final SecureStore _store = SecureStore();

  AppIdentity? identity;
  List<AppPeer> peers = const [];
  final Set<String> _online = <String>{};

  String connection = 'disconnected';
  String? lastError;
  bool busy = false;
  bool bootstrapped = false;

  bool _listening = false;
  bool _refuseReconnect = false;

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
      final stored = await _store.read();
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
      if (identity!.isActive) {
        await CoreApi.connectWs();
        await refresh();
      }
    } catch (error) {
      lastError = '$error';
    } finally {
      bootstrapped = true;
      notifyListeners();
    }
  }

  /// 首次注册：生成私钥 → 安全存储 → 初始化核心 → 服务端注册 → 建立 WSS。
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
      final random = Random.secure();
      final privateKey = Uint8List.fromList(
        List<int>.generate(32, (_) => random.nextInt(256)),
      );
      final hex = List<String>.generate(
        8,
        (_) => random.nextInt(256).toRadixString(16).padLeft(2, '0'),
      ).join();
      final deviceId = '${platform}-$hex';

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
      _listen();
      identity = await CoreApi.registerDevice(deploySecret);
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

  Future<void> refresh() async {
    try {
      await CoreApi.syncRoster();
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
