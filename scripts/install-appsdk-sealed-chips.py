#!/usr/bin/env python3
"""Install the workspace-pinned AppSDK sealed WASM chips in CI."""

import os
import pathlib
import shutil
import subprocess
import tempfile
import tomllib

REQUIRED_SEALED_CHIPS = (
    "inference-budget-chip/0.1.0/inference-budget-chip.wasm",
    "inference-hygiene-chip/0.1.0/inference-hygiene-chip.wasm",
    "inference-wire-encode-chip/0.2.0/inference-wire-encode-chip.wasm",
    "inference-sse-decode-chip/0.3.0/inference-sse-decode-chip.wasm",
)

root = pathlib.Path(__file__).resolve().parent.parent
manifest = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
dependency = manifest["workspace"]["dependencies"]["pipeline_runtime"]
git_url = dependency["git"]
rev = dependency["rev"]

dest_raw = os.environ.get("APPSDK_SEALED_CHIPS_DIR", "").strip()
dest_dir = (
    pathlib.Path(dest_raw)
    if dest_raw
    else pathlib.Path.home() / ".local" / "share" / "appsdk" / "chips" / "sealed"
)

def _resolve_temp_parent() -> str | None:
    override = os.environ.get("HA_TMP_ROOT", "").strip()
    if override:
        p = pathlib.Path(override)
        p.mkdir(parents=True, exist_ok=True)
        return str(p)
    ext_mount = pathlib.Path("/Volumes/extension")
    if ext_mount.is_dir():
        p = ext_mount / "tmp" / "humanagent"
        p.mkdir(parents=True, exist_ok=True)
        return str(p)
    return None


with tempfile.TemporaryDirectory(prefix="appsdk-sealed-chips-", dir=_resolve_temp_parent()) as tmp:
    repo_dir = pathlib.Path(tmp) / "appsdk"
    repo_dir.mkdir(parents=True, exist_ok=True)
    subprocess.run(["git", "init", "-q"], cwd=repo_dir, check=True)
    subprocess.run(["git", "remote", "add", "origin", git_url], cwd=repo_dir, check=True)
    subprocess.run(
        ["git", "fetch", "--depth", "1", "origin", rev],
        cwd=repo_dir,
        check=True,
    )
    subprocess.run(
        ["git", "checkout", "-q", "FETCH_HEAD"],
        cwd=repo_dir,
        check=True,
    )

    src_sealed = repo_dir / "chips" / "sealed"
    if not src_sealed.is_dir():
        raise RuntimeError(f"missing chips/sealed directory in {git_url}@{rev}")

    dest_dir.mkdir(parents=True, exist_ok=True)
    for rel in REQUIRED_SEALED_CHIPS:
        src_file = src_sealed / rel
        if not src_file.is_file() or src_file.stat().st_size == 0:
            raise RuntimeError(f"missing or empty sealed WASM chip {rel} in {git_url}@{rev}")
        dst_file = dest_dir / rel
        dst_file.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(src_file, dst_file)

for rel in REQUIRED_SEALED_CHIPS:
    installed = dest_dir / rel
    if not installed.is_file() or installed.stat().st_size == 0:
        raise RuntimeError(f"failed to verify installed sealed WASM chip: {installed}")

github_env = os.environ.get("GITHUB_ENV")
if github_env:
    with open(github_env, "a", encoding="utf-8") as env_file:
        env_file.write(f"APPSDK_SEALED_CHIPS_DIR={dest_dir}\n")

print(f"Installed {len(REQUIRED_SEALED_CHIPS)} pinned AppSDK sealed WASM chips ({rev[:12]}) to {dest_dir}")
