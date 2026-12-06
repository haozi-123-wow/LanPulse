import 'dart:io';

import 'package:flutter/services.dart';

/// 打开已接收文件 / 定位到文件所在目录。
///
/// Android 上接收完成后文件会发布到系统下载目录或用户选择的 SAF 目录，
/// 这里保存的是 content:// URI；桌面端是普通绝对路径。
class FileActions {
  static const MethodChannel _android =
      MethodChannel('lanpulse/files');

  static Future<void> openFile(String pathOrUri) async {
    if (pathOrUri.isEmpty) return;
    if (Platform.isAndroid) {
      await _android.invokeMethod<void>('openFile', <String, Object>{
        'uri': pathOrUri,
      });
      return;
    }
    if (Platform.isWindows) {
      await Process.start('cmd', <String>['/c', 'start', '', pathOrUri]);
      return;
    }
    await Process.start('xdg-open', <String>[pathOrUri]);
  }

  static Future<void> openFolder(String pathOrUri) async {
    if (pathOrUri.isEmpty) return;
    if (Platform.isAndroid) {
      await _android.invokeMethod<void>('openFolder', <String, Object>{
        'uri': pathOrUri,
      });
      return;
    }
    if (Platform.isWindows) {
      await Process.start('explorer.exe', <String>['/select,', pathOrUri]);
      return;
    }
    final file = File(pathOrUri);
    final folder = file.existsSync()
        ? file.parent.path
        : (Directory(pathOrUri).existsSync()
            ? pathOrUri
            : File(pathOrUri).parent.path);
    await Process.start('xdg-open', <String>[folder]);
  }
}
