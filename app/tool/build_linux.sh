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

VERSION="${VERSION:-${BUILD_NAME:-}}"
BUILD_NAME="${BUILD_NAME:-$VERSION}"
export VERSION
BUILD_ARGS=(--release)
if [[ -n "$BUILD_NAME" ]]; then
  BUILD_ARGS+=(--build-name="$BUILD_NAME")
fi

cd "$APP_DIR"
flutter build linux "${BUILD_ARGS[@]}"

# FRB 的 cdylib 不会被 flutter build 自动打包；必须显式构建并复制。
cd "$ROOT_DIR/core"
cargo build --release --lib -j2
cp "$ROOT_DIR/core/target/release/liblanpulse_core.so" "$BUNDLE/lib/"
chmod 755 "$BUNDLE/lib/liblanpulse_core.so"

if [[ "${1:-}" == "--package" ]]; then
  cd "$BUNDLE"
  tar -czf "$APP_DIR/lanpulse-linux-x64-phase3.tar.gz" .
  echo "便携版打包完成：$APP_DIR/lanpulse-linux-x64-phase3.tar.gz"

  # 顺手生成 Debian 安装包；已有 bundle，跳过重复构建。
  "$APP_DIR/tool/package_linux_deb.sh" --skip-build
fi

echo "构建完成：$BUNDLE/lanpulse_app"
