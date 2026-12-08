#!/usr/bin/env bash
# Android APK 打包（绕开 Tauri CLI 的符号链接步骤）
#
# 为什么不用 `tauri android build`：它在把 libapp_lib.so 放进 jniLibs 时创建
# Windows 符号链接，而本机没有 SeCreateSymbolicLinkPrivilege（没开开发者模式），
# 直接报 "Creation symbolic link is not allowed for this system."
#
# 所以拆成两步，效果等价：
#   1. cargo 自己交叉编译出 .so
#   2. 手工复制 .so 和前端产物进 jniLibs / assets，再让 Gradle 打包
#      （Gradle 侧用 -PskipRustBuild=true 跳过它自己的 rust 构建任务链）
#
# 用法：
#   bash .shims/build-android-gradle.sh            # release（产出可安装的小包）
#   bash .shims/build-android-gradle.sh debug      # debug（体积大、可调试）
set -e

PROFILE="${1:-release}"

source "D:/dsh-01/跨设备笔记软件/.shims/mobile-env-ascii.sh"
cd "$WORKSPACE/app"

GEN="$WORKSPACE/app/src-tauri/gen/android"
JNILIBS="$GEN/app/src/main/jniLibs/arm64-v8a"
ASSETS="$GEN/app/src/main/assets"

echo "=== 工作区(ASCII): $WORKSPACE"
echo "=== profile: $PROFILE"

# ---------- 1. 前端 ----------
echo "=== [1/5] 构建前端"
"$NODE" "$PNPM" build >/dev/null
echo "    dist 完成: $(ls "$WORKSPACE/app/dist/assets" | wc -l) 个资源文件"

# ---------- 2. Rust 交叉编译 ----------
echo "=== [2/5] cargo 交叉编译 aarch64-linux-android ($PROFILE)"
# tauri CLI 平时会自动注入这几个变量；手工跑 cargo 时必须自己给，否则
# cc-rs 报 `failed to find tool "clang.exe": program not found`，
# 而 cargo 失败后脚本继续往下走会把**上一版的旧 .so** 打进包（静默错误）。
NDK_BIN="$NDK_HOME/toolchains/llvm/prebuilt/windows-x86_64/bin"
export CC_aarch64_linux_android="$NDK_BIN/aarch64-linux-android24-clang.cmd"
export AR_aarch64_linux_android="$NDK_BIN/llvm-ar.exe"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$CC_aarch64_linux_android"
export CMAKE_TOOLCHAIN_FILE="$NDK_HOME/build/cmake/android.toolchain.cmake"

CARGO_FLAGS=(--package app --manifest-path src-tauri/Cargo.toml
             --target aarch64-linux-android --lib
             --features tauri/custom-protocol)
if [ "$PROFILE" = "release" ]; then
  CARGO_FLAGS+=(--release)
fi
# 编译前先给旧 .so 盖个时间戳，编译后用「是否变新」判定这次真的产出了
SO_PRE="$CARGO_TARGET_DIR/aarch64-linux-android/$PROFILE/libapp_lib.so"
SO_STAMP=""
if [ -f "$SO_PRE" ]; then
  SO_STAMP="$(mktemp)"
  touch -r "$SO_PRE" "$SO_STAMP"
fi
# 这里的错误必须让整个脚本停下（set -e 对管道无效，故显式判 rc）
set -o pipefail
if ! cargo build "${CARGO_FLAGS[@]}" 2>&1 | tail -5; then
  echo "!! cargo 交叉编译失败，停止（不要用旧 .so 打包）" >&2
  exit 1
fi

SO_SRC="$CARGO_TARGET_DIR/aarch64-linux-android/$PROFILE/libapp_lib.so"
if [ ! -f "$SO_SRC" ]; then
  echo "!! 找不到 $SO_SRC" >&2
  exit 1
fi
# 防「拿旧产物打包」：编译前记下的时间戳必须变新，否则说明 cargo 没真正产出
if [ -f "$SO_SRC" ] && [ -n "$SO_STAMP" ] && [ ! "$SO_SRC" -nt "$SO_STAMP" ]; then
  echo "!! $SO_SRC 未被本次编译更新（可能是缓存陈旧或编译未执行），停止" >&2
  exit 1
fi
echo "    .so: $(du -m "$SO_SRC" | cut -f1) MiB  ($(date -r "$SO_SRC" '+%H:%M:%S'))"

# ---------- 3. 同步 .so 进 jniLibs ----------
echo "=== [3/5] 复制 .so 进 jniLibs（替代 tauri CLI 的符号链接）"
rm -rf "$GEN/app/src/main/jniLibs"
mkdir -p "$JNILIBS"
cp "$SO_SRC" "$JNILIBS/libapp_lib.so"

# ---------- 4. 同步前端产物进 assets ----------
# 必须先删：cp -r 只覆盖不清理，旧 hash 的 index-*.js 会和新的一起进包。
echo "=== [4/5] 同步前端产物进 assets（先清空，避免新旧 hash 并存）"
rm -rf "$ASSETS"
mkdir -p "$ASSETS"
cp -r "$WORKSPACE/app/dist/." "$ASSETS/"

# ---------- 5. Gradle 打包 ----------
echo "=== [5/5] gradlew assembleArm64$(echo "${PROFILE:0:1}" | tr '[:lower:]' '[:upper:]')${PROFILE:1} -PskipRustBuild=true"
cd "$GEN"
TASK="assembleArm64$(echo "${PROFILE:0:1}" | tr '[:lower:]' '[:upper:]')${PROFILE:1}"

"$GEN/gradlew" --no-daemon "$TASK" \
  -PskipRustBuild=true \
  -PabiList=arm64-v8a \
  -ParchList=arm64 \
  -PtargetList=aarch64 2>&1 | tail -25

echo "=== 产物 ==="
ls -la "$GEN/app/build/outputs/apk/arm64/$PROFILE/" 2>/dev/null
