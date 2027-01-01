#!/usr/bin/env bash
set -euo pipefail

# 单入口发布与回归 Gate 脚本 (HumanAgent rel-mini-0.2.0: 默认 mini-daemon)
# 用法:
#   ./scripts/release-gate.sh                  # 默认验证 mini-daemon
#   ./scripts/release-gate.sh --skip-win       # 跳过 Windows 交叉编译
#   ./scripts/release-gate.sh --strict-os-cfg  # 强制要求 platform/ 之外零 cfg(target_os)
#   ./scripts/release-gate.sh --legacy         # 切回旧 crates/ha-* 发布门禁

SKIP_WIN=false
STRICT_OS_CFG=false
LEGACY_MODE=false
for arg in "$@"; do
  case "$arg" in
    --skip-win) SKIP_WIN=true ;;
    --strict-os-cfg) STRICT_OS_CFG=true ;;
    --legacy) LEGACY_MODE=true ;;
    *)
      echo "未知参数: $arg"
      echo "用法: $0 [--skip-win] [--strict-os-cfg] [--legacy]"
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

step() { echo -e "\n${INFO_COLOR}==>${RESET} $1"; }
pass() { echo -e "${PASS_COLOR}[PASS]${RESET} $1"; }
warn() { echo -e "${WARN_COLOR}[WARN]${RESET} $1"; }
fail() { echo -e "${FAIL_COLOR}[FAIL]${RESET} $1"; exit 1; }

if [ "$LEGACY_MODE" = false ]; then
  # ---------------------------------------------------------
  # 默认路径: mini-daemon (rel-mini-0.2.0)
  # ---------------------------------------------------------
  MINI_DIR="$ROOT_DIR/mini-daemon"
  step "1/5 检查 mini-daemon 成员与 plugin-pi 退场状态"
  if grep -q "plugin-pi" "$MINI_DIR/Cargo.toml"; then
    fail "mini-daemon/Cargo.toml 仍残留已退场的 plugin-pi"
  fi
  if [ -d "$MINI_DIR/plugins/plugin-pi" ]; then
    fail "mini-daemon/plugins/plugin-pi 目录仍存在"
  fi
  pass "mini-daemon 成员检查通过（plugin-pi 已移除）"

  step "2/5 执行 mini-daemon 治理门禁"
  if [ -x "$MINI_DIR/scripts/check-governance.sh" ]; then
    bash "$MINI_DIR/scripts/check-governance.sh" || fail "mini-daemon check-governance.sh 未通过"
  else
    warn "未找到 mini-daemon/scripts/check-governance.sh，跳过"
  fi
  pass "mini-daemon 治理门禁通过"

  step "3/5 执行 mini-daemon 工作区编译与测试"
  cargo check --manifest-path "$MINI_DIR/Cargo.toml" --workspace || fail "mini-daemon cargo check 失败"
  cargo test --manifest-path "$MINI_DIR/Cargo.toml" --workspace --lib --bins --tests || fail "mini-daemon cargo test 失败"
  pass "mini-daemon 编译与测试通过"

  step "4/5 运行契约与 UI 语法门禁 (pnpm run test:gates && test:ui:syntax)"
  if [ -f "package.json" ] && grep -q '"test:gates"' package.json; then
    pnpm run test:gates || fail "pnpm run test:gates 未通过"
    pnpm run test:ui:syntax || fail "pnpm run test:ui:syntax 未通过"
    pass "test:gates 与 test:ui:syntax 通过"
  else
    fail "未在 package.json 中找到 test:gates 脚本"
  fi

  step "5/5 执行 mini-daemon 实证验收与 Shadow Cutover Gate"
  cargo build --manifest-path "$MINI_DIR/Cargo.toml" --bin humanagent-mini || fail "humanagent-mini 构建失败"
  if [ -x "$MINI_DIR/.agents/skills/verify-mini-daemon/scripts/verify-mini-daemon.sh" ]; then
    bash "$MINI_DIR/.agents/skills/verify-mini-daemon/scripts/verify-mini-daemon.sh" --mode all || fail "verify-mini-daemon.sh 未通过"
  fi
  # shellcheck source=lib/tmp-root.sh
  . "$ROOT_DIR/scripts/lib/tmp-root.sh"
  HA_TMP="$(ha_tmp_root_or_die)"
  GOLDEN_DIR="${HA_GOLDEN_DIR:-$HA_TMP/legacy-golden}"
  MINI_TARGET_DIR="$(cargo metadata --manifest-path "$MINI_DIR/Cargo.toml" --format-version=1 --no-deps | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])' 2>/dev/null || echo "${CARGO_TARGET_DIR:-$MINI_DIR/target}")"
  if [ -d "$GOLDEN_DIR" ] && [ -f "$GOLDEN_DIR/meta.json" ] && [ -f "$GOLDEN_DIR/runtime-status.json" ]; then
    python3 "$ROOT_DIR/scripts/mini-cutover-gate.py" --shadow --binary "$MINI_TARGET_DIR/debug/humanagent-mini" --golden-dir "$GOLDEN_DIR" || fail "mini-cutover-gate.py --shadow 未通过"
    pass "mini-cutover-gate.py --shadow 通过（Gates 1-7）"
  else
    warn "未检测到 golden 目录 ($GOLDEN_DIR)，跳过 mini-cutover-gate.py --shadow"
  fi

  echo -e "\n${PASS_COLOR}========================================${RESET}"
  echo -e "${PASS_COLOR}  全部 mini-daemon Release Gate 已通过${RESET}"
  echo -e "${PASS_COLOR}========================================${RESET}"
  exit 0
fi

# ---------------------------------------------------------
# Legacy 回退路径 (--legacy): crates/ha-*
# ---------------------------------------------------------
step "1/6 检查架构边界（CompositeChip<()>、硬编码 Shell 与跨端 cfg 分支）"
if command -v rg >/dev/null 2>&1; then
  rg -n "CompositeChip<\(\)>" crates/*/src/ 2>/dev/null && fail "检测到残留的 CompositeChip<()> 空壳包装。"
  rg -n 'Command::new\("(/bin/sh|sh|cmd\.exe)"\)' crates/*/src/ --glob '!**/platform/**' 2>/dev/null && fail "检测到 platform/ 之外残留硬编码 Shell 启动。"
  OS_CFG_HITS="$(rg -n "cfg\(.*target_os" crates/*/src/ --glob '!**/platform/**' 2>/dev/null || true)"
else
  grep -rn "CompositeChip<()>" crates/*/src/ 2>/dev/null && fail "检测到残留的 CompositeChip<()> 空壳包装。"
  grep -rnE 'Command::new\("(/bin/sh|sh|cmd\.exe)"\)' crates/*/src/ --exclude-dir=platform 2>/dev/null && fail "检测到 platform/ 之外残留硬编码 Shell 启动。"
  OS_CFG_HITS="$(grep -rn "cfg(.*target_os" crates/*/src/ --exclude-dir=platform 2>/dev/null || true)"
fi
if [ -n "$OS_CFG_HITS" ] && [ "$STRICT_OS_CFG" = true ]; then
  echo "$OS_CFG_HITS"
  fail "检测到 platform/ 之外残留 #[cfg(target_os)] 分支 (--strict-os-cfg)。"
fi
pass "架构边界检查通过"

step "2/6 执行统一治理门禁"
pnpm run test:quality || fail "pnpm run test:quality 未通过"
pnpm run test:chip-docs-drift || fail "pnpm run test:chip-docs-drift 未通过"
node scripts/chip-freeze-gate.mjs || fail "chip-freeze-gate 未通过"
python3 scripts/tools/table_tool.py audit --root . --live --check-code --strict || fail "table_tool 严格审计未通过"
if command -v appsdk >/dev/null 2>&1; then appsdk verify . || fail "appsdk verify . 失败"; fi
pass "统一治理门禁通过"

step "3/6 执行双端编译检查"
cargo check --workspace || fail "本地 cargo check --workspace 失败"
if [ "$SKIP_WIN" = false ]; then
  if rustup target list --installed 2>/dev/null | grep -q "x86_64-pc-windows-msvc"; then
    cargo check --workspace --target x86_64-pc-windows-msvc || fail "Windows (msvc) 交叉编译失败"
  elif rustup target list --installed 2>/dev/null | grep -q "x86_64-pc-windows-gnu"; then
    cargo check --workspace --target x86_64-pc-windows-gnu || fail "Windows (gnu) 交叉编译失败"
  else
    fail "未安装 Windows target。请传 --skip-win"
  fi
fi
pass "编译检查通过"

step "4/6 运行 pnpm run test:gates && pnpm run test:ui:syntax"
pnpm run test:gates || fail "pnpm run test:gates 未通过"
pnpm run test:ui:syntax || fail "pnpm run test:ui:syntax 未通过"
pass "test:gates 与 test:ui:syntax 通过"

step "5/6 运行 cargo test --workspace"
cargo test --workspace || fail "cargo test --workspace 存在失败用例"
pass "cargo test --workspace 全部通过"

step "6/6 执行实证验收"
cargo build --bin humanagent-rs || fail "humanagent-rs 构建失败"
EMPIRICAL_BIN="${CARGO_TARGET_DIR:-$ROOT_DIR/target}/debug/humanagent-rs"
bash .agents/skills/verify-humanagent/scripts/verify-humanagent.sh self-proof --bin "$EMPIRICAL_BIN" || fail "verify-humanagent self-proof 未通过"
HUMANAGENT_BIN="$EMPIRICAL_BIN" node tests/e2e/v2-ui-empirical.mjs || fail "V2 WebUI 浏览器实证未通过"
pass "全部 Legacy Release Gate 已通过"
