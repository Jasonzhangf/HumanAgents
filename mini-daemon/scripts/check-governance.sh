#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SKILL_TABLE_TOOL="${HOME}/.agents/skills/table-driven-architecture/scripts/table_tool.py"
REPO_TABLE_TOOL="${ROOT}/../scripts/tools/table_tool.py"
if [[ -n "${TABLE_TOOL_PATH:-}" ]]; then
  TABLE_TOOL="${TABLE_TOOL_PATH}"
  TABLE_TOOL_MODE="repo"
elif [[ -f "${SKILL_TABLE_TOOL}" ]]; then
  TABLE_TOOL="${SKILL_TABLE_TOOL}"
  TABLE_TOOL_MODE="skill"
else
  TABLE_TOOL="${REPO_TABLE_TOOL}"
  TABLE_TOOL_MODE="repo"
fi
if [[ -n "${CHIP_NETLIST_PATH:-}" ]]; then
  CHIP_NETLIST_CMD=("python3" "${CHIP_NETLIST_PATH}" "build")
elif [[ -x "${HOME}/.local/bin/chip-netlist" ]]; then
  CHIP_NETLIST_CMD=("${HOME}/.local/bin/chip-netlist" "build")
elif command -v chip-netlist >/dev/null 2>&1; then
  CHIP_NETLIST_CMD=("chip-netlist" "build")
else
  CHIP_NETLIST_CMD=("python3" "${ROOT}/../scripts/tools/chip-netlist.py" "build")
fi
if command -v appsdk >/dev/null 2>&1; then
  APPSD_BIN="appsdk"
elif [[ -x "${HOME}/.cargo/bin/appsdk" ]]; then
  APPSD_BIN="${HOME}/.cargo/bin/appsdk"
else
  APPSD_BIN="appsdk"
fi
NN_CODE="${HOME}/.local/bin/nn-code"

echo "[governance] root=${ROOT}"

# 1. Forbid reuse baseline and waivers files (Day-1 zero debt)
if [[ -e "${ROOT}/.appsdk/reuse-baseline.json" ]]; then
  echo "[FAIL] forbidden file exists: ${ROOT}/.appsdk/reuse-baseline.json" >&2
  exit 1
fi
if [[ -e "${ROOT}/.appsdk/reuse-waivers.json" ]]; then
  echo "[FAIL] forbidden file exists: ${ROOT}/.appsdk/reuse-waivers.json" >&2
  exit 1
fi

# 2. Single-file LOC <= 1000 for EVERY .rs under crates/ and plugins/
#    and total production (non-test) LOC <= 300 for crates/mini-rollback/src/**/*.rs
python3 - "${ROOT}" <<'PY'
import os
import sys

root = sys.argv[1]
max_file_loc = 1000
max_rollback_prod_loc = 300
violations = []

for sub in ("crates", "plugins"):
    base = os.path.join(root, sub)
    if not os.path.isdir(base):
        continue
    for dirpath, dirnames, filenames in os.walk(base):
        dirnames[:] = [d for d in dirnames if d != "target"]
        for fn in filenames:
            if not fn.endswith(".rs"):
                continue
            full = os.path.join(dirpath, fn)
            rel = os.path.relpath(full, root)
            with open(full, "r", encoding="utf-8") as fh:
                lines = fh.readlines()
            if len(lines) > max_file_loc:
                violations.append(f"{rel}: {len(lines)} lines > {max_file_loc}")

rollback_src = os.path.join(root, "crates", "mini-rollback", "src")
rollback_prod = 0
if os.path.isdir(rollback_src):
    for dirpath, _, filenames in os.walk(rollback_src):
        for fn in filenames:
            if not fn.endswith(".rs"):
                continue
            full = os.path.join(dirpath, fn)
            with open(full, "r", encoding="utf-8") as fh:
                for line in fh:
                    if line.lstrip().startswith("#[cfg(test)]"):
                        break
                    rollback_prod += 1

if rollback_prod > max_rollback_prod_loc:
    violations.append(
        f"crates/mini-rollback/src production LOC: {rollback_prod} > {max_rollback_prod_loc}"
    )

# Cross-file duplicated RPC server loop guard outside plugins/common
rpc_loop_markers = ("UnixListener::bind", "run_stdio_loop", "SidecarServerLoop")
for dirpath, dirnames, filenames in os.walk(os.path.join(root, "plugins")):
    dirnames[:] = [d for d in dirnames if d != "target"]
    for fn in filenames:
        if not fn.endswith(".rs"):
            continue
        full = os.path.join(dirpath, fn)
        rel = os.path.relpath(full, root)
        if rel.startswith("plugins/common/"):
            continue
        with open(full, "r", encoding="utf-8") as fh:
            text = fh.read()
        for marker in rpc_loop_markers:
            if marker in text:
                violations.append(f"{rel}: duplicated sidecar RPC loop marker `{marker}` outside plugins/common")

if violations:
    for v in violations:
        print(f"[FAIL] {v}", file=sys.stderr)
    sys.exit(1)

print(f"[OK] LOC checks passed (mini-rollback prod LOC={rollback_prod}/{max_rollback_prod_loc})")
PY

# 3. Validate all canonical DAGPipe graphs
echo "[governance] validating DAGPipe graphs..."
shopt -s nullglob
graphs=("${ROOT}"/docs/dagpipe/graphs/*.graph.json)
if [[ ${#graphs[@]} -eq 0 ]]; then
  echo "[FAIL] no DAGPipe graph files found under ${ROOT}/docs/dagpipe/graphs/" >&2
  exit 1
fi
for g in "${graphs[@]}"; do
  if command -v dagpipe >/dev/null 2>&1; then
    dagpipe graph validate "$g"
  else
    "${APPSD_BIN}" dagpipe validate "$g"
  fi
done
echo "[OK] ${#graphs[@]} DAGPipe graphs validated"

# 4. Table Standard v1, strict extraction & live ontology audit
echo "[governance] running table_tool.py (${TABLE_TOOL_MODE})..."
if [[ "${TABLE_TOOL_MODE}" == "skill" ]]; then
  python3 "${TABLE_TOOL}" check-standard --root "${ROOT}" --strict
fi
python3 "${TABLE_TOOL}" extract --root "${ROOT}" --strict
python3 "${TABLE_TOOL}" audit --root "${ROOT}" --live --check-code --strict
echo "[OK] table_tool.py passed"

# 5. Chip netlist strict verification
echo "[governance] running chip-netlist build..."
"${CHIP_NETLIST_CMD[@]}" --root "${ROOT}" --strict --require-registry --enforce-reuse --enforce-zero-branch > /dev/null
echo "[OK] chip-netlist passed"

# 6. AppSDK verify
echo "[governance] running appsdk verify..."
"${APPSD_BIN}" verify "${ROOT}"
echo "[OK] appsdk verify passed"

# 7. nn-code incremental/repo check (if installed)
if [[ -x "${NN_CODE}" ]]; then
  echo "[governance] running nn-code check..."
  set +e
  nn_out="$("${NN_CODE}" check --repo "${ROOT}" --compact 2>&1)"
  nn_rc=$?
  set -e
  case "${nn_rc}" in
    0) echo "[OK] nn-code check passed" ;;
    1|4)
      printf '%s\n' "${nn_out}" >&2
      exit "${nn_rc}"
      ;;
    2)
      echo "[WARN] nn-code check incomplete (RC=2): ${nn_out}" >&2
      ;;
    *)
      printf '%s\n' "${nn_out}" >&2
      exit "${nn_rc}"
      ;;
  esac
fi

# 8. Workspace cargo check
echo "[governance] running cargo check --workspace..."
cargo check --manifest-path "${ROOT}/Cargo.toml" --workspace
echo "[OK] all mini-daemon governance gates passed"
