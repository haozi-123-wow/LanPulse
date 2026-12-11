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

  /// 从一段分享文本中提取第一个 http/https 链接。
  ///
  /// 浏览器/资讯类应用经常把标题放在 `EXTRA_SUBJECT`、URL 放在 `EXTRA_TEXT`，
  /// 或把标题和链接拼成多行；这里只取出真正的 URL，避免整段文本被当成
  /// “无法识别”而退化成复制到剪贴板。
  static String? extractFirstUrl(String? raw) {
    final text = raw?.trim();
    if (text == null || text.isEmpty) return null;
    final match = RegExp(
      r'''https?://[^\s<>"'\u0000-\u001F]+''',
      caseSensitive: false,
    ).firstMatch(text);
    if (match == null) return null;
    var candidate = match.group(0)!;
    const trailing = '.,;:!?)]}>';
    while (candidate.isNotEmpty &&
        trailing.contains(candidate[candidate.length - 1])) {
      candidate = candidate.substring(0, candidate.length - 1);
    }
    return validateSafeUrl(candidate);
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
