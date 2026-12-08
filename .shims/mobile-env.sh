# 移动端（Android）构建环境。
#
# 为什么要有这个文件：
#   1. 这台机器上 `C:\Users\www\.rustup` 与 `C:\Users\www\.android` 都不可写，
#      rustup 无法往用户目录装新的 target，sdkmanager 也起不来。
#      解法是把 rustup 与 android 用户目录都搬到工作区里。
#   2. JDK / Android SDK / NDK 都是本工作区内的便携副本（不污染系统）。
#
# 用法：source .shims/mobile-env.sh

export WORKSPACE="D:/dsh-01/跨设备笔记软件"

# --- Rust 工具链：用工作区里的 rustup 副本（含 android targets）---
export RUSTUP_HOME="$WORKSPACE/.toolchain/rustup"
export CARGO_HOME="$WORKSPACE/.cargo-home"
export RUSTUP_DIST_SERVER="https://rsproxy.cn"

# --- JDK 17 ---
export JAVA_HOME="$WORKSPACE/.toolchain/jdk-17.0.21.1+2"

# --- Android SDK / NDK ---
export ANDROID_HOME="$WORKSPACE/.toolchain/android-sdk"
export ANDROID_SDK_ROOT="$ANDROID_HOME"
export NDK_HOME="$ANDROID_HOME/ndk/27.0.12077973"
# sdkmanager / avdmanager 会往 ~/.android 写缓存，同样要改到工作区。
export ANDROID_USER_HOME="$WORKSPACE/.toolchain/android-home"
# 不要同时设 ANDROID_SDK_HOME：Android Gradle Plugin 会因两个变量指向同一路径而拒绝构建。
unset ANDROID_SDK_HOME

# --- 构建工具 ---
export NODEBIN="C:/Users/www/.dsh/dsh-runtimes/dsh-next-primary-runtime/dependencies/node/bin"
export NODE="$NODEBIN/node.exe"
export PNPM="C:/Users/www/.dsh/dsh-runtimes/dsh-next-primary-runtime/dependencies/pnpm/bin/pnpm.mjs"
export PNPM_HOME="$WORKSPACE/.pnpm-home"
export XDG_CACHE_HOME="$WORKSPACE/.cache"

export PATH="$WORKSPACE/.toolchain/rustup/toolchains/stable-x86_64-pc-windows-msvc/bin:$JAVA_HOME/bin:$ANDROID_HOME/platform-tools:$NODEBIN:$CARGO_HOME/bin:$WORKSPACE/.shims:$PATH"

# tauri CLI 的 beforeBuildCommand 是 `pnpm build`，走 shell 解析，
# 必须能找到 pnpm —— .shims 里的 pnpm.cmd 就是指到 node + pnpm.mjs 的包装。
export SHIMS="$WORKSPACE/.shims"

# Gradle 的依赖下载走镜像（国内直连 maven 常常超时）。
export GRADLE_USER_HOME="$WORKSPACE/.gradle-home"
