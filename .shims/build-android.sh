#!/usr/bin/env bash
set -e
source "D:/dsh-01/跨设备笔记软件/.shims/mobile-env-ascii.sh"
cd "$WORKSPACE/app"
echo "=== workspace(ASCII) = $WORKSPACE ==="
which node pnpm cargo java 2>&1 | head
"$NODE" "$PNPM" tauri android build --debug --apk --target aarch64 2>&1
