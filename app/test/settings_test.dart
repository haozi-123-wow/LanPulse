import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:lanpulse_app/settings.dart';

void main() {
  test('设置可持久化并往返解析', () async {
    final dir = await Directory.systemTemp.createTemp('lanpulse-settings-');
    addTearDown(() => dir.delete(recursive: true));
    final store = SettingsStore(dir.path);
    final settings = const AppSettings(
      defaultSendDeviceId: 'linux-abc',
      autoAcceptAll: false,
      autoAcceptPeers: <String>['android-1'],
      notificationsEnabled: false,
    );
    await store.save(settings);
    final loaded = await store.load();
    expect(loaded.defaultSendDeviceId, 'linux-abc');
    expect(loaded.autoAcceptAll, isFalse);
    expect(loaded.autoAcceptPeers, <String>['android-1']);
    expect(loaded.notificationsEnabled, isFalse);
  });

  test('自动接收匹配全局与单设备白名单', () {
    const none = AppSettings();
    expect(none.shouldAutoAccept('x'), isFalse);
    const all = AppSettings(autoAcceptAll: true);
    expect(all.shouldAutoAccept('x'), isTrue);
    const peer = AppSettings(autoAcceptPeers: <String>['x']);
    expect(peer.shouldAutoAccept('x'), isTrue);
    expect(peer.shouldAutoAccept('y'), isFalse);
  });
}
