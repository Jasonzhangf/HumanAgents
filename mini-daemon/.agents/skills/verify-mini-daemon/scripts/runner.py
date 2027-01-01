"""CLI entrypoint dispatching verify-mini-daemon verification dimensions."""

import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import lib_common

lib_common.init(sys.argv)

from dim_governance import run_governance, run_parity_diff
from dim1_declarative import run_dim1
from dim2_sidecar import run_dim2
from dim3_wasm import run_dim3
from dim4_sse_modularity import run_dim4
from dim5_crash_canary import run_dim5
from dim6_shadow_compat import run_dim6
from dim7_multiturn_tools import run_dim7
from dim8_board_ticket_sse import run_dim8

MODE = lib_common.MODE
BIN_DAEMON = lib_common.BIN_DAEMON
BIN_ROLLBACK = lib_common.BIN_ROLLBACK
BIN_HTTP_LLM = lib_common.BIN_HTTP_LLM
BIN_PATROL = lib_common.BIN_PATROL
WASM_V1 = lib_common.WASM_V1
WASM_V2_FAULTY = lib_common.WASM_V2_FAULTY
WASM_LEGACY = lib_common.WASM_LEGACY
write_evidence = lib_common.write_evidence

results = {}
if MODE in ("all", "gov", "dim4"):
    if MODE in ("all", "gov"):
        results["governance"] = run_governance()
if MODE in ("all", "dim1"):
    results["dim1"] = run_dim1()
if MODE in ("all", "dim2"):
    results["dim2"] = run_dim2()
if MODE in ("all", "dim3"):
    results["dim3"] = run_dim3()
if MODE in ("all", "dim4"):
    results["dim4"] = run_dim4()
    if MODE == "dim4":
        results["governance"] = run_governance()
if MODE in ("all", "dim5"):
    results["dim5"] = run_dim5()
if MODE in ("all", "dim6"):
    results["dim6"] = run_dim6()
if MODE in ("all", "dim7"):
    results["dim7"] = run_dim7()
if MODE in ("all", "dim8"):
    results["dim8"] = run_dim8()
if MODE in ("all", "gov"):
    results["parityDiff"] = run_parity_diff()

manifest = {
    "ok": all(v.get("ok") is True for v in results.values()),
    "mode": MODE,
    "timestampUtc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
    "binaries": {
        "humanagentMini": BIN_DAEMON,
        "miniRollback": BIN_ROLLBACK,
        "pluginHttpLlm": BIN_HTTP_LLM,
        "pluginPatrol": BIN_PATROL,
        "wasmV1": WASM_V1,
        "wasmV2Faulty": WASM_V2_FAULTY,
        "wasmLegacy": WASM_LEGACY,
    },
    "results": {k: {"ok": v.get("ok")} for k, v in results.items()},
}
write_evidence("manifest.json", manifest)
assert manifest["ok"], f"Verification failed: {manifest}"
print("[verify-mini-daemon] ALL_REQUESTED_CHECKS_PASSED")
