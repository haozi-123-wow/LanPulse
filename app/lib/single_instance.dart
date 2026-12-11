import 'dart:async';
import 'dart:convert';
import 'dart:io';

/// 桌面端单实例 IPC：`lanpulse --send <path...>` 转发到已运行的主进程。
///
/// Linux 使用 Unix Domain Socket（$XDG_RUNTIME_DIR/lanpulse.sock，回退
/// /tmp/lanpulse-$UID.sock）；Windows 使用 127.0.0.1 上的随机端口，
/// 端口号写入 %LOCALAPPDATA%\LanPulse\ipc-port（Dart 无原生 Named Pipe 支持，
/// 以本地回环端口作为等价实现，见 README 的说明）。
class SingleInstance {
  static Future<bool> tryForward(List<String> files,
      {bool show = false}) async {
    if (files.isEmpty && !show) return false;
    final payload = jsonEncode({'files': files, 'show': show});

    if (Platform.isLinux) {
      final candidates = <String>[
        if (_activeLinuxSocket != null) _activeLinuxSocket!,
        ..._linuxSocketPaths(),
      ];
      for (final socketPath in candidates.toSet()) {
        _log('try connect $socketPath');
        try {
          final socket = await Socket.connect(
            InternetAddress(socketPath, type: InternetAddressType.unix),
            0,
            timeout: const Duration(milliseconds: 300),
          );
          socket.write(payload);
          await socket.flush();
          await socket.close();
          _log('forwarded via $socketPath');
          return true;
        } catch (error) {
          _log('connect failed $socketPath: $error');
          // 尝试下一个候选路径。
        }
      }
      return false;
    }

    if (Platform.isWindows) {
      try {
        final port = await _readWindowsPort();
        if (port == null) return false;
        final socket = await Socket.connect(
          InternetAddress.loopbackIPv4,
          port,
          timeout: const Duration(milliseconds: 300),
        );
        socket.write(payload);
        await socket.flush();
        await socket.close();
        return true;
      } catch (_) {
        return false;
      }
    }
    return false;
  }

  /// 主进程监听；300ms 滑动窗口把多选右键的多次启动聚合成一个批次。
  static Future<ServerSocket> listen(
    void Function(List<String> files) onBatch, {
    void Function()? onShow,
  }) async {
    final buffer = <String>[];
    Timer? debounce;
    void accept(List<String> files) {
      buffer.addAll(files.where((path) => path.isNotEmpty));
      debounce?.cancel();
      debounce = Timer(const Duration(milliseconds: 300), () {
        if (buffer.isEmpty) return;
        final batch = List<String>.from(buffer);
        buffer.clear();
        onBatch(batch);
      });
    }

    if (Platform.isLinux) {
      Object? lastError;
      for (final socketPath in _linuxSocketPaths()) {
        try {
          final file = File(socketPath);
          if (file.existsSync()) {
            try {
              file.deleteSync();
            } catch (_) {
              // 目录只读（例如容器里的 /run/user）时换下一个候选路径。
            }
          }
          final server = await ServerSocket.bind(
            InternetAddress(socketPath, type: InternetAddressType.unix),
            0,
          );
          _activeLinuxSocket = socketPath;
          _log('listening at $socketPath');
          // Unix socket 文件权限由 umask 决定，显式收紧到 0600。
          Process.runSync('chmod', ['600', socketPath]);
          server.listen((socket) => _readSocket(socket, accept, onShow));
          return server;
        } catch (error) {
          lastError = error;
        }
      }
      throw StateError('无法创建单实例 IPC 套接字：$lastError');
    }

    final server = await ServerSocket.bind(InternetAddress.loopbackIPv4, 0);
    await _writeWindowsPort(server.port);
    server.listen((socket) => _readSocket(socket, accept, onShow));
    return server;
  }

  static void _readSocket(
    Socket socket,
    void Function(List<String>) accept,
    void Function()? onShow,
  ) {
    final chunks = <int>[];
    socket.listen(
      chunks.addAll,
      onDone: () {
        try {
          final decoded = jsonDecode(utf8.decode(chunks));
          if (decoded is Map && decoded['show'] == true) {
            onShow?.call();
          }
          if (decoded is Map && decoded['files'] is List) {
            accept(
              (decoded['files'] as List)
                  .whereType<String>()
                  .map((path) => path)
                  .toList(),
            );
          }
        } catch (_) {
          // 忽略损坏的 IPC 消息。
        }
      },
      onError: (_) => socket.destroy(),
      cancelOnError: true,
    );
  }

  static String? _activeLinuxSocket;

  static List<String> _linuxSocketPaths() {
    final runtime = Platform.environment['XDG_RUNTIME_DIR'];
    final uid = _uid();
    final primary = runtime == null || runtime.isEmpty
        ? '/tmp/lanpulse-$uid.sock'
        : '$runtime/lanpulse.sock';
    final fallback = '/tmp/lanpulse-$uid.sock';
    return <String>[primary, fallback];
  }

  static String _uid() {
    try {
      return Process.runSync('id', ['-u']).stdout.toString().trim();
    } catch (_) {
      return '0';
    }
  }

  static String? get _windowsPortFile {
    final local = Platform.environment['LOCALAPPDATA'];
    if (local == null) return null;
    return '$local${Platform.pathSeparator}LanPulse${Platform.pathSeparator}ipc-port';
  }

  static Future<int?> _readWindowsPort() async {
    final path = _windowsPortFile;
    if (path == null) return null;
    final file = File(path);
    if (!file.existsSync()) return null;
    final parsed = int.tryParse((await file.readAsString()).trim());
    if (parsed == null || parsed <= 0) return null;
    return parsed;
  }

  static Future<void> _writeWindowsPort(int port) async {
    final path = _windowsPortFile;
    if (path == null) return;
    final file = File(path);
    await file.parent.create(recursive: true);
    await file.writeAsString('$port');
  }

  static void _log(String message) {
    try {
      final home = Platform.environment['HOME'];
      if (home == null) return;
      final dir = Directory(
        '$home/.local/share/com.lanpulse.lanpulse_app/lanpulse',
      );
      dir.createSync(recursive: true);
      File('${dir.path}/quick_send.log').writeAsStringSync(
        '${DateTime.now().toIso8601String()} ipc: $message\n',
        mode: FileMode.append,
        flush: true,
      );
    } catch (_) {
      // 日志失败不影响转发。
    }
  }
}
