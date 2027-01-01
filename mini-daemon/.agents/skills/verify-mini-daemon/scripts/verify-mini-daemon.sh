#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../../../.." && pwd)"
MODE="all"
EVIDENCE_DIR="${ROOT}/.agents/skills/verify-mini-daemon/evidence"
TARGET_DIR="/Volumes/Intel/cargo-target/debug"
TMP_PARENT="/Volumes/extension/tmp/humanagent"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --mode)
      MODE="${2:?missing value for --mode}"
      shift 2
      ;;
    --evidence-dir)
      EVIDENCE_DIR="${2:?missing value for --evidence-dir}"
      shift 2
      ;;
    --target-dir)
      TARGET_DIR="${2:?missing value for --target-dir}"
      shift 2
      ;;
    *)
      echo "[verify-mini-daemon] unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

RUN_ID="$$"
RUN_DIR="${TMP_PARENT}/mini-daemon-verify-${RUN_ID}"
D2_DIR="${TMP_PARENT}/mini-daemon-verify-2"
D6_DIR="${TMP_PARENT}/mini-daemon-verify-shadow-${RUN_ID}"
D7_DIR="${TMP_PARENT}/mini-daemon-verify-7"
PID_DIR="${RUN_DIR}/pids"

mkdir -p "${TMP_PARENT}" "${RUN_DIR}" "${D2_DIR}" "${D6_DIR}" "${D7_DIR}" "${PID_DIR}" "${EVIDENCE_DIR}"

cleanup() {
  local exit_code=$?
  local leaked=0

  if [[ -d "${PID_DIR}" ]]; then
    shopt -s nullglob
    for pf in "${PID_DIR}"/*.pid; do
      local pid
      pid="$(cat "${pf}" 2>/dev/null || true)"
      if [[ -n "${pid}" ]] && kill -0 "${pid}" 2>/dev/null; then
        kill -TERM "${pid}" 2>/dev/null || true
        local tries=0
        while kill -0 "${pid}" 2>/dev/null && [[ ${tries} -lt 30 ]]; do
          sleep 0.1
          tries=$((tries + 1))
        done
        if kill -0 "${pid}" 2>/dev/null; then
          kill -KILL "${pid}" 2>/dev/null || true
          sleep 0.1
        fi
        if kill -0 "${pid}" 2>/dev/null; then
          echo "[verify-mini-daemon][FAIL] leaked PID=${pid} from ${pf}" >&2
          leaked=$((leaked + 1))
        fi
      fi
    done
    shopt -u nullglob
  fi

  rm -rf "${RUN_DIR}" "${D2_DIR}" "${D6_DIR}" "${D7_DIR}"

  if [[ -e "${RUN_DIR}" || -e "${D2_DIR}" || -e "${D6_DIR}" || -e "${D7_DIR}" ]]; then
    echo "[verify-mini-daemon][FAIL] leftover temp dir after cleanup" >&2
    leaked=$((leaked + 1))
  fi

  if [[ ${exit_code} -eq 0 && ${leaked} -eq 0 ]]; then
    if [[ ! -f "${EVIDENCE_DIR}/manifest.json" ]]; then
      echo "[verify-mini-daemon][FAIL] evidence manifest missing after cleanup: ${EVIDENCE_DIR}/manifest.json" >&2
      exit 1
    fi
    python3 - "${EVIDENCE_DIR}/manifest.json" "${RUN_DIR}" "${D2_DIR}" "${D6_DIR}" "${D7_DIR}" <<'PY'
import json, os, sys
manifest_path, run_dir, d2_dir, d6_dir, d7_dir = sys.argv[1:6]
with open(manifest_path, "r", encoding="utf-8") as fh:
    data = json.load(fh)
data["cleanup"] = {
    "leakedPids": 0,
    "runDirRemoved": not os.path.exists(run_dir),
    "d2DirRemoved": not os.path.exists(d2_dir),
    "d6DirRemoved": not os.path.exists(d6_dir),
    "d7DirRemoved": not os.path.exists(d7_dir),
    "evidenceSurvived": os.path.isfile(manifest_path),
}
with open(manifest_path, "w", encoding="utf-8") as fh:
    json.dump(data, fh, indent=2, ensure_ascii=False)
PY
    echo "[verify-mini-daemon] CLEANUP_OK: 0 leaked PIDs, temp dirs removed, evidence preserved at ${EVIDENCE_DIR}"
  fi

  if [[ ${leaked} -ne 0 ]]; then
    exit 1
  fi
  exit "${exit_code}"
}
trap cleanup EXIT

# Doctor Step 0: check compiled real binaries & zero-import WASM artifacts
for bin in humanagent-mini mini-rollback plugin-http-llm plugin-patrol; do
  if [[ ! -x "${TARGET_DIR}/${bin}" ]]; then
    echo "[verify-mini-daemon][FAIL] missing compiled binary: ${TARGET_DIR}/${bin}" >&2
    exit 1
  fi
done
for wasm in wasm_chip_v1.wasm wasm_chip_v2_faulty.wasm wasm_chip_legacy.wasm; do
  if [[ ! -f "${ROOT}/plugins/wasm-chips/dist/${wasm}" ]]; then
    echo "[verify-mini-daemon][FAIL] missing wasm artifact: ${ROOT}/plugins/wasm-chips/dist/${wasm}" >&2
    exit 1
  fi
done

echo "[verify-mini-daemon] mode=${MODE} run_dir=${RUN_DIR} evidence_dir=${EVIDENCE_DIR}"

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
python3 -u "${SCRIPT_DIR}/runner.py" "${ROOT}" "${MODE}" "${TARGET_DIR}" "${RUN_DIR}" "${D2_DIR}" "${D6_DIR}" "${D7_DIR}" "${PID_DIR}" "${EVIDENCE_DIR}"
