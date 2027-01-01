"""Dimension 3: zero-import WASM ABIs and faulty v2 rollback."""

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


