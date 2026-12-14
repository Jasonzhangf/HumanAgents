#!/usr/bin/env python3
"""Install the workspace-pinned AppSDK Table Engine CLI in CI."""

import os
import pathlib
import subprocess
import tomllib


root = pathlib.Path(__file__).resolve().parent.parent
manifest = tomllib.loads((root / "Cargo.toml").read_text())
dependency = manifest["workspace"]["dependencies"]["appsdk-table-engine"]
subprocess.run(
    [
        "cargo",
        "install",
        "--git",
        dependency["git"],
        "--rev",
        dependency["rev"],
        "--bin",
        "appsdk-table-engine",
        "--locked",
        dependency.get("package", "appsdk-table-engine"),
    ],
    check=True,
)

github_path = os.environ.get("GITHUB_PATH")
if github_path:
    with open(github_path, "a", encoding="utf-8") as path_file:
        path_file.write(f"{pathlib.Path.home() / '.cargo' / 'bin'}\n")
