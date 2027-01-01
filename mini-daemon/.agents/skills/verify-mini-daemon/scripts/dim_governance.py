"""Governance and origin/main parity verification checks."""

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


def run_governance():
    t0 = time.time()
    gov_proc = subprocess.run(
        ["bash", os.path.join(ROOT, "scripts", "check-governance.sh")],
        cwd=ROOT,
        capture_output=True,
        text=True,
    )
    test_proc = subprocess.run(
        ["cargo", "test", "--workspace", "--lib", "--bins", "--tests"],
        cwd=ROOT,
        capture_output=True,
        text=True,
    )
    with open(os.path.join(EVIDENCE_DIR, "governance.log"), "w", encoding="utf-8") as fh:
        fh.write("=== check-governance.sh ===\n")
        fh.write(gov_proc.stdout + "\n" + gov_proc.stderr + "\n")
        fh.write("=== cargo test --workspace --lib --bins --tests ===\n")
        fh.write(test_proc.stdout + "\n" + test_proc.stderr + "\n")

    # Independent audit: no baseline/waivers, max file LOC <= 1000, mini-rollback prod LOC <= 300, no legacy deps
    has_baseline = os.path.exists(os.path.join(ROOT, ".appsdk", "reuse-baseline.json"))
    has_waivers = os.path.exists(os.path.join(ROOT, ".appsdk", "reuse-waivers.json"))
    assert not has_baseline and not has_waivers, "Forbidden reuse baseline/waiver file present"

    max_loc = 0
    max_file = ""
    for sub in ("crates", "plugins"):
        for dp, dns, fns in os.walk(os.path.join(ROOT, sub)):
            dns[:] = [d for d in dns if d != "target"]
            for fn in fns:
                if fn.endswith(".rs"):
                    full = os.path.join(dp, fn)
                    with open(full, "r", encoding="utf-8") as fh:
                        n = sum(1 for _ in fh)
                    if n > max_loc:
                        max_loc = n
                        max_file = os.path.relpath(full, ROOT)

    rb_prod = 0
    for dp, _, fns in os.walk(os.path.join(ROOT, "crates", "mini-rollback", "src")):
        for fn in fns:
            if fn.endswith(".rs"):
                with open(os.path.join(dp, fn), "r", encoding="utf-8") as fh:
                    for line in fh:
                        if line.lstrip().startswith("#[cfg(test)]"):
                            break
                        rb_prod += 1

    res = {
        "ok": gov_proc.returncode == 0 and test_proc.returncode == 0 and max_loc <= 1000 and rb_prod <= 300,
        "governanceScriptRc": gov_proc.returncode,
        "cargoTestRc": test_proc.returncode,
        "reuseBaselineExists": has_baseline,
        "reuseWaiversExists": has_waivers,
        "maxRsFileLoc": max_loc,
        "maxRsFile": max_file,
        "miniRollbackProdLoc": rb_prod,
        "durationSec": round(time.time() - t0, 2),
    }
    write_evidence("governance.json", res)
    assert res["ok"], f"Governance gate failed: {res}"
    print(f"[PASS] governance (max_loc={max_loc} in {max_file}, mini-rollback={rb_prod}/300)")
    return res




def run_parity_diff():
    def git_show_origin(rel_path):
        return subprocess.check_output(
            ["git", "-C", "/Volumes/extension/code/humanagent", "show", f"origin/main:{rel_path}"],
            text=True,
        )

    origin_sha = subprocess.check_output(
        ["git", "-C", "/Volumes/extension/code/humanagent", "rev-parse", "--short", "origin/main"],
        text=True,
    ).strip()

    leg_lib = git_show_origin("crates/ha-server/src/lib.rs").split("#[cfg(test)]")[0]
    leg_paths = sorted(set(re.sub(r":([a-zA-Z0-9_]+)", r"{\1}", r) for r in re.findall(r'"(/(?:api|acp|updates)[^"]*)"', leg_lib)))
    mini_router_raw = open(os.path.join(ROOT, "crates/mini-skeleton/src/http/router.rs"), encoding="utf-8").read().split("#[cfg(test)]")[0]
    mini_router_paths = sorted(set(re.sub(r":([a-zA-Z0-9_]+)", r"{\1}", r) for r in re.findall(r'"(/(?:api|acp|updates)[^"]*)"', mini_router_raw)))

    td = open(os.path.join(ROOT, "crates/mini-config/src/tables_dispatch.rs"), encoding="utf-8").read()
    mini_ops = sorted(set(re.findall(r'op_spec\("([^"]+)"', td)))
    mini_qs = sorted(set(re.findall(r'query_spec\("([^"]+)"', td)))
    mini_manifest_paths = sorted(set(re.findall(r'route_spec\("[^"]+",\s*"([^"]+)"', td)))

    leg_op_src = git_show_origin("crates/ha-server/src/routes/resource_op.rs").split("#[cfg(test)]")[0]
    leg_ops = sorted(set(x for x in re.findall(r'"([a-z][a-z0-9_]*\.[a-z][a-z0-9_]*)"', leg_op_src) if x not in ("attachment.bin", "workspaces.updated")))
    leg_q_raw = git_show_origin("crates/ha-server/src/routes/query_table.rs")
    leg_qs = sorted(set(re.findall(r'q_row\("([^"]+)"', leg_q_raw)))

    tools_src = open(os.path.join(ROOT, "crates/mini-skeleton/src/tools.rs"), encoding="utf-8").read()
    tables_src = open(os.path.join(ROOT, "crates/mini-config/src/tables.rs"), encoding="utf-8").read()
    declared_tools = re.findall(r'ToolSchemaV2Spec\s*\{\s*name:\s*"([^"]+)"', tables_src)
    implemented_tools = [t for t in declared_tools if f'"{t}"' in tools_src]

    missing_routes = sorted(set(leg_paths) - set(mini_router_paths))
    missing_ops = sorted(set(leg_ops) - set(mini_ops))
    missing_qs = sorted(set(leg_qs) - set(mini_qs))

    report = {
        "ok": len(missing_routes) == 0 and len(missing_ops) == 0 and len(missing_qs) == 0 and len(implemented_tools) == 21,
        "originMainSha": origin_sha,
        "deferredDomains": [],
        "httpRoutes": {
            "legacyCount": len(leg_paths),
            "miniRouterCount": len(mini_router_paths),
            "miniManifestCount": len(mini_manifest_paths),
            "missingFromMini": missing_routes,
        },
        "resourceOps": {
            "legacyCount": len(leg_ops),
            "miniDispatchCount": len(mini_ops),
            "missingFromMini": missing_ops,
        },
        "queryTable": {
            "legacyCount": len(leg_qs),
            "miniDispatchCount": len(mini_qs),
            "missingFromMini": missing_qs,
        },
        "toolSchemaV2": {
            "declaredCount": len(declared_tools),
            "implementedCount": len(implemented_tools),
        },
        "pluginPlanes": sorted(d for d in os.listdir(os.path.join(ROOT, "plugins")) if d.startswith("plugin-") or d in ("ui-bundle", "declarative-skills", "wasm-chips")),
    }
    write_evidence("parity_diff.json", report)
    assert report["ok"], f"100% parity diff check failed: {report}"
    print(f"[PASS] parity_diff vs origin/main@{origin_sha} (routes {len(mini_router_paths)}/{len(leg_paths)}, ops {len(mini_ops)}/{len(leg_ops)}, queries {len(mini_qs)}/{len(leg_qs)}, tools {len(implemented_tools)}/21, 0 deferred)")
    return report

