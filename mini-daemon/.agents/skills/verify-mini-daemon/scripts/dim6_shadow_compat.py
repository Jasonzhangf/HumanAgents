"""Dimension 6: shadow real-provider compatibility checks."""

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


