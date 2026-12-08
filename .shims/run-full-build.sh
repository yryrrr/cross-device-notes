#!/usr/bin/env bash
set -e
# 完整 tauri build 打包脚本（带 ghfast.top 镜像 + useLocalToolsDir）
export NODEBIN="C:/Users/www/.dsh/dsh-runtimes/dsh-next-primary-runtime/dependencies/node/bin"
export NODE="$NODEBIN/node.exe"
export PNPM="C:/Users/www/.dsh/dsh-runtimes/dsh-next-primary-runtime/dependencies/pnpm/bin/pnpm.mjs"
export SHIMS="D:/dsh-01/跨设备笔记软件/.shims"
export PATH="$SHIMS:$NODEBIN:$USERPROFILE/.cargo/bin:$PATH"

export CARGO_HOME="D:/dsh-01/跨设备笔记软件/.cargo-home"
export PNPM_HOME="D:/dsh-01/跨设备笔记软件/.pnpm-home"
export XDG_CACHE_HOME="D:/dsh-01/跨设备笔记软件/.cache"
export LOCALAPPDATA="D:/dsh-01/跨设备笔记软件/.localappdata"

export TAURI_BUNDLER_TOOLS_GITHUB_MIRROR="https://ghfast.top"

cd "D:/dsh-01/跨设备笔记软件/app"
echo "=== PATH 检查 ==="
which cargo node pnpm 2>&1 | head
echo "=== cargo 版本 ==="
cargo --version
echo "=== 开始 tauri build ==="
pnpm tauri build 2>&1
echo "=== EXIT: $? ==="
