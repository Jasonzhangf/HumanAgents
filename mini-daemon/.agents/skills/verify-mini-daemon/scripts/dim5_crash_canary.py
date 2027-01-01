"""Dimension 5: crash recovery, poison-pill quarantine, and canary rollback."""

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


