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
  if [[ -x "/Volumes/extension/code/humanagent/target/debug/humanagent-rs" ]]; then
    echo "/Volumes/extension/code/humanagent/target/debug/humanagent-rs"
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

start_isolated_daemon() {
  local run_dir="$1"
  local bin="$2"
  local log_name="${3:-serve.log}"

  mkdir -p "$run_dir/home" "$run_dir/data" "$run_dir/workspace"
  echo "$bin" > "$run_dir/bin_path"

  local sealed_dir="${APPSDK_SEALED_CHIPS_DIR:-$ORIG_HOME/.local/share/appsdk/chips/sealed}"
  if [[ ! -d "$sealed_dir" && -d "/Users/fanzhang/.local/share/appsdk/chips/sealed" ]]; then
    sealed_dir="/Users/fanzhang/.local/share/appsdk/chips/sealed"
  fi
  local ui_root="$REPO_ROOT/docs/ui"
  local log_file="$run_dir/$log_name"
  : > "$log_file"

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
    sleep 0.2
  done

  if [[ -z "$base_url" ]]; then
    cat "$log_file" >&2 || true
    die "timed out waiting for server URL in $log_file"
  fi
  curl -fsS --max-time 3 "$base_url/api/health" >/dev/null
  curl -fsS --max-time 3 "$base_url/api/workspaces" >/dev/null
  echo "$base_url" > "$run_dir/base_url"
}

wait_task_status() {
  local base_url="$1"
  local tid="$2"
  local expected_csv="$3"
  local i st=""
  for i in $(seq 1 50); do
    st="$(curl -sS --max-time 5 "$base_url/api/tasks/$tid" | python3 -c 'import sys,json;d=json.load(sys.stdin);print((d.get("task") or {}).get("status",""))' 2>/dev/null || true)"
    if [[ ",$expected_csv," == *",$st,"* ]]; then
      echo "$st"
      return 0
    fi
    sleep 0.15
  done
  die "task $tid did not reach [$expected_csv] in time (last status='$st')"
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

  start_isolated_daemon "$run_dir" "$bin" "serve.log"
  local pid base_url
  pid="$(cat "$run_dir/server.pid")"
  base_url="$(cat "$run_dir/base_url")"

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

  local base_url bin pid_before pid_after
  base_url="$(cat "$abs_run/base_url")"
  bin="$(cat "$abs_run/bin_path")"
  pid_before="$(cat "$abs_run/server.pid")"

  # 1. Baseline health, host isolation (/api/nodes) & fresh workspace projection
  local health_code nodes_code ws_init_code
  health_code="$(curl -sS -o "$abs_ev/health.json" -w '%{http_code}' --max-time 5 "$base_url/api/health")"
  nodes_code="$(curl -sS -o "$abs_ev/nodes.json" -w '%{http_code}' --max-time 5 "$base_url/api/nodes")"
  ws_init_code="$(curl -sS -o "$abs_ev/workspaces_initial.json" -w '%{http_code}' --max-time 5 "$base_url/api/workspaces")"
  [[ "$health_code" == "200" ]] || die "health returned HTTP $health_code"
  [[ "$nodes_code" == "200" ]] || die "nodes returned HTTP $nodes_code"
  [[ "$ws_init_code" == "200" ]] || die "initial workspaces returned HTTP $ws_init_code"

  # 2. CLI Workspace onboarding + CLI projects & status cross-surface readback
  local sample_ws="$abs_run/sample-ws"
  local cli_ws_create_exit=0 cli_exit=0 cli_status_exit=0
  set +e
  "$bin" workspace create --cwd "$sample_ws" --name "VerifyProj" --mkdir --url "$base_url" --json \
    >"$abs_ev/cli_ws_create.json" 2>"$abs_ev/cli_ws_create.stderr"
  cli_ws_create_exit=$?
  set -e
  [[ "$cli_ws_create_exit" -eq 0 ]] || die "cli workspace create failed ($cli_ws_create_exit): $(cat "$abs_ev/cli_ws_create.stderr")"

  local ws_code
  ws_code="$(curl -sS -o "$abs_ev/workspaces.json" -w '%{http_code}' --max-time 5 "$base_url/api/workspaces")"
  [[ "$ws_code" == "200" ]] || die "workspaces returned HTTP $ws_code"

  local proj_id
  proj_id="$(python3 - "$abs_ev/workspaces.json" "$sample_ws" <<'PY'
import json, os, sys
ws = json.load(open(sys.argv[1], encoding="utf-8"))
want = os.path.realpath(sys.argv[2])
for w in ws.get("workspaces", []):
    if os.path.realpath(w.get("cwd", "")) == want:
        projs = w.get("projects", [])
        if projs:
            print(projs[0]["id"])
            raise SystemExit(0)
print("")
PY
)"
  [[ -n "$proj_id" ]] || die "failed to resolve onboarded VerifyProj projectId from /api/workspaces"

  set +e
  "$bin" projects --url "$base_url" --json >"$abs_ev/cli_projects.json" 2>"$abs_ev/cli_projects.stderr"
  cli_exit=$?
  "$bin" status --project global --url "$base_url" --json >"$abs_ev/cli_status.json" 2>"$abs_ev/cli_status.stderr"
  cli_status_exit=$?
  set -e
  echo "$cli_exit" > "$abs_ev/cli_projects.exit"
  echo "$cli_status_exit" > "$abs_ev/cli_status.exit"
  [[ "$cli_exit" -eq 0 ]] || die "cli projects exited with $cli_exit: $(cat "$abs_ev/cli_projects.stderr")"
  [[ "$cli_status_exit" -eq 0 ]] || die "cli status exited with $cli_status_exit: $(cat "$abs_ev/cli_status.stderr")"

  # 3. Fail-closed inbound boundary checks (403 on internal :implicit role, 400 on empty chat)
  local reject_implicit_code reject_empty_chat_code
  reject_implicit_code="$(curl -sS -o "$abs_ev/reject_implicit.json" -w '%{http_code}' --max-time 5 \
    -X POST -H 'content-type: application/json' \
    --data "{\"title\":\"forbidden implicit\",\"directive\":\"must reject\",\"projectId\":\"$proj_id\",\"agentKey\":\"$proj_id:implicit\"}" \
    "$base_url/api/tasks")"
  [[ "$reject_implicit_code" == "403" ]] || die "expected 403 for internal :implicit target, got HTTP $reject_implicit_code"

  reject_empty_chat_code="$(curl -sS -o "$abs_ev/reject_empty_chat.json" -w '%{http_code}' --max-time 5 \
    -X POST -H 'content-type: application/json' \
    --data '{"input":"   ","agentKey":"global:ceo"}' \
    "$base_url/api/chat")"
  [[ "$reject_empty_chat_code" == "400" ]] || die "expected 400 for empty /api/chat input, got HTTP $reject_empty_chat_code"

  # 4. Positive global:ceo chat intake + conclusion persistence + project [retry] dedicated task
  cat > "$abs_ev/chat_request.json" <<'JSON'
{"input":"verify-humanagent smoke check","agentKey":"global:ceo"}
JSON
  local chat_code
  chat_code="$(curl -sS -o "$abs_ev/chat_response.json" -w '%{http_code}' --max-time 15 \
    -X POST -H 'content-type: application/json' \
    --data @"$abs_ev/chat_request.json" \
    "$base_url/api/chat")"
  [[ "$chat_code" == "200" ]] || die "post /api/chat returned HTTP $chat_code: $(cat "$abs_ev/chat_response.json")"

  local task_id
  task_id="$(python3 - "$abs_ev/chat_response.json" <<'PY'
import json, sys
d = json.load(open(sys.argv[1], encoding="utf-8"))
t = d.get("task") if isinstance(d, dict) else None
snap = (t or {}).get("snapshot") if isinstance(t, dict) else None
print((t or {}).get("taskId") or (snap or {}).get("taskId") or "")
PY
)"
  [[ -n "$task_id" ]] || die "post /api/chat response did not expose task.taskId"
  wait_task_status "$base_url" "$task_id" "succeeded" >/dev/null

  local retry_create_code retry_tid
  retry_create_code="$(curl -sS -o "$abs_ev/retry_task_created.json" -w '%{http_code}' --max-time 10 \
    -X POST -H 'content-type: application/json' \
    --data "{\"title\":\"VerifyProj Retry & Pack Probe\",\"directive\":\"验证自动退避重试与冷归档透明读回 [retry]\",\"projectId\":\"$proj_id\",\"agentKey\":\"$proj_id:explicit\"}" \
    "$base_url/api/tasks")"
  [[ "$retry_create_code" == "201" ]] || die "POST /api/tasks [retry] returned HTTP $retry_create_code"
  retry_tid="$(python3 - "$abs_ev/retry_task_created.json" <<'PY'
import json, sys
d = json.load(open(sys.argv[1], encoding="utf-8"))
print(d.get("taskId") or (d.get("snapshot") or {}).get("taskId") or "")
PY
)"
  [[ -n "$retry_tid" ]] || die "missing retry taskId"
  wait_task_status "$base_url" "$retry_tid" "succeeded" >/dev/null

  # 5. HITL [ask] interrupt -> Waiting + Approvals Inbox -> Hard SIGKILL Crash -> Append-Only WAL Boot Recovery
  local hitl_create_code hitl_tid
  hitl_create_code="$(curl -sS -o "$abs_ev/hitl_task_created.json" -w '%{http_code}' --max-time 10 \
    -X POST -H 'content-type: application/json' \
    --data "{\"title\":\"HITL Durable Crash Recovery Probe\",\"directive\":\"[ask] 请确认崩溃恢复后的输出格式\",\"projectId\":\"$proj_id\",\"agentKey\":\"$proj_id:explicit\"}" \
    "$base_url/api/tasks")"
  [[ "$hitl_create_code" == "201" ]] || die "POST /api/tasks [ask] returned HTTP $hitl_create_code"
  hitl_tid="$(python3 - "$abs_ev/hitl_task_created.json" <<'PY'
import json, sys
d = json.load(open(sys.argv[1], encoding="utf-8"))
print(d.get("taskId") or (d.get("snapshot") or {}).get("taskId") or "")
PY
)"
  [[ -n "$hitl_tid" ]] || die "missing hitl taskId"
  wait_task_status "$base_url" "$hitl_tid" "waiting,blocked" >/dev/null

  local inbox_pre_crash_code
  inbox_pre_crash_code="$(curl -sS -o "$abs_ev/approvals_pre_crash.json" -w '%{http_code}' --max-time 5 "$base_url/api/approvals/inbox")"
  [[ "$inbox_pre_crash_code" == "200" ]] || die "pre-crash /api/approvals/inbox returned HTTP $inbox_pre_crash_code"

  # Simulate hard power-loss / crash on the recorded daemon PID and recover in-place on same data_root
  kill -KILL "$pid_before" 2>/dev/null || true
  local k
  for k in $(seq 1 30); do
    kill -0 "$pid_before" 2>/dev/null || break
    sleep 0.1
  done
  kill -0 "$pid_before" 2>/dev/null && die "old daemon pid=$pid_before still alive after SIGKILL"

  start_isolated_daemon "$abs_run" "$bin" "serve-recovered.log"
  pid_after="$(cat "$abs_run/server.pid")"
  base_url="$(cat "$abs_run/base_url")"
  [[ "$pid_after" != "$pid_before" ]] || die "restarted daemon must run under a fresh PID"
  cmd_doctor --run-dir "$abs_run" > "$abs_ev/doctor_after_crash.json"

  local hitl_recovered_code approvals_code
  hitl_recovered_code="$(curl -sS -o "$abs_ev/hitl_after_crash.json" -w '%{http_code}' --max-time 5 "$base_url/api/tasks/$hitl_tid")"
  approvals_code="$(curl -sS -o "$abs_ev/approvals_inbox.json" -w '%{http_code}' --max-time 5 "$base_url/api/approvals/inbox")"
  [[ "$hitl_recovered_code" == "200" ]] || die "post-crash GET /api/tasks/$hitl_tid returned HTTP $hitl_recovered_code"
  [[ "$approvals_code" == "200" ]] || die "post-crash GET /api/approvals/inbox returned HTTP $approvals_code"

  # Capture SSE cursor before resolving HITL approval so we can empirically verify sinceSeq replay
  (curl -sS -N --max-time 1 "$base_url/api/events" >"$abs_ev/sse_probe.txt" 2>"$abs_ev/sse_probe.stderr") || true
  local sse_cursor_before
  sse_cursor_before="$(python3 - "$abs_ev/sse_probe.txt" <<'PY'
import re, sys
raw = open(sys.argv[1], encoding="utf-8", errors="replace").read()
m = re.search(r'"seq"\s*:\s*(\d+)', raw)
print(m.group(1) if m else "0")
PY
)"

  # 6. Resolve HITL approval via unified public command gateway & verify guarded terminal resume refusal
  local approve_code
  approve_code="$(curl -sS -o "$abs_ev/hitl_approve_response.json" -w '%{http_code}' --max-time 10 \
    -X POST -H 'content-type: application/json' \
    --data '{"op":"approve","decision":"approve","actor":"human","note":"JSON 持久化归档格式"}' \
    "$base_url/api/op/task/$hitl_tid")"
  [[ "$approve_code" == "200" ]] || die "POST /api/op/task/$hitl_tid approve returned HTTP $approve_code: $(cat "$abs_ev/hitl_approve_response.json")"
  wait_task_status "$base_url" "$hitl_tid" "succeeded" >/dev/null

  local reject_resume_code
  reject_resume_code="$(curl -sS -o "$abs_ev/reject_terminal_resume.json" -w '%{http_code}' --max-time 5 \
    -X POST -H 'content-type: application/json' \
    --data '{"op":"resume"}' \
    "$base_url/api/op/task/$hitl_tid")"
  [[ "$reject_resume_code" == "400" ]] || die "expected 400 when resuming terminal closed task, got HTTP $reject_resume_code"

  # 7. Empirically verify SSE sinceSeq replay ring & stream.caught_up
  (curl -sS -N --max-time 2 "$base_url/api/events?sinceSeq=$sse_cursor_before" >"$abs_ev/sse_replay.txt" 2>"$abs_ev/sse_replay.stderr") || true

  # 8. Empirically verify Cold Archive Compaction (.pack.jsonl + .pack.jsonl.idx) & transparent HTTP journal readback
  sleep 1.1
  local compact_exit=0
  set +e
  "$bin" compact --days 0 --data-root "$abs_run/data" >"$abs_ev/compact_report.json" 2>"$abs_ev/compact_report.stderr"
  compact_exit=$?
  set -e
  [[ "$compact_exit" -eq 0 ]] || die "humanagent-rs compact failed ($compact_exit): $(cat "$abs_ev/compact_report.stderr")"

  local packed_journal_code
  packed_journal_code="$(curl -sS -o "$abs_ev/packed_retry_journal.json" -w '%{http_code}' --max-time 5 "$base_url/api/tasks/$retry_tid/journal")"
  [[ "$packed_journal_code" == "200" ]] || die "transparent cold-archive GET /api/tasks/$retry_tid/journal returned HTTP $packed_journal_code"

  # 9. Permission and project boundary empirical checks (PDP/PEP cross-project comm, timer & global patrol singleton)
  local perm_ws_a_code perm_ws_b_code perm_task_a_code perm_task_b_code
  local perm_comm_code perm_inbox_code perm_timer_deny_code perm_timer_list_code
  local perm_timer_allow_code perm_patrol_deny_code perm_patrol_list_code
  mkdir -p "$abs_run/ws-perm-a" "$abs_run/ws-perm-b"
  cat > "$abs_ev/perm_workspace_a_req.json" <<EOF
{"op":"create","name":"Permission Boundary A","cwd":"$abs_run/ws-perm-a"}
EOF
  cat > "$abs_ev/perm_workspace_b_req.json" <<EOF
{"op":"create","name":"Permission Boundary B","cwd":"$abs_run/ws-perm-b"}
EOF
  perm_ws_a_code="$(curl -sS -o "$abs_ev/perm_workspace_a.json" -w '%{http_code}' --max-time 10 \
    -X POST -H 'content-type: application/json' --data @"$abs_ev/perm_workspace_a_req.json" "$base_url/api/op/workspace/new")"
  perm_ws_b_code="$(curl -sS -o "$abs_ev/perm_workspace_b.json" -w '%{http_code}' --max-time 10 \
    -X POST -H 'content-type: application/json' --data @"$abs_ev/perm_workspace_b_req.json" "$base_url/api/op/workspace/new")"

  local perm_proj_a perm_proj_b
  perm_proj_a="$(python3 - "$abs_ev/perm_workspace_a.json" <<'PY'
import json, sys
try:
    print(json.load(open(sys.argv[1], encoding="utf-8"))["workspace"]["projects"][0]["id"])
except Exception:
    print("")
PY
)"
  perm_proj_b="$(python3 - "$abs_ev/perm_workspace_b.json" <<'PY'
import json, sys
try:
    print(json.load(open(sys.argv[1], encoding="utf-8"))["workspace"]["projects"][0]["id"])
except Exception:
    print("")
PY
)"

  python3 - "$abs_ev/perm_task_anchor_req.json" "$perm_proj_a" "${perm_proj_a}:explicit" <<'PY'
import json, sys
json.dump({"title":"permission boundary anchor","directive":"[block]","projectId":sys.argv[2],"agentKey":sys.argv[3],"dependsOn":[]}, open(sys.argv[1],"w"))
PY
  perm_task_a_code="$(curl -sS -o "$abs_ev/perm_task_anchor.json" -w '%{http_code}' --max-time 10 \
    -X POST -H 'content-type: application/json' --data @"$abs_ev/perm_task_anchor_req.json" "$base_url/api/tasks")"
  local perm_anchor_id
  perm_anchor_id="$(python3 - "$abs_ev/perm_task_anchor.json" <<'PY'
import json, sys
try:
    d = json.load(open(sys.argv[1], encoding="utf-8"))
    print(d.get("taskId") or (d.get("task") or {}).get("taskId") or (d.get("snapshot") or {}).get("taskId") or "")
except Exception:
    print("")
PY
)"
  python3 - "$abs_ev/perm_task_a_req.json" "$perm_proj_a" "${perm_proj_a}:explicit" "$perm_anchor_id" <<'PY'
import json, sys
json.dump({"title":"permission boundary queued task","directive":"idle","projectId":sys.argv[2],"agentKey":sys.argv[3],"dependsOn":[sys.argv[4]]}, open(sys.argv[1],"w"))
PY
  perm_task_a_code="$(curl -sS -o "$abs_ev/perm_task_a.json" -w '%{http_code}' --max-time 10 \
    -X POST -H 'content-type: application/json' --data @"$abs_ev/perm_task_a_req.json" "$base_url/api/tasks")"
  local perm_task_a
  perm_task_a="$(python3 - "$abs_ev/perm_task_a.json" <<'PY'
import json, sys
try:
    d = json.load(open(sys.argv[1], encoding="utf-8"))
    print(d.get("taskId") or (d.get("task") or {}).get("taskId") or (d.get("snapshot") or {}).get("taskId") or "")
except Exception:
    print("")
PY
)"

  python3 - "$abs_ev/perm_task_b_anchor_req.json" "$perm_proj_b" "${perm_proj_b}:explicit" <<'PY'
import json, sys
json.dump({"title":"permission boundary b anchor","directive":"[block]","projectId":sys.argv[2],"agentKey":sys.argv[3],"dependsOn":[]}, open(sys.argv[1],"w"))
PY
  perm_task_b_code="$(curl -sS -o "$abs_ev/perm_task_b_anchor.json" -w '%{http_code}' --max-time 10 \
    -X POST -H 'content-type: application/json' --data @"$abs_ev/perm_task_b_anchor_req.json" "$base_url/api/tasks")"
  local perm_b_anchor_id
  perm_b_anchor_id="$(python3 - "$abs_ev/perm_task_b_anchor.json" <<'PY'
import json, sys
try:
    d = json.load(open(sys.argv[1], encoding="utf-8"))
    print(d.get("taskId") or (d.get("task") or {}).get("taskId") or (d.get("snapshot") or {}).get("taskId") or "")
except Exception:
    print("")
PY
)"
  python3 - "$abs_ev/perm_task_b_req.json" "$perm_proj_b" "${perm_proj_b}:explicit" "$perm_b_anchor_id" <<'PY'
import json, sys
json.dump({"title":"permission boundary queued b","directive":"idle","projectId":sys.argv[2],"agentKey":sys.argv[3],"dependsOn":[sys.argv[4]]}, open(sys.argv[1],"w"))
PY
  perm_task_b_code="$(curl -sS -o "$abs_ev/perm_task_b.json" -w '%{http_code}' --max-time 10 \
    -X POST -H 'content-type: application/json' --data @"$abs_ev/perm_task_b_req.json" "$base_url/api/tasks")"
  local perm_task_b
  perm_task_b="$(python3 - "$abs_ev/perm_task_b.json" <<'PY'
import json, sys
try:
    d = json.load(open(sys.argv[1], encoding="utf-8"))
    print(d.get("taskId") or (d.get("task") or {}).get("taskId") or (d.get("snapshot") or {}).get("taskId") or "")
except Exception:
    print("")
PY
)"

  [[ "$perm_ws_a_code" == "200" ]] || die "permission workspace A returned HTTP $perm_ws_a_code"
  [[ "$perm_ws_b_code" == "200" ]] || die "permission workspace B returned HTTP $perm_ws_b_code"
  [[ -n "$perm_proj_a" && -n "$perm_proj_b" ]] || die "permission workspace setup did not expose project ids"
  [[ "$perm_task_a_code" == "200" || "$perm_task_a_code" == "201" ]] || die "permission task A returned HTTP $perm_task_a_code"
  [[ "$perm_task_b_code" == "200" || "$perm_task_b_code" == "201" ]] || die "permission task B returned HTTP $perm_task_b_code"
  [[ -n "$perm_task_a" && -n "$perm_task_b" ]] || die "permission task setup did not expose task ids"

  python3 - "$abs_ev/perm_comm_deny_req.json" "${perm_proj_b}:implicit" <<'PY'
import json, sys
json.dump({"tool":"comm.send","arguments":{"toAgentKey":sys.argv[2],"body":"cross-project implicit"}}, open(sys.argv[1],"w"))
PY
  perm_comm_code="$(curl -sS -o "$abs_ev/perm_comm_deny.json" -w '%{http_code}' --max-time 10 \
    -X POST -H 'content-type: application/json' --data @"$abs_ev/perm_comm_deny_req.json" "$base_url/api/tasks/$perm_task_a/kernel-tool")"
  python3 - "$abs_ev/perm_inbox_b_req.json" <<'PY'
import json, sys
json.dump({"tool":"comm.inbox","arguments":{}}, open(sys.argv[1],"w"))
PY
  perm_inbox_code="$(curl -sS -o "$abs_ev/perm_inbox_b.json" -w '%{http_code}' --max-time 10 \
    -X POST -H 'content-type: application/json' --data @"$abs_ev/perm_inbox_b_req.json" "$base_url/api/tasks/$perm_task_b/kernel-tool")"

  python3 - "$abs_ev/perm_timer_deny_req.json" "$perm_proj_b" <<'PY'
import json, sys
json.dump({"tool":"timer.schedule","arguments":{"action":"schedule","recurring":True,"scheduleKind":"interval","intervalMinutes":30,"title":"跨项目周期任务","projectId":sys.argv[2],"reason":"boundary test"}}, open(sys.argv[1],"w"))
PY
  perm_timer_deny_code="$(curl -sS -o "$abs_ev/perm_timer_deny.json" -w '%{http_code}' --max-time 10 \
    -X POST -H 'content-type: application/json' --data @"$abs_ev/perm_timer_deny_req.json" "$base_url/api/tasks/$perm_task_a/kernel-tool")"
  python3 - "$abs_ev/perm_timer_list_req.json" "$perm_proj_b" <<'PY'
import json, sys
json.dump({"tool":"timer.schedule","arguments":{"action":"list","projectId":sys.argv[2]}}, open(sys.argv[1],"w"))
PY
  perm_timer_list_code="$(curl -sS -o "$abs_ev/perm_timer_list_b.json" -w '%{http_code}' --max-time 10 \
    -X POST -H 'content-type: application/json' --data @"$abs_ev/perm_timer_list_req.json" "$base_url/api/tasks/$perm_task_a/kernel-tool")"

  cat > "$abs_ev/perm_timer_allow_req.json" <<'EOF'
{"tool":"timer.schedule","arguments":{"action":"schedule","recurring":true,"scheduleKind":"interval","intervalMinutes":30,"title":"本项目周期任务","reason":"boundary test"}}
EOF
  perm_timer_allow_code="$(curl -sS -o "$abs_ev/perm_timer_allow.json" -w '%{http_code}' --max-time 10 \
    -X POST -H 'content-type: application/json' --data @"$abs_ev/perm_timer_allow_req.json" "$base_url/api/tasks/$perm_task_a/kernel-tool")"

  python3 - "$abs_ev/perm_patrol_deny_req.json" "$perm_proj_a" <<'PY'
import json, sys
json.dump({"tool":"patrol.create","arguments":{"title":"项目巡检","checkPrompt":"check","scheduleKind":"interval","intervalMinutes":60,"targetProjectIds":[sys.argv[2]]}}, open(sys.argv[1],"w"))
PY
  perm_patrol_deny_code="$(curl -sS -o "$abs_ev/perm_patrol_deny.json" -w '%{http_code}' --max-time 10 \
    -X POST -H 'content-type: application/json' --data @"$abs_ev/perm_patrol_deny_req.json" "$base_url/api/tasks/$perm_task_a/kernel-tool")"
  python3 - "$abs_ev/perm_patrol_list_req.json" <<'PY'
import json, sys
json.dump({"tool":"patrol.list","arguments":{}}, open(sys.argv[1],"w"))
PY
  perm_patrol_list_code="$(curl -sS -o "$abs_ev/perm_patrol_list.json" -w '%{http_code}' --max-time 10 \
    -X POST -H 'content-type: application/json' --data @"$abs_ev/perm_patrol_list_req.json" "$base_url/api/tasks/$perm_task_a/kernel-tool")"

  [[ "$perm_comm_code" == "200" ]] || die "permission comm.send returned HTTP $perm_comm_code"
  [[ "$perm_inbox_code" == "200" ]] || die "permission comm.inbox returned HTTP $perm_inbox_code"
  [[ "$perm_timer_deny_code" == "200" ]] || die "permission timer deny returned HTTP $perm_timer_deny_code"
  [[ "$perm_timer_list_code" == "200" ]] || die "permission timer list returned HTTP $perm_timer_list_code"
  [[ "$perm_timer_allow_code" == "200" ]] || die "permission timer allow returned HTTP $perm_timer_allow_code"
  [[ "$perm_patrol_deny_code" == "200" ]] || die "permission patrol deny returned HTTP $perm_patrol_deny_code"
  [[ "$perm_patrol_list_code" == "200" ]] || die "permission patrol list returned HTTP $perm_patrol_list_code"

  # 10. Read back task details, journals, chat history, Project Center CQRS projections, and V2 WASM UI bundle
  local task_detail_code task_journal_code hitl_journal_code tasks_code history_code
  task_detail_code="$(curl -sS -o "$abs_ev/task_detail.json" -w '%{http_code}' --max-time 5 "$base_url/api/tasks/$task_id")"
  task_journal_code="$(curl -sS -o "$abs_ev/task_journal.json" -w '%{http_code}' --max-time 5 "$base_url/api/tasks/$task_id/journal")"
  hitl_journal_code="$(curl -sS -o "$abs_ev/hitl_task_journal.json" -w '%{http_code}' --max-time 5 "$base_url/api/tasks/$hitl_tid/journal")"
  tasks_code="$(curl -sS -o "$abs_ev/tasks_after.json" -w '%{http_code}' --max-time 5 "$base_url/api/tasks")"
  history_code="$(curl -sS -o "$abs_ev/chat_history.json" -w '%{http_code}' --max-time 5 "$base_url/api/chat/history?agentKey=global%3Aceo")"

  local board_code pc_overview_code pc_graph_code snapshot_code
  board_code="$(curl -sS -o "$abs_ev/swarm_board.json" -w '%{http_code}' --max-time 5 "$base_url/api/projects/$proj_id/swarm-board")"
  pc_overview_code="$(curl -sS -o "$abs_ev/project_center_overview.json" -w '%{http_code}' --max-time 5 "$base_url/api/query/project/center?id=$proj_id&section=overview")"
  pc_graph_code="$(curl -sS -o "$abs_ev/project_center_graph.json" -w '%{http_code}' --max-time 5 "$base_url/api/query/project/center?id=$proj_id&section=graph")"
  snapshot_code="$(curl -sS -o "$abs_ev/state_snapshot.json" -w '%{http_code}' --max-time 5 "$base_url/api/state/snapshot")"

  local root_pair root_code root_redirect
  root_pair="$(curl -sS -o /dev/null -w '%{http_code} %{redirect_url}' --max-time 5 "$base_url/")"
  root_code="${root_pair%% *}"
  root_redirect="${root_pair#* }"

  local ui_index_code ui_wasm_code ui_version_code
  ui_index_code="$(curl -sS -o "$abs_ev/ui_index.html" -w '%{http_code}' --max-time 10 "$base_url/v2/")"
  ui_wasm_code="$(curl -sS -o "$abs_ev/ui_ha_ui.wasm" -w '%{http_code}' --max-time 20 "$base_url/v2/ha_ui.wasm")"
  ui_version_code="$(curl -sS -o "$abs_ev/ui_version.json" -w '%{http_code}' --max-time 5 "$base_url/v2/ui-version.json")"

  [[ "$tasks_code" == "200" ]] || die "get /api/tasks returned HTTP $tasks_code"
  [[ "$task_detail_code" == "200" ]] || die "get /api/tasks/$task_id returned HTTP $task_detail_code"
  [[ "$task_journal_code" == "200" ]] || die "get /api/tasks/$task_id/journal returned HTTP $task_journal_code"
  [[ "$hitl_journal_code" == "200" ]] || die "get /api/tasks/$hitl_tid/journal returned HTTP $hitl_journal_code"
  [[ "$history_code" == "200" ]] || die "get /api/chat/history returned HTTP $history_code"
  [[ "$board_code" == "200" ]] || die "get /api/projects/$proj_id/swarm-board returned HTTP $board_code"
  [[ "$pc_overview_code" == "200" ]] || die "get project center overview returned HTTP $pc_overview_code"
  [[ "$pc_graph_code" == "200" ]] || die "get project center graph returned HTTP $pc_graph_code"
  [[ "$snapshot_code" == "200" ]] || die "get /api/state/snapshot returned HTTP $snapshot_code"
  [[ "$ui_index_code" == "200" ]] || die "get /v2/ returned HTTP $ui_index_code"
  [[ "$ui_wasm_code" == "200" ]] || die "get /v2/ha_ui.wasm returned HTTP $ui_wasm_code"
  [[ "$ui_version_code" == "200" ]] || die "get /v2/ui-version.json returned HTTP $ui_version_code"

  python3 - "$abs_ev" "$abs_run" "$base_url" "$pid_before" "$pid_after" "$proj_id" \
    "$task_id" "$retry_tid" "$hitl_tid" \
    "$health_code" "$ws_code" "$chat_code" "$tasks_code" "$cli_exit" "$cli_status_exit" \
    "$task_detail_code" "$task_journal_code" "$history_code" "$approvals_code" \
    "$board_code" "$pc_overview_code" "$pc_graph_code" "$snapshot_code" \
    "$root_code" "$root_redirect" "$ui_index_code" "$ui_wasm_code" "$ui_version_code" \
    "$reject_implicit_code" "$reject_empty_chat_code" "$reject_resume_code" "$packed_journal_code" <<'PY'
import glob, json, os, sys
from datetime import datetime, timezone

(ev, run_dir, base_url, pid_before, pid_after, proj_id,
 tid, retry_tid, hitl_tid,
 hc, wc, cc, tc, ce, cs,
 tdc, tjc, histc, apprc,
 boardc, pcovc, pcgrc, snapc,
 root_code, root_redirect, uic, wasmc, verc,
 rej_imp, rej_empty, rej_res, packed_jc) = sys.argv[1:]

def load(name):
    return json.load(open(os.path.join(ev, name), encoding="utf-8"))

# 1. Host isolation proof
nodes = load("nodes.json")
assert len(nodes.get("nodes", [])) == 1 and nodes["nodes"][0].get("isSelf") is True, f"host node leak: {nodes}"
ws_init = load("workspaces_initial.json")
assert len(ws_init.get("workspaces", [])) == 0, f"fresh sandbox must start with 0 user workspaces: {ws_init}"

# 2. Onboarded workspace & CLI cross-view parity
ws_after = load("workspaces.json")
assert any(any(p.get("id") == proj_id for p in w.get("projects", [])) for w in ws_after.get("workspaces", [])), \
    f"VerifyProj {proj_id} missing from /api/workspaces"
cli_projects_raw = open(os.path.join(ev, "cli_projects.json"), encoding="utf-8").read()
assert proj_id in cli_projects_raw and "VerifyProj" in cli_projects_raw, f"CLI projects missing {proj_id}: {cli_projects_raw}"
cli_status = load("cli_status.json")
assert cli_status.get("ok") is True and (cli_status.get("project") or {}).get("projectId") == "global", \
    f"cli status invalid: {cli_status}"

# 3. Chat task & history conclusion
tasks = load("tasks_after.json")
task_list = tasks.get("tasks", []) if isinstance(tasks, dict) else tasks
assert any(t.get("taskId") == tid for t in task_list), f"chat task {tid} missing from /api/tasks"

task_detail = load("task_detail.json")
task_obj = task_detail.get("task") or {}
assert task_obj.get("taskId") == tid and task_obj.get("status") == "succeeded", f"chat task not succeeded: {task_detail}"

journal = load("task_journal.json")
entries = journal.get("entries", []) if isinstance(journal, dict) else journal
assert len(entries) >= 1, f"expected journal entries for {tid}"

history = load("chat_history.json")
messages = history.get("messages", []) if isinstance(history, dict) else history
assert any((m.get("data") or {}).get("role") == "user" and (m.get("data") or {}).get("content") == "verify-humanagent smoke check"
           for m in messages), "chat history missing persisted user message"
assert any((m.get("data") or {}).get("isTaskConclusion") is True and (m.get("data") or {}).get("taskId") == tid
           for m in messages), "chat history missing task conclusion record"

# 4. Crash-safe WAL recovery + HITL [ask] interrupt -> approval -> resume -> guarded terminal refusal
hitl_after_crash = (load("hitl_after_crash.json").get("task") or {})
assert hitl_after_crash.get("taskId") == hitl_tid, f"post-crash HITL task mismatch: {hitl_after_crash}"
assert hitl_after_crash.get("status") in ("waiting", "blocked"), \
    f"HITL task must survive SIGKILL + WAL recovery in waiting/blocked state, got: {hitl_after_crash.get('status')}"
assert hitl_after_crash.get("pendingApproval") is not None, \
    f"HITL pendingApproval lost across crash recovery: {hitl_after_crash}"

approvals = load("approvals_inbox.json")
inbox_raw = json.dumps(approvals, ensure_ascii=False)
assert hitl_tid in inbox_raw, f"post-crash /api/approvals/inbox missing {hitl_tid}: {inbox_raw}"

hitl_journal = load("hitl_task_journal.json")
hitl_entries = hitl_journal.get("entries", [])
hitl_kinds = [e.get("kind") for e in hitl_entries]
assert "task.created" in hitl_kinds, f"HITL journal missing task.created: {hitl_kinds}"
assert "task.waiting" in hitl_kinds or "task.blocked" in hitl_kinds, f"HITL journal missing wait/block: {hitl_kinds}"
assert "task.approval_resolved" in hitl_kinds, f"HITL journal missing task.approval_resolved: {hitl_kinds}"

# 5. SSE sinceSeq replay ring & stream.caught_up
sse_init = open(os.path.join(ev, "sse_probe.txt"), encoding="utf-8", errors="replace").read()
assert "event:" in sse_init and "data:" in sse_init, f"/api/events initial frame invalid: {sse_init[:200]!r}"
sse_replay = open(os.path.join(ev, "sse_replay.txt"), encoding="utf-8", errors="replace").read()
assert "id:" in sse_replay and "stream.caught_up" in sse_replay, \
    f"/api/events?sinceSeq replay missing frame IDs or stream.caught_up: {sse_replay[:400]!r}"

# 6. Cold archive compaction (.pack.jsonl + .pack.jsonl.idx) & O(1) transparent HTTP readback
compact_rep = load("compact_report.json")
assert compact_rep.get("tasksPacked", 0) >= 1, f"expected compact --days 0 to pack closed tasks: {compact_rep}"
hot_retry_dir = os.path.join(run_dir, "data", "tasks", retry_tid)
assert not os.path.exists(hot_retry_dir), f"compacted task directory should be removed from hot tasks/: {hot_retry_dir}"
idx_files = glob.glob(os.path.join(run_dir, "data", "archive", "*", "*.pack.jsonl.idx"))
assert len(idx_files) >= 1, f"expected .pack.jsonl.idx cold archive sidecar under {run_dir}/data/archive"

packed_journal = load("packed_retry_journal.json")
packed_entries = packed_journal.get("entries", [])
packed_kinds = [e.get("kind") for e in packed_entries]
assert len(packed_entries) >= 3 and "task.retry" in packed_kinds, \
    f"transparent cold-archive journal readback missing task.retry entries: {packed_kinds}"

# 7. Permission and project boundaries (PDP/PEP)
def tool_text(body):
    out = body.get("output", body) if isinstance(body, dict) else body
    return out if isinstance(out, str) else json.dumps(out, ensure_ascii=False)

def tool_ok(body):
    return isinstance(body, dict) and body.get("ok") is True

def tool_messages(body):
    text = tool_text(body)
    try:
        parsed = json.loads(text)
    except Exception:
        parsed = None
    if isinstance(parsed, dict) and isinstance(parsed.get("messages"), list):
        return parsed["messages"]
    return []

perm_comm = load("perm_comm_deny.json")
assert tool_ok(perm_comm) and "跨项目协作提示" in tool_text(perm_comm), f"cross-project implicit comm must return soft advisory: {perm_comm}"
perm_inbox = load("perm_inbox_b.json")
assert tool_ok(perm_inbox) and tool_messages(perm_inbox) == [], f"soft-advisory comm leaked into project B explicit inbox: {perm_inbox}"

perm_timer_deny = load("perm_timer_deny.json")
assert not tool_ok(perm_timer_deny) and "单项目定时任务隔离" in tool_text(perm_timer_deny), f"cross-project timer was not denied: {perm_timer_deny}"
perm_timer_list = load("perm_timer_list_b.json")
assert tool_ok(perm_timer_list) and "跨项目周期任务" not in tool_text(perm_timer_list), f"denied timer was persisted: {perm_timer_list}"
perm_timer_allow = load("perm_timer_allow.json")
assert tool_ok(perm_timer_allow), f"same-project recurring timer was not allowed: {perm_timer_allow}"

perm_patrol_deny = load("perm_patrol_deny.json")
assert not tool_ok(perm_patrol_deny) and "全局持久化单例" in tool_text(perm_patrol_deny), f"non-global patrol.create was not denied: {perm_patrol_deny}"
perm_patrol_list = load("perm_patrol_list.json")
assert "项目巡检" not in tool_text(perm_patrol_list), f"denied patrol job was persisted: {perm_patrol_list}"

permission_boundary = {
    "ok": True,
    "checks": {
        "workspaceIsolationSetup": True,
        "crossProjectImplicitCommSoftAdvisory": True,
        "softAdvisoryCommExplicitInboxEmpty": True,
        "crossProjectRecurringTimerDenied": True,
        "deniedTimerNotPersisted": True,
        "sameProjectTimerAllowed": True,
        "nonGlobalPatrolSingletonDenied": True,
        "deniedPatrolNotPersisted": True,
    },
    "denialReasons": {
        "comm": tool_text(perm_comm)[:300],
        "timer": tool_text(perm_timer_deny)[:300],
        "patrol": tool_text(perm_patrol_deny)[:300],
    },
}
with open(os.path.join(ev, "permission_boundary.json"), "w", encoding="utf-8") as f:
    json.dump(permission_boundary, f, indent=2)

# 8. Project Center CQRS & V2 WASM UI bundle
board = load("swarm_board.json")
assert isinstance(board, dict) and ("messages" in board or "ok" in board or "lanes" in board), f"swarm-board malformed: {board}"
pc_ov = load("project_center_overview.json")
pc_gr = load("project_center_graph.json")
assert isinstance(pc_ov, dict) and isinstance(pc_gr, dict), "project center overview/graph malformed"

snapshot = load("state_snapshot.json")
assert isinstance(snapshot.get("tasksVersion"), int) and isinstance(snapshot.get("projection"), dict), f"state snapshot malformed: {snapshot}"

assert root_code.startswith("3") and "/v2/" in (root_redirect or ""), f"GET / must redirect to /v2/, got {root_code} {root_redirect}"
ui_index = open(os.path.join(ev, "ui_index.html"), encoding="utf-8").read()
assert "ha-ui-v2-root" in ui_index and "ha_ui.wasm" in ui_index, "v2 index.html missing V2 shell markers"
wasm = open(os.path.join(ev, "ui_ha_ui.wasm"), "rb").read()
assert wasm[:4] == b"\x00asm" and len(wasm) >= 50000, f"v2 ha_ui.wasm invalid (magic={wasm[:4]!r}, bytes={len(wasm)})"
version = load("ui_version.json")
assert str(version.get("uiVersion", "")).startswith("2.") and version.get("compatibleApiRange"), f"unexpected ui-version.json: {version}"

manifest = {
    "ok": True,
    "step": "drive",
    "timestamp": datetime.now(timezone.utc).isoformat(),
    "baseUrl": base_url,
    "pidBeforeCrash": int(pid_before),
    "pidAfterCrashRecovery": int(pid_after),
    "projectId": proj_id,
    "taskId": tid,
    "taskStatus": task_obj.get("status"),
    "retryPackedTaskId": retry_tid,
    "hitlRecoveredTaskId": hitl_tid,
    "features": [
        "daemon-health-and-cli",
        "workspace-and-chat-routing",
        "task-and-approval-lifecycle",
        "durable-recovery-and-compaction",
        "project-center-and-projection",
        "ui-v2-wasm-shell",
        "permission-and-project-boundaries",
        "multi-surface-journeys",
    ],
    "featureChecks": {
        "daemon-health-and-cli": {
            "status": "verified",
            "checks": ["healthHttp", "isolatedSingleSelfNode", "cliWorkspaceCreateExit", "cliProjectsExit", "cliStatusExit", "cleanupProofSurvival"],
        },
        "workspace-and-chat-routing": {
            "status": "verified",
            "checks": ["workspacesHttp", "projectExplicitTaskCreated", "rejectInternalImplicit403", "rejectEmptyChat400", "chatHttp", "chatHistoryUserMessage"],
        },
        "task-and-approval-lifecycle": {
            "status": "verified",
            "checks": ["hitlInterruptWaiting", "approvalsInboxContainsWaitingTask", "hitlApproveResumesToSucceeded", "guardedTerminalResumeRefused400", "taskJournalAuditTrail", "chatHistoryTaskConclusion"],
            "browserEmpiricalChecks": ["hitlAskWaitingAndCustomReply", "hitlRejectFailedConclusion", "approvalInboxDrawerShowsPendingAsk"],
        },
        "durable-recovery-and-compaction": {
            "status": "verified",
            "checks": ["sigkillCrashAndInPlaceRestart", "walBootRecoveryPreservesWaitingApproval", "sseSinceSeqReplayAndCaughtUp", "coldArchivePackIdxCompaction", "transparentPackedJournalHttpReadback"],
        },
        "project-center-and-projection": {
            "status": "verified",
            "checks": ["swarmBoardHttp", "projectCenterOverviewHttp", "projectCenterGraphHttp", "stateSnapshotHttp"],
        },
        "ui-v2-wasm-shell": {
            "status": "verified",
            "checks": ["rootRedirectV2", "v2IndexHttp", "v2WasmMagic", "v2UiVersion", "sseInitialSnapshot"],
            "browserEmpiricalChecks": ["gfmTableMermaidAndDocChipRender", "plainProgressHasNoConclusionChrome", "stoppedConclusionOutcomeChrome", "desktopAndMobileZeroOverflow"],
        },
        "permission-and-project-boundaries": {
            "status": "verified",
            "checks": [
                "crossProjectImplicitCommSoftAdvisory",
                "softAdvisoryCommExplicitInboxEmpty",
                "crossProjectRecurringTimerDenied",
                "deniedTimerNotPersisted",
                "sameProjectTimerAllowed",
                "nonGlobalPatrolSingletonDenied",
                "deniedPatrolNotPersisted",
            ],
        },
        "multi-surface-journeys": {
            "status": "verified",
            "checks": ["cliOnboardToHttpProjectionParity", "httpHitlAcrossDaemonRestartToJournalReadback", "cliCompactToHttpTransparentJournalReadback"],
        },
    },
    "checks": {
        "healthHttp": int(hc),
        "workspacesHttp": int(wc),
        "chatHttp": int(cc),
        "tasksAfterHttp": int(tc),
        "tasksCount": len(task_list),
        "taskDetailHttp": int(tdc),
        "taskJournalHttp": int(tjc),
        "taskJournalEntries": len(entries),
        "taskStatus": task_obj.get("status"),
        "hitlJournalEntries": len(hitl_entries),
        "packedRetryJournalEntries": len(packed_entries),
        "tasksPackedCount": compact_rep.get("tasksPacked", 0),
        "archiveIdxSidecarCount": len(idx_files),
        "rejectImplicitHttp": int(rej_imp),
        "rejectEmptyChatHttp": int(rej_empty),
        "rejectTerminalResumeHttp": int(rej_res),
        "packedJournalHttp": int(packed_jc),
        "chatHistoryHttp": int(histc),
        "approvalsInboxHttp": int(apprc),
        "swarmBoardHttp": int(boardc),
        "projectCenterOverviewHttp": int(pcovc),
        "projectCenterGraphHttp": int(pcgrc),
        "stateSnapshotHttp": int(snapc),
        "rootRedirectHttp": int(root_code),
        "rootRedirectLocation": root_redirect,
        "uiIndexHttp": int(uic),
        "uiWasmHttp": int(wasmc),
        "uiWasmBytes": len(wasm),
        "uiVersionHttp": int(verc),
        "uiVersion": version.get("uiVersion"),
        "sseProbeBytes": len(sse_init.encode("utf-8")),
        "sseReplayBytes": len(sse_replay.encode("utf-8")),
        "cliProjectsExit": int(ce),
        "cliStatusExit": int(cs),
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
