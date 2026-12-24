#!/usr/bin/env python3
"""Export authoritative bug IDs from a bugs.jsonl ledger into a tracked snapshot.

The chip change gate cannot read a developer's local ~/.humanagent/bugs.jsonl in CI,
so `.appsdk/bug-ledger-ids.json` carries only bug IDs (no descriptions or user data)
derived from the owner ledger. Regenerate after creating a new Bug that a chip receipt
will bind to:

    python3 scripts/tools/bug-ledger-snapshot.py \
        --ledger ~/.humanagent/bugs.jsonl --out .appsdk/bug-ledger-ids.json
"""

from __future__ import annotations

import argparse
from datetime import datetime, timezone
import json
from pathlib import Path

SCHEMA = "humanagent-bug-ledger-ids/v1"


def main() -> int:
    p = argparse.ArgumentParser()
    p.add_argument("--ledger", default="~/.humanagent/bugs.jsonl")
    p.add_argument("--out", default=".appsdk/bug-ledger-ids.json")
    args = p.parse_args()
    ledger = Path(args.ledger).expanduser()
    ids: set[str] = set()
    for line in ledger.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            entry = json.loads(line)
        except json.JSONDecodeError:
            continue
        data = entry.get("data") if isinstance(entry, dict) else None
        if isinstance(data, dict) and data.get("bugId"):
            ids.add(str(data["bugId"]))
    snapshot = {
        "schema": SCHEMA,
        "generated_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "source": "bugs.jsonl",
        "bug_count": len(ids),
        "bug_ids": sorted(ids),
    }
    Path(args.out).write_text(json.dumps(snapshot, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"wrote {len(ids)} bug ids to {args.out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
