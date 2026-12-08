#!/usr/bin/env bash
# 自检：ASCII 盘符 + 工具链路径是否可用（不产生任何构建产物）
set -uo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$HERE/mobile-env-ascii.sh"

echo "WORKSPACE      = $WORKSPACE"
echo "NDK_HOME       = $NDK_HOME"
echo "JAVA_HOME      = $JAVA_HOME"
echo "RUSTUP_HOME    = $RUSTUP_HOME"
echo "CARGO_TARGET   = $CARGO_TARGET_DIR"

fail=0
check() {
  if [ -e "$2" ]; then echo "  ok   $1"; else echo "  FAIL $1 -> $2"; fail=1; fi
}
check "工作区可见"      "$WORKSPACE/需求.md"
check "NDK"             "$NDK_HOME/source.properties"
check "JAVA"            "$JAVA_HOME/bin/java.exe"
check "ADB"             "$ANDROID_HOME/platform-tools/adb.exe"
check "rustc"           "$RUSTUP_HOME/toolchains/stable-x86_64-pc-windows-msvc/bin/rustc.exe"

echo "--- subst 映射"
cmd //c "subst" 2>/dev/null | tr -d '\r'

exit $fail
