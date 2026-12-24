#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../../../.." && pwd)"
if [[ -n "${HA_TMP_ROOT:-}" ]]; then
  EXT_TMP_ROOT="$HA_TMP_ROOT"
elif [[ -d "/Volumes/extension" ]]; then
  EXT_TMP_ROOT="/Volumes/extension/tmp/humanagent"
else
  EXT_TMP_ROOT="${HOME}/.cache/humanagent-verify"
fi
ORIG_HOME="${HOME}"

die() {
  echo "VERIFY_ERROR: $*" >&2
  exit 1
}

resolve_bin() {
  local explicit="${1:-}"
  if [[ -n "$explicit" ]]; then
    [[ -x "$explicit" ]] || die "specified binary is not executable: $explicit"
    echo "$explicit"
    return 0
  fi
  if [[ -n "${HUMANAGENT_BIN:-}" && -x "${HUMANAGENT_BIN}" ]]; then
    echo "${HUMANAGENT_BIN}"
    return 0
  fi
  if [[ -x "$REPO_ROOT/target/debug/humanagent-rs" ]]; then
    echo "$REPO_ROOT/target/debug/humanagent-rs"
    return 0
  fi
  if [[ -x "$REPO_ROOT/target/release/humanagent-rs" ]]; then
    echo "$REPO_ROOT/target/release/humanagent-rs"
    return 0
  fi
  local cargo_target="${CARGO_TARGET_DIR:-}"
  if [[ -n "$cargo_target" && -x "$cargo_target/debug/humanagent-rs" ]]; then
    echo "$cargo_target/debug/humanagent-rs"
    return 0
  fi
  if [[ -x "/Volumes/Intel/cargo-target/debug/humanagent-rs" ]]; then
    echo "/Volumes/Intel/cargo-target/debug/humanagent-rs"
    return 0
  fi
  die "humanagent-rs binary not found; build with 'cargo build --bin humanagent-rs' or pass --bin <path>"
}

ensure_ext_path() {
  local p="$1"
  case "$p" in
    /tmp/*|/private/tmp/*|/var/folders/*)
      die "refusing forbidden temp path: $p (use $EXT_TMP_ROOT/...)"
      ;;
  esac
}

cmd_launch() {
  local run_dir=""
  local bin_arg=""
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --run-dir) run_dir="$2"; shift 2 ;;
      --bin) bin_arg="$2"; shift 2 ;;
      *) die "unknown launch flag: $1" ;;
    esac
  done
  if [[ -z "$run_dir" ]]; then
    run_dir="$EXT_TMP_ROOT/verify-$(date +%Y%m%d-%H%M%S)-$$"
  fi
  ensure_ext_path "$run_dir"
  local bin
  bin="$(resolve_bin "$bin_arg")"

  mkdir -p "$run_dir/home" "$run_dir/data" "$run_dir/workspace"
  echo "$bin" > "$run_dir/bin_path"

  local sealed_dir="${APPSDK_SEALED_CHIPS_DIR:-$ORIG_HOME/.local/share/appsdk/chips/sealed}"
  local ui_root="$REPO_ROOT/docs/ui"
  local log_file="$run_dir/serve.log"

  HOME="$run_dir/home" \
  HUMANAGENT_DATA_ROOT="$run_dir/data" \
  ZTERM_DAEMON_RUNTIME_FILE="disabled" \
  HUMANAGENT_DISABLE_CLUSTER_DISCOVERY="1" \
  APPSDK_SEALED_CHIPS_DIR="$sealed_dir" \
    "$bin" serve \
      --provider fake \
      --data-root "$run_dir/data" \
      --workspace "$run_dir/workspace" \
      --ui-root "$ui_root" \
      --port 0 \
      >"$log_file" 2>&1 &
  local pid=$!
  echo "$pid" > "$run_dir/server.pid"

  local base_url=""
  local i
  for i in $(seq 1 60); do
    if ! kill -0 "$pid" 2>/dev/null; then
      cat "$log_file" >&2 || true
      die "humanagent-rs exited prematurely (pid=$pid)"
    fi
    base_url="$(grep -Eo 'http://127\.0\.0\.1:[0-9]+' "$log_file" | head -n 1 || true)"
    if [[ -n "$base_url" ]]; then
      if curl -fsS --max-time 2 "$base_url/api/health" >/dev/null 2>&1; then
        break
      fi
    fi
    sleep 0.25
  done

  if [[ -z "$base_url" ]]; then
    cat "$log_file" >&2 || true
    die "timed out waiting for server URL in $log_file"
  fi
  curl -fsS --max-time 3 "$base_url/api/health" >/dev/null
  curl -fsS --max-time 3 "$base_url/api/workspaces" >/dev/null
  echo "$base_url" > "$run_dir/base_url"

  python3 - "$run_dir" "$pid" "$base_url" "$bin" <<'PY'
import json, sys
print(json.dumps({
    "ok": True,
    "step": "launch",
    "runDir": sys.argv[1],
    "pid": int(sys.argv[2]),
    "baseUrl": sys.argv[3],
    "bin": sys.argv[4],
}, indent=2))
PY
}

cmd_doctor() {
  local run_dir=""
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --run-dir) run_dir="$2"; shift 2 ;;
      *) die "unknown doctor flag: $1" ;;
    esac
  done
  [[ -n "$run_dir" ]] || die "doctor requires --run-dir"
  [[ -f "$run_dir/server.pid" ]] || die "missing $run_dir/server.pid"
  [[ -f "$run_dir/base_url" ]] || die "missing $run_dir/base_url"

  local pid base_url
  pid="$(cat "$run_dir/server.pid")"
  base_url="$(cat "$run_dir/base_url")"

  kill -0 "$pid" 2>/dev/null || die "recorded server pid=$pid is not alive"
  [[ -w "$run_dir/data" ]] || die "data root not writable: $run_dir/data"

  local health ws
  health="$(curl -fsS --max-time 5 "$base_url/api/health")"
  ws="$(curl -fsS --max-time 5 "$base_url/api/workspaces")"

  python3 - "$pid" "$base_url" "$health" "$ws" <<'PY'
import json, sys
health = json.loads(sys.argv[3])
ws = json.loads(sys.argv[4])
assert health.get("ok") is True, f"unhealthy response: {health}"
if isinstance(ws, list):
    global_count = 0
    ws_count = len(ws)
else:
    global_count = len(ws.get("globalProjects", []))
    ws_count = len(ws.get("workspaces", []))
assert global_count >= 1, f"expected at least 1 globalProject, got {ws}"
print(json.dumps({
    "ok": True,
    "step": "doctor",
    "pid": int(sys.argv[1]),
    "baseUrl": sys.argv[2],
    "engine": health.get("engine"),
    "globalProjectCount": global_count,
    "workspaceCount": ws_count,
}, indent=2))
PY
}

cmd_drive() {
  local run_dir=""
  local evidence_dir=""
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --run-dir) run_dir="$2"; shift 2 ;;
      --evidence-dir) evidence_dir="$2"; shift 2 ;;
      *) die "unknown drive flag: $1" ;;
    esac
  done
  [[ -n "$run_dir" ]] || die "drive requires --run-dir"
  [[ -n "$evidence_dir" ]] || die "drive requires --evidence-dir"
  ensure_ext_path "$evidence_dir"

  local abs_run abs_ev
  mkdir -p "$evidence_dir"
  abs_run="$(cd "$run_dir" && pwd)"
  abs_ev="$(cd "$evidence_dir" && pwd)"
  case "$abs_ev" in
    "$abs_run"|"$abs_run"/*)
      die "evidence dir ($abs_ev) must be outside run dir ($abs_run) so proof survives cleanup"
      ;;
  esac

  local base_url bin
  base_url="$(cat "$abs_run/base_url")"
  bin="$(cat "$abs_run/bin_path")"

  local health_code ws_code chat_code tasks_code cli_exit=0
  health_code="$(curl -sS -o "$abs_ev/health.json" -w '%{http_code}' --max-time 5 "$base_url/api/health")"
  ws_code="$(curl -sS -o "$abs_ev/workspaces.json" -w '%{http_code}' --max-time 5 "$base_url/api/workspaces")"

  cat > "$abs_ev/chat_request.json" <<'JSON'
{"input":"verify-humanagent smoke check","agentKey":"global:ceo"}
JSON
  chat_code="$(curl -sS -o "$abs_ev/chat_response.json" -w '%{http_code}' --max-time 15 \
    -X POST -H 'content-type: application/json' \
    --data @"$abs_ev/chat_request.json" \
    "$base_url/api/chat")"

  tasks_code="$(curl -sS -o "$abs_ev/tasks_after.json" -w '%{http_code}' --max-time 5 "$base_url/api/tasks")"

  set +e
  "$bin" projects --url "$base_url" --json >"$abs_ev/cli_projects.json" 2>"$abs_ev/cli_projects.stderr"
  cli_exit=$?
  set -e
  echo "$cli_exit" > "$abs_ev/cli_projects.exit"

  [[ "$health_code" == "200" ]] || die "health returned HTTP $health_code"
  [[ "$ws_code" == "200" ]] || die "workspaces returned HTTP $ws_code"
  [[ "$chat_code" == "200" ]] || die "post /api/chat returned HTTP $chat_code: $(cat "$abs_ev/chat_response.json")"
  [[ "$tasks_code" == "200" ]] || die "get /api/tasks returned HTTP $tasks_code"
  [[ "$cli_exit" -eq 0 ]] || die "cli projects exited with $cli_exit: $(cat "$abs_ev/cli_projects.stderr")"

  python3 - "$abs_ev" "$base_url" "$health_code" "$ws_code" "$chat_code" "$tasks_code" "$cli_exit" <<'PY'
import json, os, sys
from datetime import datetime, timezone
ev, base_url, hc, wc, cc, tc, ce = sys.argv[1:]
tasks = json.load(open(os.path.join(ev, "tasks_after.json")))
task_list = tasks.get("tasks", []) if isinstance(tasks, dict) else tasks
assert len(task_list) >= 1, f"expected at least 1 task after POST /api/chat, got {tasks}"
manifest = {
    "ok": True,
    "step": "drive",
    "timestamp": datetime.now(timezone.utc).isoformat(),
    "baseUrl": base_url,
    "features": [
        "daemon-health-and-cli",
        "workspace-and-chat-routing",
        "task-and-approval-lifecycle",
        "project-center-and-projection",
    ],
    "checks": {
        "healthHttp": int(hc),
        "workspacesHttp": int(wc),
        "chatHttp": int(cc),
        "tasksAfterHttp": int(tc),
        "tasksCount": len(task_list),
        "cliProjectsExit": int(ce),
    },
    "artifacts": sorted(os.listdir(ev)),
}
with open(os.path.join(ev, "manifest.json"), "w", encoding="utf-8") as f:
    json.dump(manifest, f, indent=2)
print(json.dumps(manifest, indent=2))
PY
}

cmd_cleanup() {
  local run_dir=""
  local evidence_dir=""
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --run-dir) run_dir="$2"; shift 2 ;;
      --evidence-dir) evidence_dir="$2"; shift 2 ;;
      *) die "unknown cleanup flag: $1" ;;
    esac
  done
  [[ -n "$run_dir" ]] || die "cleanup requires --run-dir"
  ensure_ext_path "$run_dir"

  local pid=""
  if [[ -f "$run_dir/server.pid" ]]; then
    pid="$(cat "$run_dir/server.pid")"
    if [[ -n "$pid" ]] && kill -0 "$pid" 2>/dev/null; then
      kill -TERM "$pid" 2>/dev/null || true
      local i
      for i in $(seq 1 20); do
        kill -0 "$pid" 2>/dev/null || break
        sleep 0.1
      done
      if kill -0 "$pid" 2>/dev/null; then
        kill -KILL "$pid" 2>/dev/null || true
        sleep 0.1
      fi
    fi
    if [[ -n "$pid" ]] && kill -0 "$pid" 2>/dev/null; then
      die "failed to stop recorded server pid=$pid"
    fi
  fi

  if [[ -d "$run_dir" ]]; then
    rm -rf "$run_dir"
  fi

  local proof_survived=false
  if [[ -n "$evidence_dir" ]]; then
    [[ -f "$evidence_dir/manifest.json" ]] || die "evidence manifest missing after cleanup: $evidence_dir/manifest.json"
    proof_survived=true
  fi

  python3 - "$run_dir" "${pid:-0}" "$proof_survived" "${evidence_dir:-}" <<'PY'
import json, sys
print(json.dumps({
    "ok": True,
    "step": "cleanup",
    "removedRunDir": sys.argv[1],
    "stoppedPid": int(sys.argv[2]),
    "proofSurvived": sys.argv[3] == "true",
    "evidenceDir": sys.argv[4] or None,
}, indent=2))
PY
}

cmd_self_proof() {
  local bin_arg=""
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --bin) bin_arg="$2"; shift 2 ;;
      *) die "unknown self-proof flag: $1" ;;
    esac
  done
  local stamp run_dir ev_dir
  stamp="$(date +%Y%m%d-%H%M%S)-$$"
  run_dir="$EXT_TMP_ROOT/verify-$stamp"
  ev_dir="$EXT_TMP_ROOT/evidence-$stamp"
  ensure_ext_path "$run_dir"
  ensure_ext_path "$ev_dir"

  trap 'cmd_cleanup --run-dir "$run_dir" >/dev/null 2>&1 || true' EXIT

  local launch_args=(--run-dir "$run_dir")
  if [[ -n "$bin_arg" ]]; then
    launch_args+=(--bin "$bin_arg")
  fi
  cmd_launch "${launch_args[@]}"
  cmd_doctor --run-dir "$run_dir"
  cmd_drive --run-dir "$run_dir" --evidence-dir "$ev_dir"
  trap - EXIT
  cmd_cleanup --run-dir "$run_dir" --evidence-dir "$ev_dir"
}

sub="${1:-}"
shift || true
case "$sub" in
  launch) cmd_launch "$@" ;;
  doctor) cmd_doctor "$@" ;;
  drive) cmd_drive "$@" ;;
  cleanup) cmd_cleanup "$@" ;;
  self-proof) cmd_self_proof "$@" ;;
  *)
    echo "Usage: verify-humanagent.sh <launch|doctor|drive|cleanup|self-proof> [options]" >&2
    exit 1
    ;;
esac
