"""Shared context, HTTP/SSE helpers, and managed daemon lifecycle for verify-mini-daemon."""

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

ROOT = ""
MODE = ""
TARGET_DIR = ""
RUN_DIR = ""
D2_DIR = ""
D6_DIR = ""
D7_DIR = ""
PID_DIR = ""
EVIDENCE_DIR = ""
BIN_DAEMON = ""
BIN_ROLLBACK = ""
BIN_HTTP_LLM = ""
BIN_PATROL = ""
WASM_DIR = ""
WASM_V1 = ""
WASM_V2_FAULTY = ""
WASM_LEGACY = ""


def init(argv):
    global ROOT, MODE, TARGET_DIR, RUN_DIR, D2_DIR, D6_DIR, D7_DIR, PID_DIR, EVIDENCE_DIR
    global BIN_DAEMON, BIN_ROLLBACK, BIN_HTTP_LLM, BIN_PATROL
    global WASM_DIR, WASM_V1, WASM_V2_FAULTY, WASM_LEGACY
    ROOT, MODE, TARGET_DIR, RUN_DIR, D2_DIR, D6_DIR, D7_DIR, PID_DIR, EVIDENCE_DIR = argv[1:10]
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


