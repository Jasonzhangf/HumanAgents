#!/usr/bin/env bash
set -euo pipefail

# Read the exact source used by the Rust workspace. CI never tracks a moving branch.
cd "$(dirname "$0")/.."
python3 - <<'PY'
import subprocess
import tomllib

with open("Cargo.toml", "rb") as manifest:
    spec = tomllib.load(manifest)["workspace"]["dependencies"]["appsdk-table-engine"]
subprocess.run(["cargo", "install", "--locked", "--git", spec["git"], "--rev", spec["rev"],
                "appsdk-table-engine", "--bin", "appsdk-table-engine"], check=True)
PY
"$HOME/.cargo/bin/appsdk-table-engine" --version
