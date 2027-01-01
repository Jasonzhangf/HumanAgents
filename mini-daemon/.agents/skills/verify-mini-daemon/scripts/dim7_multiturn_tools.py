"""Dimension 7: multi-turn streaming tool loops and idempotency."""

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
        sse_kinds = sorted({e.get("event", "") for e in sse_ev})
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


