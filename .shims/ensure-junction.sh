#!/usr/bin/env bash
# 建立/校验 ASCII 盘符映射（clang.exe 无法处理含中文的参数，见 mobile-env-ascii.sh）
#
# 用 subst 而不是目录联接：subst 只在内核里给盘符起个别名，不在工作区之外
# 创建任何文件。撤销用 `subst N: /D`。
set -e
DRIVE="${NA_ASCII_DRIVE:-N}"
source "$(dirname "$0")/mobile-env-ascii.sh" >/dev/null 2>&1 || true

if [ -e "$WORKSPACE/需求.md" ]; then
  echo "ASCII 盘符就绪: ${DRIVE}: -> D:\\dsh-01\\跨设备笔记软件"
else
  echo "ASCII 盘符映射失败: ${DRIVE}: 看不到工作区" >&2
  cmd //c "subst" >&2 || true
  exit 1
fi
