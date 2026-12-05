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
  static const _messageVersion = 1;

  static Future<bool> tryForward(List<String> files) async {
    if (files.isEmpty) return false;
    try {
      if (Platform.isLinux) {
        final socketPath = await _linuxSocketPath();
        final socket = await Socket.connect(
          InternetAddress(socketPath, type: InternetAddressType.unix),
          0,
          timeout: const Duration(milliseconds: 300),
        );
        socket.write(jsonEncode({'files': files}));
        await socket.flush();
        await socket.close();
        return true;
      }
      if (Platform.isWindows) {
        final port = await _readWindowsPort();
        if (port == null) return false;
        final socket = await Socket.connect(
          InternetAddress.loopbackIPv4,
          port,
          timeout: const Duration(milliseconds: 300),
        );
        socket.write(jsonEncode({'files': files}));
        await socket.flush();
        await socket.close();
        return true;
      }
    } catch (_) {
      // 没有主进程：走冷启动路径。
    }
    return false;
  }

  /// 主进程监听；300ms 滑动窗口把多选右键的多次启动聚合成一个批次。
  static Future<ServerSocket> listen(
    void Function(List<String> files) onBatch,
  ) async {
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
      final socketPath = await _linuxSocketPath();
      final file = File(socketPath);
      if (file.existsSync()) file.deleteSync();
      final server = await ServerSocket.bind(
        InternetAddress(socketPath, type: InternetAddressType.unix),
        0,
      );
      // Unix socket 文件权限由 umask 决定，显式收紧到 0600。
      Process.runSync('chmod', ['600', socketPath]);
      server.listen((socket) => _readSocket(socket, accept));
      return server;
    }

    final server = await ServerSocket.bind(InternetAddress.loopbackIPv4, 0);
    await _writeWindowsPort(server.port);
    server.listen((socket) => _readSocket(socket, accept));
    return server;
  }

  static void _readSocket(Socket socket, void Function(List<String>) accept) {
    final chunks = <int>[];
    socket.listen(
      chunks.addAll,
      onDone: () {
        try {
          final decoded = jsonDecode(utf8.decode(chunks));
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

  static Future<String> _linuxSocketPath() async {
    final runtime = Platform.environment['XDG_RUNTIME_DIR'];
    final uid = _uid();
    final dir = runtime == null || runtime.isEmpty ? '/tmp' : runtime;
    return '$dir/lanpulse${runtime == null || runtime.isEmpty ? '-$uid' : ''}.sock';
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
}
