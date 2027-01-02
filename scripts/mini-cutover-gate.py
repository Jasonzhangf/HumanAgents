#!/usr/bin/env python3
"""Strict 7-gate 1:1 parity gate for switching :10086 from legacy humanagent-rs to mini-daemon.

Modes:
  --shadow     Spawn candidate binary on an isolated shadow data root + mock ZTerm Relay WS server
               (never touches live ~/.humanagent or production relay) and enforce Gates 1-7.
  --live-check Validate Gates 1-5 + real relayConnected==true + Gate 7 against live :10086.
"""

import argparse
import base64
import hashlib
import json
import os
import shutil
import signal
import socket
import struct
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request

WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
NON_TERMINAL_KINDS = {
    "task.created",
    "task.queued",
    "task.reopened",
    "task.retry",
    "task.started",
    "task.waiting",
    "task.resumed",
}
TERMINAL_KINDS = {"task.closed", "task.failed", "task.stopped"}
LIFE_KINDS = NON_TERMINAL_KINDS | TERMINAL_KINDS | {"task.blocked", "task.ready_for_review"}


def http_req(url, method="GET", headers=None, timeout=5):
    req = urllib.request.Request(url, method=method, headers=headers or {})
    with urllib.request.urlopen(req, timeout=timeout) as r:
        return r.status, dict(r.headers), r.read()


def scan_disk_non_terminal_tasks(data_root, max_age_hours=24):
    """Return set of taskIds modified within max_age_hours whose journal tail is non-terminal."""
    tasks_dir = os.path.join(data_root, "tasks")
    if not os.path.isdir(tasks_dir):
        return set()
    now = time.time()
    out = set()
    for tid in os.listdir(tasks_dir):
        jp = os.path.join(tasks_dir, tid, "journal.jsonl")
        if not os.path.isfile(jp):
            continue
        try:
            mt = os.path.getmtime(jp)
            if now - mt > max_age_hours * 3600:
                continue
            sz = os.path.getsize(jp)
            with open(jp, "rb") as f:
                if sz > 65536:
                    f.seek(sz - 65536)
                lines = f.read().decode("utf-8", "replace").splitlines()
            archived = False
            last_life = None
            for line in reversed(lines):
                if not line.strip():
                    continue
                try:
                    ev = json.loads(line)
                except Exception:
                    continue
                k = ev.get("kind", "")
                if k == "task.archived":
                    archived = True
                if last_life is None:
                    if k in LIFE_KINDS:
                        last_life = k
                    elif k == "checkpoint":
                        d = ev.get("data") or {}
                        st = str(d.get("outcome") or d.get("status") or "").lower()
                        if st in ("succeeded", "failed", "stopped"):
                            last_life = f"task.{st}"
                        elif st in ("running", "queued", "waiting", "created"):
                            last_life = f"task.{st}"
                if last_life is not None and archived:
                    break
            if not archived and last_life in NON_TERMINAL_KINDS:
                out.add(tid)
        except Exception:
            continue
    return out


class MockRelayServer:
    """Minimal stdlib RFC 6455 WebSocket mock ZTerm Relay server for Gate 2 E2E testing."""

    def __init__(self):
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self.sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.sock.bind(("127.0.0.1", 0))
        self.sock.listen(4)
        self.port = self.sock.getsockname()[1]
        self.stop_evt = threading.Event()
        self.connected_evt = threading.Event()
        self.query = {}
        self.signals_seen = []
        self.errors = []
        self._conn = None
        self._lock = threading.Lock()
        self._thread = threading.Thread(target=self._serve, daemon=True)

    def start(self):
        self._thread.start()

    def close(self):
        self.stop_evt.set()
        try:
            self.sock.close()
        except OSError:
            pass
        if self._conn:
            try:
                self._conn.close()
            except OSError:
                pass

    def _recv_exact(self, conn, n):
        buf = bytearray()
        while len(buf) < n:
            chunk = conn.recv(n - len(buf))
            if not chunk:
                return None
            buf.extend(chunk)
        return bytes(buf)

    def _send_text(self, conn, text):
        payload = text.encode("utf-8")
        length = len(payload)
        header = bytearray([0x81])
        if length < 126:
            header.append(length)
        elif length < 65536:
            header.append(126)
            header.extend(struct.pack("!H", length))
        else:
            header.append(127)
            header.extend(struct.pack("!Q", length))
        with self._lock:
            conn.sendall(bytes(header) + payload)

    def _recv_frame(self, conn):
        hdr = self._recv_exact(conn, 2)
        if not hdr:
            return None, None
        opcode = hdr[0] & 0x0F
        masked = (hdr[1] & 0x80) != 0
        length = hdr[1] & 0x7F
        if length == 126:
            ext = self._recv_exact(conn, 2)
            if not ext:
                return None, None
            length = struct.unpack("!H", ext)[0]
        elif length == 127:
            ext = self._recv_exact(conn, 8)
            if not ext:
                return None, None
            length = struct.unpack("!Q", ext)[0]
        mask_key = self._recv_exact(conn, 4) if masked else None
        payload = self._recv_exact(conn, length) if length else b""
        if payload is None:
            return None, None
        if masked and mask_key:
            payload = bytes(b ^ mask_key[i % 4] for i, b in enumerate(payload))
        return opcode, payload

    def _serve(self):
        self.sock.settimeout(0.5)
        while not self.stop_evt.is_set():
            try:
                conn, _ = self.sock.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            self._conn = conn
            try:
                conn.settimeout(5.0)
                raw = b""
                while b"\r\n\r\n" not in raw:
                    chunk = conn.recv(4096)
                    if not chunk:
                        return
                    raw += chunk
                req_line = raw.decode("utf-8", "replace").split("\r\n")[0]
                target = req_line.split(" ")[1]
                parsed = urllib.parse.urlparse(target)
                self.query = {k: v[0] for k, v in urllib.parse.parse_qs(parsed.query).items()}
                headers = {}
                for line in raw.decode("utf-8", "replace").split("\r\n")[1:]:
                    if ":" in line:
                        k, v = line.split(":", 1)
                        headers[k.strip().lower()] = v.strip()
                ws_key = headers.get("sec-websocket-key", "")
                accept = base64.b64encode(
                    hashlib.sha1((ws_key + WS_GUID).encode("ascii")).digest()
                ).decode("ascii")
                resp = (
                    "HTTP/1.1 101 Switching Protocols\r\n"
                    "Upgrade: websocket\r\n"
                    "Connection: Upgrade\r\n"
                    f"Sec-WebSocket-Accept: {accept}\r\n\r\n"
                )
                conn.sendall(resp.encode("ascii"))
                self._send_text(conn, json.dumps({"type": "relay-ready"}))
                self.connected_evt.set()
                conn.settimeout(0.5)
                while not self.stop_evt.is_set():
                    try:
                        opcode, payload = self._recv_frame(conn)
                    except socket.timeout:
                        continue
                    if opcode is None or opcode == 8:
                        break
                    if opcode == 9:
                        with self._lock:
                            conn.sendall(bytes([0x8A, len(payload)]) + payload)
                    elif opcode == 1:
                        try:
                            self.signals_seen.append(json.loads(payload.decode("utf-8", "replace")))
                        except Exception as e:
                            self.errors.append(str(e))
            except Exception as e:
                if not self.stop_evt.is_set():
                    self.errors.append(str(e))
            finally:
                try:
                    conn.close()
                except OSError:
                    pass

    def send_signal(self, peer_id, message):
        if self._conn is None:
            raise RuntimeError("relay client not connected")
        env = {"type": "relay-signal", "peerId": peer_id, "message": message}
        self._send_text(self._conn, json.dumps(env))

    def wait_for_signal(self, msg_type, timeout=5.0):
        deadline = time.time() + timeout
        while time.time() < deadline:
            for item in list(self.signals_seen):
                if item.get("type") == "relay-signal":
                    m = item.get("message") or {}
                    if m.get("type") == msg_type:
                        return m
            time.sleep(0.05)
        return None


def check_gate1_meta(base_url, golden_meta):
    status, _, body = http_req(f"{base_url}/api/meta")
    if status != 200:
        return False, f"HTTP {status}"
    m = json.loads(body)
    errs = []
    if m.get("nodeId") != golden_meta.get("nodeId"):
        errs.append(f"nodeId={m.get('nodeId')!r} != golden {golden_meta.get('nodeId')!r}")
    expected_host = f"ha-{golden_meta.get('nodeId')}"
    if m.get("relayHostId") != expected_host:
        errs.append(f"relayHostId={m.get('relayHostId')!r} != {expected_host!r}")
    if not m.get("relayBaseUrl"):
        errs.append("relayBaseUrl missing/empty")
    cands = m.get("candidateEndpoints") or []
    golden_cands = golden_meta.get("candidateEndpoints") or []
    if not cands:
        errs.append("candidateEndpoints empty")
    elif golden_cands:
        # Compare host IPs (port may differ in shadow mode).
        cand_hosts = {urllib.parse.urlparse(u).hostname for u in cands}
        gold_hosts = {urllib.parse.urlparse(u).hostname for u in golden_cands}
        if not (cand_hosts & gold_hosts):
            errs.append(f"candidateEndpoints hosts {cand_hosts} do not intersect golden {gold_hosts}")
    if not isinstance(m.get("acp"), dict):
        errs.append("acp object missing")
    if errs:
        return False, "; ".join(errs)
    return True, f"nodeId={m.get('nodeId')} relayHostId={m.get('relayHostId')} candidates={cands}"


def check_gate3_harmony(base_url):
    errs = []
    snap_data = None
    for path in ["/api/meta", "/api/state/snapshot?activeLimit=40", "/v2/ui-version.json", "/api/workspaces"]:
        try:
            st, hdrs, body = http_req(f"{base_url}{path}")
            if st != 200:
                errs.append(f"{path} HTTP {st}")
                continue
            ct = (hdrs.get("Content-Type") or hdrs.get("content-type") or "").lower()
            if "json" not in ct:
                errs.append(f"{path} non-JSON Content-Type={ct}")
            else:
                parsed_json = json.loads(body)
                if path.startswith("/api/state/snapshot"):
                    snap_data = parsed_json
        except Exception as e:
            errs.append(f"{path} err={e}")
    # Strict ha-ui AuthoritativeStatusProjection wire enum contract check
    if isinstance(snap_data, dict):
        valid_roles = {None, "worker", "planner", "reviewer", "auditor", "tech_master"}
        valid_rt = {"busy", "idle", "offline"}
        proj = snap_data.get("projection") or {}
        for pid, pinfo in (proj.get("projects") or {}).items():
            for rt_item in (pinfo.get("reasoningTasks") or []):
                role = rt_item.get("subagentRole")
                if role not in valid_roles:
                    errs.append(f"invalid subagentRole={role!r} in projection.projects[{pid}] task={rt_item.get('taskId')}")
        for ak, ainfo in (proj.get("agents") or {}).items():
            rts = ainfo.get("runtimeStatus")
            if rts not in valid_rt:
                errs.append(f"invalid runtimeStatus={rts!r} in projection.agents[{ak}]")
        for t in (snap_data.get("activeTasks") or []):
            rts = t.get("runtimeStatus")
            if rts not in valid_rt:
                errs.append(f"invalid runtimeStatus={rts!r} in activeTasks task={t.get('taskId')}")
    try:
        st, hdrs, _ = http_req(
            f"{base_url}/api/runtime/status",
            method="OPTIONS",
            headers={"Origin": "http://humanagent.localhost"},
        )
        acao = hdrs.get("Access-Control-Allow-Origin") or hdrs.get("access-control-allow-origin")
        if acao != "*":
            errs.append(f"OPTIONS ACAO={acao!r}")
    except Exception as e:
        errs.append(f"OPTIONS err={e}")
    # SSE snapshot check
    parsed = urllib.parse.urlparse(base_url)
    try:
        with socket.create_connection((parsed.hostname, parsed.port), timeout=3) as s:
            s.settimeout(3)
            s.sendall(
                f"GET /api/events HTTP/1.1\r\nHost: {parsed.netloc}\r\nAccept: text/event-stream\r\n\r\n".encode("ascii")
            )
            chunk = s.recv(4096).decode("utf-8", "replace")
            if "event: snapshot" not in chunk:
                errs.append(f"/api/events missing event: snapshot (got {chunk[:120]!r})")
    except Exception as e:
        errs.append(f"/api/events err={e}")
    if errs:
        return False, "; ".join(errs)
    return True, "meta, state/snapshot, ui-version.json, workspaces, CORS, SSE snapshot all OK"


def check_gate4_non_terminal_recovery(base_url, data_root, wait_hydration_secs=15):
    expected_ids = scan_disk_non_terminal_tasks(data_root, max_age_hours=24)
    deadline = time.time() + wait_hydration_secs
    hydrated = False
    live_ids = set()
    while time.time() < deadline:
        try:
            _, _, body = http_req(f"{base_url}/api/health", timeout=3)
            h = json.loads(body)
            if h.get("fullHydrationComplete") is True:
                hydrated = True
                break
        except Exception:
            pass
        time.sleep(0.5)
    _, _, body = http_req(f"{base_url}/api/runtime/status?includeTasks=true&limit=2000", timeout=10)
    rs = json.loads(body)
    by_id = {t.get("taskId"): t for t in rs.get("tasks", []) if t.get("taskId")}
    live_ids = set(by_id.keys())
    missing = sorted(expected_ids - live_ids)
    falsely_closed = sorted(
        tid
        for tid in (expected_ids & live_ids)
        if by_id[tid].get("status") in ("succeeded", "failed", "stopped")
    )
    if missing or falsely_closed:
        parts = []
        if missing:
            parts.append(f"missing {len(missing)}/{len(expected_ids)}: {missing[:10]}")
        if falsely_closed:
            parts.append(f"falsely terminal {len(falsely_closed)}/{len(expected_ids)}: {falsely_closed[:10]}")
        return False, f"hydrated={hydrated} " + "; ".join(parts)
    return True, f"hydrated={hydrated} recovered {len(expected_ids)}/{len(expected_ids)} non-terminal tasks (loaded={len(live_ids)})"


def check_gate5_project_coverage(base_url, golden_rs):
    golden_projs = {
        t["projectId"]
        for t in golden_rs.get("tasks", [])
        if not t.get("archived") and t.get("projectId")
    }
    _, _, body = http_req(f"{base_url}/api/runtime/status?includeTasks=true&limit=2000", timeout=10)
    rs = json.loads(body)
    live_projs = {
        t["projectId"]
        for t in rs.get("tasks", [])
        if not t.get("archived") and t.get("projectId")
    }
    missing = sorted(golden_projs - live_projs)
    if missing:
        return False, f"missing {len(missing)}/{len(golden_projs)} projects: {missing}"
    return True, f"all {len(golden_projs)}/{len(golden_projs)} projects populated"


def check_gate7_cluster_qqbot_plugins(base_url, shadow=False):
    """Gate 7: cluster status peers, qqbot status, plugin-pi retired, active plugins healthy."""
    errs = []
    notes = []

    # 1. /api/cluster/status responds 200 with a peers list
    try:
        st, _, body = http_req(f"{base_url}/api/cluster/status", timeout=5)
        if st != 200:
            errs.append(f"/api/cluster/status HTTP {st}")
        else:
            cdata = json.loads(body)
            peers = cdata.get("peers")
            if not isinstance(peers, list) and isinstance(cdata.get("cluster"), dict):
                peers = cdata["cluster"].get("peers")
            if not isinstance(peers, list):
                errs.append("/api/cluster/status missing peers list")
            else:
                notes.append(f"clusterPeers={len(peers)}")
    except Exception as e:
        errs.append(f"/api/cluster/status err={e}")

    # 2. /api/qqbot/status responds 200 cleanly (shadow mode may skip unloaded sidecar plugin-qqbot)
    try:
        st, _, body = http_req(f"{base_url}/api/qqbot/status", timeout=5)
        if st != 200:
            errs.append(f"/api/qqbot/status HTTP {st}")
        else:
            qdata = json.loads(body)
            if isinstance(qdata, dict) and qdata.get("ok") is False:
                errs.append(f"/api/qqbot/status ok=false: {qdata.get('error')}")
            else:
                notes.append("qqbot=200")
    except urllib.error.HTTPError as e:
        if shadow and e.code in (404, 503):
            notes.append(f"qqbot=shadow-skipped(HTTP {e.code})")
        else:
            errs.append(f"/api/qqbot/status HTTP {e.code}")
    except Exception as e:
        errs.append(f"/api/qqbot/status err={e}")

    # 3. plugin-pi absent from /api/plugins and all active plugins healthy
    unhealthy_statuses = {"failed", "quarantined", "rolled_back", "unhealthy"}
    try:
        st, _, body = http_req(f"{base_url}/api/plugins", timeout=5)
        if st != 200:
            errs.append(f"/api/plugins HTTP {st}")
        else:
            pdata = json.loads(body)
            seen_ids = set()
            unhealthy = []
            plugins_field = pdata.get("plugins")
            if isinstance(plugins_field, dict):
                for pid, entry in plugins_field.items():
                    seen_ids.add(str(pid))
                    if isinstance(entry, dict):
                        seen_ids.add(str(entry.get("pluginId") or pid))
                        est = str(entry.get("status") or "").lower()
                        if est in unhealthy_statuses or entry.get("healthy") is False:
                            unhealthy.append(f"{pid}:{est or 'unhealthy'}")
            elif isinstance(plugins_field, list):
                for entry in plugins_field:
                    if isinstance(entry, dict):
                        pid = str(entry.get("pluginId") or entry.get("id") or "")
                        if pid:
                            seen_ids.add(pid)
                        est = str(entry.get("status") or "").lower()
                        if est in unhealthy_statuses or entry.get("healthy") is False:
                            unhealthy.append(f"{pid}:{est or 'unhealthy'}")
            for sidecar in (pdata.get("sidecars") or []):
                if isinstance(sidecar, dict):
                    pid = str(sidecar.get("pluginId") or sidecar.get("id") or "")
                    if pid:
                        seen_ids.add(pid)
                    if sidecar.get("healthy") is False:
                        unhealthy.append(f"{pid}:unhealthy")
            for retired in ("plugin-pi", "ha-plugin-pi"):
                if retired in seen_ids:
                    errs.append(f"retired plugin {retired!r} present in /api/plugins")
            if unhealthy:
                errs.append(f"unhealthy plugins: {', '.join(unhealthy)}")
            notes.append(f"activePlugins={len(seen_ids)}")
    except Exception as e:
        errs.append(f"/api/plugins err={e}")

    if errs:
        return False, "; ".join(errs)
    return True, ", ".join(notes) + ", plugin-pi absent"


def check_gate8_recovery_and_approval_integrity(base_url):
    errs = []
    notes = []
    try:
        st, _, rbody = http_req(f"{base_url}/api/runtime/status", timeout=5)
        if st != 200:
            return False, f"/api/runtime/status HTTP {st}"
        rdata = json.loads(rbody)
        if not rdata.get("bootReady") or not rdata.get("fullHydrationComplete"):
            errs.append(f"bootReady={rdata.get('bootReady')} fullHydrationComplete={rdata.get('fullHydrationComplete')}")
        global_paused = bool((rdata.get("pauseState") or {}).get("globalPaused"))
        notes.append(f"active={rdata.get('activeCount')}")
    except Exception as e:
        return False, f"/api/runtime/status err={e}"

    try:
        st, _, tbody = http_req(f"{base_url}/api/tasks", timeout=8)
        if st != 200:
            return False, f"/api/tasks HTTP {st}"
        tasks = json.loads(tbody).get("tasks") or []
    except Exception as e:
        return False, f"/api/tasks err={e}"

    from datetime import datetime, timezone
    now = datetime.now(timezone.utc)
    live_parents = {
        t.get("parentTaskId")
        for t in tasks
        if t.get("parentTaskId")
        and not t.get("archived")
        and t.get("status") not in ("succeeded", "stopped", "failed", "cancelled", "archived")
    }
    stale_queued = []
    orphan_waiting = []
    for t in tasks:
        if t.get("archived"):
            continue
        tid = t.get("taskId")
        status = t.get("status")
        raw_ts = t.get("updatedAt") or ""
        try:
            dt = datetime.fromisoformat(raw_ts.replace("Z", "+00:00"))
            age_s = (now - dt).total_seconds()
        except Exception:
            age_s = 0
        if status == "queued" and not global_paused and str(t.get("directive") or "").strip() and age_s > 120:
            stale_queued.append(f"{tid}({int(age_s)}s)")
        if (
            status == "waiting"
            and t.get("pendingAsk") is None
            and t.get("pendingApproval") is None
            and tid not in live_parents
            and age_s > 120
        ):
            orphan_waiting.append(f"{tid}({int(age_s)}s)")
    if stale_queued:
        errs.append(f"stale queued tasks: {', '.join(stale_queued[:5])}")
    if orphan_waiting:
        errs.append(f"orphan waiting tasks: {', '.join(orphan_waiting[:5])}")
    if errs:
        return False, "; ".join(errs)
    return True, ", ".join(notes) + ", staleQueued=0, orphanWaiting=0"


def _copy_journal_bounded(src_jp, dst_jp):
    sz = os.path.getsize(src_jp)
    if sz <= 512 * 1024:
        shutil.copy2(src_jp, dst_jp)
    else:
        with open(src_jp, "rb") as rf:
            first = rf.readline()
            rf.seek(max(0, sz - 256 * 1024))
            rf.readline()  # discard partial line
            tail = rf.read()
        with open(dst_jp, "wb") as wf:
            wf.write(first)
            wf.write(tail)
        mt = os.path.getmtime(src_jp)
        os.utime(dst_jp, (mt, mt))


def build_shadow_root(live_root, shadow_root):
    os.makedirs(os.path.join(shadow_root, "tasks"), exist_ok=True)
    for fname in ["node.json", "workspaces.json", "config.toml", "inference-pause.json", "startup-inference-gate.json"]:
        src = os.path.join(live_root, fname)
        if os.path.isfile(src):
            shutil.copy2(src, os.path.join(shadow_root, fname))
    ui_src = os.path.join(live_root, "ui")
    if os.path.isdir(ui_src):
        os.symlink(ui_src, os.path.join(shadow_root, "ui"))
    # Copy journal.jsonl into REAL isolated shadow directories (NEVER symlink task dirs!),
    # making accidental writes into live ~/.humanagent physically impossible.
    live_tasks = os.path.join(live_root, "tasks")
    now = time.time()
    for tid in os.listdir(live_tasks):
        src = os.path.join(live_tasks, tid)
        if not os.path.isdir(src):
            continue
        try:
            jp = os.path.join(src, "journal.jsonl")
            if not (os.path.isfile(jp) and (now - os.path.getmtime(jp) <= 7 * 86400)):
                continue
            dst_dir = os.path.join(shadow_root, "tasks", tid)
            os.makedirs(dst_dir, exist_ok=True)
            _copy_journal_bounded(jp, os.path.join(dst_dir, "journal.jsonl"))
        except OSError:
            continue
    cold_src = "/Volumes/extension/offload/humanagent/tasks"
    if os.path.isdir(cold_src):
        cold_candidates = []
        for tid in os.listdir(cold_src):
            jp = os.path.join(cold_src, tid, "journal.jsonl")
            try:
                if not os.path.isfile(jp):
                    continue
                mt = os.path.getmtime(jp)
                if now - mt <= 7 * 86400:
                    cold_candidates.append((mt, tid, jp))
            except OSError:
                continue
        cold_candidates.sort(key=lambda item: item[0], reverse=True)
        shadow_cold = os.path.join(shadow_root, "cold-tasks")
        per_proj = {}
        copied_total = 0
        for _mt, tid, jp in cold_candidates:
            if copied_total >= 200:
                break
            try:
                with open(jp, "r", encoding="utf-8", errors="ignore") as rf:
                    first = json.loads(rf.readline())
                pid = first.get("projectId") or (first.get("data") or {}).get("projectId") or "global"
            except Exception:
                pid = "global"
            if per_proj.get(pid, 0) >= 5:
                continue
            try:
                dst_dir = os.path.join(shadow_cold, tid)
                os.makedirs(dst_dir, exist_ok=True)
                _copy_journal_bounded(jp, os.path.join(dst_dir, "journal.jsonl"))
                per_proj[pid] = per_proj.get(pid, 0) + 1
                copied_total += 1
            except OSError:
                continue
    # Do NOT copy active-tasks-index.json so we prove zero-loss recovery even with an empty/stale index!


def run_shadow_gates(binary, golden_dir):
    live_root = os.path.expanduser("~/.humanagent")
    golden_meta = json.load(open(os.path.join(golden_dir, "meta.json")))
    golden_rs = json.load(open(os.path.join(golden_dir, "runtime-status.json")))
    shadow_root = f"/Volumes/extension/tmp/humanagent/shadow-gate-{int(time.time())}"
    build_shadow_root(live_root, shadow_root)

    relay = MockRelayServer()
    relay.start()
    port = 10186
    base_url = f"http://127.0.0.1:{port}"
    err_path = os.path.join(shadow_root, "stderr.log")
    env = os.environ.copy()
    env["HA_DISABLE_QUEUE_PUMP"] = "1"
    env["HA_ZTERM_RELAY_URL_OVERRIDE"] = f"http://127.0.0.1:{relay.port}/relay/"
    env["HA_ZTERM_RELAY_TOKEN_OVERRIDE"] = "mock-token"
    shadow_cold = os.path.join(shadow_root, "cold-tasks")
    if os.path.isdir(shadow_cold):
        env["HA_COLD_TASKS_DIR"] = shadow_cold
    proc = None
    results = []
    try:
        err_f = open(err_path, "w")
        t0 = time.time()
        proc = subprocess.Popen(
            [
                binary,
                "serve",
                "--data-root",
                shadow_root,
                "--ui-root",
                os.path.join(shadow_root, "ui"),
                "--bind",
                f"127.0.0.1:{port}",
                "--provider-mode",
                "fake",
            ],
            stdout=subprocess.DEVNULL,
            stderr=err_f,
            env=env,
        )
        boot_ms = None
        while time.time() - t0 < 10.0:
            try:
                _, _, body = http_req(f"{base_url}/api/health", timeout=1)
                if json.loads(body).get("bootReady"):
                    boot_ms = int((time.time() - t0) * 1000)
                    break
            except Exception:
                pass
            time.sleep(0.05)

        results.append(("Gate 1: /api/meta & node identity", *check_gate1_meta(base_url, golden_meta)))

        # Gate 2: ZTerm Relay WS Host E2E
        g2_ok = False
        g2_msg = "ws/host never connected to mock relay"
        if relay.connected_evt.wait(timeout=4.0):
            expected_host = f"ha-{golden_meta.get('nodeId')}"
            actual_host = relay.query.get("hostId")
            time.sleep(0.3)
            _, _, mbody = http_req(f"{base_url}/api/meta", timeout=2)
            meta_now = json.loads(mbody)
            relay.send_signal("peer-test", {"type": "ha-ping", "ts": 4242})
            pong = relay.wait_for_signal("ha-pong", timeout=3.0)
            relay.send_signal("peer-test", {"type": "ha-http-req", "requestId": "r1", "method": "GET", "path": "/api/meta"})
            hresp = relay.wait_for_signal("ha-http-resp", timeout=3.0)
            relay.send_signal("peer-test", {"type": "ha-sse-sub", "streamId": "s1", "active": True})
            sse_ev = relay.wait_for_signal("ha-sse-event", timeout=3.0)
            g2_errs = []
            if actual_host != expected_host:
                g2_errs.append(f"ws hostId={actual_host!r} != {expected_host!r}")
            if not meta_now.get("relayConnected"):
                g2_errs.append("meta.relayConnected != true")
            if not pong or pong.get("ts") != 4242:
                g2_errs.append(f"ha-pong invalid: {pong}")
            if not hresp or hresp.get("status") != 200:
                g2_errs.append(f"ha-http-resp invalid: {hresp}")
            if not sse_ev:
                g2_errs.append("ha-sse-event missing")
            if g2_errs:
                g2_msg = "; ".join(g2_errs)
            else:
                g2_ok = True
                g2_msg = f"hostId={actual_host} ping/http/sse OK"
        results.append(("Gate 2: ZTerm Relay WS host E2E", g2_ok, g2_msg))

        results.append(("Gate 3: HarmonyOS client contract", *check_gate3_harmony(base_url)))
        results.append(("Gate 4: Zero-loss non-terminal recovery", *check_gate4_non_terminal_recovery(base_url, shadow_root, wait_hydration_secs=20)))
        results.append(("Gate 5: Per-project browser coverage", *check_gate5_project_coverage(base_url, golden_rs)))
        results.append(("Gate 7: Cluster, QQBot, plugin-pi retired & plugins health", *check_gate7_cluster_qqbot_plugins(base_url, shadow=True)))
        results.append(("Gate 9: Sidebar sessions dedup & task-* hidden", *check_gate9_sidebar_sessions_dedup(base_url)))

        # Gate 6: Hot boot <2s + graceful SIGTERM while SSE open
        g6_errs = []
        if boot_ms is None or boot_ms > 2000:
            g6_errs.append(f"boot_ms={boot_ms} (>2000ms)")
        with socket.create_connection(("127.0.0.1", port), timeout=2) as sse_s:
            sse_s.sendall(
                f"GET /api/events HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept: text/event-stream\r\n\r\n".encode("ascii")
            )
            sse_s.settimeout(2)
            _ = sse_s.recv(1024)
            t_sig = time.time()
            proc.send_signal(signal.SIGTERM)
            try:
                rc = proc.wait(timeout=4.0)
                sig_ms = int((time.time() - t_sig) * 1000)
                if rc != 0:
                    g6_errs.append(f"SIGTERM rc={rc}")
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
                sig_ms = -1
                g6_errs.append("SIGTERM hung >4s with open SSE")
        if os.path.exists(os.path.join(shadow_root, "daemon.pid")):
            g6_errs.append("daemon.pid not removed")
        err_f.close()
        stderr_txt = open(err_path).read()
        if "panic" in stderr_txt.lower():
            g6_errs.append("panic in stderr")
        if g6_errs:
            results.append(("Gate 6: Hot boot & graceful SIGTERM", False, "; ".join(g6_errs)))
        else:
            results.append(("Gate 6: Hot boot & graceful SIGTERM", True, f"boot={boot_ms}ms sigterm_exit={sig_ms}ms"))
    finally:
        relay.close()
        if proc and proc.poll() is None:
            proc.kill()
            proc.wait()
        shutil.rmtree(shadow_root, ignore_errors=True)
    return results


def check_gate9_sidebar_sessions_dedup(base_url):
    """Gate 9: zero duplicate sessionId entries and zero leaked task-* chat sessions."""
    errs = []
    try:
        st, _, body = http_req(f"{base_url}/api/query/agent/sessions", timeout=5)
        if st != 200:
            return False, f"/api/query/agent/sessions HTTP {st}"
        data = json.loads(body)
    except Exception as e:
        return False, f"/api/query/agent/sessions err={e}"
    by_agent = data.get("byAgent") or {}
    checked_agents = []
    for ak, sessions in by_agent.items():
        if not isinstance(sessions, list):
            continue
        checked_agents.append(ak)
        seen = set()
        for s in sessions:
            sid = (s.get("sessionId") or "").strip() if isinstance(s, dict) else ""
            if sid.startswith("task-"):
                errs.append(f"{ak} leaked internal session {sid}")
            if sid in seen:
                errs.append(f"{ak} duplicate sessionId={sid}")
            seen.add(sid)
    for ak in checked_agents[:5]:
        try:
            q = urllib.parse.urlencode({"agentKey": ak})
            st, _, body = http_req(f"{base_url}/api/query/agent/sessions?{q}", timeout=5)
            if st != 200:
                errs.append(f"agentKey={ak} HTTP {st}")
                continue
            one = json.loads(body).get("sessions") or []
            seen = set()
            for s in one:
                sid = (s.get("sessionId") or "").strip() if isinstance(s, dict) else ""
                if sid.startswith("task-"):
                    errs.append(f"query {ak} leaked internal session {sid}")
                if sid in seen:
                    errs.append(f"query {ak} duplicate sessionId={sid}")
                seen.add(sid)
        except Exception as e:
            errs.append(f"agentKey={ak} err={e}")
    if errs:
        return False, "; ".join(errs[:10])
    return True, f"checked {len(checked_agents)} agents (0 duplicates, 0 task-* leaks)"


def run_live_gates(url, golden_dir):
    golden_meta = json.load(open(os.path.join(golden_dir, "meta.json")))
    golden_rs = json.load(open(os.path.join(golden_dir, "runtime-status.json")))
    live_root = os.path.expanduser("~/.humanagent")
    results = [
        ("Gate 1: /api/meta & node identity", *check_gate1_meta(url, golden_meta)),
        ("Gate 2: Real relayConnected", *(lambda m: (bool(m.get("relayConnected")), f"relayConnected={m.get('relayConnected')} relayHostId={m.get('relayHostId')}"))(json.loads(http_req(f"{url}/api/meta")[2]))),
        ("Gate 3: HarmonyOS client contract", *check_gate3_harmony(url)),
        ("Gate 4: Zero-loss non-terminal recovery", *check_gate4_non_terminal_recovery(url, live_root, wait_hydration_secs=25)),
        ("Gate 5: Per-project browser coverage", *check_gate5_project_coverage(url, golden_rs)),
        ("Gate 7: Cluster, QQBot, plugin-pi retired & plugins health", *check_gate7_cluster_qqbot_plugins(url, shadow=False)),
        ("Gate 8: Task recovery & approval integrity", *check_gate8_recovery_and_approval_integrity(url)),
        ("Gate 9: Sidebar sessions dedup & task-* hidden", *check_gate9_sidebar_sessions_dedup(url)),
    ]
    return results


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--shadow", action="store_true")
    ap.add_argument("--live-check", action="store_true")
    ap.add_argument("--binary", default="")
    ap.add_argument("--url", default="http://127.0.0.1:10086")
    ap.add_argument("--golden-dir", default="/Volumes/extension/tmp/humanagent/legacy-golden")
    args = ap.parse_args()

    if args.shadow:
        if not args.binary or not os.path.isfile(args.binary):
            print(f"ERROR: invalid --binary {args.binary!r}", file=sys.stderr)
            return 2
        results = run_shadow_gates(args.binary, args.golden_dir)
    elif args.live_check:
        results = run_live_gates(args.url.rstrip("/"), args.golden_dir)
    else:
        ap.error("specify --shadow or --live-check")

    all_ok = True
    for name, ok, msg in results:
        tag = "PASS" if ok else "FAIL"
        print(f"[{tag}] {name}: {msg}")
        if not ok:
            all_ok = False
    return 0 if all_ok else 1


if __name__ == "__main__":
    sys.exit(main())
