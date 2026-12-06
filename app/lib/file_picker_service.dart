import 'dart:io';

import 'package:flutter/services.dart';

/// 三端系统文件选择器。
///
/// - Linux：zenity / kdialog
/// - Windows：PowerShell 的 WinForms OpenFileDialog
/// - Android：原生 ACTION_OPEN_DOCUMENT（由 MainActivity 复制到缓存）
class FilePickerService {
  static const MethodChannel _androidChannel = MethodChannel('lanpulse/files');

  static Future<List<String>> pickFiles({bool allowMultiple = true}) async {
    if (Platform.isLinux) return _pickLinux(allowMultiple: allowMultiple);
    if (Platform.isWindows) return _pickWindows(allowMultiple: allowMultiple);
    if (Platform.isAndroid) {
      final result = await _androidChannel
          .invokeListMethod<String>('pickFiles', <String, Object>{
        'multiple': allowMultiple,
      });
      return result ?? const <String>[];
    }
    throw FilePickerUnavailable('当前平台不支持系统文件选择器');
  }

  static Future<List<String>> _pickLinux({required bool allowMultiple}) async {
    final zenity = await _which('zenity');
    if (zenity != null) {
      final args = <String>[
        '--file-selection',
        '--title=选择要发送的文件',
        '--separator=\n',
        if (allowMultiple) '--multiple',
      ];
      final result = await Process.run(zenity, args);
      if (result.exitCode != 0) return const <String>[];
      return _splitOutput(result.stdout as String);
    }

    final kdialog = await _which('kdialog');
    if (kdialog != null) {
      final args = <String>[
        '--title',
        '选择要发送的文件',
        '--getopenfilename',
        Directory.current.path,
        '--separate-output',
        if (allowMultiple) '--multiple',
        if (allowMultiple) '--multiple',
      ];
      final result = await Process.run(kdialog, args);
      if (result.exitCode != 0) return const <String>[];
      return _splitOutput(result.stdout as String);
    }

    throw FilePickerUnavailable('未找到 zenity 或 kdialog，请手动输入文件路径');
  }

  static Future<List<String>> _pickWindows({
    required bool allowMultiple,
  }) async {
    final script = r'''
Add-Type -AssemblyName System.Windows.Forms
$dialog = New-Object System.Windows.Forms.OpenFileDialog
$dialog.Title = '选择要发送的文件'
$dialog.Multiselect = $true
$dialog.CheckFileExists = $true
if ($dialog.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {
  $dialog.FileNames | ForEach-Object { Write-Output $_ }
}
''';
    final result = await Process.run(
      'powershell',
      <String>['-NoProfile', '-NonInteractive', '-STA', '-Command', script],
    );
    if (result.exitCode != 0) {
      throw FilePickerUnavailable('系统文件选择器打开失败');
    }
    return _splitOutput(result.stdout as String);
  }

  static List<String> _splitOutput(String stdout) {
    return stdout
        .split(RegExp(r'\r?\n'))
        .map((line) => line.trim())
        .where((line) => line.isNotEmpty)
        .toList(growable: false);
  }

  static Future<String?> _which(String executable) async {
    try {
      final result = await Process.run('which', <String>[executable]);
      if (result.exitCode != 0) return null;
      final path = (result.stdout as String).trim();
      return path.isEmpty ? null : path;
    } catch (_) {
      return null;
    }
  }
}

class FilePickerUnavailable implements Exception {
  FilePickerUnavailable(this.message);
  final String message;

  @override
  String toString() => message;
}
