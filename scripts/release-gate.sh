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
step "1/6 检查架构边界（CompositeChip<()>、硬编码 Shell 与跨端 cfg 分支）"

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
# 2. 统一治理门禁（质量 / 网表文档 / 冻结芯片 / 表驱动 / AppSDK）
# ---------------------------------------------------------
step "2/6 执行统一治理门禁"

pnpm run test:quality || fail "pnpm run test:quality 未通过"
pnpm run test:chip-docs-drift || fail "pnpm run test:chip-docs-drift 未通过"
node scripts/chip-freeze-gate.mjs || fail "chip-freeze-gate 未通过"
python3 scripts/tools/table_tool.py audit --root . --live --check-code --strict || fail "table_tool 严格审计未通过"
if command -v appsdk >/dev/null 2>&1; then
  appsdk verify . || fail "appsdk verify . 失败"
else
  warn "未检测到 appsdk CLI，跳过 appsdk verify ."
fi
pass "统一治理门禁通过"

# ---------------------------------------------------------
# 3. 双端编译检查（本地 + Windows 交叉编译）
# ---------------------------------------------------------
step "3/6 执行双端编译检查"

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
# 4. 契约与 UI 语法门禁 (pnpm run test:gates && test:ui:syntax)
# ---------------------------------------------------------
step "4/6 运行 pnpm run test:gates && pnpm run test:ui:syntax"

if [ -f "package.json" ] && grep -q '"test:gates"' package.json; then
  pnpm run test:gates || fail "pnpm run test:gates 未通过"
  pnpm run test:ui:syntax || fail "pnpm run test:ui:syntax 未通过"
  pass "test:gates 与 test:ui:syntax 通过"
else
  fail "未在 package.json 中找到 test:gates 脚本"
fi

# ---------------------------------------------------------
# 5. Rust 全工作区测试 (cargo test --workspace)
# ---------------------------------------------------------
step "5/6 运行 cargo test --workspace"

if [ -d "/Volumes/extension" ] && [ -f "scripts/lib/tmp-root.sh" ]; then
  # shellcheck source=scripts/lib/tmp-root.sh
  source "scripts/lib/tmp-root.sh"
  RESOLVED_HA_TMP="$(ha_tmp_root)" || fail "无法校验扩展盘临时根目录"
  echo "当前 HA_TMP_ROOT=${RESOLVED_HA_TMP}"
else
  echo "当前 TMPDIR=${TMPDIR:-<默认>}"
fi
cargo test --workspace || fail "cargo test --workspace 存在失败用例"
pass "cargo test --workspace 全部通过"

# ---------------------------------------------------------
# 6. 实证验收 (verify-humanagent self-proof + V2 WebUI 浏览器实证)
# ---------------------------------------------------------
step "6/6 执行实证验收（verify-humanagent self-proof + V2 WebUI 浏览器实证）"

cargo build --bin humanagent-rs || fail "humanagent-rs 构建失败，无法执行实证验收"
EMPIRICAL_BIN="${CARGO_TARGET_DIR:-$ROOT_DIR/target}/debug/humanagent-rs"
if bash .agents/skills/verify-humanagent/scripts/verify-humanagent.sh self-proof --bin "$EMPIRICAL_BIN"; then
  pass "verify-humanagent self-proof 通过（Launch -> Doctor -> Drive -> Evidence -> Cleanup）"
else
  fail "verify-humanagent self-proof 未通过"
fi
if HUMANAGENT_BIN="$EMPIRICAL_BIN" node tests/e2e/v2-ui-empirical.mjs; then
  pass "V2 WebUI 浏览器实证通过（真实 wasm + /v2/ + 聊天提交 + 结案渲染门禁）"
else
  fail "V2 WebUI 浏览器实证未通过（若输出 VERIFY_UNREACHABLE，请安装 playwright 与 chromium）"
fi

echo -e "\n${PASS_COLOR}========================================${RESET}"
echo -e "${PASS_COLOR}  全部 Release Gate 已通过，可安全合并/发布${RESET}"
echo -e "${PASS_COLOR}========================================${RESET}"
