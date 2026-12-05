import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter_secure_storage/flutter_secure_storage.dart';

/// 身份凭据的安全存储。
///
/// 只持久化 Ed25519 私钥种子、设备 ID、服务端地址与展示名；
/// **DEPLOY_SECRET 绝不落盘**（注册时由用户输入一次性使用）。
class StoredIdentity {
  const StoredIdentity({
    required this.privateKey,
    required this.deviceId,
    required this.serverUrl,
    required this.name,
  });

  final Uint8List privateKey;
  final String deviceId;
  final String serverUrl;
  final String name;
}

class SecureStore {
  static const FlutterSecureStorage _storage = FlutterSecureStorage();

  static const String _keyPrivateKey = 'lanpulse.private_key';
  static const String _keyDeviceId = 'lanpulse.device_id';
  static const String _keyServerUrl = 'lanpulse.server_url';
  static const String _keyName = 'lanpulse.device_name';

  Future<StoredIdentity?> read() async {
    final privateKey = await _storage.read(key: _keyPrivateKey);
    final deviceId = await _storage.read(key: _keyDeviceId);
    final serverUrl = await _storage.read(key: _keyServerUrl);
    if (privateKey == null || deviceId == null || serverUrl == null) {
      return null;
    }
    final name = await _storage.read(key: _keyName) ?? deviceId;
    return StoredIdentity(
      privateKey: Uint8List.fromList(base64Decode(privateKey)),
      deviceId: deviceId,
      serverUrl: serverUrl,
      name: name,
    );
  }

  Future<void> write(StoredIdentity identity) async {
    await _storage.write(
      key: _keyPrivateKey,
      value: base64Encode(identity.privateKey),
    );
    await _storage.write(key: _keyDeviceId, value: identity.deviceId);
    await _storage.write(key: _keyServerUrl, value: identity.serverUrl);
    await _storage.write(key: _keyName, value: identity.name);
  }
}
