#!/usr/bin/env python3
"""AppSDK static-to-dynamic chip change gate.

Binds every chip, circuit wiring, table, ontology, or sealed-WASM modification
to an auditable Red-Bug-Green lifecycle:
1. `record-repro`: prove whitebox AND blackbox reproduction both fail (red) before change
2. `bind-bug`: bind an explicit `bug_id` and `root_cause_layer` to the red receipt
3. `verify-fix`: re-run whitebox AND blackbox checks (green) + `chip-netlist build --strict`
4. `check`: dynamically resolve touched chip/table files from `chip-netlist`'s live
   `file_index` and enforce verified receipt, bug ID, coverage, and zero topology errors.
"""

from __future__ import annotations

import argparse
import hashlib
import secrets
import tempfile
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
from typing import Any

RECEIPT_SCHEMA = "appsdk-chip-change-receipt/v1"
ROOT_CAUSE_LAYERS = (
    "ontology",
    "fsm_transition",
    "permission",
    "cold_table",
    "chip_operator",
    "circuit_wiring",
)
BUG_ID_RE = re.compile(r"^(?:BUG|bug|Bug)-[A-Za-z0-9._-]+$")
BUG_LEDGER_SNAPSHOT_SCHEMA = "humanagent-bug-ledger-ids/v1"


def parse_bug_ledger_ids(path: Path) -> set[str]:
    """Collect authoritative bug IDs from a raw bugs.jsonl ledger or a tracked snapshot."""
    if not path.is_file():
        raise RuntimeError(f"bug ledger not found: {path}")
    raw = path.read_text(encoding="utf-8")
    stripped = raw.lstrip()
    if stripped.startswith("{"):
        try:
            data = json.loads(raw)
        except json.JSONDecodeError:
            data = None
        if isinstance(data, dict) and isinstance(data.get("bug_ids"), list):
            if data.get("schema") not in (None, BUG_LEDGER_SNAPSHOT_SCHEMA):
                raise RuntimeError(f"invalid bug ledger snapshot schema: {data.get('schema')}")
            return {str(item) for item in data["bug_ids"] if item}
    ids: set[str] = set()
    for line in raw.splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            entry = json.loads(line)
        except json.JSONDecodeError:
            continue
        data = entry.get("data") if isinstance(entry, dict) else None
        if isinstance(data, dict):
            bug_id = data.get("bugId")
            if bug_id:
                ids.add(str(bug_id))
    return ids


def resolve_bug_ledger_ids(root: Path, explicit: str | None) -> tuple[Path, set[str]]:
    candidates: list[tuple[Path, str]] = []
    if explicit:
        candidates.append((Path(explicit).expanduser(), "explicit"))
    env_path = (os.environ.get("CHIP_CHANGE_BUG_LEDGER") or "").strip()
    if env_path:
        candidates.append((Path(env_path).expanduser(), "env"))
    local_ledger = Path.home() / ".humanagent" / "bugs.jsonl"
    if local_ledger.is_file():
        candidates.append((local_ledger, "local-ledger"))
    snapshot = root / ".appsdk" / "bug-ledger-ids.json"
    if snapshot.is_file():
        candidates.append((snapshot, "snapshot"))
    if not candidates:
        raise RuntimeError(
            "BUG_LEDGER_UNAVAILABLE: no --bug-ledger, CHIP_CHANGE_BUG_LEDGER, "
            ".appsdk/bug-ledger-ids.json snapshot, or ~/.humanagent/bugs.jsonl found"
        )
    chosen_path, chosen_source = candidates[0]
    return chosen_path, parse_bug_ledger_ids(chosen_path)


def utc_now() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def resolve_chip_netlist_cmd() -> list[str]:
    here = Path(__file__).resolve().parent
    sibling_bin = here / "chip-netlist"
    if sibling_bin.is_file() and os_access_exec(sibling_bin):
        return [str(sibling_bin)]
    sibling_py = here / "chip-netlist.py"
    if sibling_py.is_file():
        return [sys.executable, str(sibling_py)]
    for name in ("chip-netlist", "chip-netlist.py"):
        found = shutil.which(name)
        if found:
            return [found] if not found.endswith(".py") else [sys.executable, found]
    raise RuntimeError("unable to locate chip-netlist alongside script or in PATH")


def os_access_exec(path: Path) -> bool:
    import os

    return os.access(path, os.X_OK)


def run_shell_cmd(cmd: str, root: Path, env=None) -> dict[str, Any]:
    proc = subprocess.run(
        ["bash", "-lc", cmd],
        cwd=str(root),
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    return {
        "cmd": cmd,
        "exit_code": proc.returncode,
        "stdout_tail": proc.stdout[-1200:],
        "stderr_tail": proc.stderr[-1200:],
        "ran_at": utc_now(),
    }


def run_netlist_build(
    root: Path,
    strict: bool = False,
    require_registry: bool = False,
    enforce_reuse: bool = False,
    enforce_zero_branch: bool = False,
) -> tuple[int, dict[str, Any]]:
    base = resolve_chip_netlist_cmd()
    cmd = [*base, "build", "--root", str(root)]
    if strict:
        cmd.append("--strict")
    if require_registry:
        cmd.append("--require-registry")
    if enforce_reuse:
        cmd.append("--enforce-reuse")
    if enforce_zero_branch:
        cmd.append("--enforce-zero-branch")
    proc = subprocess.run(cmd, capture_output=True, text=True, check=False)
    if not proc.stdout.strip():
        raise RuntimeError(
            f"chip-netlist build returned empty output (exit {proc.returncode}): {proc.stderr.strip()}"
        )
    data = json.loads(proc.stdout)
    return proc.returncode, data


def normalize_rel(root: Path, item: str) -> str:
    p = Path(item)
    if p.is_absolute():
        try:
            return p.resolve().relative_to(root.resolve()).as_posix()
        except ValueError:
            return p.as_posix()
    rel = item.replace("\\", "/")
    while rel.startswith("./"):
        rel = rel[2:]
    return rel


def git_changed_files(root: Path, mode: str, rev_range: str | None) -> list[str]:
    if mode == "staged":
        args = ["git", "diff", "--cached", "--name-only", "--diff-filter=ACMRTUXB"]
    elif mode == "range":
        assert rev_range is not None
        args = ["git", "diff", "--name-only", "--diff-filter=ACMRTUXB", rev_range]
    else:
        args = ["git", "status", "--porcelain"]
    proc = subprocess.run(args, cwd=str(root), capture_output=True, text=True, check=False)
    if proc.returncode != 0:
        raise RuntimeError(f"git command failed ({' '.join(args)}): {proc.stderr.strip()}")
    if mode in ("staged", "range"):
        return sorted({normalize_rel(root, line.strip()) for line in proc.stdout.splitlines() if line.strip()})
    out: set[str] = set()
    for line in proc.stdout.splitlines():
        if len(line) >= 4:
            raw_path = line[3:].strip()
            if " -> " in raw_path:
                raw_path = raw_path.split(" -> ", 1)[1].strip()
            out.add(normalize_rel(root, raw_path))
    return sorted(out)


def load_receipt(path: Path) -> dict[str, Any]:
    if not path.is_file():
        raise RuntimeError(f"receipt file does not exist: {path}")
    data = json.loads(path.read_text(encoding="utf-8"))
    if data.get("schema") != RECEIPT_SCHEMA:
        raise RuntimeError(f"invalid receipt schema: expected {RECEIPT_SCHEMA}, got {data.get('schema')}")
    return data


def save_receipt(path: Path, data: dict[str, Any]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


def cmd_record_repro(args: argparse.Namespace) -> int:
    root = Path(args.root).resolve()
    wb = run_shell_cmd(args.whitebox_cmd, root)
    bb = run_shell_cmd(args.blackbox_cmd, root)
    if wb["exit_code"] == 0 or bb["exit_code"] == 0:
        sys.stderr.write(
            json.dumps(
                {
                    "ok": False,
                    "error": "RED_REPRO_REQUIRED",
                    "detail": "both --whitebox-cmd and --blackbox-cmd must fail (exit != 0) before bug binding",
                    "whitebox_exit": wb["exit_code"],
                    "blackbox_exit": bb["exit_code"],
                },
                indent=2,
                ensure_ascii=False,
            )
            + "\n"
        )
        return 2

    files = [normalize_rel(root, f) for f in (args.files or [])]
    receipt: dict[str, Any] = {
        "schema": RECEIPT_SCHEMA,
        "repo_root": str(root),
        "phase": "repro_red",
        "bug_id": None,
        "root_cause_layer": None,
        "covered_files": sorted(set(files)),
        "whitebox_repro": wb,
        "blackbox_repro": bb,
        "whitebox_green": None,
        "blackbox_green": None,
        "netlist_summary": None,
        "updated_at": utc_now(),
    }
    save_receipt(Path(args.receipt).resolve(), receipt)
    sys.stdout.write(json.dumps(receipt, indent=2, ensure_ascii=False) + "\n")
    return 0


def cmd_bind_bug(args: argparse.Namespace) -> int:
    receipt_path = Path(args.receipt).resolve()
    receipt = load_receipt(receipt_path)
    if receipt.get("phase") not in ("repro_red", "bug_bound"):
        raise RuntimeError(f"cannot bind bug from phase '{receipt.get('phase')}'; record-repro must run first")

    wb = receipt.get("whitebox_repro") or {}
    bb = receipt.get("blackbox_repro") or {}
    if wb.get("exit_code", 0) == 0 or bb.get("exit_code", 0) == 0:
        raise RuntimeError("receipt does not contain valid red whitebox + blackbox reproduction")

    if not BUG_ID_RE.match(args.bug_id):
        raise RuntimeError(f"invalid --bug-id '{args.bug_id}' (expected e.g. BUG-0001)")
    ledger_path, ledger_ids = resolve_bug_ledger_ids(Path(args.root).resolve(), args.bug_ledger)
    if args.bug_id not in ledger_ids:
        sys.stderr.write(json.dumps({
            "ok": False,
            "error": "BUG_ID_NOT_IN_LEDGER",
            "bug_id": args.bug_id,
            "ledger": str(ledger_path),
        }, indent=2, ensure_ascii=False) + "\n")
        return 2
    if args.root_cause_layer not in ROOT_CAUSE_LAYERS:
        raise RuntimeError(f"invalid --root-cause-layer '{args.root_cause_layer}'")

    receipt["bug_id"] = args.bug_id
    receipt["root_cause_layer"] = args.root_cause_layer
    receipt["phase"] = "bug_bound"
    receipt["bug_bound_at"] = utc_now()
    receipt["updated_at"] = utc_now()
    save_receipt(receipt_path, receipt)
    sys.stdout.write(json.dumps(receipt, indent=2, ensure_ascii=False) + "\n")
    return 0


def cmd_verify_fix(args: argparse.Namespace) -> int:
    root = Path(args.root).resolve()
    receipt_path = Path(args.receipt).resolve()
    receipt = load_receipt(receipt_path)

    if receipt.get("phase") not in ("bug_bound", "verified_green") or not receipt.get("bug_id"):
        sys.stderr.write(
            json.dumps(
                {
                    "ok": False,
                    "error": "BUG_BINDING_REQUIRED",
                    "detail": "receipt must be at phase 'bug_bound' with valid bug_id before verify-fix",
                    "phase": receipt.get("phase"),
                },
                indent=2,
                ensure_ascii=False,
            )
            + "\n"
        )
        return 2

    wb_green = run_shell_cmd(args.whitebox_cmd, root)
    bb_green = run_shell_cmd(args.blackbox_cmd, root)
    if wb_green["exit_code"] != 0 or bb_green["exit_code"] != 0:
        sys.stderr.write(
            json.dumps(
                {
                    "ok": False,
                    "error": "GREEN_VERIFICATION_FAILED",
                    "detail": "both --whitebox-cmd and --blackbox-cmd must exit 0 after fix",
                    "whitebox_exit": wb_green["exit_code"],
                    "blackbox_exit": bb_green["exit_code"],
                },
                indent=2,
                ensure_ascii=False,
            )
            + "\n"
        )
        return 2

    nl_rc, netlist = run_netlist_build(
        root,
        strict=True,
        require_registry=args.require_registry,
        enforce_reuse=args.enforce_reuse,
        enforce_zero_branch=args.enforce_zero_branch,
    )
    if netlist.get("topology_errors"):
        sys.stderr.write(
            json.dumps(
                {
                    "ok": False,
                    "error": "NETLIST_TOPOLOGY_ERROR",
                    "topology_errors": netlist.get("topology_errors", []),
                },
                indent=2,
                ensure_ascii=False,
            )
            + "\n"
        )
        return 2
    if args.require_registry and netlist.get("registry_errors"):
        sys.stderr.write(
            json.dumps(
                {
                    "ok": False,
                    "error": "REGISTRY_GATE_FAILED",
                    "registry_errors": netlist.get("registry_errors", []),
                },
                indent=2,
                ensure_ascii=False,
            )
            + "\n"
        )
        return 2
    if args.enforce_reuse and netlist.get("reuse_errors"):
        sys.stderr.write(
            json.dumps(
                {
                    "ok": False,
                    "error": "REUSE_GATE_FAILED",
                    "reuse_errors": netlist.get("reuse_errors", []),
                },
                indent=2,
                ensure_ascii=False,
            )
            + "\n"
        )
        return 2
    if args.enforce_zero_branch and netlist.get("zero_branch_errors"):
        sys.stderr.write(
            json.dumps(
                {
                    "ok": False,
                    "error": "ZERO_BRANCH_GATE_FAILED",
                    "zero_branch_errors": netlist.get("zero_branch_errors", []),
                },
                indent=2,
                ensure_ascii=False,
            )
            + "\n"
        )
        return 2
    if nl_rc != 0:
        sys.stderr.write(
            json.dumps(
                {
                    "ok": False,
                    "error": "NETLIST_GATE_FAILED",
                    "summary": netlist.get("summary"),
                },
                indent=2,
                ensure_ascii=False,
            )
            + "\n"
        )
        return 2

    covered = set(receipt.get("covered_files") or [])
    if args.files:
        covered.update(normalize_rel(root, f) for f in args.files)
    else:
        try:
            covered.update(git_changed_files(root, "working", None))
        except RuntimeError:
            pass

    receipt["covered_files"] = sorted(covered)
    receipt["whitebox_green"] = wb_green
    receipt["blackbox_green"] = bb_green
    receipt["netlist_summary"] = netlist.get("summary")
    receipt["phase"] = "verified_green"
    receipt["verified_at"] = utc_now()
    receipt["updated_at"] = utc_now()
    save_receipt(receipt_path, receipt)
    sys.stdout.write(json.dumps(receipt, indent=2, ensure_ascii=False) + "\n")
    return 0


def cmd_check(args: argparse.Namespace) -> int:
    root = Path(args.root).resolve()
    nl_rc, netlist = run_netlist_build(
        root,
        strict=False,
        require_registry=args.require_registry,
        enforce_reuse=args.enforce_reuse,
        enforce_zero_branch=args.enforce_zero_branch,
    )
    file_index: dict[str, Any] = netlist.get("file_index", {})

    if args.files is not None:
        changed = [normalize_rel(root, f) for f in args.files]
    elif args.staged:
        changed = git_changed_files(root, "staged", None)
    elif args.range:
        changed = git_changed_files(root, "range", args.range)
    else:
        changed = git_changed_files(root, "staged", None)

    touched_chip_files = [f for f in changed if f in file_index]
    feature_receipt = args.receipt and load_receipt(Path(args.receipt).resolve()).get("kind") == RECEIPT_KIND_FEATURE
    if feature_receipt:
        feature_gate(diagnostics={"summary": netlist.get("summary")}, NETLIST_GATE_FAILED=nl_rc == 0,
                     NETLIST_TOPOLOGY_ERROR=not netlist.get("topology_errors"),
                     REGISTRY_GATE_FAILED=not args.require_registry or not netlist.get("registry_errors"),
                     REUSE_GATE_FAILED=not args.enforce_reuse or not netlist.get("reuse_errors"),
                     ZERO_BRANCH_GATE_FAILED=not args.enforce_zero_branch or not netlist.get("zero_branch_errors"))
        return check_feature_receipt(root, args, netlist, load_receipt(Path(args.receipt).resolve()), touched_chip_files)
    if not touched_chip_files:
        sys.stdout.write(
            json.dumps(
                {
                    "ok": True,
                    "gate": "pass_non_chip",
                    "changed_files": changed,
                    "touched_chip_files": [],
                    "netlist_summary": netlist.get("summary"),
                },
                indent=2,
                ensure_ascii=False,
            )
            + "\n"
        )
        return 0

    if netlist.get("topology_errors"):
        sys.stderr.write(
            json.dumps(
                {
                    "ok": False,
                    "error": "NETLIST_TOPOLOGY_ERROR",
                    "touched_chip_files": touched_chip_files,
                    "topology_errors": netlist.get("topology_errors", []),
                },
                indent=2,
                ensure_ascii=False,
            )
            + "\n"
        )
        return 2
    if args.require_registry and netlist.get("registry_errors"):
        sys.stderr.write(
            json.dumps(
                {
                    "ok": False,
                    "error": "REGISTRY_GATE_FAILED",
                    "touched_chip_files": touched_chip_files,
                    "registry_errors": netlist.get("registry_errors", []),
                },
                indent=2,
                ensure_ascii=False,
            )
            + "\n"
        )
        return 2
    if args.enforce_reuse and netlist.get("reuse_errors"):
        sys.stderr.write(
            json.dumps(
                {
                    "ok": False,
                    "error": "REUSE_GATE_FAILED",
                    "touched_chip_files": touched_chip_files,
                    "reuse_errors": netlist.get("reuse_errors", []),
                },
                indent=2,
                ensure_ascii=False,
            )
            + "\n"
        )
        return 2
    if args.enforce_zero_branch and netlist.get("zero_branch_errors"):
        sys.stderr.write(
            json.dumps(
                {
                    "ok": False,
                    "error": "ZERO_BRANCH_GATE_FAILED",
                    "touched_chip_files": touched_chip_files,
                    "zero_branch_errors": netlist.get("zero_branch_errors", []),
                },
                indent=2,
                ensure_ascii=False,
            )
            + "\n"
        )
        return 2
    if nl_rc != 0:
        sys.stderr.write(
            json.dumps(
                {
                    "ok": False,
                    "error": "NETLIST_GATE_FAILED",
                    "touched_chip_files": touched_chip_files,
                },
                indent=2,
                ensure_ascii=False,
            )
            + "\n"
        )
        return 2

    if not args.receipt:
        sys.stderr.write(
            json.dumps(
                {
                    "ok": False,
                    "error": "RECEIPT_REQUIRED",
                    "detail": "changes touch chip/table/ontology files in netlist file_index; --receipt is required",
                    "touched_chip_files": touched_chip_files,
                },
                indent=2,
                ensure_ascii=False,
            )
            + "\n"
        )
        return 2

    receipt_rel = normalize_rel(root, str(args.receipt))
    if (args.range or args.staged) and receipt_rel not in changed:
        sys.stderr.write(
            json.dumps(
                {
                    "ok": False,
                    "error": "RECEIPT_NOT_IN_CHANGE",
                    "receipt": receipt_rel,
                    "detail": "the receipt must be added or updated in the same candidate change that touches chip/table files",
                },
                indent=2,
                ensure_ascii=False,
            )
            + "\n"
        )
        return 2

    receipt = load_receipt(Path(args.receipt).resolve())
    if receipt.get("phase") != "verified_green":
        sys.stderr.write(
            json.dumps(
                {
                    "ok": False,
                    "error": "RECEIPT_NOT_VERIFIED",
                    "phase": receipt.get("phase"),
                    "touched_chip_files": touched_chip_files,
                },
                indent=2,
                ensure_ascii=False,
            )
            + "\n"
        )
        return 2

    bug_id = str(receipt.get("bug_id") or "")
    layer = str(receipt.get("root_cause_layer") or "")
    if not BUG_ID_RE.match(bug_id) or layer not in ROOT_CAUSE_LAYERS:
        sys.stderr.write(
            json.dumps(
                {
                    "ok": False,
                    "error": "INVALID_BUG_METADATA",
                    "bug_id": bug_id,
                    "root_cause_layer": layer,
                },
                indent=2,
                ensure_ascii=False,
            )
            + "\n"
        )
        return 2

    ledger_path, ledger_ids = resolve_bug_ledger_ids(root, args.bug_ledger)
    if bug_id not in ledger_ids:
        sys.stderr.write(
            json.dumps(
                {
                    "ok": False,
                    "error": "BUG_ID_NOT_IN_LEDGER",
                    "bug_id": bug_id,
                    "ledger": str(ledger_path),
                },
                indent=2,
                ensure_ascii=False,
            )
            + "\n"
        )
        return 2

    wb_red = receipt.get("whitebox_repro") or {}
    bb_red = receipt.get("blackbox_repro") or {}
    wb_green = receipt.get("whitebox_green") or {}
    bb_green = receipt.get("blackbox_green") or {}
    if (
        wb_red.get("exit_code", 0) == 0
        or bb_red.get("exit_code", 0) == 0
        or wb_green.get("exit_code", 1) != 0
        or bb_green.get("exit_code", 1) != 0
    ):
        sys.stderr.write(
            json.dumps(
                {
                    "ok": False,
                    "error": "INCOMPLETE_REPRO_OR_VERIFICATION",
                    "detail": "receipt must show both whitebox & blackbox RED (exit != 0) and GREEN (exit == 0)",
                },
                indent=2,
                ensure_ascii=False,
            )
            + "\n"
        )
        return 2

    covered = set(receipt.get("covered_files") or [])
    uncovered = [f for f in touched_chip_files if f not in covered]
    if uncovered:
        sys.stderr.write(
            json.dumps(
                {
                    "ok": False,
                    "error": "UNCOVERED_CHIP_FILES",
                    "uncovered": uncovered,
                    "covered_files": sorted(covered),
                },
                indent=2,
                ensure_ascii=False,
            )
            + "\n"
        )
        return 2

    commit_msg = args.commit_msg or ""
    if args.commit_msg_file:
        commit_msg = Path(args.commit_msg_file).read_text(encoding="utf-8", errors="replace")
    if (args.commit_msg is not None or args.commit_msg_file is not None) and bug_id not in commit_msg:
        sys.stderr.write(
            json.dumps(
                {
                    "ok": False,
                    "error": "COMMIT_MSG_MISSING_BUG_ID",
                    "bug_id": bug_id,
                },
                indent=2,
                ensure_ascii=False,
            )
            + "\n"
        )
        return 2

    if args.run_live:
        live_wb = run_shell_cmd(str(wb_green.get("cmd", "")), root)
        live_bb = run_shell_cmd(str(bb_green.get("cmd", "")), root)
        if live_wb["exit_code"] != 0 or live_bb["exit_code"] != 0:
            sys.stderr.write(
                json.dumps(
                    {
                        "ok": False,
                        "error": "LIVE_REGRESSION_FAILED",
                        "whitebox_exit": live_wb["exit_code"],
                        "blackbox_exit": live_bb["exit_code"],
                    },
                    indent=2,
                    ensure_ascii=False,
                )
                + "\n"
            )
            return 2

    sys.stdout.write(
        json.dumps(
            {
                "ok": True,
                "gate": "pass_chip_verified",
                "bug_id": bug_id,
                "root_cause_layer": layer,
                "touched_chip_files": touched_chip_files,
                "netlist_summary": netlist.get("summary"),
            },
            indent=2,
            ensure_ascii=False,
        )
        + "\n"
    )
    return 0


# Supported Feature lifecycle vendored from AppSDK, composed with the repository
# Chain-aware sibling netlist. Bug lifecycle below remains unchanged.
RECEIPT_KIND_FEATURE = "feature"
FEATURE_PROJECTION_POLICY = 2
FEATURE_PREFIX = "appsdk-feature:"
FEATURE_ID = re.compile(r"FEAT-[A-Za-z0-9][A-Za-z0-9._-]*")


FEATURE_APPLICABILITY = (
    {"when": {"active": False}, "plan": "ignore"},
    {"when": {"intersects": True}, "plan": "require"},
    {"when": {"intersects": False}, "plan": "register_only"},
    {"when": {}, "plan": "parse"},
)
FEATURE_BASE = (
    {"when": {"explicit": True}, "plan": "BASE_UNRESOLVED"},
    {"when": {}, "plan": "BASE_REF_MISSING"},
)
CHECK_SCOPE = (
    {"when": {"omitted": True}, "plan": "OMITTED_STAGED_CHIP"},
    {"when": {"chip": False}, "plan": "pass_non_chip"},
    {"when": {}, "plan": "check_receipt"},
)


def table_plan(rules, **facts):
    request = {"mode": "ordered", "facts": facts, "rules": rules}
    return json.loads(subprocess.check_output(
        ["appsdk-table-engine"], input=json.dumps(request), text=True))


class FeatureError(ValueError):
    def __init__(self, code, **details):
        super().__init__(code)
        self.payload = {"error": code, **details}


def feature_gate(*, diagnostics=None, **conditions):
    rules = [{"when": {name: False}, "plan": name} for name in conditions]
    decision = table_plan([*rules, {"when": {}, "plan": "pass"}], **conditions)
    if decision != "pass":
        if diagnostics is not None:
            raise FeatureError(decision, **diagnostics)
        raise ValueError(decision)


def feature_base(root, ref):
    explicit = ref is not None
    target = {True: ref, False: "refs/remotes/origin/main"}[explicit]
    resolved = subprocess.run(["git", "rev-parse", "--verify", "--end-of-options", f"{target}^{{commit}}"],
                              cwd=root, capture_output=True, text=True)
    failure = table_plan(FEATURE_BASE, explicit=explicit)
    feature_gate(diagnostics={"ref": target}, **{failure: resolved.returncode == 0})
    common = subprocess.run(["git", "merge-base", resolved.stdout.strip(), "HEAD"],
                            cwd=root, capture_output=True, text=True)
    feature_gate(diagnostics={"ref": target}, NO_MERGE_BASE=common.returncode == 0)
    return common.stdout.strip()


def feature_inputs(root, ref, netlist=None, touched_chip_files=()):
    def output(*argv):
        return subprocess.check_output(argv, cwd=root, text=True)

    base = feature_base(root, ref)
    tree = output("git", "write-tree").strip()
    staged = set(output("git", "diff", "--no-renames", "--name-only", "-z", base, tree, "--").split("\0")) - {""}
    # requirements verify/show append their own invocation log.
    dirty = set(output("git", "diff", "--name-only", "-z").split("\0")) - {""}
    feature_gate(UNSTAGED_CHANGES=not dirty.intersection(staged) and
                 dirty <= {".appsdk-control/command-invocations.jsonl"})
    output("git", "ls-files", "--error-unmatch", ".appsdk/project.json", ".appsdk/requirements.json")
    output("appsdk", "requirements", "verify", ".")
    ledger = json.loads(output("appsdk", "requirements", "show", "."))
    required = {}
    seen = set()
    for req in ledger["requirements"]:
        active = req["status"] == "active"
        for line in map(str.strip, req["text"].splitlines()):
            if not line.startswith(FEATURE_PREFIX):
                continue
            if table_plan(FEATURE_APPLICABILITY, active=active) == "ignore":
                continue
            item = json.loads(line[len(FEATURE_PREFIX):])
            fid, files, cmd = item["feature_id"], item["files"], item["acceptance_cmd"]
            if (not FEATURE_ID.fullmatch(fid) or fid in seen or not isinstance(files, list)
                    or not files or len(set(files)) != len(files) or not cmd.strip()
                    or any(not f or Path(f).is_absolute() or ".." in Path(f).parts
                           or Path(f).as_posix() != f for f in files)):
                raise ValueError(f"INVALID_FEATURE: {fid}")
            seen.add(fid)
            plan = table_plan(FEATURE_APPLICABILITY, active=active,
                              intersects=not staged.isdisjoint(files))
            if plan == "require":
                required[fid] = {"requirement_id": req["requirement_id"],
                                 "files": sorted(files), "acceptance_cmd": cmd}
    covered = set().union(*(row["files"] for row in required.values()))
    if netlist is None:
        rc, netlist = run_netlist_build(root)
        feature_gate(diagnostics={"summary": netlist.get("summary")}, NETLIST_GATE_FAILED=rc == 0)
    touched = staged.intersection(netlist["file_index"])
    uncovered = touched.union(touched_chip_files) - covered
    feature_gate(diagnostics={"files": sorted(uncovered), "feature_ids": sorted(required)},
                 UNCOVERED_CHIP_FILES=not uncovered)
    tracked = set(output("git", "ls-tree", "-r", "--name-only", "-z", tree).split("\0"))
    feature_gate(NO_ACTIVE_FEATURE=bool(required), FILES_NOT_STAGED=covered <= tracked)
    return tree, base, required, touched


def feature_key(root):
    git_dir = subprocess.check_output(["git", "rev-parse", "--absolute-git-dir"], cwd=root, text=True)
    return Path(git_dir.strip()) / "appsdk-feature.key"


def feature_tag(data, key):
    return hashlib.blake2b(json.dumps(data, sort_keys=True).encode(), key=key).hexdigest()


def publish_feature(root, path, data):
    # One live proof per worktree. Rotate before execution so restoring an old green
    # receipt after a failed retry cannot pass. The key never enters the repository.
    key = secrets.token_bytes(32)
    target = feature_key(root)
    with tempfile.NamedTemporaryFile(dir=target.parent, delete=False) as tmp:
        tmp.write(key)
    Path(tmp.name).replace(target)
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(mode="w", dir=path.parent, delete=False) as tmp:
        json.dump(dict(data, proof=feature_tag(data, key)), tmp, indent=2)
    Path(tmp.name).replace(path)


def authenticated_feature(root, receipt, tree, base):
    data = receipt.copy()
    tag = data.pop("proof")
    feature_gate(INVALID_FEATURE_PROOF=secrets.compare_digest(tag, feature_tag(data, feature_key(root).read_bytes())),
                 STALE_FEATURE=(data["tree"] == tree and
                                data.get("projection_policy") == FEATURE_PROJECTION_POLICY),
                 WRONG_KIND=data["kind"] == RECEIPT_KIND_FEATURE)
    feature_gate(diagnostics={"base": base}, BASE_MISMATCH=data.get("base") == base)
    return data


def cmd_record_feature(args):
    root, path = Path(args.root).resolve(), Path(args.receipt).absolute()
    tree, base, required, _ = feature_inputs(root, args.base)
    fid = args.feature_id
    row = required.get(fid, {})
    feature_gate(INVALID_BINDING=row.get("requirement_id") == args.requirement_id,
                 FILES_MISMATCH=row.get("files") == sorted(args.files))
    data = {"schema": RECEIPT_SCHEMA, "kind": RECEIPT_KIND_FEATURE, "tree": tree, "base": base,
            "projection_policy": FEATURE_PROJECTION_POLICY, "features": {}, "results": {}}
    if path.exists():
        data = authenticated_feature(root, load_receipt(path), tree, base)
    data["features"][fid] = row
    data["results"].clear()
    publish_feature(root, path, data)
    print(json.dumps(data))
    return 0


def run_feature_projection(root, tree, cmd):
    # Same version = the recorded index tree, not the caller's checkout.
    # Explicit external tools, models and build caches remain available via
    # the environment. This isolates project inputs, not arbitrary shell code.
    temp_root = Path("/Volumes/extension/tmp/humanagent")
    temp_root.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="appsdk-feature-", dir=temp_root) as tmp:
        work = Path(tmp).resolve() / "project"
        work.mkdir()
        index_env = dict(os.environ, GIT_INDEX_FILE=str(work.parent / "index"))
        for step in (("read-tree", tree), ("checkout-index", "--all", f"--prefix={work}/")):
            subprocess.run(["git", *step], cwd=root, env=index_env, check=True)
        env = {k: v for k, v in os.environ.items()
               if not k.startswith("GIT_") and k not in {"OLDPWD", "BASH_ENV", "PYTHONPATH", "NODE_PATH"}}
        env.update(PWD=str(work), GIT_CEILING_DIRECTORIES=str(work.parent))
        return run_shell_cmd(cmd, work, env=env)


def cmd_verify_feature(args):
    root, path = Path(args.root).resolve(), Path(args.receipt).absolute()
    tree, base, required, _ = feature_inputs(root, args.base)
    data = authenticated_feature(root, load_receipt(path), tree, base)
    fid = args.feature_id
    feature_gate(INCOMPLETE_FEATURES=data["features"] == required,
                 COMMAND_MISMATCH=required.get(fid, {}).get("acceptance_cmd") == args.acceptance_cmd)
    data["results"].pop(fid, None)
    publish_feature(root, path, data)
    result = run_feature_projection(root, tree, args.acceptance_cmd)
    if result["exit_code"] != 0:
        sys.stderr.write(json.dumps({"ok": False, "error": "FEATURE_ACCEPTANCE_FAILED", "feature_id": fid, "result": result}) + "\n")
        return 2
    current_tree, current_base, _, _ = feature_inputs(root, args.base)
    feature_gate(STALE_FEATURE=current_tree == tree)
    feature_gate(diagnostics={"base": current_base}, BASE_MISMATCH=current_base == base)
    data["results"][fid] = dict(result, projected_tree=tree)
    publish_feature(root, path, data)
    print(json.dumps(data))
    return 0


def check_feature_receipt(root, args, netlist, receipt, touched_chip_files):
    tree, base, required, touched = feature_inputs(root, args.base, netlist, touched_chip_files)
    data = authenticated_feature(root, receipt, tree, base)
    msg = args.commit_msg
    if args.commit_msg_file is not None:
        msg = Path(args.commit_msg_file).read_text(encoding="utf-8")
    results = data["results"]
    feature_gate(FEATURE_STAGED_ONLY=not args.range,
                 INCOMPLETE_FEATURES=data["features"] == required,
                 RECEIPT_NOT_VERIFIED=results.keys() == required.keys() and all(
                     results[k].get("projected_tree") == tree and
                     results[k]["exit_code"] == 0 and results[k]["cmd"] == v["acceptance_cmd"]
                     for k, v in required.items()),
                 COMMIT_MSG_MISSING_FEATURE_ID=msg is None or required.keys() <= set(
                     re.findall(r"(?<![A-Za-z0-9._-])FEAT-[A-Za-z0-9._-]+", msg)))
    if args.run_live:
        for fid, row in sorted(required.items()):
            data["results"].pop(fid, None)
            publish_feature(root, Path(args.receipt).absolute(), data)
            result = run_feature_projection(root, tree, row["acceptance_cmd"])
            feature_gate(diagnostics={"feature_id": fid, "result": result},
                         FEATURE_ACCEPTANCE_FAILED=result["exit_code"] == 0)
            current_tree, current_base, current_required, _ = feature_inputs(root, args.base)
            feature_gate(STALE_FEATURE=current_tree == tree, BASE_MISMATCH=current_base == base,
                         INCOMPLETE_FEATURES=current_required == required)
            data["results"][fid] = dict(result, projected_tree=tree)
            publish_feature(root, Path(args.receipt).absolute(), data)
    print(json.dumps({"ok": True, "gate": "pass_feature_verified", "feature_ids": sorted(required), "tree": tree, "base": base,
                      "touched_chip_files": sorted(touched)}))
    return 0


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(prog="chip-change-gate", description="AppSDK bug-bound chip change gate")
    sub = p.add_subparsers(dest="cmd", required=True)

    p_repro = sub.add_parser("record-repro")
    p_repro.add_argument("--root", default=".")
    p_repro.add_argument("--receipt", required=True)
    p_repro.add_argument("--whitebox-cmd", required=True)
    p_repro.add_argument("--blackbox-cmd", required=True)
    p_repro.add_argument("--files", nargs="*")

    p_bind = sub.add_parser("bind-bug")
    p_bind.add_argument("--root", default=".")
    p_bind.add_argument("--receipt", required=True)
    p_bind.add_argument("--bug-id", required=True)
    p_bind.add_argument("--root-cause-layer", required=True, choices=ROOT_CAUSE_LAYERS)
    p_bind.add_argument("--bug-ledger")

    p_ver = sub.add_parser("verify-fix")
    p_ver.add_argument("--root", default=".")
    p_ver.add_argument("--receipt", required=True)
    p_ver.add_argument("--whitebox-cmd", required=True)
    p_ver.add_argument("--blackbox-cmd", required=True)
    p_ver.add_argument("--files", nargs="*")
    p_ver.add_argument("--require-registry", action="store_true")
    p_ver.add_argument("--enforce-reuse", action="store_true")
    p_ver.add_argument("--enforce-zero-branch", action="store_true")

    p_chk = sub.add_parser("check")
    p_chk.add_argument("--root", default=".")
    p_chk.add_argument("--receipt")
    p_chk.add_argument("--staged", action="store_true")
    p_chk.add_argument("--range")
    p_chk.add_argument("--files", nargs="*")
    p_chk.add_argument("--commit-msg-file")
    p_chk.add_argument("--commit-msg")
    p_chk.add_argument("--run-live", action="store_true")
    p_chk.add_argument("--bug-ledger")
    p_chk.add_argument("--require-registry", action="store_true")
    p_chk.add_argument("--enforce-reuse", action="store_true")
    p_chk.add_argument("--enforce-zero-branch", action="store_true")
    p_chk.add_argument("--base")
    for command in ("record-feature", "verify-feature"):
        parser = sub.add_parser(command)
        parser.add_argument("--root", default=".")
        parser.add_argument("--receipt", required=True)
        parser.add_argument("--base")
        parser.add_argument("--feature-id", required=True)
        if command == "record-feature":
            parser.add_argument("--requirement-id", required=True)
            parser.add_argument("--files", nargs="+", required=True)
        else:
            parser.add_argument("--acceptance-cmd", required=True)
    return p


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    try:
        feature_commands = {"record-feature": cmd_record_feature, "verify-feature": cmd_verify_feature}
        if args.cmd in feature_commands:
            return feature_commands[args.cmd](args)
        if args.cmd == "record-repro":
            return cmd_record_repro(args)
        if args.cmd == "bind-bug":
            return cmd_bind_bug(args)
        if args.cmd == "verify-fix":
            return cmd_verify_fix(args)
        if args.cmd == "check":
            return cmd_check(args)
        return 1
    except Exception as exc:
        sys.stderr.write(json.dumps({"ok": False, "error": "GATE_ERROR", "detail": str(exc)}) + "\n")
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
