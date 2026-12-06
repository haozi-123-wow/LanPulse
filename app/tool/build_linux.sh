#!/usr/bin/env bash
# 构建 Linux 桌面客户端：Flutter 产物 + Rust cdylib 一起打进 bundle。
# 用法：./tool/build_linux.sh [--package]
set -euo pipefail

APP_DIR="$(cd "$(dirname "$0")/.." && pwd)"
ROOT_DIR="$(cd "$APP_DIR/.." && pwd)"
BUNDLE="$APP_DIR/build/linux/x64/release/bundle"

export PUB_CACHE="${PUB_CACHE:-$ROOT_DIR/.devtools/pub-cache}"
export PATH="$ROOT_DIR/.devtools/flutter/bin:$PATH"
export RUSTUP_HOME="${RUSTUP_HOME:-$ROOT_DIR/.devtools/rustup}"
export CARGO_HOME="${CARGO_HOME:-$ROOT_DIR/.devtools/cargo}"
export PATH="$CARGO_HOME/bin:$PATH"

cd "$APP_DIR"
flutter build linux --release

# FRB 的 cdylib 不会被 flutter build 自动打包；必须显式构建并复制。
cd "$ROOT_DIR/core"
cargo build --release --lib -j2
cp "$ROOT_DIR/core/target/release/liblanpulse_core.so" "$BUNDLE/lib/"
chmod 755 "$BUNDLE/lib/liblanpulse_core.so"

if [[ "${1:-}" == "--package" ]]; then
  cd "$BUNDLE"
  tar -czf "$APP_DIR/lanpulse-linux-x64-phase3.tar.gz" bundle
  echo "打包完成：$APP_DIR/lanpulse-linux-x64-phase3.tar.gz"
fi

echo "构建完成：$BUNDLE/lanpulse_app"
