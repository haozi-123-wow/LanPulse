/// 链接校验与安全打开。
///
/// 仅允许 http/https；控制字符、超长、缺 host 一律拒绝，避免把
/// `javascript:` / `file:` / `data:` 交给系统协议处理器。
library;

import 'dart:io';

import 'package:flutter/services.dart';

class LinkActions {
  static final RegExp _control = RegExp(r'[\u0000-\u001F\u007F]');

  /// 返回规范化 URL；不安全时返回 null。
  static String? validateSafeUrl(String? raw) {
    final text = raw?.trim();
    if (text == null || text.isEmpty) return null;
    if (text.length > 4096) return null;
    if (_control.hasMatch(text)) return null;
    final uri = Uri.tryParse(text);
    if (uri == null) return null;
    if (uri.scheme != 'http' && uri.scheme != 'https') return null;
    if (!uri.hasAuthority || uri.host.isEmpty) return null;
    return uri.toString();
  }

  /// 用系统默认浏览器/协议处理器打开。返回 false 表示未打开。
  static Future<bool> open(String url) async {
    final safe = validateSafeUrl(url);
    if (safe == null) return false;
    try {
      if (Platform.isAndroid) {
        await const MethodChannel('lanpulse/link')
            .invokeMethod('open', {'url': safe});
        return true;
      }
      if (Platform.isWindows) {
        // 不拼接 cmd /c start：参数经 run 直接传给系统，避免 shell 注入。
        final code = await Process.run(
          'rundll32.exe',
          ['url.dll,FileProtocolHandler', safe],
          runInShell: false,
        );
        return code.exitCode == 0;
      }
      final code = await Process.run('xdg-open', [safe], runInShell: false);
      return code.exitCode == 0;
    } catch (_) {
      return false;
    }
  }
}
