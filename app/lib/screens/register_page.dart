import 'package:flutter/material.dart';

import '../app_state.dart';
import 'login_page.dart';

/// 首次注册引导页：服务端地址 + DEPLOY_SECRET + 设备名。
class RegisterPage extends StatefulWidget {
  const RegisterPage({super.key, required this.state});

  final AppState state;

  @override
  State<RegisterPage> createState() => _RegisterPageState();
}

class _RegisterPageState extends State<RegisterPage> {
  final _formKey = GlobalKey<FormState>();
  late final TextEditingController _server = TextEditingController(
    text: widget.state.identity?.serverUrl ?? 'http://127.0.0.1:8787',
  );
  final TextEditingController _secret = TextEditingController();
  late final TextEditingController _name = TextEditingController(
    text: (widget.state.identity?.name.isNotEmpty ?? false)
        ? widget.state.identity!.name
        : _defaultName(),
  );

  static String _defaultName() {
    try {
      return '${AppState.platform} 设备';
    } catch (_) {
      return '我的设备';
    }
  }

  @override
  void dispose() {
    _server.dispose();
    _secret.dispose();
    _name.dispose();
    super.dispose();
  }

  Future<void> _submit() async {
    if (!(_formKey.currentState?.validate() ?? false)) return;
    final error = await widget.state.register(
      serverUrl: _server.text,
      deploySecret: _secret.text,
      name: _name.text,
    );
    if (!mounted) return;
    if (error != null) {
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(content: Text('注册失败：$error')),
      );
    }
  }

  @override
  Widget build(BuildContext context) {
    final state = widget.state;
    return Scaffold(
      appBar: AppBar(title: const Text('LanPulse · 首次注册')),
      body: SafeArea(
        child: SingleChildScrollView(
          padding: const EdgeInsets.all(20),
          child: Form(
            key: _formKey,
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                const Icon(Icons.devices_other, size: 64),
                const SizedBox(height: 12),
                Text(
                  '连接你的局域网服务端',
                  style: Theme.of(context).textTheme.titleLarge,
                  textAlign: TextAlign.center,
                ),
                const SizedBox(height: 24),
                TextFormField(
                  controller: _server,
                  decoration: const InputDecoration(
                    labelText: '服务端地址',
                    hintText:
                        'https://lanpulse.example.com 或 http://192.168.1.10:8787',
                    prefixIcon: Icon(Icons.dns_outlined),
                  ),
                  keyboardType: TextInputType.url,
                  validator: (value) {
                    final text = value?.trim() ?? '';
                    final uri = Uri.tryParse(text);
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
                  controller: _secret,
                  decoration: const InputDecoration(
                    labelText: 'DEPLOY_SECRET',
                    helperText: '仅用于本次注册，不会写入磁盘',
                    prefixIcon: Icon(Icons.key_outlined),
                  ),
                  obscureText: true,
                  validator: (value) =>
                      (value == null || value.isEmpty) ? '请输入部署密钥' : null,
                ),
                const SizedBox(height: 16),
                TextFormField(
                  controller: _name,
                  decoration: const InputDecoration(
                    labelText: '设备名称',
                    prefixIcon: Icon(Icons.badge_outlined),
                  ),
                  validator: (value) => (value == null || value.trim().isEmpty)
                      ? '请输入设备名称'
                      : null,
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
                      : const Text('注册并连接'),
                ),
                const SizedBox(height: 8),
                TextButton(
                  onPressed: state.busy
                      ? null
                      : () => Navigator.of(context).push(
                            MaterialPageRoute<void>(
                              builder: (_) => LoginPage(state: state),
                            ),
                          ),
                  child: const Text('已有设备？登录'),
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
    );
  }
}
