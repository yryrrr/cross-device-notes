# 移动端构建环境（ASCII 入口版）
#
# 为什么需要这个文件：简体中文 Windows 上 clang.exe 用 main()（不是 wmain），
# CRT 会把 UTF-16 的 argv 按 ANSI 代码页 936 转成字节；而 ld.lld 一律按 UTF-8
# 解析这些字节，于是路径里的中文（跨设备笔记软件）变成 \xbf\xe7\xc9\xe8... 乱码，
# 报 "cannot find version script ... unspecified system_category error"。
# 只要 clang 收到的任何一个参数（源文件、目标文件、--version-script、sysroot）
# 带中文就会失败，所以连 NDK 自身路径也必须走 ASCII。
#
# 做法：用 `subst` 把工作区映射成一个纯 ASCII 盘符（默认 N:），所有环境变量
# 都指向这个盘符。**不产生任何工作区之外的文件**——subst 只是内核里的一个
# 盘符别名，不落盘、不用管理员权限，`subst N: /D` 就撤销。
#
# 历史上这里用的是 %TEMP% 下的目录联接（junction），但那样会在工作区外
# 留下 12G 的工具链副本；subst 没有这个问题，源文件与产物仍是同一份文件。
#
# 用法：source 本文件后直接用 $WORKSPACE / $NDK_HOME 等变量。

export REAL_WORKSPACE="D:/dsh-01/跨设备笔记软件"

# ASCII 盘符可覆盖：NA_ASCII_DRIVE=N
NA_DRIVE="${NA_ASCII_DRIVE:-N}"

# 确保映射存在且指向本工作区。
# 不能用 `subst` 的输出来比对：它按控制台代码页输出，中文路径会变成乱码，
# 字符串永远比不相等，于是每次加载都删一遍映射。改用哨兵文件判断。
if [ -e "${NA_DRIVE}:/需求.md" ] && [ -e "${NA_DRIVE}:/.shims/mobile-env-ascii.sh" ]; then
  : # 已就绪
else
  # 盘符被别的东西占着就先撤销，避免串到别的项目
  cmd //c "subst ${NA_DRIVE}: /D" >/dev/null 2>&1 || true
  cmd //c "subst ${NA_DRIVE}: \"D:\\dsh-01\\跨设备笔记软件\"" >/dev/null 2>&1 || true
fi

export WORKSPACE="${NA_DRIVE}:"

# 工具链全部在工作区内，经盘符映射后天然是 ASCII 路径，无需额外副本。
export RUSTUP_HOME="$WORKSPACE/.toolchain/rustup"
export CARGO_HOME="$WORKSPACE/.cargo-home"
export RUSTUP_DIST_SERVER="https://rsproxy.cn"
export JAVA_HOME="$WORKSPACE/.toolchain/jdk-17.0.21.1+2"
export ANDROID_HOME="$WORKSPACE/.toolchain/android-sdk"
export ANDROID_SDK_ROOT="$ANDROID_HOME"
export NDK_HOME="$ANDROID_HOME/ndk/27.0.12077973"
export ANDROID_USER_HOME="$WORKSPACE/.toolchain/android-home"
# 注意：不要同时设 ANDROID_SDK_HOME —— Android Gradle Plugin 的 AndroidLocationsException
# 会因为两个变量都指向同一路径而直接拒绝构建（它视为「用两种方式注入同一个位置」）。
unset ANDROID_SDK_HOME

export NODEBIN="C:/Users/www/.dsh/dsh-runtimes/dsh-next-primary-runtime/dependencies/node/bin"
export NODE="$NODEBIN/node.exe"
export PNPM="C:/Users/www/.dsh/dsh-runtimes/dsh-next-primary-runtime/dependencies/pnpm/bin/pnpm.mjs"
export PNPM_HOME="$WORKSPACE/.pnpm-home"
export XDG_CACHE_HOME="$WORKSPACE/.cache"
export GRADLE_USER_HOME="$WORKSPACE/.gradle-home"

# cargo 产物目录也必须在 ASCII 路径下：链接时 257 个 .o / .rlib / version script
# 的路径都会作为 clang 参数传入，任何一个含中文都会被 GBK 化而失败。
# 复用桌面端同一个 target（cargo 按 target triple 分子目录，互不干扰），
# 避免再生成一棵 20+ GB 的副本。
export CARGO_TARGET_DIR="$WORKSPACE/app/src-tauri/target"

# cargo 会把 @argfile 写进 %TEMP%（链接时参数太长，走 argfile 传）；受限沙箱下
# %TEMP% 可能拒绝写入，报 "拒绝访问 (os error 5) at path ...cargo-argfile.xxx"。
# 统一指到工作区里，既避免权限问题，也避免中文路径。
export TMPDIR="$WORKSPACE/.build/tmp"
export TMP="$TMPDIR"
export TEMP="$TMPDIR"
mkdir -p "$TMPDIR" 2>/dev/null || true

export PATH="$RUSTUP_HOME/toolchains/stable-x86_64-pc-windows-msvc/bin:$JAVA_HOME/bin:$ANDROID_HOME/platform-tools:$NODEBIN:$CARGO_HOME/bin:$WORKSPACE/.shims:$PATH"
export SHIMS="$WORKSPACE/.shims"
