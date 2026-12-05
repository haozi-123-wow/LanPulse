import 'dart:io';

/// 桌面右键菜单的一键安装/卸载（全部写入当前用户目录，无需 sudo）。
class ShortcutInstaller {
  static String? get _home => Platform.environment['HOME'];

  static Future<String> install() async {
    if (Platform.isLinux) return _installLinux();
    if (Platform.isWindows) return _installWindows();
    return '当前平台暂不支持右键菜单';
  }

  static Future<String> uninstall() async {
    final removed = <String>[];
    for (final path in _linuxFiles.keys) {
      final file = File(path);
      if (file.existsSync()) {
        file.deleteSync();
        removed.add(path);
      }
    }
    if (Platform.isWindows) {
      Process.runSync('reg', [
        'delete',
        r'HKCU\Software\Classes\*\shell\LanPulseSend',
        '/f',
      ]);
      removed.add('HKCU\\Software\\Classes\\*\\shell\\LanPulseSend');
    }
    return removed.isEmpty ? '没有需要卸载的菜单' : '已卸载 ${removed.length} 项';
  }

  static Future<String> _installLinux() async {
    final home = _home;
    if (home == null) return '无法确定 HOME 目录';
    var written = 0;
    for (final entry in _linuxFiles.entries) {
      final file = File(entry.key);
      await file.parent.create(recursive: true);
      await file.writeAsString(entry.value);
      if (entry.key.endsWith('.py') || !entry.key.endsWith('.desktop')) {
        Process.runSync('chmod', ['755', entry.key]);
      }
      written++;
    }
    return '已写入 $written 个文件管理器菜单（GNOME/KDE/XFCE/Nemo）';
  }

  static String _installWindows() {
    final exe = Platform.resolvedExecutable;
    final result = Process.runSync('reg', [
      'add',
      r'HKCU\Software\Classes\*\shell\LanPulseSend',
      '/ve',
      '/d',
      '通过 LanPulse 发送',
      '/f',
    ]);
    if (result.exitCode != 0) return '注册表写入失败：${result.stderr}';
    Process.runSync('reg', [
      'add',
      r'HKCU\Software\Classes\*\shell\LanPulseSend\command',
      '/ve',
      '/d',
      '"$exe" --send "%1"',
      '/f',
    ]);
    return '已注册 Windows 经典右键菜单';
  }

  static Map<String, String> get _linuxFiles {
    final home = _home ?? '';
    return {
      '$home/.local/share/nautilus-python/extensions/lanpulse_send.py': '''
from gi.repository import Nautilus, GObject
import subprocess

class LanPulseSendExtension(GObject.GObject, Nautilus.MenuProvider):
    def _send(self, menu, files):
        paths = [f.get_location().get_path() for f in files if f.get_location()]
        subprocess.Popen(["lanpulse", "--send", *paths])

    def get_file_items(self, *args):
        files = args[-1]
        item = Nautilus.MenuItem(name="LanPulse::Send", label="通过 LanPulse 发送")
        item.connect("activate", self._send, files)
        return [item]
''',
      '$home/.local/share/nautilus/scripts/通过LanPulse发送': '''#!/bin/sh
# Nautilus 零依赖降级：右键 → 脚本。
IFS='
'
lanpulse --send \$NAUTILUS_SCRIPT_SELECTED_FILE_PATHS
''',
      '$home/.local/share/kio/servicemenus/lanpulse-send.desktop': '''
[Desktop Entry]
Type=Service
ServiceTypes=KonqPopupMenu/Plugin
MimeType=application/octet-stream;all/allfiles;
Actions=LanPulseSend
X-KDE-Priority=TopLevel

[Desktop Action LanPulseSend]
Name=通过 LanPulse 发送
Exec=lanpulse --send %F
''',
      '$home/.config/Thunar/uca.xml': '''
<?xml version="1.0" encoding="UTF-8"?>
<actions>
  <action>
    <icon>send-to</icon>
    <name>通过 LanPulse 发送</name>
    <command>lanpulse --send %F</command>
    <patterns>*</patterns>
    <directories/>
    <audio-files/>
    <image-files/>
    <other-files/>
    <text-files/>
    <video-files/>
  </action>
</actions>
''',
      '$home/.local/share/nemo/actions/lanpulse-send.nemo_action': '''
[Nemo Action]
Name=通过 LanPulse 发送
Comment=发送到同组的其他设备
Exec=lanpulse --send %F
Selection=notnone
Extensions=any
''',
    };
  }
}
