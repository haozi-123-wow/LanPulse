import 'dart:io';

import 'package:flutter/services.dart';

/// 系统通知：Linux 使用 notify-send，Windows 使用 PowerShell Toast，
/// Android 通过 MethodChannel 调用原生 NotificationManager。
///
/// 任何平台失败时调用 [fallback]（通常是 App 内 SnackBar），不抛异常。
class NotificationService {
  static const MethodChannel _channel = MethodChannel('lanpulse/notify');

  /// 用户关闭通知时置 false。
  static bool enabled = true;

  /// 平台通知不可用时的兜底。
  static void Function(String title, String body)? fallback;

  static Future<void> show(String title, String body) async {
    if (!enabled) return;
    try {
      if (Platform.isLinux) {
        var sent = false;
        try {
          final result = await Process.run('notify-send', <String>[
            '-a',
            'LanPulse',
            '-h',
            'string:x-canonical-private-synchronous:lanpulse',
            title,
            body,
          ]);
          sent = result.exitCode == 0;
        } on ProcessException {
          sent = false;
        }
        if (!sent) {
          await _showLinuxDbus(title, body);
        }
      } else if (Platform.isWindows) {
        await _showWindows(title, body);
      } else if (Platform.isAndroid) {
        await _channel.invokeMethod<void>('show', <String, String>{
          'title': title,
          'body': body,
        });
      }
    } catch (_) {
      fallback?.call(title, body);
    }
  }

  /// 链接通知：Android 点击直接用浏览器打开；其余平台退化为普通通知。
  static Future<void> showLink(String title, String body, String url) async {
    if (!enabled) return;
    if (!Platform.isAndroid) {
      await show(title, body);
      return;
    }
    try {
      await _channel.invokeMethod<void>('showLink', <String, String>{
        'title': title,
        'body': body,
        'url': url,
      });
    } catch (_) {
      fallback?.call(title, body);
    }
  }

  /// Android 13+ 需要运行时通知权限（由原生侧请求）。
  static Future<void> requestPermission() async {
    if (!Platform.isAndroid) return;
    try {
      await _channel.invokeMethod<void>('requestPermission');
    } catch (_) {
      // 老系统或原生侧未实现时忽略。
    }
  }

  /// 没有 notify-send 时直接走桌面通知 DBus（GNOME/KDE 都实现了该接口）。
  static Future<void> _showLinuxDbus(String title, String body) async {
    final result = await Process.run('gdbus', <String>[
      'call',
      '--session',
      '--dest',
      'org.freedesktop.Notifications',
      '--object-path',
      '/org/freedesktop/Notifications',
      '--method',
      'org.freedesktop.Notifications.Notify',
      'LanPulse',
      'uint32 0',
      '',
      title,
      body,
      '[]',
      '{}',
      '5000',
    ]);
    if (result.exitCode != 0) {
      throw NotificationUnavailable('桌面通知 DBus 不可用');
    }
  }

  static Future<void> _showWindows(String title, String body) async {
    const script = r'''
[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] > $null
$template = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02)
$texts = $template.GetElementsByTagName('text')
$null = $texts.Item(0).AppendChild($template.CreateTextNode($env:LANPULSE_TOAST_TITLE))
$null = $texts.Item(1).AppendChild($template.CreateTextNode($env:LANPULSE_TOAST_BODY))
$toast = [Windows.UI.Notifications.ToastNotification]::new($template)
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('LanPulse').Show($toast)
''';
    final result = await Process.run(
      'powershell',
      const <String>['-NoProfile', '-NonInteractive', '-Command', script],
      environment: <String, String>{
        'LANPULSE_TOAST_TITLE': title,
        'LANPULSE_TOAST_BODY': body,
      },
    );
    if (result.exitCode != 0) {
      throw NotificationUnavailable('PowerShell Toast 失败');
    }
  }
}

class NotificationUnavailable implements Exception {
  NotificationUnavailable(this.message);
  final String message;

  @override
  String toString() => message;
}
