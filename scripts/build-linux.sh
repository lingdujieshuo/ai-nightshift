#!/bin/bash
# Linux（Ubuntu/Debian）本地打包。用法：bash scripts/build-linux.sh
set -e
cd "$(dirname "$0")/.."
if ! pkg-config --exists webkit2gtk-4.1 2>/dev/null; then
  echo "安装 Tauri 系统依赖…"
  sudo apt-get update
  sudo apt-get install -y libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev libayatana-appindicator3-dev build-essential curl wget file libssl-dev
fi
npm install
npx tauri build "$@"
echo ""
echo "打包完成：src-tauri/target/release/bundle/（deb / appimage）"
