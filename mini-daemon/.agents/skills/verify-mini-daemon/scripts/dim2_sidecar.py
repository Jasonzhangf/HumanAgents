"""Dimension 2: sidecar blue-green lifecycle and compat negotiation."""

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


