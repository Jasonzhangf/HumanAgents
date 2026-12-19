#!/usr/bin/env bash
set -euo pipefail

# Deploy humanagent-rs binary + UI assets to a remote macOS/Linux node via ZTerm
# and register its persistent Local President daemon.
# Usage: scripts/deploy-remote-node.sh <zterm-slot-or-device> [role=local_president] [port=10086]

TARGET="${1:?Usage: $0 <zterm-slot-or-device> [role] [port]}"
ROLE="${2:-local_president}"
PORT="${3:-10086}"
BIN_PATH="${HUMANAGENT_BIN:-/opt/homebrew/bin/humanagent-rs}"
UI_DIR="${HUMANAGENT_UI_DIR:-$HOME/.humanagent/ui}"

# Temporary artifacts live on the extension volume only; see scripts/lib/tmp-root.sh.
# shellcheck source=scripts/lib/tmp-root.sh
. "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/lib/tmp-root.sh"

if [[ ! -x "$BIN_PATH" ]]; then
  echo "Error: binary not found or not executable: $BIN_PATH" >&2
  exit 1
fi

echo "==> Probing remote node: $TARGET"
REMOTE_INFO="$(zterm exec --device "$TARGET" -- 'uname -sm && echo HOME=$HOME')"
echo "$REMOTE_INFO"

TMP_TAR="$(ha_mktemp_file ha-deploy)"
trap 'rm -f "$TMP_TAR"' EXIT

echo "==> Packaging humanagent-rs + ui/"
STAGE_DIR="$(ha_mktemp_dir ha-stage)"
trap 'rm -rf "$TMP_TAR" "$STAGE_DIR"' EXIT
mkdir -p "$STAGE_DIR/bin" "$STAGE_DIR/ui"
cp "$BIN_PATH" "$STAGE_DIR/bin/humanagent-rs"
chmod +x "$STAGE_DIR/bin/humanagent-rs"
if [[ -d "$UI_DIR" ]]; then
  rsync -a --delete "$UI_DIR/" "$STAGE_DIR/ui/"
fi
tar -czf "$TMP_TAR" -C "$STAGE_DIR" bin ui

echo "==> Transferring bundle to $TARGET (~/.humanagent/)"
B64_PAYLOAD="$(base64 < "$TMP_TAR" | tr -d '\n')"
zterm exec --device "$TARGET" -- "mkdir -p ~/.humanagent/bin ~/.humanagent/ui && echo '$B64_PAYLOAD' | base64 -d | tar -xzf - -C ~/.humanagent && chmod +x ~/.humanagent/bin/humanagent-rs"

echo "==> Installing persistent daemon on $TARGET (role=$ROLE, port=$PORT)"
zterm exec --device "$TARGET" -- "~/.humanagent/bin/humanagent-rs daemon install --node-id '$TARGET' --role '$ROLE' --port '$PORT'"

echo "==> Verifying remote daemon status"
zterm exec --device "$TARGET" -- "~/.humanagent/bin/humanagent-rs daemon status --port '$PORT'"
