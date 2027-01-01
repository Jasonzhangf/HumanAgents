"""Dimension 1: declarative hot-reload, epoch pinning, and rollback."""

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


