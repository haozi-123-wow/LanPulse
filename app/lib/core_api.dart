/// Rust 核心库桥接的唯一入口。
///
/// 依赖 `flutter_rust_bridge_codegen generate` 生成的 `lib/src/rust/*`。
library;

import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'models.dart';
import 'src/rust/api.dart' as rust;
import 'src/rust/frb_generated.dart' show RustLib;
import 'src/rust/models.dart' as rust_models;

class CoreApi {
  static bool _initialized = false;
  static StreamSubscription<String>? _eventSubscription;

  static Future<void> ensureInitialized() async {
    if (_initialized) return;
    await RustLib.init();
    _initialized = true;
  }

  static AppIdentity _identity(rust_models.IdentityInfo info) => AppIdentity(
        deviceId: info.deviceId,
        groupId: info.groupId,
        name: info.name,
        platform: info.platform,
        pubkey: info.pubkey,
        certFp: info.certFp,
        serverUrl: info.serverUrl,
        rosterVersion: info.rosterVersion.toInt(),
        status: info.status,
      );

  static AppPeer _peer(rust_models.PeerDevice peer) => AppPeer(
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
      config: rust_models.CoreInitConfig(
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

  static Future<AppIdentity> fetchIdentity() async {
    final info = await rust.identityInfo();
    return _identity(info);
  }

  static Future<AppIdentity> registerDevice(String deploySecret) async {
    final info = await rust.registerDevice(
      request: rust_models.RegisterRequest(deploySecret: deploySecret),
    );
    return _identity(info);
  }

  /// 登录已有设备：向服务端证明私钥，取回分组与名册。
  static Future<AppIdentity> login() async {
    final info = await rust.login();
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

  static Future<void> triggerLanDiscovery() => rust.triggerLanDiscovery();

  static Future<List<AppRoute>> getPeerRoutes() async {
    final routes = await rust.getPeerRoutes();
    return routes
        .map((route) => AppRoute(
              deviceId: route.deviceId,
              mode: route.mode,
              rttMs: route.rttMs,
              ip: route.ip,
              port: route.port,
            ))
        .toList(growable: false);
  }

  static Future<void> revokeDevice(String deviceId) =>
      rust.revokeDevice(deviceId: deviceId);

  static AppTransfer _transfer(rust_models.TransferTaskInfo task) =>
      AppTransfer(
        taskId: task.taskId,
        direction: task.direction,
        peerDeviceId: task.peerDeviceId,
        fileName: task.fileName,
        fileSize: task.fileSize.toInt(),
        doneBytes: task.doneBytes.toInt(),
        status: task.status,
        localPath: task.localPath,
        errorMessage: task.errorMessage,
        transport: task.transport,
        fileSha256: task.fileSha256,
        createdAt: task.createdAt.toInt(),
      );

  static Future<AppTransfer> sendFile({
    required String toDeviceId,
    required String localPath,
    bool cleanupSource = false,
  }) async {
    final task = await rust.sendFile(
      toDeviceId: toDeviceId,
      localPath: localPath,
      cleanupSource: cleanupSource,
    );
    return _transfer(task);
  }

  static Future<AppTransfer> sendBroadcastFile({
    required String localPath,
    required int ttlHours,
    bool cleanupSource = false,
  }) async {
    final task = await rust.sendBroadcastFile(
      localPath: localPath,
      ttlHours: ttlHours,
      cleanupSource: cleanupSource,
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
    _eventSubscription?.cancel();
    _eventSubscription = rust.subscribeEvents().listen((String raw) {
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
  // ---------- 聊天 ----------

  static Map<String, dynamic> _parseMeta(String raw) {
    try {
      final decoded = jsonDecode(raw);
      if (decoded is Map) return Map<String, dynamic>.from(decoded);
    } catch (_) {}
    return const <String, dynamic>{};
  }

  static AppMessage _message(rust_models.ChatMessageInfo info) => AppMessage(
        msgId: info.msgId,
        seq: info.seq.toInt(),
        conversationId: info.conversationId,
        fromDeviceId: info.fromDeviceId,
        toDeviceId: info.toDeviceId,
        kind: info.kind,
        content: info.content,
        url: info.url,
        title: info.title,
        openAction: info.openAction,
        taskId: info.taskId,
        meta: _parseMeta(info.metaJson),
        localPath: info.localPath,
        downloadStatus: info.downloadStatus,
        status: info.status,
        autoOpened: info.autoOpened,
        createdAt: info.createdAt.toInt(),
        read: info.read,
        errorMessage: info.errorMessage,
      );

  static Future<int> syncChatMessages() => rust.syncChatMessages();

  static Future<AppMessage> sendChatMessage({
    required String conversationId,
    required String toDeviceId,
    required String kind,
    required String content,
    String? url,
    String? title,
    bool openAction = false,
  }) async =>
      _message(await rust.sendChatMessage(
        conversationId: conversationId,
        toDeviceId: toDeviceId,
        kind: kind,
        content: content,
        url: url,
        title: title,
        openAction: openAction,
      ));

  static Future<void> sendChatAttachment({
    required String conversationId,
    required String toDeviceId,
    required String localPath,
    int? ttlHours,
    bool cleanupSource = false,
  }) async {
    await rust.sendChatAttachment(
      conversationId: conversationId,
      toDeviceId: toDeviceId,
      localPath: localPath,
      ttlHours: ttlHours,
      cleanupSource: cleanupSource,
    );
  }

  static Future<AppMessage> downloadChatAttachment({
    required String msgId,
    required String saveDir,
  }) async =>
      _message(
          await rust.downloadChatAttachment(msgId: msgId, saveDir: saveDir));

  static Future<List<AppConversation>> listChatConversations() async {
    final rows = await rust.listChatConversations();
    return rows
        .map((item) => AppConversation(
              conversationId: item.conversationId,
              isGroup: item.isGroup,
              peerDeviceId: item.peerDeviceId,
              title: item.title,
              unreadCount: item.unreadCount,
              lastMessage:
                  item.lastMessage == null ? null : _message(item.lastMessage!),
              updatedAt: item.updatedAt.toInt(),
            ))
        .toList(growable: false);
  }

  static Future<List<AppMessage>> listChatMessages({
    required String conversationId,
    int limit = 100,
    int beforeSeq = 0,
  }) async {
    final rows = await rust.listChatMessages(
      conversationId: conversationId,
      limit: limit,
      beforeSeq: BigInt.from(beforeSeq),
    );
    return rows.map(_message).toList(growable: false);
  }

  static Future<void> markConversationRead(String conversationId) =>
      rust.markConversationRead(conversationId: conversationId);

  static Future<void> markMessageAutoOpened(String msgId) =>
      rust.markMessageAutoOpened(msgId: msgId);
}
