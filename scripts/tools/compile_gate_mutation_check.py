#!/usr/bin/env python3
"""Resident mutation self-check for compile-gate negative tests.

Each mutation disables one compile-gate rule in `crates/ha-operators/build.rs`;
the corresponding negative contract test must turn red. The script always
restores the mutated source in a `finally` block and exits non-zero if any
mutation survives (or if the test unexpectedly fails to report a failure).
"""

from __future__ import annotations

import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[2]
TARGET = ROOT / "crates/ha-operators/build.rs"

MUTATIONS = [
    {
        "name": "G9_unregistered_compile_chip",
        "old": "if !registry_source.contains(&needle) {",
        "new": "if false {",
        "test": "operators_gate_rejects_g9_unregistered_compile_chips_function",
    },
    {
        "name": "G7_decision_table_file_io",
        "old": "if in_pure_chip_domain || declares_decision_table {",
        "new": "if in_pure_chip_domain {",
        "test": "operators_gate_rejects_g7_io_in_decision_table_file_outside_pure_domains",
    },
]


def main() -> int:
    original = TARGET.read_text(encoding="utf-8")
    results = []
    try:
        for mutation in MUTATIONS:
            if mutation["old"] not in original:
                print(json.dumps({"ok": False, "error": "MUTATION_ANCHOR_MISSING", "mutation": mutation["name"]}))
                return 1
            TARGET.write_text(original.replace(mutation["old"], mutation["new"], 1), encoding="utf-8")
            cmd = [
                "cargo",
                "test",
                "-p",
                "ha-runtime",
                "--test",
                "compile_gate_contract",
                mutation["test"],
            ]
            proc = subprocess.run(cmd, cwd=str(ROOT), capture_output=True, text=True, check=False)
            killed = proc.returncode != 0 and "FAILED" in proc.stdout
            results.append({"mutation": mutation["name"], "exit_code": proc.returncode, "killed": killed})
            TARGET.write_text(original, encoding="utf-8")
            if not killed:
                print(json.dumps({"ok": False, "survived": mutation["name"], "results": results}, indent=2))
                return 1
        print(json.dumps({"ok": True, "mutations": results}, indent=2))
        return 0
    finally:
        TARGET.write_text(original, encoding="utf-8")


if __name__ == "__main__":
    raise SystemExit(main())
