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

  static AppTransfer _transfer(rust.TransferTaskInfo task) => AppTransfer(
        taskId: task.taskId,
        direction: task.direction,
        peerDeviceId: task.peerDeviceId,
        fileName: task.fileName,
        fileSize: task.fileSize,
        doneBytes: task.doneBytes,
        status: task.status,
        localPath: task.localPath,
        errorMessage: task.errorMessage,
        transport: task.transport,
        fileSha256: task.fileSha256,
        createdAt: task.createdAt,
      );

  static Future<AppTransfer> sendFile({
    required String toDeviceId,
    required String localPath,
    bool cleanupSource = false,
  }) async {
    final task = await rust.sendFile(
      toDeviceId: toDeviceId,
      localPath: localPath,
      cleanupSource: cleanupSource ? 1 : 0,
    );
    return _transfer(task);
  }

  static Future<AppTransfer> acceptFile({
    required String taskId,
    required String saveDir,
  }) async {
    final task = await rust.acceptFile(taskId: taskId, saveDir: saveDir);
    return _transfer(task);
  }

  static Future<void> pauseTransfer(String taskId) =>
      rust.pauseTransfer(taskId: taskId);

  static Future<void> resumeTransfer(String taskId) =>
      rust.resumeTransfer(taskId: taskId);

  static Future<void> cancelTransfer(String taskId) =>
      rust.cancelTransfer(taskId: taskId);

  static Future<List<AppTransfer>> syncIncomingTransfers() async {
    final tasks = await rust.syncIncomingTransfers();
    return tasks.map(_transfer).toList(growable: false);
  }

  static Future<List<AppTransfer>> listTransfers() async {
    final tasks = await rust.listTransfers();
    return tasks.map(_transfer).toList(growable: false);
  }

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
