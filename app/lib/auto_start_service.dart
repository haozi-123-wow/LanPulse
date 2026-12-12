import 'dart:io';

import 'package:flutter/services.dart';

/// 开机自启。
///
/// - Linux：写入 `~/.config/autostart/lanpulse.desktop`；
/// - Windows：写 HKCU Run 注册表项；
/// - Android：切换 BootReceiver 组件是否启用（厂商自启动权限另有系统设置）。
class AutoStartService {
  static const MethodChannel _android = MethodChannel('lanpulse/files');

  static Future<void> setEnabled(bool enabled) async {
    if (Platform.isLinux) return _setLinux(enabled);
    if (Platform.isWindows) return _setWindows(enabled);
    if (Platform.isAndroid) {
      await _android.invokeMethod<void>('setAutoStart', <String, Object>{
        'enabled': enabled,
      });
      return;
    }
  }

  static Future<void> _setLinux(bool enabled) async {
    final home = Platform.environment['HOME'];
    if (home == null || home.isEmpty) return;
    final dir = Directory('$home/.config/autostart');
    final file = File('${dir.path}/lanpulse.desktop');
    if (!enabled) {
      if (await file.exists()) await file.delete();
      return;
    }
    await dir.create(recursive: true);
    final exe = Platform.resolvedExecutable.replaceAll('"', r'\"');
    final content = '''[Desktop Entry]
Type=Application
Name=LanPulse
Comment=局域网文件互传
Exec="$exe" --autostart
Terminal=false
X-GNOME-Autostart-enabled=true
''';
    // 不要每次启动都原地覆写：writeAsString 会先截断文件，若进程在写入前
    // 被安全存储/桌面环境卡住，就会留下 0 字节的 autostart 文件，下次登录
    // 直接被 GNOME 跳过。内容已一致时不动，变更时写临时文件再原子 rename。
    if (await file.exists() && await file.readAsString() == content) {
      return;
    }
    // 临时文件名带进程号，避免两个实例同时写同一个临时文件互相截断。
    final temp = File('${file.path}.$pid.tmp');
    try {
      await temp.writeAsString(content, flush: true);
      await temp.rename(file.path);
    } finally {
      if (await temp.exists()) {
        try {
          await temp.delete();
        } catch (_) {}
      }
    }
    if (!await file.exists() || await file.readAsString() != content) {
      throw StateError('写入自启动文件失败：${file.path}');
    }
  }

  static Future<void> _setWindows(bool enabled) async {
    const key = r'HKCU\Software\Microsoft\Windows\CurrentVersion\Run';
    if (!enabled) {
      await Process.run('reg', <String>['delete', key, '/v', 'LanPulse', '/f']);
      return;
    }
    final exe = Platform.resolvedExecutable;
    await Process.run('reg', <String>[
      'add',
      key,
      '/v',
      'LanPulse',
      '/t',
      'REG_SZ',
      '/d',
      '"$exe" --autostart',
      '/f',
    ]);
  }
}
