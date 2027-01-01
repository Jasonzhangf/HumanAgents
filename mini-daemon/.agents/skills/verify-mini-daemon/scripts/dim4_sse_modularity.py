"""Dimension 4: modularity boundaries and SSE streaming."""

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

from lib_common import (
    BIN_DAEMON,
    BIN_HTTP_LLM,
    BIN_PATROL,
    BIN_ROLLBACK,
    D2_DIR,
    D6_DIR,
    D7_DIR,
    EVIDENCE_DIR,
    MODE,
    PID_DIR,
    ROOT,
    RUN_DIR,
    TARGET_DIR,
    WASM_DIR,
    WASM_LEGACY,
    WASM_V1,
    WASM_V2_FAULTY,
    ManagedDaemon,
    read_sse_events,
    req_json,
    req_text,
    write_evidence,
)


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

        # SSE sinceSeq=0 replay + out-of-range gap resync
        replayed = read_sse_events(daemon.base_url, "/api/events?sinceSeq=0", min_events=2, timeout=3.0)
        assert len(replayed) >= 2, f"Expected >=2 replayed SSE events, got {replayed}"
        gap_events = read_sse_events(daemon.base_url, "/api/events?sinceSeq=999999", min_events=1, timeout=3.0)
        assert len(gap_events) >= 1 and gap_events[0].get("event") == "resync", (
            f"Expected SSE resync gap event, got {gap_events}"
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


