#!/bin/bash
# macOS 本地打包。用法：cd ai-nightshift && git pull && bash scripts/build-mac.sh
# 如需签名/公证，先设置环境变量 APPLE_SIGNING_IDENTITY、APPLE_ID、APPLE_PASSWORD、APPLE_TEAM_ID（Tauri 会自动使用）
set -e
cd "$(dirname "$0")/.."
npm install
npx tauri build "$@"
echo ""
echo "打包完成：src-tauri/target/release/bundle/dmg/"
