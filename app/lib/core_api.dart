/// Rust 核心库桥接的唯一入口。
///
/// 依赖 `flutter_rust_bridge_codegen generate` 生成的 `lib/src/rust/*`。
/// 这一步需要 Flutter SDK；当前环境未安装，因此本文件按 FRB v2 的常规生成签名编写，
/// 首次在装有 Flutter 的机器上生成后，如果字段/参数名有差异，只需调整本文件。
library;

import 'dart:convert';
import 'dart:typed_data';

import 'models.dart';
import 'src/rust/api.dart' as rust;
import 'src/rust/frb_generated.dart' show RustLib;

class CoreApi {
  static bool _initialized = false;

  static Future<void> ensureInitialized() async {
    if (_initialized) return;
    await RustLib.init();
    _initialized = true;
  }

  static AppIdentity _identity(rust.IdentityInfo info) => AppIdentity(
        deviceId: info.deviceId,
        groupId: info.groupId,
        name: info.name,
        platform: info.platform,
        pubkey: info.pubkey,
        certFp: info.certFp,
        serverUrl: info.serverUrl,
        rosterVersion: info.rosterVersion,
        status: info.status,
      );

  static AppPeer _peer(rust.PeerDevice peer) => AppPeer(
        deviceId: peer.deviceId,
        name: peer.name,
        platform: peer.platform,
        status: peer.status,
        online: false,
        capabilities: peer.capabilities,
      );

  static Future<AppIdentity> initCore({
    required String dataDir,
    required String serverUrl,
    required String deviceId,
    required String name,
    required String platform,
    required Uint8List privateKey,
  }) async {
    final info = await rust.initCore(
      config: rust.CoreInitConfig(
        dataDir: dataDir,
        serverUrl: serverUrl,
        deviceId: deviceId,
        name: name,
        platform: platform,
        privateKey: privateKey,
      ),
    );
    return _identity(info);
  }

  static Future<AppIdentity> registerDevice(String deploySecret) async {
    final info = await rust.registerDevice(
      request: rust.RegisterRequest(deploySecret: deploySecret),
    );
    return _identity(info);
  }

  static Future<void> connectWs() => rust.connectWs();

  static Future<void> disconnectWs() => rust.disconnectWs();

  static Future<List<AppPeer>> syncRoster() async {
    final peers = await rust.syncRoster();
    return peers.map(_peer).toList(growable: false);
  }

  static Future<List<AppPeer>> listLocalPeers() async {
    final peers = await rust.listLocalPeers();
    return peers.map(_peer).toList(growable: false);
  }

  static Future<void> revokeDevice(String deviceId) =>
      rust.revokeDevice(deviceId: deviceId);

  /// 事件以 JSON 字符串跨桥（kind 字段区分），详见 core/src/api/mod.rs。
  static void subscribe(void Function(Map<String, dynamic> event) onEvent) {
    rust.subscribeEvents(callback: (String raw) {
      onEvent(parseEvent(raw));
    });
  }

  static Map<String, dynamic> parseEvent(String raw) {
    try {
      final decoded = jsonDecode(raw);
      if (decoded is Map<String, dynamic>) return decoded;
    } catch (_) {
      // 忽略无法解析的事件帧
    }
    return const {'kind': 'unknown'};
  }
}
