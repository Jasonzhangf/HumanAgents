"""Dimension 8: scoped board/ticket API and SSE replay."""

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

        # 8D: Compact task.updated SSE payload + Gap->resync + SseReplayRing byte-budget eviction proof
        sse_frames = read_sse_events(daemon.base_url, "/api/events?sinceSeq=0", min_events=20, timeout=3.0)
        task_upd_frames = [e for e in sse_frames if e.get("event") == "task.updated"]
        assert len(task_upd_frames) >= 1, f"missing task.updated SSE frame: {sse_frames}"
        compact_bytes = len(task_upd_frames[0].get("data", "").encode("utf-8"))
        assert compact_bytes < 512, f"task.updated SSE frame not compact ({compact_bytes}B): {task_upd_frames[0]}"

        gap_ev = read_sse_events(daemon.base_url, "/api/events?sinceSeq=999999", min_events=1, timeout=3.0)
        assert len(gap_ev) >= 1 and gap_ev[0].get("event") == "resync"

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


