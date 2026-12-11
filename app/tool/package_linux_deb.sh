#!/usr/bin/env bash
# 把 Flutter Linux bundle 打成 Debian/Ubuntu 安装包。
# 用法：./tool/package_linux_deb.sh [--skip-build]
set -euo pipefail

APP_DIR="$(cd "$(dirname "$0")/.." && pwd)"
ROOT_DIR="$(cd "$APP_DIR/.." && pwd)"
BUNDLE="$APP_DIR/build/linux/x64/release/bundle"
VERSION="${VERSION:-$(awk '/^version:/{print $2; exit}' "$APP_DIR/pubspec.yaml")}"
VERSION="${VERSION%%+*}"
ARCH="${ARCH:-amd64}"
STAGE="$APP_DIR/build/linux/deb-root"
OUT="$APP_DIR/lanpulse_${VERSION}_${ARCH}.deb"

if [[ "${1:-}" != "--skip-build" ]]; then
  "$APP_DIR/tool/build_linux.sh"
fi

if [[ ! -x "$BUNDLE/lanpulse_app" ]]; then
  echo "缺少构建产物：$BUNDLE/lanpulse_app" >&2
  exit 1
fi

rm -rf "$STAGE"
mkdir -p "$STAGE/DEBIAN" \
  "$STAGE/opt/lanpulse" \
  "$STAGE/usr/bin" \
  "$STAGE/usr/share/applications" \
  "$STAGE/usr/share/icons/hicolor/256x256/apps"

cp -a "$BUNDLE/." "$STAGE/opt/lanpulse/"
ln -s /opt/lanpulse/lanpulse_app "$STAGE/usr/bin/lanpulse"
install -m 0644 "$APP_DIR/linux/lanpulse.desktop" "$STAGE/usr/share/applications/lanpulse.desktop"
install -m 0644 "$APP_DIR/linux/assets/lanpulse.png" "$STAGE/usr/share/icons/hicolor/256x256/apps/lanpulse.png"

INSTALLED_SIZE="$(du -sk "$STAGE/opt/lanpulse" | awk '{print $1}')"
cat > "$STAGE/DEBIAN/control" <<CONTROL
Package: lanpulse
Version: $VERSION
Section: net
Priority: optional
Architecture: $ARCH
Installed-Size: $INSTALLED_SIZE
Maintainer: LanPulse <lanpulse@localhost>
Depends: libgtk-3-0, libsecret-1-0, liblzma5, libstdc++6
Recommends: libayatana-appindicator3-1
Description: LanPulse local network file transfer client
 Send files between Linux, Windows and Android devices on the same LAN,
 with COS relay fallback. This package contains the desktop client.
CONTROL

cat > "$STAGE/DEBIAN/postinst" <<'POSTINST'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications || true
fi
exit 0
POSTINST
cat > "$STAGE/DEBIAN/postrm" <<'POSTRM'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications || true
fi
exit 0
POSTRM
chmod 0755 "$STAGE/DEBIAN/postinst" "$STAGE/DEBIAN/postrm"

dpkg-deb --build --root-owner-group "$STAGE" "$OUT"
echo "deb 打包完成：$OUT"
echo "安装：sudo apt install '$OUT'"
