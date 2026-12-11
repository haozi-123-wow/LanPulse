import 'package:flutter/material.dart';

import '../app_state.dart';

/// 登录已有设备。
///
/// LanPulse 没有账号密码：设备身份就是 Ed25519 私钥。
/// - 本机密钥环里已有私钥时，只需填服务器地址；
/// - 换机器/重装且没有密钥环时，粘贴原设备导出的设备 ID + 私钥。
class LoginPage extends StatefulWidget {
  const LoginPage({super.key, required this.state});

  final AppState state;

  @override
  State<LoginPage> createState() => _LoginPageState();
}

class _LoginPageState extends State<LoginPage> {
  final _formKey = GlobalKey<FormState>();
  late final TextEditingController _server = TextEditingController(
    text: widget.state.storedServerUrl ??
        widget.state.identity?.serverUrl ??
        'http://127.0.0.1:8787',
  );
  late final TextEditingController _deviceId = TextEditingController(
    text: widget.state.storedDeviceId ?? '',
  );
  final TextEditingController _privateKey = TextEditingController();
  final TextEditingController _name = TextEditingController();

  @override
  void dispose() {
    _server.dispose();
    _deviceId.dispose();
    _privateKey.dispose();
    _name.dispose();
    super.dispose();
  }

  Future<void> _submit() async {
    if (!(_formKey.currentState?.validate() ?? false)) return;
    final error = await widget.state.login(
      serverUrl: _server.text,
      deviceId: _deviceId.text,
      privateKeyBase64: _privateKey.text,
      name: _name.text,
    );
    if (!mounted) return;
    if (error == null) {
      Navigator.of(context).pop();
    } else {
      setState(() {});
    }
  }

  @override
  Widget build(BuildContext context) {
    final state = widget.state;
    return Scaffold(
      appBar: AppBar(title: const Text('登录已有设备')),
      body: Center(
        child: SingleChildScrollView(
          padding: const EdgeInsets.all(24),
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 440),
            child: Form(
              key: _formKey,
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: <Widget>[
                  const Text(
                    'LanPulse 使用设备私钥登录，没有用户名密码。\n'
                    '本机已保存身份时只需填写服务器地址；换机器请粘贴原设备导出的凭据。',
                  ),
                  const SizedBox(height: 20),
                  TextFormField(
                    controller: _server,
                    decoration: const InputDecoration(
                      labelText: '服务器地址',
                      hintText: 'https://example.com:8787',
                      prefixIcon: Icon(Icons.dns_outlined),
                    ),
                    validator: (value) {
                      final uri = Uri.tryParse((value ?? '').trim());
                      if (uri == null ||
                          !uri.hasAuthority ||
                          (uri.scheme != 'http' && uri.scheme != 'https')) {
                        return '请填写 http:// 或 https:// 开头的完整地址';
                      }
                      return null;
                    },
                  ),
                  const SizedBox(height: 16),
                  TextFormField(
                    controller: _deviceId,
                    decoration: const InputDecoration(
                      labelText: '设备 ID（本机已有身份可留空）',
                      helperText: '形如 linux-1a2b3c4d5e6f7a8b',
                      prefixIcon: Icon(Icons.fingerprint),
                    ),
                  ),
                  const SizedBox(height: 16),
                  TextFormField(
                    controller: _privateKey,
                    decoration: const InputDecoration(
                      labelText: '私钥 Base64（本机已有身份可留空）',
                      helperText: '32 字节 Ed25519 种子，仅保存在系统安全存储',
                      prefixIcon: Icon(Icons.key_outlined),
                    ),
                    obscureText: true,
                  ),
                  const SizedBox(height: 16),
                  TextFormField(
                    controller: _name,
                    decoration: const InputDecoration(
                      labelText: '设备名称（可选）',
                      prefixIcon: Icon(Icons.badge_outlined),
                    ),
                  ),
                  const SizedBox(height: 24),
                  FilledButton(
                    onPressed: state.busy ? null : _submit,
                    child: state.busy
                        ? const SizedBox(
                            height: 20,
                            width: 20,
                            child: CircularProgressIndicator(strokeWidth: 2),
                          )
                        : const Text('登录'),
                  ),
                  const SizedBox(height: 12),
                  if (state.lastError != null)
                    Text(
                      state.lastError!,
                      style:
                          TextStyle(color: Theme.of(context).colorScheme.error),
                    ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}
