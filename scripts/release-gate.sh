#!/usr/bin/env bash
set -euo pipefail

# 单入口发布与回归 Gate 脚本 (HumanAgent 波次 3)
# 用法:
#   ./scripts/release-gate.sh                  # 完整运行（包含双端编译检查）
#   ./scripts/release-gate.sh --skip-win       # 跳过 Windows 交叉编译
#   ./scripts/release-gate.sh --strict-os-cfg  # 强制要求 platform/ 之外零 cfg(target_os)

SKIP_WIN=false
STRICT_OS_CFG=false
for arg in "$@"; do
  case "$arg" in
    --skip-win) SKIP_WIN=true ;;
    --strict-os-cfg) STRICT_OS_CFG=true ;;
    *)
      echo "未知参数: $arg"
      echo "用法: $0 [--skip-win] [--strict-os-cfg]"
      exit 1
      ;;
  esac
done

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

PASS_COLOR="\033[0;32m"
WARN_COLOR="\033[0;33m"
FAIL_COLOR="\033[0;31m"
INFO_COLOR="\033[0;34m"
RESET="\033[0m"

step() {
  echo -e "\n${INFO_COLOR}==>${RESET} $1"
}

pass() {
  echo -e "${PASS_COLOR}[PASS]${RESET} $1"
}

warn() {
  echo -e "${WARN_COLOR}[WARN]${RESET} $1"
}

fail() {
  echo -e "${FAIL_COLOR}[FAIL]${RESET} $1"
  exit 1
}

# ---------------------------------------------------------
# 1. 架构边界与消融扫描（零残留红线）
# ---------------------------------------------------------
step "1/4 检查架构边界（CompositeChip<()>、硬编码 Shell 与跨端 cfg 分支）"

if command -v rg >/dev/null 2>&1; then
  if rg -n "CompositeChip<\(\)>" crates/*/src/ 2>/dev/null; then
    fail "检测到残留的 CompositeChip<()> 空壳包装，请先消融。"
  fi
  if rg -n 'Command::new\("(/bin/sh|sh|cmd\.exe)"\)' crates/*/src/ --glob '!**/platform/**' 2>/dev/null; then
    fail "检测到 platform/ 之外残留的硬编码 Shell 启动，请收口至 platform。"
  fi
  OS_CFG_HITS="$(rg -n "cfg\(.*target_os" crates/*/src/ --glob '!**/platform/**' 2>/dev/null || true)"
else
  if grep -rn "CompositeChip<()>" crates/*/src/ 2>/dev/null; then
    fail "检测到残留的 CompositeChip<()> 空壳包装，请先消融。"
  fi
  if grep -rnE 'Command::new\("(/bin/sh|sh|cmd\.exe)"\)' crates/*/src/ --exclude-dir=platform 2>/dev/null; then
    fail "检测到 platform/ 之外残留的硬编码 Shell 启动，请收口至 platform。"
  fi
  OS_CFG_HITS="$(grep -rn "cfg(.*target_os" crates/*/src/ --exclude-dir=platform 2>/dev/null || true)"
fi

if [ -n "$OS_CFG_HITS" ]; then
  OS_CFG_COUNT="$(printf '%s\n' "$OS_CFG_HITS" | wc -l | tr -d ' ')"
  if [ "$STRICT_OS_CFG" = true ]; then
    echo "$OS_CFG_HITS"
    fail "检测到 platform/ 之外残留 ${OS_CFG_COUNT} 处 #[cfg(target_os)] 分支 (--strict-os-cfg)。"
  else
    warn "platform/ 之外尚有 ${OS_CFG_COUNT} 处原生 OS 边界 #[cfg(target_os)]（传 --strict-os-cfg 可强制阻断）"
  fi
fi
pass "架构边界检查通过（无 CompositeChip<()> 空壳、无硬编码 Shell）"

# ---------------------------------------------------------
# 2. 双端编译检查（本地 + Windows 交叉编译）
# ---------------------------------------------------------
step "2/4 执行双端编译检查"

cargo check --workspace || fail "本地 cargo check --workspace 失败"
pass "本地工作区编译通过"

if [ "$SKIP_WIN" = true ]; then
  echo "已跳过 Windows 交叉编译 (--skip-win)"
else
  if rustup target list --installed 2>/dev/null | grep -q "x86_64-pc-windows-msvc"; then
    cargo check --workspace --target x86_64-pc-windows-msvc || fail "Windows (msvc) 交叉编译失败"
    pass "Windows (x86_64-pc-windows-msvc) 交叉编译通过"
  elif rustup target list --installed 2>/dev/null | grep -q "x86_64-pc-windows-gnu"; then
    cargo check --workspace --target x86_64-pc-windows-gnu || fail "Windows (gnu) 交叉编译失败"
    pass "Windows (x86_64-pc-windows-gnu) 交叉编译通过"
  else
    fail "未安装 Windows target。请运行 'rustup target add x86_64-pc-windows-msvc' 或传 --skip-win"
  fi
fi

# ---------------------------------------------------------
# 3. 前端与契约门禁 (pnpm run test:gates)
# ---------------------------------------------------------
step "3/4 运行 pnpm run test:gates"

if [ -f "package.json" ] && grep -q '"test:gates"' package.json; then
  pnpm run test:gates || fail "pnpm run test:gates 未通过"
  pass "test:gates 通过"
else
  fail "未在 package.json 中找到 test:gates 脚本"
fi

# ---------------------------------------------------------
# 4. Rust 全工作区测试 (cargo test --workspace)
# ---------------------------------------------------------
step "4/4 运行 cargo test --workspace"

echo "当前 TMPDIR=${TMPDIR:-<默认>}"
cargo test --workspace || fail "cargo test --workspace 存在失败用例"
pass "cargo test --workspace 全部通过"

echo -e "\n${PASS_COLOR}========================================${RESET}"
echo -e "${PASS_COLOR}  全部 Release Gate 已通过，可安全合并/发布${RESET}"
echo -e "${PASS_COLOR}========================================${RESET}"
