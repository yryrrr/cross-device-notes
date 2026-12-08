#!/usr/bin/env bash
# 清理 subst 盘符映射（构建完想断开时用）
DRIVE="${NA_ASCII_DRIVE:-N}"
cmd //c "subst ${DRIVE}: /D" >/dev/null 2>&1 || true
if [ -e "${DRIVE}:/需求.md" ]; then
  echo "仍存在映射 ${DRIVE}: -> 工作区（撤销失败）" >&2
  exit 1
fi
echo "已撤销 ${DRIVE}: 映射"
