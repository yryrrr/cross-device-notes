#!/usr/bin/env bash
# 供 cargo 系列命令复用的环境变量（不含 tauri 打包专属变量）
export NODEBIN="C:/Users/www/.dsh/dsh-runtimes/dsh-next-primary-runtime/dependencies/node/bin"
export NODE="$NODEBIN/node.exe"
export PATH="$NODEBIN:$USERPROFILE/.cargo/bin:$PATH"

export CARGO_HOME="D:/dsh-01/跨设备笔记软件/.cargo-home"
export PNPM_HOME="D:/dsh-01/跨设备笔记软件/.pnpm-home"
export XDG_CACHE_HOME="D:/dsh-01/跨设备笔记软件/.cache"
export LOCALAPPDATA="D:/dsh-01/跨设备笔记软件/.localappdata"
