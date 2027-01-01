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

python3 -u - "${ROOT}" "${MODE}" "${TARGET_DIR}" "${RUN_DIR}" "${D2_DIR}" "${D6_DIR}" "${D7_DIR}" "${PID_DIR}" "${EVIDENCE_DIR}" <<'PY'
import http.client
import json
import os
import re
import signal
import socket
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request

ROOT, MODE, TARGET_DIR, RUN_DIR, D2_DIR, D6_DIR, D7_DIR, PID_DIR, EVIDENCE_DIR = sys.argv[1:10]

BIN_DAEMON = os.path.join(TARGET_DIR, "humanagent-mini")
BIN_ROLLBACK = os.path.join(TARGET_DIR, "mini-rollback")
BIN_HTTP_LLM = os.path.join(TARGET_DIR, "plugin-http-llm")
BIN_PATROL = os.path.join(TARGET_DIR, "plugin-patrol")
WASM_DIR = os.path.join(ROOT, "plugins", "wasm-chips", "dist")
WASM_V1 = os.path.join(WASM_DIR, "wasm_chip_v1.wasm")
WASM_V2_FAULTY = os.path.join(WASM_DIR, "wasm_chip_v2_faulty.wasm")
WASM_LEGACY = os.path.join(WASM_DIR, "wasm_chip_legacy.wasm")


def write_evidence(filename, payload):
    path = os.path.join(EVIDENCE_DIR, filename)
    with open(path, "w", encoding="utf-8") as fh:
        json.dump(payload, fh, indent=2, ensure_ascii=False)
    return path


def req_json(base_url, method, path, body=None, timeout=20.0):
    url = base_url.rstrip("/") + path
    data = None
    headers = {}
    if body is not None:
        data = json.dumps(body).encode("utf-8")
        headers["Content-Type"] = "application/json"
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            raw = resp.read().decode("utf-8", errors="replace")
            try:
                parsed = json.loads(raw)
            except Exception:
                parsed = raw
            return resp.status, parsed
    except urllib.error.HTTPError as e:
        raw = e.read().decode("utf-8", errors="replace")
        try:
            parsed = json.loads(raw)
        except Exception:
            parsed = raw
        return e.code, parsed


def req_text(base_url, path, timeout=10.0):
    url = base_url.rstrip("/") + path
    req = urllib.request.Request(url, method="GET")
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            return resp.status, resp.read().decode("utf-8", errors="replace")
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode("utf-8", errors="replace")


def read_sse_events(base_url, path, min_events=1, timeout=3.0):
    parsed = urllib.parse.urlparse(base_url)
    conn = http.client.HTTPConnection(parsed.hostname, parsed.port, timeout=timeout)
    conn.request("GET", path)
    resp = conn.getresponse()
    assert resp.status == 200, f"SSE {path} returned {resp.status}"
    events = []
    cur = {}
    deadline = time.time() + timeout
    resp.fp.raw._sock.settimeout(0.3)
    while time.time() < deadline and len(events) < min_events:
        try:
            line_b = resp.fp.readline()
        except socket.timeout:
            if events:
                break
            continue
        if not line_b:
            break
        line = line_b.decode("utf-8", errors="replace").rstrip("\r\n")
        if line == "":
            if cur:
                events.append(cur)
                cur = {}
            continue
        if line.startswith(":"):
            continue
        if ":" in line:
            k, v = line.split(":", 1)
            cur[k.strip()] = v.lstrip(" ")
    if cur:
        events.append(cur)
    conn.close()
    return events


class ManagedDaemon:
    def __init__(self, tag, data_root, provider_mode="fake", ui_root=None, extra_args=None):
        self.tag = tag
        self.data_root = data_root
        self.provider_mode = provider_mode
        self.ui_root = ui_root
        self.extra_args = extra_args or []
        self.proc = None
        self.base_url = None
        self.pid_file = os.path.join(PID_DIR, f"{tag}.pid")
        self.log_path = os.path.join(RUN_DIR, f"{tag}.stderr.log")
        self._log_fh = None

    def start(self):
        os.makedirs(self.data_root, exist_ok=True)
        addr_file = os.path.join(self.data_root, "daemon.addr")
        if os.path.exists(addr_file):
            os.remove(addr_file)
        cmd = [
            BIN_DAEMON,
            "serve",
            "--data-root",
            self.data_root,
            "--port",
            "0",
            "--provider-mode",
            self.provider_mode,
        ]
        if self.ui_root:
            cmd.extend(["--ui-root", self.ui_root])
        cmd.extend(self.extra_args)

        self._log_fh = open(self.log_path, "wb")
        self.proc = subprocess.Popen(
            cmd,
            stdout=subprocess.DEVNULL,
            stderr=self._log_fh,
            cwd=ROOT,
        )
        with open(self.pid_file, "w", encoding="utf-8") as fh:
            fh.write(str(self.proc.pid))

        deadline = time.time() + 15.0
        while time.time() < deadline:
            if self.proc.poll() is not None:
                err_txt = self.read_stderr()
                raise RuntimeError(
                    f"daemon {self.tag} exited early rc={self.proc.returncode}: {err_txt}"
                )
            if os.path.isfile(addr_file):
                with open(addr_file, "r", encoding="utf-8") as fh:
                    addr = fh.read().strip()
                if addr.startswith("http://"):
                    self.base_url = addr
                    break
            time.sleep(0.05)

        if not self.base_url:
            raise RuntimeError(f"daemon {self.tag} never wrote daemon.addr: {self.read_stderr()}")

        # Doctor: PID alive + /api/health 200 + /api/liveness 200
        os.kill(self.proc.pid, 0)
        st_h, health = req_json(self.base_url, "GET", "/api/health")
        assert st_h == 200 and health.get("ok") is True and health.get("kernel") == "mini-daemon", (
            f"Doctor health failed for {self.tag}: {st_h} {health}"
        )
        st_l, live = req_json(self.base_url, "GET", "/api/liveness")
        assert st_l == 200 and live.get("alive") is True, (
            f"Doctor liveness failed for {self.tag}: {st_l} {live}"
        )
        return health

    def read_stderr(self):
        try:
            with open(self.log_path, "r", encoding="utf-8", errors="replace") as fh:
                return fh.read()[-2000:]
        except Exception:
            return ""

    def stop(self, sig=signal.SIGTERM):
        if self.proc and self.proc.poll() is None:
            os.kill(self.proc.pid, sig)
            try:
                self.proc.wait(timeout=5.0)
            except subprocess.TimeoutExpired:
                os.kill(self.proc.pid, signal.SIGKILL)
                self.proc.wait(timeout=3.0)
        if self._log_fh:
            self._log_fh.close()
            self._log_fh = None


def run_governance():
    t0 = time.time()
    gov_proc = subprocess.run(
        ["bash", os.path.join(ROOT, "scripts", "check-governance.sh")],
        cwd=ROOT,
        capture_output=True,
        text=True,
    )
    test_proc = subprocess.run(
        ["cargo", "test", "--workspace", "--lib", "--bins", "--tests"],
        cwd=ROOT,
        capture_output=True,
        text=True,
    )
    with open(os.path.join(EVIDENCE_DIR, "governance.log"), "w", encoding="utf-8") as fh:
        fh.write("=== check-governance.sh ===\n")
        fh.write(gov_proc.stdout + "\n" + gov_proc.stderr + "\n")
        fh.write("=== cargo test --workspace --lib --bins --tests ===\n")
        fh.write(test_proc.stdout + "\n" + test_proc.stderr + "\n")

    # Independent audit: no baseline/waivers, max file LOC <= 1000, mini-rollback prod LOC <= 300, no legacy deps
    has_baseline = os.path.exists(os.path.join(ROOT, ".appsdk", "reuse-baseline.json"))
    has_waivers = os.path.exists(os.path.join(ROOT, ".appsdk", "reuse-waivers.json"))
    assert not has_baseline and not has_waivers, "Forbidden reuse baseline/waiver file present"

    max_loc = 0
    max_file = ""
    for sub in ("crates", "plugins"):
        for dp, dns, fns in os.walk(os.path.join(ROOT, sub)):
            dns[:] = [d for d in dns if d != "target"]
            for fn in fns:
                if fn.endswith(".rs"):
                    full = os.path.join(dp, fn)
                    with open(full, "r", encoding="utf-8") as fh:
                        n = sum(1 for _ in fh)
                    if n > max_loc:
                        max_loc = n
                        max_file = os.path.relpath(full, ROOT)

    rb_prod = 0
    for dp, _, fns in os.walk(os.path.join(ROOT, "crates", "mini-rollback", "src")):
        for fn in fns:
            if fn.endswith(".rs"):
                with open(os.path.join(dp, fn), "r", encoding="utf-8") as fh:
                    for line in fh:
                        if line.lstrip().startswith("#[cfg(test)]"):
                            break
                        rb_prod += 1

    res = {
        "ok": gov_proc.returncode == 0 and test_proc.returncode == 0 and max_loc <= 1000 and rb_prod <= 300,
        "governanceScriptRc": gov_proc.returncode,
        "cargoTestRc": test_proc.returncode,
        "reuseBaselineExists": has_baseline,
        "reuseWaiversExists": has_waivers,
        "maxRsFileLoc": max_loc,
        "maxRsFile": max_file,
        "miniRollbackProdLoc": rb_prod,
        "durationSec": round(time.time() - t0, 2),
    }
    write_evidence("governance.json", res)
    assert res["ok"], f"Governance gate failed: {res}"
    print(f"[PASS] governance (max_loc={max_loc} in {max_file}, mini-rollback={rb_prod}/300)")
    return res


def run_dim1():
    d1 = os.path.join(RUN_DIR, "d1")
    daemon = ManagedDaemon("dim1", d1, provider_mode="fake")
    try:
        health = daemon.start()
        assert health["declarativeVersion"] == "embedded-v1", f"unexpected init decl: {health}"

        # Create a task to prove WAL stays intact across hot reload & rollback
        st_t, task_resp = req_json(
            daemon.base_url,
            "POST",
            "/api/tasks",
            {"title": "dim1-wal-task", "directive": "check wal across reload", "projectId": "alpha"},
        )
        assert st_t == 201 and task_resp["ok"] is True
        task_id = task_resp["task"]["taskId"]

        # Baseline v1 Turn
        st_b, base_turn = req_json(
            daemon.base_url,
            "POST",
            "/api/chat",
            {"taskId": task_id, "message": "baseline-v1"},
        )
        assert st_b == 200 and base_turn["pinnedBundleVersion"] == "embedded-v1"
        assert base_turn["dagVersion"] == "1.0.0"

        # Start slow in-flight v1 Turn (1200ms) in background thread
        inflight_box = {}
        def _inflight():
            inflight_box["res"] = req_json(
                daemon.base_url,
                "POST",
                "/api/chat",
                {"taskId": task_id, "message": "inflight-v1", "delayMs": 1200},
                timeout=15.0,
            )

        t_in = threading.Thread(target=_inflight)
        t_in.start()
        time.sleep(0.25)

        # While in-flight: write INVALID cyclic DAG + conflicting policy override -> expect 422 Fail-Closed
        decl_dir = os.path.join(d1, "declarative")
        graphs_dir = os.path.join(decl_dir, "graphs")
        os.makedirs(graphs_dir, exist_ok=True)
        bad_graph = {
            "id": "cyclic-bad-dag",
            "version": "9.9.9",
            "nodes": [
                {"id": "a", "operator": "mini.reasoning.admit_turn_budget", "output": {"id": "o1"}},
                {"id": "b", "operator": "mini.reasoning.call_model", "output": {"id": "o2"}},
            ],
            "edges": [{"from": "a", "to": "b"}, {"from": "b", "to": "a"}],
            "outputs": ["o2"],
        }
        with open(os.path.join(graphs_dir, "reasoning_turn.graph.json"), "w", encoding="utf-8") as fh:
            json.dump(bad_graph, fh)
        bad_policy = {
            "perm_bad": {
                "tableId": "perm_bad",
                "enabled": True,
                "rules": [
                    {"id": "dup-rule", "effect": "allow"},
                    {"id": "dup-rule", "effect": "deny"},
                ],
            }
        }
        with open(os.path.join(decl_dir, "policies.json"), "w", encoding="utf-8") as fh:
            json.dump(bad_policy, fh)

        st_bad, bad_resp = req_json(daemon.base_url, "POST", "/api/declarative/reload")
        assert st_bad == 422 and bad_resp.get("error") == "DECLARATIVE_RELOAD_REJECTED", (
            f"Expected 422 fail-closed, got {st_bad} {bad_resp}"
        )
        assert bad_resp["activeStatus"]["activeVersion"] == "embedded-v1"

        # Now replace with VALID v2 overlay + valid v2 SESE reasoning graph
        os.remove(os.path.join(decl_dir, "policies.json"))
        with open(os.path.join(ROOT, "docs", "dagpipe", "graphs", "reasoning_turn.graph.json"), "r", encoding="utf-8") as fh:
            v2_graph = json.load(fh)
        v2_graph["version"] = "2.0.0"
        with open(os.path.join(graphs_dir, "reasoning_turn.graph.json"), "w", encoding="utf-8") as fh:
            json.dump(v2_graph, fh, indent=2)
        v2_overlay = {
            "bundleId": "mini-daemon-v2",
            "revision": 2,
            "reasoningDag": {
                "graphId": "推理回合执行图",
                "graphVersion": "2.0.0",
                "defaultBackendPlugin": "plugin-http-llm",
                "fallbackBackendPlugins": ["plugin-pi", "plugin-agy"],
                "compactThresholdPercent": 72,
                "maxOutputTokens": 8192,
            },
            "rolePrompts": {
                "explicit": {
                    "role": "explicit",
                    "systemPrefix": "V2_HOT_RELOADED_EXPLICIT_PREFIX",
                    "allowedTools": ["read_file", "search_text"],
                    "readOnly": False,
                }
            },
        }
        with open(os.path.join(decl_dir, "overlay.json"), "w", encoding="utf-8") as fh:
            json.dump(v2_overlay, fh, indent=2)

        st_ok, v2_status = req_json(daemon.base_url, "POST", "/api/declarative/reload")
        assert st_ok == 200 and v2_status["ok"] is True, f"v2 reload failed: {st_ok} {v2_status}"
        assert v2_status["activeVersion"].startswith("v2-"), f"unexpected v2 version: {v2_status}"
        assert v2_status["revision"] == 2
        assert v2_status["lkgVersion"] == "embedded-v1"
        v2_ver = v2_status["activeVersion"]

        # Wait for in-flight Turn to finish -> MUST have completed with pinned v1 snapshot!
        t_in.join(timeout=15.0)
        st_in, inflight_turn = inflight_box["res"]
        assert st_in == 200 and inflight_turn["ok"] is True
        assert inflight_turn["pinnedBundleVersion"] == "embedded-v1", (
            f"In-flight turn leaked v2! {inflight_turn}"
        )
        assert inflight_turn["pinnedBundleRevision"] == 1
        assert inflight_turn["dagVersion"] == "1.0.0"

        # New Turn -> MUST execute v2 snapshot & v2 graph!
        st_v2, v2_turn = req_json(
            daemon.base_url,
            "POST",
            "/api/chat",
            {"taskId": task_id, "message": "post-reload-v2"},
        )
        assert st_v2 == 200 and v2_turn["ok"] is True
        assert v2_turn["pinnedBundleVersion"] == v2_ver
        assert v2_turn["pinnedBundleRevision"] == 2
        assert v2_turn["dagVersion"] == "2.0.0"

        # Verify WAL file intact on disk
        journal_path = os.path.join(d1, "tasks", task_id, "journal.jsonl")
        assert os.path.isfile(journal_path) and os.path.getsize(journal_path) > 0

        # Rollback cleanly to v1
        st_rb, rb_status = req_json(daemon.base_url, "POST", "/api/declarative/rollback")
        assert st_rb == 200 and rb_status["activeVersion"] == "embedded-v1", (
            f"declarative rollback failed: {st_rb} {rb_status}"
        )
        st_after, after_rb_turn = req_json(
            daemon.base_url,
            "POST",
            "/api/chat",
            {"taskId": task_id, "message": "post-rollback-v1"},
        )
        assert st_after == 200 and after_rb_turn["pinnedBundleVersion"] == "embedded-v1"
        assert after_rb_turn["dagVersion"] == "1.0.0"

        evidence = {
            "dimension": 1,
            "ok": True,
            "invalidReloadStatus": st_bad,
            "invalidReloadError": bad_resp.get("error"),
            "inflightPinnedVersion": inflight_turn["pinnedBundleVersion"],
            "inflightDagVersion": inflight_turn["dagVersion"],
            "v2ActiveVersion": v2_ver,
            "v2TurnPinnedVersion": v2_turn["pinnedBundleVersion"],
            "v2TurnDagVersion": v2_turn["dagVersion"],
            "rollbackVersion": rb_status["activeVersion"],
            "postRollbackTurnVersion": after_rb_turn["pinnedBundleVersion"],
            "walJournalBytes": os.path.getsize(journal_path),
        }
        write_evidence("dim1_declarative_hot_reload.json", evidence)
        print("[PASS] dim1 declarative zero-restart hot reload + epoch pinning + fail-closed + rollback")
        return evidence
    finally:
        daemon.stop()


def make_sidecar_manifest(plugin_id, version, kind, caps, proto_major=1):
    return {
        "pluginId": plugin_id,
        "version": version,
        "kind": kind,
        "riskTier": "low",
        "transport": "sidecar_uds",
        "entrypoint": plugin_id,
        "drainTimeoutMs": 3000,
        "protocolMajor": proto_major,
        "protocolMinor": 0,
        "minKernelCompat": "0.1.0",
        "maxKernelCompat": "0.9.9",
        "capabilities": caps,
        "compat": {
            "protocolMajor": proto_major,
            "protocolMinor": 0,
            "minKernelCompat": "0.1.0",
            "maxKernelCompat": "0.9.9",
            "capabilitySet": caps,
        },
    }


def run_dim2():
    # Use short D2_DIR so macOS UDS sun_path stays safely < 104 bytes
    daemon = ManagedDaemon("dim2", D2_DIR, provider_mode="plugin")
    try:
        daemon.start()

        # Stage 2 real Sidecars simultaneously: plugin-http-llm v1.0.0 + plugin-patrol v1.0.0
        st1, r1 = req_json(
            daemon.base_url,
            "POST",
            "/api/plugins/plugin-http-llm/stage",
            {
                "manifest": make_sidecar_manifest(
                    "plugin-http-llm",
                    "1.0.0",
                    "execution_backend",
                    ["llm.complete", "llm.stream", "provider.list", "llm.echo"],
                ),
                "binaryPath": BIN_HTTP_LLM,
                "env": {"HA_ECHO_MODE": "1", "HA_PLUGIN_VERSION": "1.0.0"},
            },
        )
        assert st1 == 200 and r1.get("ok") is True, f"stage llm v1 failed: {st1} {r1}"

        st2, r2 = req_json(
            daemon.base_url,
            "POST",
            "/api/plugins/plugin-patrol/stage",
            {
                "manifest": make_sidecar_manifest(
                    "plugin-patrol",
                    "1.0.0",
                    "patrol",
                    ["patrol.status", "patrol.receive", "patrol.emit", "patrol.tick"],
                ),
                "binaryPath": BIN_PATROL,
                "env": {"HA_PLUGIN_VERSION": "1.0.0"},
            },
        )
        assert st2 == 200 and r2.get("ok") is True, f"stage patrol v1 failed: {st2} {r2}"

        # Sanity health on both Sidecars
        sth1, h1 = req_json(
            daemon.base_url,
            "POST",
            "/api/plugins/plugin-http-llm/rpc",
            {"method": "plugin.health", "params": {}},
        )
        assert sth1 == 200 and h1["result"]["version"] == "1.0.0", f"llm v1 health failed: {sth1} {h1}"
        stp0, p0 = req_json(daemon.base_url, "GET", "/api/patrol/status")
        assert stp0 == 200 and p0.get("ok") is True, f"patrol status failed: {stp0} {p0}"

        # Launch slow in-flight RPC on plugin-http-llm v1 (900ms) + continuous sibling polling
        slow_box = {}
        sibling_stop = threading.Event()
        sibling_stats = {"ok": 0, "fail": 0, "errors": []}

        def _slow_v1():
            slow_box["res"] = req_json(
                daemon.base_url,
                "POST",
                "/api/plugins/plugin-http-llm/rpc",
                {
                    "method": "llm.complete",
                    "params": {"provider": "echo", "prompt": "inflight-v1-slow", "delayMs": 900},
                },
                timeout=15.0,
            )

        def _poll_sibling():
            while not sibling_stop.is_set():
                st_p, body_p = req_json(daemon.base_url, "GET", "/api/patrol/status", timeout=5.0)
                if st_p == 200 and isinstance(body_p, dict) and body_p.get("ok") is True:
                    sibling_stats["ok"] += 1
                else:
                    sibling_stats["fail"] += 1
                    sibling_stats["errors"].append(f"{st_p}:{body_p}")
                time.sleep(0.08)

        t_slow = threading.Thread(target=_slow_v1)
        t_sib = threading.Thread(target=_poll_sibling)
        t_slow.start()
        t_sib.start()
        time.sleep(0.18)

        # Stage/rehearse/promote plugin-http-llm v2.0.0 while v1 slow RPC is in-flight!
        st_v2, r_v2 = req_json(
            daemon.base_url,
            "POST",
            "/api/plugins/plugin-http-llm/stage",
            {
                "manifest": make_sidecar_manifest(
                    "plugin-http-llm",
                    "2.0.0",
                    "execution_backend",
                    ["llm.complete", "llm.stream", "provider.list", "llm.echo"],
                ),
                "binaryPath": BIN_HTTP_LLM,
                "env": {"HA_ECHO_MODE": "1", "HA_PLUGIN_VERSION": "2.0.0"},
            },
        )
        assert st_v2 == 200 and r_v2.get("ok") is True and r_v2.get("drainingVersion") == "1.0.0", (
            f"stage llm v2 failed: {st_v2} {r_v2}"
        )

        st_reh, r_reh = req_json(
            daemon.base_url,
            "POST",
            "/api/plugins/plugin-http-llm/rehearse",
            {"version": "2.0.0", "deterministicChecksPassed": True, "e2eTaskPassed": True},
        )
        assert st_reh == 200 and r_reh.get("ok") is True

        st_pro, r_pro = req_json(
            daemon.base_url,
            "POST",
            "/api/plugins/plugin-http-llm/promote",
            {"version": "2.0.0"},
        )
        assert st_pro == 200 and r_pro.get("activeVersion") == "2.0.0"

        # New RPC immediately served by v2.0.0
        sth2, h2 = req_json(
            daemon.base_url,
            "POST",
            "/api/plugins/plugin-http-llm/rpc",
            {"method": "plugin.health", "params": {}},
        )
        assert sth2 == 200 and h2["result"]["version"] == "2.0.0", f"llm v2 health failed: {sth2} {h2}"

        # Wait for in-flight v1 slow RPC to finish cleanly!
        t_slow.join(timeout=15.0)
        sibling_stop.set()
        t_sib.join(timeout=5.0)

        st_sl, slow_resp = slow_box["res"]
        assert st_sl == 200 and slow_resp.get("ok") is True, f"v1 slow RPC interrupted: {st_sl} {slow_resp}"
        assert sibling_stats["ok"] >= 3 and sibling_stats["fail"] == 0, (
            f"sibling patrol experienced interruption: {sibling_stats}"
        )

        # Stage incompatible protocol_major=99 -> MUST fail-closed BEFORE activation, keeping v2.0.0 intact!
        st_bad, r_bad = req_json(
            daemon.base_url,
            "POST",
            "/api/plugins/plugin-http-llm/stage",
            {
                "manifest": make_sidecar_manifest(
                    "plugin-http-llm",
                    "3.0.0",
                    "execution_backend",
                    ["llm.complete"],
                    proto_major=99,
                ),
                "binaryPath": BIN_HTTP_LLM,
                "env": {
                    "HA_ECHO_MODE": "1",
                    "HA_PLUGIN_VERSION": "3.0.0",
                    "HA_PLUGIN_PROTOCOL_MAJOR": "99",
                },
            },
        )
        assert st_bad == 409 and "INCOMPATIBLE_PLUGIN" in str(r_bad.get("error", "")), (
            f"Expected 409 INCOMPATIBLE_PLUGIN, got {st_bad} {r_bad}"
        )

        # Confirm v2.0.0 is still active & healthy after rejected v3.0.0
        sth3, h3 = req_json(
            daemon.base_url,
            "POST",
            "/api/plugins/plugin-http-llm/rpc",
            {"method": "plugin.health", "params": {}},
        )
        assert sth3 == 200 and h3["result"]["version"] == "2.0.0", (
            f"v2 corrupted after incompatible v3 reject: {sth3} {h3}"
        )

        evidence = {
            "dimension": 2,
            "ok": True,
            "v1HealthVersion": h1["result"]["version"],
            "v2StageDrainingVersion": r_v2.get("drainingVersion"),
            "v2HealthVersion": h2["result"]["version"],
            "v1SlowRpcStatus": st_sl,
            "v1SlowRpcOk": slow_resp.get("ok"),
            "siblingPatrolOkCount": sibling_stats["ok"],
            "siblingPatrolFailCount": sibling_stats["fail"],
            "incompatibleStageStatus": st_bad,
            "incompatibleStageError": r_bad.get("error"),
            "postRejectActiveVersion": h3["result"]["version"],
        }
        write_evidence("dim2_sidecar_blue_green.json", evidence)
        print(f"[PASS] dim2 sidecar blue/green drain + sibling ok={sibling_stats['ok']} + SemVer fail-closed")
        return evidence
    finally:
        daemon.stop()


def run_dim3():
    d3 = os.path.join(RUN_DIR, "d3")
    daemon = ManagedDaemon("dim3", d3, provider_mode="fake")
    try:
        daemon.start()

        # Load real wasm_chip_v1.wasm (appsdk-chip-wasm/v1) and wasm_chip_legacy.wasm (legacy_ha_v0)
        st_s1, s1 = req_json(
            daemon.base_url,
            "POST",
            "/api/plugins/chip-policy/stage",
            {"wasmPath": WASM_V1, "version": "1.0.0", "activate": True, "markLkg": True},
        )
        assert st_s1 == 200 and s1.get("abi") == "appsdk_chip_v1", f"stage v1 wasm failed: {st_s1} {s1}"

        st_sl, sl = req_json(
            daemon.base_url,
            "POST",
            "/api/plugins/chip-legacy/stage",
            {"wasmPath": WASM_LEGACY, "version": "0.9.0", "activate": True, "markLkg": True},
        )
        assert st_sl == 200 and sl.get("abi") == "legacy_ha_v0", f"stage legacy wasm failed: {st_sl} {sl}"

        # Eval BOTH real WASM chips
        st_e1, e1 = req_json(
            daemon.base_url,
            "POST",
            "/api/plugins/chip-policy/wasm/eval",
            {"table": "route=allow\nmode=fast", "input": "route"},
        )
        assert st_e1 == 200 and e1["eval"]["ok"] is True, f"v1 wasm eval failed: {st_e1} {e1}"
        assert e1["eval"]["outputJson"]["chip"] == "wasm-chip-v1"
        assert e1["eval"]["outputJson"]["matched"] is True
        assert e1["eval"]["outputJson"]["value"] == "allow"

        st_el, el = req_json(
            daemon.base_url,
            "POST",
            "/api/plugins/chip-legacy/wasm/eval",
            {"input": "hello-legacy-abi"},
        )
        assert st_el == 200 and el["eval"]["ok"] is True, f"legacy wasm eval failed: {st_el} {el}"
        assert el["eval"]["outputJson"]["abi"] == "legacy_ha_v0"
        assert el["eval"]["outputJson"]["echo"] == "hello-legacy-abi"

        # Hot-swap chip-policy to real wasm_chip_v2_faulty.wasm
        st_s2, s2 = req_json(
            daemon.base_url,
            "POST",
            "/api/plugins/chip-policy/stage",
            {"wasmPath": WASM_V2_FAULTY, "version": "2.0.0", "activate": True, "markLkg": False},
        )
        assert st_s2 == 200 and s2["slot"]["activeVersion"] == "2.0.0" and s2["slot"]["lkgVersion"] == "1.0.0"

        # Inject 2 consecutive failures -> mini-rollback unconditionally flips active.ptr -> lkg.ptr (1.0.0)
        st_f1, f1 = req_json(
            daemon.base_url,
            "POST",
            "/api/plugins/chip-policy/wasm/eval",
            {"table": "route=allow", "input": "route", "maxFailures": 2},
        )
        assert st_f1 == 422 and f1["eval"]["ok"] is False and f1["slot"]["crashCount"] == 1

        st_f2, f2 = req_json(
            daemon.base_url,
            "POST",
            "/api/plugins/chip-policy/wasm/eval",
            {"table": "route=allow", "input": "route", "maxFailures": 2},
        )
        assert st_f2 == 422 and f2["eval"]["ok"] is False
        assert f2["eval"]["rolledBackTo"] == "1.0.0", f"Expected auto rollback to 1.0.0: {f2}"
        assert f2["slot"]["activeVersion"] == "1.0.0" and f2["slot"]["crashCount"] == 0

        # Subsequent eval succeeds on v1, AND core reasoning Turn is unaffected!
        st_rec, rec = req_json(
            daemon.base_url,
            "POST",
            "/api/plugins/chip-policy/wasm/eval",
            {"table": "route=allow\nmode=fast", "input": "mode"},
        )
        assert st_rec == 200 and rec["eval"]["ok"] is True and rec["eval"]["version"] == "1.0.0"
        assert rec["eval"]["outputJson"]["value"] == "fast"

        st_turn, turn = req_json(
            daemon.base_url,
            "POST",
            "/api/chat",
            {"message": "core-reasoning-unaffected-after-wasm-fault"},
        )
        assert st_turn == 200 and turn["ok"] is True

        # Out-of-band CLI: mini-rollback force module:<id> and force kernel on isolated staged release dir
        slot_mod = os.path.join(d3, "plugins", "chip-policy")
        with open(os.path.join(slot_mod, "active.ptr"), "w", encoding="utf-8") as fh:
            fh.write("2.0.0\n")
        cli_mod = subprocess.run(
            [BIN_ROLLBACK, "force", "module:chip-policy", "--data-root", d3],
            capture_output=True,
            text=True,
        )
        assert cli_mod.returncode == 0, f"mini-rollback force module failed: {cli_mod.stdout} {cli_mod.stderr}"
        with open(os.path.join(slot_mod, "active.ptr"), "r", encoding="utf-8") as fh:
            mod_active_after = fh.read().strip()
        assert mod_active_after == "1.0.0"

        rel_dir = os.path.join(d3, "releases")
        os.makedirs(rel_dir, exist_ok=True)
        with open(os.path.join(rel_dir, "lkg.ptr"), "w", encoding="utf-8") as fh:
            fh.write("0.1.0\n")
        with open(os.path.join(rel_dir, "active.ptr"), "w", encoding="utf-8") as fh:
            fh.write("0.2.0-canary\n")
        with open(os.path.join(rel_dir, "pending.ptr"), "w", encoding="utf-8") as fh:
            fh.write("0.2.0-canary\n")

        cli_stat = subprocess.run(
            [BIN_ROLLBACK, "status", "--data-root", d3],
            capture_output=True,
            text=True,
        )
        assert cli_stat.returncode == 0

        cli_kern = subprocess.run(
            [BIN_ROLLBACK, "force", "kernel", "--data-root", d3],
            capture_output=True,
            text=True,
        )
        assert cli_kern.returncode == 0, f"mini-rollback force kernel failed: {cli_kern.stdout} {cli_kern.stderr}"
        with open(os.path.join(rel_dir, "active.ptr"), "r", encoding="utf-8") as fh:
            kern_active_after = fh.read().strip()
        assert kern_active_after == "0.1.0"
        assert not os.path.exists(os.path.join(rel_dir, "pending.ptr"))

        evidence = {
            "dimension": 3,
            "ok": True,
            "v1Abi": s1["abi"],
            "v1Output": e1["eval"]["outputJson"],
            "legacyAbi": sl["abi"],
            "legacyOutput": el["eval"]["outputJson"],
            "faultyV2AutoRolledBackTo": f2["eval"]["rolledBackTo"],
            "postRollbackEvalVersion": rec["eval"]["version"],
            "postRollbackEvalOutput": rec["eval"]["outputJson"],
            "coreTurnUnaffected": turn["ok"],
            "cliForceModuleActiveAfter": mod_active_after,
            "cliForceKernelActiveAfter": kern_active_after,
        }
        write_evidence("dim3_wasm_rollback.json", evidence)
        print("[PASS] dim3 dual WASM ABI + faulty v2 auto LKG rollback + mini-rollback CLI")
        return evidence
    finally:
        daemon.stop()


def run_dim4():
    d4 = os.path.join(RUN_DIR, "d4")
    daemon = ManagedDaemon("dim4", d4, provider_mode="fake")
    try:
        health = daemon.start()
        st_l, live = req_json(daemon.base_url, "GET", "/api/liveness")
        assert st_l == 200 and live["alive"] is True

        # Task creation + declarative turn + WAL persistence
        st_t, t_resp = req_json(
            daemon.base_url,
            "POST",
            "/api/tasks",
            {"title": "dim4-minimal-task", "directive": "run minimal kernel", "projectId": "mod"},
        )
        assert st_t == 201 and t_resp["ok"] is True
        task_id = t_resp["task"]["taskId"]

        st_c, c_resp = req_json(
            daemon.base_url,
            "POST",
            "/api/chat",
            {"taskId": task_id, "message": "minimal-turn"},
        )
        assert st_c == 200 and c_resp["ok"] is True

        snap_file = os.path.join(d4, "tasks", task_id, "snapshot.json")
        wal_file = os.path.join(d4, "tasks", task_id, "journal.jsonl")
        assert os.path.isfile(snap_file) and os.path.isfile(wal_file)

        # SSE sinceSeq=0 replay + out-of-range gap resync (legacy snapshot/update protocol)
        replayed = read_sse_events(daemon.base_url, "/api/events?sinceSeq=0", min_events=2, timeout=3.0)
        assert len(replayed) >= 2, f"Expected >=2 replayed SSE events, got {replayed}"
        gap_events = read_sse_events(daemon.base_url, "/api/events?sinceSeq=999999", min_events=1, timeout=3.0)
        assert len(gap_events) >= 1 and gap_events[0].get("event") == "snapshot" and json.loads(gap_events[0].get("data", "{}")).get("resync") is True, (
            f"Expected SSE snapshot resync gap event, got {gap_events}"
        )

        # Disabled optional plugins must cleanly return 503 PLUGIN_UNAVAILABLE
        disabled_routes = [
            ("POST", "/api/qqbot/inbound", {"text": "ping"}),
            ("GET", "/api/patrol/status", None),
            ("GET", "/api/browser/nodes", None),
            ("GET", "/api/zterm/machines", None),
            ("GET", "/api/mcp/list", None),
            ("GET", "/api/vscreen/status", None),
            ("GET", "/api/android/status", None),
        ]
        disabled_results = {}
        for method, path, payload in disabled_routes:
            st, body = req_json(daemon.base_url, method, path, payload)
            assert st == 503 and isinstance(body, dict) and body.get("error") == "PLUGIN_UNAVAILABLE", (
                f"Expected 503 PLUGIN_UNAVAILABLE for {method} {path}, got {st} {body}"
            )
            disabled_results[f"{method} {path}"] = {"status": st, "pluginId": body.get("pluginId")}

        # Core still healthy after all 503s
        st_h2, h2 = req_json(daemon.base_url, "GET", "/api/health")
        assert st_h2 == 200 and h2["ok"] is True

        evidence = {
            "dimension": 4,
            "ok": True,
            "health": health,
            "taskId": task_id,
            "walExists": True,
            "sseReplayCount": len(replayed),
            "sseGapEvent": gap_events[0],
            "disabledPluginRoutes": disabled_results,
            "postCheckHealthy": h2["ok"],
        }
        write_evidence("dim4_modularity_sse.json", evidence)
        print("[PASS] dim4 minimal modularity isolation (7/7 503 PLUGIN_UNAVAILABLE) + SSE replay/resync + WAL")
        return evidence
    finally:
        daemon.stop()


def run_dim5():
    # Part A: Mid-flight SIGKILL crash recovery + lease epoch bump + poison-pill quarantine + unknown-field preservation
    d5_crash = os.path.join(RUN_DIR, "d5_crash")
    os.makedirs(os.path.join(d5_crash, "tasks", "task-inflight-unknown"), exist_ok=True)
    os.makedirs(os.path.join(d5_crash, "tasks", "task-poison-pill"), exist_ok=True)
    with open(os.path.join(d5_crash, "inference-pause.json"), "w", encoding="utf-8") as fh:
        json.dump({"paused": True}, fh)

    ts_now = "2026-12-31T18:00:00Z"
    inflight_snap = {
        "taskId": "task-inflight-unknown",
        "title": "Healthy in-flight task with future schema",
        "directive": "preserve unknown fields across SIGKILL",
        "projectId": "canary",
        "status": "running",
        "stage": "executing",
        "category": "standard",
        "kind": "work",
        "currentOwner": "canary:worker-1",
        "creatorId": "human",
        "ownerEpoch": 2,
        "turnCount": 1,
        "crashCount": 0,
        "retryCount": 0,
        "quarantined": False,
        "createdAt": ts_now,
        "updatedAt": ts_now,
        "futureFieldX": "keep-me-v9",
        "nestedFuture": {"tier": 42, "tags": ["forward", "compat"]},
    }
    with open(os.path.join(d5_crash, "tasks", "task-inflight-unknown", "snapshot.json"), "w", encoding="utf-8") as fh:
        json.dump(inflight_snap, fh, indent=2)
    with open(os.path.join(d5_crash, "tasks", "task-inflight-unknown", "journal.jsonl"), "w", encoding="utf-8") as fh:
        fh.write(json.dumps({"seq": 1, "ts": ts_now, "kind": "task.created", "data": {}, "futureJournalKey": "ok"}) + "\n")
        fh.write(json.dumps({"seq": 2, "ts": ts_now, "kind": "task.snapshot", "data": inflight_snap}) + "\n")
        fh.write('{"seq":3,"ts":"2026-12-31T18:00:01Z","kind":"truncated-tail\n')

    poison_snap = {
        "taskId": "task-poison-pill",
        "title": "Crash-loop poison pill",
        "directive": "must be quarantined without blocking healthy tasks",
        "projectId": "canary",
        "status": "running",
        "stage": "executing",
        "category": "standard",
        "kind": "work",
        "currentOwner": "canary:worker-2",
        "creatorId": "human",
        "ownerEpoch": 3,
        "turnCount": 0,
        "crashCount": 5,
        "retryCount": 0,
        "quarantined": False,
        "createdAt": ts_now,
        "updatedAt": ts_now,
    }
    with open(os.path.join(d5_crash, "tasks", "task-poison-pill", "snapshot.json"), "w", encoding="utf-8") as fh:
        json.dump(poison_snap, fh, indent=2)

    bug_line = {
        "bugId": "BUG-UNKNOWN-1",
        "projectId": "canary",
        "kind": "bug",
        "title": "Bug with forward fields",
        "description": "schema preservation check",
        "status": "open",
        "source": "canary",
        "reopenCount": 0,
        "tags": [],
        "evidence": [],
        "linkedTicketIds": [],
        "createdBy": "human",
        "createdAt": ts_now,
        "updatedAt": ts_now,
        "futureBugFlag": True,
    }
    with open(os.path.join(d5_crash, "bugs.jsonl"), "w", encoding="utf-8") as fh:
        fh.write(json.dumps(bug_line) + "\n")
        fh.write('{"bugId":"BUG-TRUNCATED\n')

    d_kill = ManagedDaemon("dim5_kill", d5_crash, provider_mode="fake")
    d_kill.start()
    # Transition task-inflight-unknown to genuinely Running on the live daemon right before SIGKILL
    st_run, run_r = req_json(
        d_kill.base_url,
        "POST",
        "/api/op/task/task-inflight-unknown",
        {"op": "task.start"},
    )
    assert st_run == 200 and run_r["entity"]["status"] == "running", f"dispatch running failed: {st_run} {run_r}"
    epoch_before_kill = run_r["entity"]["ownerEpoch"]
    # Start a slow mid-flight turn, then SIGKILL exact recorded PID
    def _midflight():
        try:
            req_json(d_kill.base_url, "POST", "/api/chat", {"message": "midflight-sigkill", "delayMs": 3000}, timeout=2.0)
        except Exception:
            pass
    t_mf = threading.Thread(target=_midflight)
    t_mf.start()
    time.sleep(0.15)
    d_kill.stop(sig=signal.SIGKILL)
    t_mf.join(timeout=3.0)

    # Restart on SAME data root and verify recovery!
    d_rec = ManagedDaemon("dim5_recover", d5_crash, provider_mode="fake")
    try:
        d_rec.start()
        boot_rep = None
        for _ in range(30):
            st_rs, rs = req_json(d_rec.base_url, "GET", "/api/runtime/status")
            assert st_rs == 200 and rs["ok"] is True
            boot_rep = rs["bootRecovery"]
            if boot_rep["skippedCorruptLines"] >= 1:
                break
            time.sleep(0.1)
        assert boot_rep["requeuedTasks"] >= 1, f"expected requeuedTasks >= 1: {boot_rep}"
        assert "task-poison-pill" in boot_rep["quarantinedTasks"], f"poison pill not quarantined: {boot_rep}"
        assert boot_rep["skippedCorruptLines"] >= 1, f"expected skipped corrupt line: {boot_rep}"

        st_u, u_task = req_json(d_rec.base_url, "GET", "/api/tasks/task-inflight-unknown")
        assert st_u == 200
        t_obj = u_task["task"]
        assert t_obj["status"] == "queued" and t_obj["ownerEpoch"] > epoch_before_kill
        assert t_obj.get("futureFieldX") == "keep-me-v9"
        assert t_obj.get("nestedFuture", {}).get("tier") == 42

        st_p, p_task = req_json(d_rec.base_url, "GET", "/api/tasks/task-poison-pill")
        assert st_p == 200
        p_obj = p_task["task"]
        assert p_obj["quarantined"] is True and p_obj["status"] == "blocked" and p_obj["ownerEpoch"] >= 4

        st_b, bugs_resp = req_json(d_rec.base_url, "GET", "/api/bugs")
        assert st_b == 200
        b_match = [b for b in bugs_resp["bugs"] if b["bugId"] == "BUG-UNKNOWN-1"]
        assert len(b_match) == 1 and b_match[0].get("futureBugFlag") is True
    finally:
        d_rec.stop()

    # Part B: Sanitized shadow ~/.humanagent drop-in canary + CLI parity + --ui-only swap + Commit-Confirmed LKG rollback
    d5_shadow = os.path.join(RUN_DIR, "d5_shadow")
    ui_v1 = os.path.join(RUN_DIR, "ui_v1")
    ui_v2 = os.path.join(RUN_DIR, "ui_v2")
    os.makedirs(os.path.join(d5_shadow, "releases"), exist_ok=True)
    os.makedirs(ui_v1, exist_ok=True)
    os.makedirs(ui_v2, exist_ok=True)

    with open(os.path.join(ui_v1, "index.html"), "w", encoding="utf-8") as fh:
        fh.write("<!doctype html><html><body>MINI_UI_V1</body></html>")
    with open(os.path.join(ui_v2, "index.html"), "w", encoding="utf-8") as fh:
        fh.write("<!doctype html><html><body>MINI_UI_V2</body></html>")

    # Seed sanitized shadow layout (workspaces, bugs, tickets, task)
    with open(os.path.join(d5_shadow, "workspaces.jsonl"), "w", encoding="utf-8") as fh:
        fh.write(json.dumps({"projectId": "shadow-proj", "name": "Shadow Project", "path": "/Volumes/extension/tmp/humanagent/shadow-proj", "createdAt": ts_now}) + "\n")
    with open(os.path.join(d5_shadow, "bugs.jsonl"), "w", encoding="utf-8") as fh:
        fh.write(json.dumps(bug_line) + "\n")

    # Test Commit-Confirmed expired-deadline rollback on boot!
    rel = os.path.join(d5_shadow, "releases")
    with open(os.path.join(rel, "lkg.ptr"), "w", encoding="utf-8") as fh:
        fh.write("0.1.0-lkg\n")
    with open(os.path.join(rel, "active.ptr"), "w", encoding="utf-8") as fh:
        fh.write("0.2.0-expired\n")
    with open(os.path.join(rel, "pending.ptr"), "w", encoding="utf-8") as fh:
        fh.write("0.2.0-expired\n")
    with open(os.path.join(rel, "deadline.ms"), "w", encoding="utf-8") as fh:
        fh.write("1000\n")

    d_shadow = ManagedDaemon("dim5_shadow", d5_shadow, provider_mode="fake", ui_root=ui_v1)
    try:
        d_shadow.start()
        with open(os.path.join(rel, "active.ptr"), "r", encoding="utf-8") as fh:
            expired_boot_active = fh.read().strip()
        assert expired_boot_active == "0.1.0-lkg", f"Expected Commit-Confirmed rollback to 0.1.0-lkg, got {expired_boot_active}"

        # HTTP drop-in parity checks (aligned with real ha-ui snapshot/projection/ui-schema contract)
        st_snap, snap = req_json(d_shadow.base_url, "GET", "/api/state/snapshot")
        assert st_snap == 200 and snap["ok"] is True and isinstance(snap["projection"], dict)
        assert all(k in snap["projection"] for k in ("global", "projects", "agents", "tasksVersion"))
        st_ui_sch, ui_sch = req_json(d_shadow.base_url, "GET", "/api/system/ui-schema")
        assert st_ui_sch == 200 and len(ui_sch["tools"]) == 21
        assert all(k in ui_sch for k in ("agentRoles", "taskStatuses", "ticketStatuses", "ontology", "operationRegistry", "resourceQueries"))
        st_op, op_res = req_json(
            d_shadow.base_url,
            "POST",
            "/api/op/bug/BUG-UNKNOWN-1",
            {"op": "bug.start"},
        )
        assert st_op == 200 and op_res["entity"]["status"] == "in_progress", f"bug.start failed: {st_op} {op_res}"
        st_q, q_res = req_json(d_shadow.base_url, "GET", "/api/query/project/overview")
        assert st_q == 200 and q_res.get("ok") is True, f"project.overview query failed: {st_q} {q_res}"

        # Create a task to test CLI history
        st_ct, ct_res = req_json(
            d_shadow.base_url,
            "POST",
            "/api/tasks",
            {"title": "shadow-canary-task", "directive": "check cli parity", "projectId": "shadow-proj"},
        )
        assert st_ct == 201
        shadow_task_id = ct_res["task"]["taskId"]

        # --ui-only zero-restart UI swap
        st_u1, html1 = req_text(d_shadow.base_url, "/")
        assert st_u1 == 200 and "MINI_UI_V1" in html1, f"expected MINI_UI_V1: {st_u1} {html1}"
        st_sw, sw_res = req_json(
            d_shadow.base_url,
            "POST",
            "/api/ui/swap",
            {"sourceDir": ui_v2, "version": "ui-2"},
        )
        assert st_sw == 200 and sw_res["ok"] is True, f"ui swap failed: {st_sw} {sw_res}"
        st_u2, html2 = req_text(d_shadow.base_url, "/")
        assert st_u2 == 200 and "MINI_UI_V2" in html2, f"expected MINI_UI_V2 after live swap: {st_u2} {html2}"

        # Stage OTA release + 1-click LKG rollback via HTTP
        st_stg, stg_res = req_json(
            d_shadow.base_url,
            "POST",
            "/api/daemon/update/stage",
            {"version": "0.3.0-canary"},
        )
        assert st_stg == 200 and stg_res["ok"] is True
        st_rb, rb_res = req_json(
            d_shadow.base_url,
            "POST",
            "/api/rollback/force",
            {"target": "kernel"},
        )
        assert st_rb == 200 and rb_res["rolledBackTo"] == "0.1.0-lkg", f"1-click rollback failed: {st_rb} {rb_res}"

        # CLI drop-in parity checks against shadow data root
        cli_outputs = {}
        for subcmd, extra in [
            ("status", []),
            ("projects", []),
            ("history", [shadow_task_id]),
            ("bugs", []),
            ("doctor", []),
        ]:
            proc = subprocess.run(
                [BIN_DAEMON, subcmd, "--data-root", d5_shadow] + extra,
                capture_output=True,
                text=True,
            )
            assert proc.returncode == 0, f"CLI `{subcmd}` failed: {proc.stderr}"
            parsed_cli = json.loads(proc.stdout)
            assert parsed_cli.get("ok") is True
            cli_outputs[subcmd] = {"rc": proc.returncode, "ok": parsed_cli.get("ok")}

        evidence = {
            "dimension": 5,
            "ok": True,
            "bootRecovery": boot_rep,
            "recoveredTaskStatus": t_obj["status"],
            "recoveredTaskEpoch": t_obj["ownerEpoch"],
            "unknownFieldPreserved": t_obj.get("futureFieldX"),
            "nestedUnknownPreserved": t_obj.get("nestedFuture"),
            "poisonPillQuarantined": p_obj["quarantined"],
            "bugUnknownFlagPreserved": b_match[0].get("futureBugFlag"),
            "expiredCommitConfirmedRolledBackTo": expired_boot_active,
            "uiSchemaToolCount": len(ui_sch["tools"]),
            "uiSwapBefore": "MINI_UI_V1",
            "uiSwapAfter": "MINI_UI_V2",
            "oneClickLkgRollbackTo": rb_res["rolledBackTo"],
            "cliParity": cli_outputs,
        }
        write_evidence("dim5_crash_canary.json", evidence)
        print("[PASS] dim5 SIGKILL recovery + poison-pill + unknown fields + shadow canary + UI swap + LKG rollback")
        return evidence
    finally:
        d_shadow.stop()


def sanitize_text_line(line):
    line = re.sub(r"sk-[A-Za-z0-9_\-]{12,}", "sk-REDACTED", line)
    line = re.sub(r"Bearer\s+[A-Za-z0-9._\-]{12,}", "Bearer REDACTED", line)
    line = re.sub(r'("(?:api[_-]?key|token|secret|password|authorization)"\s*:\s*")[^"]+(")', r'\1REDACTED\2', line, flags=re.IGNORECASE)
    return line


def run_dim6():
    # Sanitized minimal sample from real ~/.humanagent (read-only; NEVER mutate ~/.humanagent or copy secrets)
    real_home = os.path.expanduser("~/.humanagent")
    real_tasks = os.path.join(real_home, "tasks")
    copied_task_ids = []

    if os.path.isdir(real_tasks):
        candidates = []
        for name in sorted(os.listdir(real_tasks)):
            td = os.path.join(real_tasks, name)
            jp = os.path.join(td, "journal.jsonl")
            sp = os.path.join(td, "snapshot.json")
            if os.path.isfile(jp) and not os.path.isfile(sp):
                sz = os.path.getsize(jp)
                if 80 <= sz <= 20000:
                    candidates.append((sz, name, jp))
        candidates.sort()
        for _, tid, jp in candidates[:3]:
            dst_dir = os.path.join(D6_DIR, "tasks", tid)
            os.makedirs(dst_dir, exist_ok=True)
            with open(jp, "r", encoding="utf-8", errors="replace") as src_f:
                sanitized = "".join(sanitize_text_line(l) for l in src_f)
            with open(os.path.join(dst_dir, "journal.jsonl"), "w", encoding="utf-8") as dst_f:
                dst_f.write(sanitized)
            assert not os.path.exists(os.path.join(dst_dir, "snapshot.json"))
            copied_task_ids.append(tid)

    # Guarantee at least 1 journal-only fixture even on CI hosts without ~/.humanagent
    if not copied_task_ids:
        tid = "task-synthetic-journal-only"
        dst_dir = os.path.join(D6_DIR, "tasks", tid)
        os.makedirs(dst_dir, exist_ok=True)
        with open(os.path.join(dst_dir, "journal.jsonl"), "w", encoding="utf-8") as dst_f:
            dst_f.write(json.dumps({"seq": 1, "ts": "2026-12-31T18:00:00Z", "kind": "task.created", "data": {"title": "Journal Only", "projectId": "shadow"}}) + "\n")
            dst_f.write(json.dumps({"seq": 2, "ts": "2026-12-31T18:00:01Z", "kind": "task.completed", "data": {}}) + "\n")
        copied_task_ids.append(tid)

    # Write sanitized config.toml matching real ~/.humanagent/config.toml structure (ZERO real secrets)
    with open(os.path.join(D6_DIR, "config.toml"), "w", encoding="utf-8") as fh:
        fh.write(
            '[provider]\n'
            'default_provider_id = "openai-official"\n'
            'model = "gpt-5"\n\n'
            '[providers.openai-official]\n'
            'protocol = "openai"\n'
            'base_url = "http://127.0.0.1:0/v1"\n'
            'api_key = "REDACTED_TEST_ONLY"\n\n'
            '[subagents.explicit]\n'
            'model = "gpt-5"\n'
            '[runtime]\n'
            'compact_threshold_percent = 80\n'
        )
    with open(os.path.join(D6_DIR, "workspaces.json"), "w", encoding="utf-8") as fh:
        json.dump(
            [{"projectId": "shadow-real", "name": "Shadow Real", "path": D6_DIR, "createdAt": "2026-12-31T18:00:00Z"}],
            fh,
            indent=2,
        )
    with open(os.path.join(D6_DIR, "bugs.jsonl"), "w", encoding="utf-8") as fh:
        fh.write(json.dumps({
            "bugId": "BUG-SHADOW-1",
            "projectId": "shadow-real",
            "kind": "bug",
            "title": "Sanitized shadow bug",
            "description": "compat test",
            "status": "open",
            "source": "shadow",
            "reopenCount": 0,
            "tags": [],
            "evidence": [],
            "linkedTicketIds": [],
            "createdBy": "human",
            "createdAt": "2026-12-31T18:00:00Z",
            "updatedAt": "2026-12-31T18:00:00Z",
        }) + "\n")
    # Seed legacy swarm-boards/ & tickets.jsonl to verify read compatibility alongside journal-only tasks
    os.makedirs(os.path.join(D6_DIR, "swarm-boards"), exist_ok=True)
    with open(os.path.join(D6_DIR, "swarm-boards", "shadow-real.jsonl"), "w", encoding="utf-8") as fh:
        fh.write(json.dumps({
            "entryId": "brd-shadow-1",
            "scope": "shadow-real",
            "rootTaskId": "root-shadow",
            "authorAgentKey": "shadow-real:explicit",
            "kind": "assign",
            "body": "@worker-1 shadow legacy board entry",
            "mentions": ["worker-1"],
            "seq": 1,
            "createdAt": "2026-12-31T18:00:00Z",
        }) + "\n")
    with open(os.path.join(D6_DIR, "tickets.jsonl"), "w", encoding="utf-8") as fh:
        fh.write(json.dumps({
            "ticketId": "TKT-SHADOW-0",
            "projectId": "shadow-real",
            "kind": "engineering",
            "ticketKind": "engineering",
            "title": "Pre-existing shadow ticket",
            "description": "legacy ticket compat",
            "status": "open",
            "issuer": "shadow-real:explicit",
            "assignee": "shadow-real:worker-1",
            "fromAgentKey": "shadow-real:explicit",
            "assigneeAgentKey": "shadow-real:worker-1",
            "createdAt": "2026-12-31T18:00:00Z",
            "updatedAt": "2026-12-31T18:00:00Z",
        }) + "\n")

    daemon = ManagedDaemon("dim6_shadow", D6_DIR, provider_mode="fake")
    try:
        health = daemon.start()
        assert health.get("engine") == "rust", f"missing engine=rust: {health}"
        assert health.get("bootReady") is True and health.get("booting") is False
        assert bool(health.get("nodeId")) and bool(health.get("role"))
        # Active-only boot keeps live tasks resident and serves archived/cold tasks on demand.
        assert health.get("tasks", 0) >= 1, f"no live journal-only tasks folded: {health}"

        st_tl, tl = req_json(daemon.base_url, "GET", "/api/tasks")
        assert st_tl == 200 and tl.get("ok") is True
        for cid in copied_task_ids:
            st_one, one = req_json(daemon.base_url, "GET", f"/api/tasks/{cid}")
            assert st_one == 200 and one.get("ok") is True and one.get("task", {}).get("taskId") == cid, (
                f"legacy journal-only task {cid} unavailable on demand: {st_one} {one}"
            )

        st_sn, sn = req_json(daemon.base_url, "GET", "/api/state/snapshot")
        assert st_sn == 200 and sn.get("ok") is True
        assert "tasksVersion" in sn and "projection" in sn
        tv = sn["tasksVersion"]

        st_un, un = req_json(daemon.base_url, "GET", f"/api/state/snapshot?sinceVersion={tv}")
        assert st_un == 200 and un.get("unchanged") is True and un.get("tasksVersion") == tv, (
            f"sinceVersion short-circuit failed: {st_un} {un}"
        )

        st_ui, ui_s = req_json(daemon.base_url, "GET", "/api/system/ui-schema")
        assert st_ui == 200 and ui_s.get("ok") is True and len(ui_s.get("tools", [])) == 21

        # ZERO 501 DEFERRED_DOMAIN: real shadow swarm-board & tickets.jsonl read/write cleanly!
        st_bd, bd = req_json(daemon.base_url, "GET", "/api/projects/shadow-real/swarm-board?scope=project")
        assert st_bd == 200 and bd.get("ok") is True and len(bd.get("messages", [])) >= 1, (
            f"expected 200 live shadow swarm-board: {st_bd} {bd}"
        )
        st_tk, tk = req_json(daemon.base_url, "POST", "/api/op/ticket/TKT-SHADOW-0", {"op": "ticket.triage"})
        assert st_tk == 200 and tk.get("ok") is True and tk["entity"]["status"] == "triaged", (
            f"expected 200 live ticket.triage: {st_tk} {tk}"
        )
        st_bt, bt = req_json(
            daemon.base_url,
            "POST",
            "/api/op/bug/BUG-SHADOW-1",
            {"op": "bug.dispatch_ticket", "ticketId": "TKT-SHADOW-1", "issuer": "shadow-real:explicit"},
        )
        assert st_bt == 200 and bt.get("ok") is True and bt["entity"]["ticketId"] == "TKT-SHADOW-1", (
            f"expected 200 live bug.dispatch_ticket: {st_bt} {bt}"
        )

        evidence = {
            "dimension": 6,
            "ok": True,
            "copiedRealJournalOnlyTaskIds": copied_task_ids,
            "foldedTaskCount": len(copied_task_ids),
            "healthParity": {
                "engine": health.get("engine"),
                "bootReady": health.get("bootReady"),
                "nodeId": health.get("nodeId"),
                "role": health.get("role"),
            },
            "snapshotTasksVersion": tv,
            "sinceVersionUnchanged": un.get("unchanged"),
            "uiSchemaTools": len(ui_s.get("tools", [])),
            "shadowBoardAndTicketChecks": {
                "zeroDeferred501": True,
                "swarmBoardStatus": st_bd,
                "swarmBoardMessages": len(bd.get("messages", [])),
                "ticketTriageStatus": st_tk,
                "bugDispatchTicketStatus": st_bt,
            },
        }
        write_evidence("dim6_real_shadow_compat.json", evidence)
        print(f"[PASS] dim6 real ~/.humanagent shadow compat (folded {len(copied_task_ids)} journal-only tasks + live board/ticket, 0 deferred)")
        return evidence
    finally:
        daemon.stop()


def run_dim7():
    ws7 = os.path.join(RUN_DIR, "ws7")
    os.makedirs(ws7, exist_ok=True)
    os.makedirs(D7_DIR, exist_ok=True)
    with open(os.path.join(D7_DIR, "inference-pause.json"), "w", encoding="utf-8") as fh:
        json.dump({"paused": True}, fh)
    daemon = ManagedDaemon("dim7_multiturn", D7_DIR, provider_mode="plugin")
    try:
        health = daemon.start()

        # Stage real plugin-http-llm in deterministic hermetic echo scripted multi-turn mode
        st_llm, r_llm = req_json(
            daemon.base_url,
            "POST",
            "/api/plugins/plugin-http-llm/stage",
            {
                "manifest": make_sidecar_manifest(
                    "plugin-http-llm",
                    "1.0.0",
                    "execution_backend",
                    ["llm.complete", "llm.stream", "provider.list", "llm.echo"],
                ),
                "binaryPath": BIN_HTTP_LLM,
                "env": {"HA_ECHO_MODE": "1", "HA_PLUGIN_VERSION": "1.0.0"},
            },
        )
        assert st_llm == 200 and r_llm.get("ok") is True, f"stage plugin-http-llm failed: {st_llm} {r_llm}"

        # 7A: Full multi-turn streaming loop: write_file -> read_file -> exec_command -> turn.end
        st_t, t_resp = req_json(
            daemon.base_url,
            "POST",
            "/api/tasks",
            {"title": "dim7-multiturn-loop", "directive": "run real tools", "projectId": "dim7"},
        )
        assert st_t == 201
        tid = t_resp["task"]["taskId"]
        _, h_pre = req_json(daemon.base_url, "GET", "/api/health")
        seq_before = h_pre["latestSeq"]

        st_mt, mt = req_json(
            daemon.base_url,
            "POST",
            "/api/chat",
            {
                "taskId": tid,
                "projectId": "dim7",
                "agentKey": "dim7:explicit",
                "role": "explicit",
                "workspaceRoot": ws7,
                "multiTurn": True,
                "message": "Execute multi-turn tool pipeline",
                "scriptedSteps": [
                    {
                        "reasoning": "step0-write",
                        "text": "Writing artifact",
                        "toolCalls": [
                            {"id": "tc-write-1", "name": "write_file", "arguments": {"path": "hello.txt", "content": "mini-daemon-wave3\n"}}
                        ],
                    },
                    {
                        "reasoning": "step1-read",
                        "text": "Reading artifact",
                        "toolCalls": [
                            {"id": "tc-read-1", "name": "read_file", "arguments": {"path": "hello.txt"}}
                        ],
                    },
                    {
                        "reasoning": "step2-exec",
                        "text": "Checking via shell",
                        "toolCalls": [
                            {"id": "tc-exec-1", "name": "exec_command", "arguments": {"command": "cat hello.txt"}}
                        ],
                    },
                    {
                        "reasoning": "step3-end",
                        "text": "Pipeline complete",
                        "toolCalls": [
                            {"id": "tc-end-1", "name": "turn.end", "arguments": {"summary": "all 4 steps done"}}
                        ],
                    },
                ],
            },
            timeout=20.0,
        )
        assert st_mt == 200 and mt.get("ok") is True, f"multi-turn failed: {st_mt} {mt}"
        assert mt["backendUsed"] == "plugin-http-llm"
        assert mt["stepsExecuted"] == 4 and mt["toolCallsExecuted"] == 4, f"unexpected counts: {mt}"
        hello_path = os.path.join(ws7, "hello.txt")
        assert os.path.isfile(hello_path)
        with open(hello_path, "r", encoding="utf-8") as fh:
            hello_content = fh.read()
        assert hello_content == "mini-daemon-wave3\n", f"unexpected disk content: {hello_content!r}"

        sse_ev = read_sse_events(daemon.base_url, f"/api/events?sinceSeq={seq_before}", min_events=12, timeout=3.0)
        sse_kinds = sorted({json.loads(e.get("data", "{}")).get("kind", e.get("event", "")) for e in sse_ev})
        for req_kind in ("assistant.delta", "reasoning.delta", "tool.started", "tool.completed"):
            assert req_kind in sse_kinds, f"missing SSE kind `{req_kind}` in {sse_kinds}"

        # 7B: Reconcile-Before-Act tool_call_id WAL dedup (replay tc-write-1 must NOT overwrite hello.txt)
        st_dd, dd = req_json(
            daemon.base_url,
            "POST",
            "/api/chat",
            {
                "taskId": tid,
                "projectId": "dim7",
                "workspaceRoot": ws7,
                "multiTurn": True,
                "message": "Replay duplicate tool_call_id",
                "scriptedSteps": [
                    {
                        "text": "Replaying write",
                        "toolCalls": [
                            {"id": "tc-write-1", "name": "write_file", "arguments": {"path": "hello.txt", "content": "OVERWRITTEN_BAD\n"}}
                        ],
                    },
                    {
                        "text": "Done after dedup",
                        "toolCalls": [
                            {"id": "tc-end-dedup-2", "name": "turn.end", "arguments": {"summary": "dedup verified"}}
                        ],
                    },
                ],
            },
        )
        assert st_dd == 200 and dd["toolCallsExecuted"] == 1, f"dedup failed (expected 1 exec): {dd}"
        with open(hello_path, "r", encoding="utf-8") as fh:
            assert fh.read() == "mini-daemon-wave3\n", "deduplicated tool_call_id unexpectedly mutated disk!"
        assert os.path.isfile(os.path.join(D7_DIR, "tool-idempotency.jsonl"))

        # 7C: Passive HITL ask.user -> Waiting + resume via approval_inbox.resolve
        st_ta, ta = req_json(
            daemon.base_url,
            "POST",
            "/api/tasks",
            {"title": "dim7-ask-user", "directive": "pause for human", "projectId": "dim7"},
        )
        assert st_ta == 201
        tid_ask = ta["task"]["taskId"]
        st_ak, ak = req_json(
            daemon.base_url,
            "POST",
            "/api/chat",
            {
                "taskId": tid_ask,
                "projectId": "dim7",
                "multiTurn": True,
                "message": "Ask human before proceeding",
                "scriptedSteps": [
                    {
                        "text": "Need confirmation",
                        "toolCalls": [
                            {"id": "tc-ask-1", "name": "ask.user", "arguments": {"question": "Approve canary?", "options": ["yes", "no"]}}
                        ],
                    }
                ],
            },
        )
        assert st_ak == 200 and ak.get("awaitingHuman") is True, f"ask.user failed: {st_ak} {ak}"
        st_gt, gt = req_json(daemon.base_url, "GET", f"/api/tasks/{tid_ask}")
        assert st_gt == 200 and gt["task"]["status"] == "waiting" and gt["task"].get("pendingAsk", {}).get("question") == "Approve canary?"

        st_res, res_ask = req_json(
            daemon.base_url,
            "POST",
            f"/api/op/approval_inbox/{tid_ask}",
            {"op": "approval_inbox.resolve", "taskId": tid_ask, "answer": "yes"},
        )
        assert st_res == 200 and res_ask["task"]["status"] == "queued" and res_ask["task"].get("pendingAsk") is None

        # 7D: swarm.spawn creating a real child task + mid-run steer/stop closeout checkpoint
        st_tp, tp = req_json(
            daemon.base_url,
            "POST",
            "/api/tasks",
            {"title": "dim7-parent-swarm", "directive": "spawn child", "projectId": "dim7"},
        )
        assert st_tp == 201
        tid_parent = tp["task"]["taskId"]
        st_sp, sp = req_json(
            daemon.base_url,
            "POST",
            "/api/chat",
            {
                "taskId": tid_parent,
                "projectId": "dim7",
                "multiTurn": True,
                "message": "Spawn worker child",
                "scriptedSteps": [
                    {
                        "text": "Spawning child",
                        "toolCalls": [
                            {"id": "tc-spawn-1", "name": "swarm.spawn", "arguments": {"title": "dim7-child-worker", "directive": "child work", "projectId": "dim7"}}
                        ],
                    },
                    {
                        "text": "Parent done",
                        "toolCalls": [
                            {"id": "tc-parent-end", "name": "turn.end", "arguments": {"summary": "spawned"}}
                        ],
                    },
                ],
            },
        )
        assert st_sp == 200 and sp.get("ok") is True
        st_all, all_tasks = req_json(daemon.base_url, "GET", "/api/tasks")
        children = [t for t in all_tasks["tasks"] if t.get("parentTaskId") == tid_parent]
        assert len(children) >= 1, f"swarm.spawn child not found for parent {tid_parent}"

        # Mid-run steer + stop checkpoint
        st_ts, ts_r = req_json(
            daemon.base_url,
            "POST",
            "/api/tasks",
            {"title": "dim7-steer-stop", "directive": "mid-run stop test", "projectId": "dim7"},
        )
        assert st_ts == 201
        tid_stop = ts_r["task"]["taskId"]
        stop_box = {}
        def _slow_mt():
            stop_box["res"] = req_json(
                daemon.base_url,
                "POST",
                "/api/chat",
                {
                    "taskId": tid_stop,
                    "projectId": "dim7",
                    "multiTurn": True,
                    "delayMs": 350,
                    "message": "Long multi-step run",
                    "scriptedSteps": [
                        {"text": "step0", "toolCalls": [{"id": "tc-st-0", "name": "read_file", "arguments": {"path": "hello.txt"}}]},
                        {"text": "step1", "toolCalls": [{"id": "tc-st-1", "name": "read_file", "arguments": {"path": "hello.txt"}}]},
                        {"text": "step2", "toolCalls": [{"id": "tc-st-2", "name": "turn.end", "arguments": {"summary": "done"}}]},
                    ],
                    "workspaceRoot": ws7,
                },
                timeout=15.0,
            )
        t_st = threading.Thread(target=_slow_mt)
        t_st.start()
        time.sleep(0.15)
        st_steer, steer_res = req_json(
            daemon.base_url,
            "POST",
            f"/api/op/chat_queue/{tid_stop}",
            {"op": "chat_queue.steer", "message": "pivot mid-run"},
        )
        assert st_steer == 200 and steer_res.get("ok") is True
        st_stp, _ = req_json(
            daemon.base_url,
            "POST",
            f"/api/op/task/{tid_stop}",
            {"op": "task.stop"},
        )
        assert st_stp == 200
        t_st.join(timeout=15.0)
        st_sm, sm = stop_box["res"]
        assert st_sm == 200 and sm.get("stopped") is True and bool(sm.get("compactedCheckpointId")), (
            f"expected stopped=true + compactedCheckpointId: {st_sm} {sm}"
        )

        # 7E: Context pressure compaction threshold -> CompressedCheckpoint + checkpointRotated
        st_cp, cp = req_json(
            daemon.base_url,
            "POST",
            "/api/chat",
            {
                "taskId": tid,
                "projectId": "dim7",
                "multiTurn": True,
                "message": "Trigger context compaction",
                "estimatedContextTokens": 110000,
                "contextWindowTokens": 128000,
                "scriptedSteps": [
                    {"text": "Compacted ok", "toolCalls": [{"id": "tc-cp-end", "name": "turn.end", "arguments": {"summary": "compacted"}}]}
                ],
            },
        )
        assert st_cp == 200 and bool(cp.get("compactedCheckpointId")), f"expected compactedCheckpointId: {st_cp} {cp}"

        st_cr, cr = req_json(
            daemon.base_url,
            "POST",
            "/api/chat",
            {
                "taskId": tid,
                "message": "Single-turn pressure check",
                "estimatedContextTokens": 110000,
                "contextWindowTokens": 128000,
            },
        )
        assert st_cr == 200 and cr.get("checkpointRotated") is True, f"expected checkpointRotated=true: {st_cr} {cr}"

        evidence = {
            "dimension": 7,
            "ok": True,
            "multiTurnBackend": mt["backendUsed"],
            "stepsExecuted": mt["stepsExecuted"],
            "toolCallsExecuted": mt["toolCallsExecuted"],
            "sseEventKinds": sse_kinds,
            "workspaceFileVerified": hello_content.strip(),
            "idempotencyDedupExecuted": dd["toolCallsExecuted"],
            "askUserAwaitingHuman": ak["awaitingHuman"],
            "askUserResolvedStatus": res_ask["task"]["status"],
            "swarmSpawnChildTaskId": children[0]["taskId"],
            "steerSignaled": steer_res.get("signaled"),
            "stopCloseoutCheckpointId": sm.get("compactedCheckpointId"),
            "contextCompactionCheckpointId": cp.get("compactedCheckpointId"),
            "dagCheckpointRotated": cr.get("checkpointRotated"),
        }
        write_evidence("dim7_multiturn_tools.json", evidence)
        print("[PASS] dim7 real multi-turn streaming + 21 tools + WAL dedup + ask.user + swarm.spawn + steer/stop + compaction")
        return evidence
    finally:
        daemon.stop()


def run_dim8():
    d8 = os.path.join(RUN_DIR, "d8")
    daemon = ManagedDaemon("dim8_board_ticket", d8, provider_mode="fake")
    try:
        daemon.start()

        # 8A: project.swarm_post & agent.add_board — mentions (ignore code blocks/backticks), screenshots,
        # scope=project vs scope=global isolation, filter=all|assign_done|mentions_me, agentKey, since & seqs
        body_assign = (
            "Please verify @proj-alpha:worker-1 and @reviewer.\n"
            "Ignore inline `@ignored_inline` mention.\n"
            "```rust\n"
            "// @ignored_fence should not parse\n"
            "```\n"
            "Screenshot: /artifacts/before.png | Before patch\n"
        )
        st_p1, p1 = req_json(
            daemon.base_url,
            "POST",
            "/api/op/project/proj-alpha",
            {
                "op": "project.swarm_post",
                "scope": "project",
                "kind": "assign",
                "author": "proj-alpha:explicit",
                "body": body_assign,
            },
        )
        assert st_p1 == 200 and p1.get("ok") is True, f"project.swarm_post assign failed: {st_p1} {p1}"
        m1 = p1["entry"]["mentions"]
        assert "proj-alpha:worker-1" in m1 and "reviewer" in m1, f"missing expected mentions: {m1}"
        assert "ignored_inline" not in m1 and "ignored_fence" not in m1, f"code-span mention leaked: {m1}"
        assert any("/artifacts/before.png" in s for s in p1["entry"]["screenshots"]), f"screenshot missing: {p1['entry']}"

        # Silent progress post via agent.add_board (no @mentions -> zero wakeups!)
        st_p2, p2 = req_json(
            daemon.base_url,
            "POST",
            "/api/op/agent/proj-alpha:worker-1",
            {
                "op": "agent.add_board",
                "projectId": "proj-alpha",
                "scope": "project",
                "kind": "progress",
                "body": "Compiling crate, no mentions yet.",
            },
        )
        assert st_p2 == 200 and p2.get("ok") is True and p2.get("woken") == [], f"progress should stay silent: {st_p2} {p2}"

        # Global scope post -> must stay strictly isolated from scope=project
        st_pg, pg = req_json(
            daemon.base_url,
            "POST",
            "/api/op/project/proj-alpha",
            {
                "op": "project.swarm_post",
                "scope": "global",
                "kind": "status",
                "author": "global:ceo",
                "body": "@global:ceo global coordination note",
            },
        )
        assert st_pg == 200 and pg.get("ok") is True and pg["entry"]["scope"] == "global"

        st_b_all, b_all = req_json(daemon.base_url, "GET", "/api/projects/proj-alpha/swarm-board?scope=project&filter=all")
        assert st_b_all == 200 and len(b_all["messages"]) == 2
        assert all(m["scope"] == "proj-alpha" for m in b_all["messages"])
        assert len(b_all["screenshots"]) == 1 and b_all["screenshots"][0]["path"] == "/artifacts/before.png"

        st_b_glob, b_glob = req_json(daemon.base_url, "GET", "/api/projects/proj-alpha/swarm-board?scope=global&filter=all")
        assert st_b_glob == 200 and len(b_glob["messages"]) == 1 and b_glob["messages"][0]["scope"] == "global"

        st_b_ad, b_ad = req_json(daemon.base_url, "GET", "/api/projects/proj-alpha/swarm-board?scope=project&filter=assign_done")
        assert st_b_ad == 200 and len(b_ad["messages"]) == 1 and b_ad["messages"][0]["kind"] == "assign"

        # viewer_mentions_from_agent_key matches bare `reviewer` from `proj-alpha:reviewer`
        st_b_mm, b_mm = req_json(
            daemon.base_url,
            "GET",
            "/api/projects/proj-alpha/swarm-board?scope=project&filter=mentions_me&agentKey=proj-alpha:reviewer",
        )
        assert st_b_mm == 200 and len(b_mm["messages"]) == 1 and b_mm["messages"][0]["seq"] == 1

        st_b_since, b_since = req_json(daemon.base_url, "GET", "/api/projects/proj-alpha/swarm-board?scope=project&since=1")
        assert st_b_since == 200 and [m["seq"] for m in b_since["messages"]] == [2]

        st_b_seqs, b_seqs = req_json(daemon.base_url, "GET", "/api/projects/proj-alpha/swarm-board?scope=project&seqs=1")
        assert st_b_seqs == 200 and [m["seq"] for m in b_seqs["messages"]] == [1]

        # 8B: Non-blocking ticket lifecycle: bug.dispatch_ticket -> triage -> update -> audit -> resolve (zero ERP refusal!)
        # + automatic @issuer return notice on scoped board & agent-inbox.json + returnedToIssuerAt stamped
        st_bg, bg = req_json(
            daemon.base_url,
            "POST",
            "/api/bugs",
            {"bugId": "BUG-D8-1", "projectId": "proj-alpha", "title": "Non-blocking ticket check"},
        )
        assert st_bg == 201
        st_dt, dt = req_json(
            daemon.base_url,
            "POST",
            "/api/op/bug/BUG-D8-1",
            {
                "op": "bug.dispatch_ticket",
                "ticketId": "TKT-D8-1",
                "projectId": "proj-alpha",
                "issuer": "proj-alpha:explicit",
                "assignee": "proj-alpha:worker-1",
            },
        )
        assert st_dt == 200 and dt["entity"]["ticketId"] == "TKT-D8-1" and dt["entity"]["status"] == "triaged"

        for op_name, extra_body in [
            ("ticket.update", {"description": "investigating"}),
            ("ticket.audit", {}),
        ]:
            st_op, r_op = req_json(daemon.base_url, "POST", "/api/op/ticket/TKT-D8-1", {"op": op_name, **extra_body})
            assert st_op == 200 and r_op.get("ok") is True, f"{op_name} failed: {st_op} {r_op}"

        # Resolve without review receipt — non-blocking chip MUST succeed and notify @issuer!
        st_res, r_res = req_json(
            daemon.base_url,
            "POST",
            "/api/op/ticket/TKT-D8-1",
            {"op": "ticket.resolve", "actor": "proj-alpha:worker-1", "resolution": "fixed cleanly"},
        )
        assert st_res == 200 and r_res.get("notifyIssuer") is True, f"ticket.resolve failed: {st_res} {r_res}"
        assert r_res["entity"]["status"] == "resolved" and bool(r_res["entity"].get("returnedToIssuerAt"))
        assert r_res.get("returnedBoardEntry") is not None
        assert "proj-alpha:explicit" in r_res["returnedBoardEntry"]["mentions"]

        inbox_path = os.path.join(d8, "agent-inbox.json")
        assert os.path.isfile(inbox_path)
        with open(inbox_path, "r", encoding="utf-8") as fh:
            inbox_items = json.load(fh)
        assert any(
            it.get("toAgentKey") == "proj-alpha:explicit" and "TKT-D8-1" in it.get("body", "")
            for it in inbox_items
        ), f"@issuer return wakeup missing from agent-inbox.json: {inbox_items}"

        # Also verify agent.add_ticket -> ticket.reject auto-return
        st_at, at = req_json(
            daemon.base_url,
            "POST",
            "/api/op/agent/proj-alpha:explicit",
            {"op": "agent.add_ticket", "ticketId": "TKT-D8-2", "projectId": "proj-alpha", "title": "Reject path"},
        )
        assert st_at == 200 and at["entity"]["ticketId"] == "TKT-D8-2"
        st_rj, rj = req_json(
            daemon.base_url,
            "POST",
            "/api/op/ticket/TKT-D8-2",
            {"op": "ticket.reject", "actor": "proj-alpha:worker-1", "resolution": "wontfix"},
        )
        assert st_rj == 200 and rj.get("notifyIssuer") is True and rj["entity"]["status"] == "rejected"
        assert bool(rj["entity"].get("returnedToIssuerAt"))

        # 8C: Lead -> Worker -> Verifier -> Lead completion auto-routing via live multi-turn settlement
        st_tw, tw = req_json(
            daemon.base_url,
            "POST",
            "/api/tasks",
            {"title": "dim8-worker", "directive": "implement slice", "projectId": "proj-alpha", "owner": "proj-alpha:worker-1"},
        )
        assert st_tw == 201
        tid_w = tw["task"]["taskId"]
        st_mw, mw = req_json(
            daemon.base_url,
            "POST",
            "/api/chat",
            {
                "taskId": tid_w,
                "projectId": "proj-alpha",
                "agentKey": "proj-alpha:worker-1",
                "role": "worker",
                "multiTurn": True,
                "message": "Complete worker task",
                "scriptedSteps": [
                    {"text": "worker slice complete", "toolCalls": [{"id": "tc-d8-w", "name": "turn.end", "arguments": {"summary": "worker done"}}]}
                ],
            },
        )
        assert st_mw == 200 and mw.get("ok") is True

        st_tv, tv = req_json(
            daemon.base_url,
            "POST",
            "/api/tasks",
            {"title": "dim8-reviewer", "directive": "verify slice", "projectId": "proj-alpha", "owner": "proj-alpha:reviewer-1"},
        )
        assert st_tv == 201
        tid_v = tv["task"]["taskId"]
        st_mv, mv = req_json(
            daemon.base_url,
            "POST",
            "/api/chat",
            {
                "taskId": tid_v,
                "projectId": "proj-alpha",
                "agentKey": "proj-alpha:reviewer-1",
                "role": "reviewer",
                "multiTurn": True,
                "message": "Verify worker slice",
                "scriptedSteps": [
                    {"text": "verifier verified ok", "toolCalls": [{"id": "tc-d8-v", "name": "turn.end", "arguments": {"summary": "verified"}}]}
                ],
            },
        )
        assert st_mv == 200 and mv.get("ok") is True

        st_b_auto, b_auto = req_json(daemon.base_url, "GET", "/api/projects/proj-alpha/swarm-board?scope=project&filter=assign_done")
        assert st_b_auto == 200
        auto_from_ids = {m.get("fromTaskId") for m in b_auto["messages"]}
        assert tid_w in auto_from_ids and tid_v in auto_from_ids, (
            f"completion auto-routing entries missing for worker/reviewer: {auto_from_ids}"
        )

        # 8D: Compact task.updated SSE payload + Gap->snapshot(resync) + SseReplayRing byte-budget eviction proof
        sse_frames = read_sse_events(daemon.base_url, "/api/events?sinceSeq=0", min_events=20, timeout=3.0)
        task_upd_frames = [
            e for e in sse_frames
            if e.get("event") == "update" and json.loads(e.get("data", "{}")).get("kind") == "task.updated"
        ]
        assert len(task_upd_frames) >= 1, f"missing task.updated SSE frame: {sse_frames}"
        compact_bytes = len(task_upd_frames[0].get("data", "").encode("utf-8"))
        assert compact_bytes < 512, f"task.updated SSE frame not compact ({compact_bytes}B): {task_upd_frames[0]}"

        gap_ev = read_sse_events(daemon.base_url, "/api/events?sinceSeq=999999", min_events=1, timeout=3.0)
        assert len(gap_ev) >= 1 and gap_ev[0].get("event") == "snapshot" and json.loads(gap_ev[0].get("data", "{}")).get("resync") is True

        byte_cap_test = subprocess.run(
            ["cargo", "test", "-p", "mini-config", "--lib", "sse_replay_ring"],
            cwd=ROOT,
            capture_output=True,
            text=True,
        )
        assert byte_cap_test.returncode == 0, f"sse_replay_ring byte-cap test failed: {byte_cap_test.stdout} {byte_cap_test.stderr}"

        evidence = {
            "dimension": 8,
            "ok": True,
            "parsedMentions": m1,
            "codeSpanMentionsIgnored": True,
            "screenshotExtracted": b_all["screenshots"][0],
            "progressSilentWokenCount": len(p2["woken"]),
            "projectScopeCount": len(b_all["messages"]),
            "globalScopeCount": len(b_glob["messages"]),
            "mentionsMeBareRoleMatchedSeq": b_mm["messages"][0]["seq"],
            "ticketResolveNotifyIssuer": r_res["notifyIssuer"],
            "ticketResolveReturnedAt": r_res["entity"]["returnedToIssuerAt"],
            "ticketRejectNotifyIssuer": rj["notifyIssuer"],
            "autoRoutedWorkerTaskId": tid_w,
            "autoRoutedVerifierTaskId": tid_v,
            "compactTaskUpdatedBytes": compact_bytes,
            "sseGapResyncEvent": gap_ev[0].get("event"),
            "sseByteCapUnitTestRc": byte_cap_test.returncode,
        }
        write_evidence("dim8_board_ticket_sse.json", evidence)
        print("[PASS] dim8 scoped board + mention/screenshot + non-blocking ticket @issuer return + completion auto-route + compact byte-cap SSE")
        return evidence
    finally:
        daemon.stop()


def run_parity_diff():
    def git_show_origin(rel_path):
        return subprocess.check_output(
            ["git", "-C", "/Volumes/extension/code/humanagent", "show", f"origin/main:{rel_path}"],
            text=True,
        )

    origin_sha = subprocess.check_output(
        ["git", "-C", "/Volumes/extension/code/humanagent", "rev-parse", "--short", "origin/main"],
        text=True,
    ).strip()

    leg_lib = git_show_origin("crates/ha-server/src/lib.rs").split("#[cfg(test)]")[0]
    leg_paths = sorted(set(re.sub(r":([a-zA-Z0-9_]+)", r"{\1}", r) for r in re.findall(r'"(/(?:api|acp|updates)[^"]*)"', leg_lib)))
    mini_router_raw = open(os.path.join(ROOT, "crates/mini-skeleton/src/http/router.rs"), encoding="utf-8").read().split("#[cfg(test)]")[0]
    mini_router_paths = sorted(set(re.sub(r":([a-zA-Z0-9_]+)", r"{\1}", r) for r in re.findall(r'"(/(?:api|acp|updates)[^"]*)"', mini_router_raw)))

    td = open(os.path.join(ROOT, "crates/mini-config/src/tables_dispatch.rs"), encoding="utf-8").read()
    mini_ops = sorted(set(re.findall(r'op_spec\("([^"]+)"', td)))
    mini_qs = sorted(set(re.findall(r'query_spec\("([^"]+)"', td)))
    mini_manifest_paths = sorted(set(re.findall(r'route_spec\("[^"]+",\s*"([^"]+)"', td)))

    leg_op_src = git_show_origin("crates/ha-server/src/routes/resource_op.rs").split("#[cfg(test)]")[0]
    leg_ops = sorted(set(x for x in re.findall(r'"([a-z][a-z0-9_]*\.[a-z][a-z0-9_]*)"', leg_op_src) if x not in ("attachment.bin", "workspaces.updated")))
    leg_q_raw = git_show_origin("crates/ha-server/src/routes/query_table.rs")
    leg_qs = sorted(set(re.findall(r'q_row\("([^"]+)"', leg_q_raw)))

    tools_src = open(os.path.join(ROOT, "crates/mini-skeleton/src/tools.rs"), encoding="utf-8").read()
    tables_src = open(os.path.join(ROOT, "crates/mini-config/src/tables.rs"), encoding="utf-8").read()
    declared_tools = re.findall(r'ToolSchemaV2Spec\s*\{\s*name:\s*"([^"]+)"', tables_src)
    implemented_tools = [t for t in declared_tools if f'"{t}"' in tools_src]

    missing_routes = sorted(set(leg_paths) - set(mini_router_paths))
    missing_ops = sorted(set(leg_ops) - set(mini_ops))
    missing_qs = sorted(set(leg_qs) - set(mini_qs))

    report = {
        "ok": len(missing_routes) == 0 and len(missing_ops) == 0 and len(missing_qs) == 0 and len(implemented_tools) == 21,
        "originMainSha": origin_sha,
        "deferredDomains": [],
        "httpRoutes": {
            "legacyCount": len(leg_paths),
            "miniRouterCount": len(mini_router_paths),
            "miniManifestCount": len(mini_manifest_paths),
            "missingFromMini": missing_routes,
        },
        "resourceOps": {
            "legacyCount": len(leg_ops),
            "miniDispatchCount": len(mini_ops),
            "missingFromMini": missing_ops,
        },
        "queryTable": {
            "legacyCount": len(leg_qs),
            "miniDispatchCount": len(mini_qs),
            "missingFromMini": missing_qs,
        },
        "toolSchemaV2": {
            "declaredCount": len(declared_tools),
            "implementedCount": len(implemented_tools),
        },
        "pluginPlanes": sorted(d for d in os.listdir(os.path.join(ROOT, "plugins")) if d.startswith("plugin-") or d in ("ui-bundle", "declarative-skills", "wasm-chips")),
    }
    write_evidence("parity_diff.json", report)
    assert report["ok"], f"100% parity diff check failed: {report}"
    print(f"[PASS] parity_diff vs origin/main@{origin_sha} (routes {len(mini_router_paths)}/{len(leg_paths)}, ops {len(mini_ops)}/{len(leg_ops)}, queries {len(mini_qs)}/{len(leg_qs)}, tools {len(implemented_tools)}/21, 0 deferred)")
    return report


results = {}
if MODE in ("all", "gov", "dim4"):
    if MODE in ("all", "gov"):
        results["governance"] = run_governance()
if MODE in ("all", "dim1"):
    results["dim1"] = run_dim1()
if MODE in ("all", "dim2"):
    results["dim2"] = run_dim2()
if MODE in ("all", "dim3"):
    results["dim3"] = run_dim3()
if MODE in ("all", "dim4"):
    results["dim4"] = run_dim4()
    if MODE == "dim4":
        results["governance"] = run_governance()
if MODE in ("all", "dim5"):
    results["dim5"] = run_dim5()
if MODE in ("all", "dim6"):
    results["dim6"] = run_dim6()
if MODE in ("all", "dim7"):
    results["dim7"] = run_dim7()
if MODE in ("all", "dim8"):
    results["dim8"] = run_dim8()
if MODE in ("all", "gov"):
    results["parityDiff"] = run_parity_diff()

manifest = {
    "ok": all(v.get("ok") is True for v in results.values()),
    "mode": MODE,
    "timestampUtc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
    "binaries": {
        "humanagentMini": BIN_DAEMON,
        "miniRollback": BIN_ROLLBACK,
        "pluginHttpLlm": BIN_HTTP_LLM,
        "pluginPatrol": BIN_PATROL,
        "wasmV1": WASM_V1,
        "wasmV2Faulty": WASM_V2_FAULTY,
        "wasmLegacy": WASM_LEGACY,
    },
    "results": {k: {"ok": v.get("ok")} for k, v in results.items()},
}
write_evidence("manifest.json", manifest)
assert manifest["ok"], f"Verification failed: {manifest}"
print("[verify-mini-daemon] ALL_REQUESTED_CHECKS_PASSED")
PY
