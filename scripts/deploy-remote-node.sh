#!/usr/bin/env bash
set -euo pipefail

# Deploy mini-daemon (`humanagent-mini` -> `humanagent-rs` + active plugins + UI assets)
# to a remote macOS/Linux node via ZTerm and register its persistent Local President daemon.
# Usage: scripts/deploy-remote-node.sh [--legacy] <zterm-slot-or-device> [role=local_president] [port=10086]

LEGACY_MODE=0
if [[ "${1:-}" == "--legacy" ]]; then
  LEGACY_MODE=1
  shift
fi

TARGET="${1:?Usage: $0 [--legacy] <zterm-slot-or-device> [role] [port]}"
ROLE="${2:-local_president}"
PORT="${3:-10086}"
UI_DIR="${HUMANAGENT_UI_DIR:-$HOME/.humanagent/ui}"
PLUGINS_DIR="${HUMANAGENT_PLUGINS_DIR:-$HOME/.humanagent/plugins}"

ACTIVE_PLUGINS=(
  "plugin-http-llm"
  "plugin-agy"
  "plugin-qqbot"
  "plugin-patrol"
  "plugin-cua"
  "plugin-zterm"
  "plugin-browser"
  "plugin-mcp"
)

if [[ "$LEGACY_MODE" -eq 1 ]]; then
  BIN_PATH="${HUMANAGENT_BIN:-/opt/homebrew/bin/humanagent-rs}"
else
  BIN_PATH="${HUMANAGENT_BIN:-/opt/homebrew/bin/humanagent-mini}"
  if [[ ! -x "$BIN_PATH" && -x "/opt/homebrew/bin/humanagent-rs" ]]; then
    BIN_PATH="/opt/homebrew/bin/humanagent-rs"
  fi
fi

# Temporary artifacts live on the extension volume only; see scripts/lib/tmp-root.sh.
# shellcheck source=lib/tmp-root.sh
. "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/lib/tmp-root.sh"

if [[ ! -x "$BIN_PATH" ]]; then
  echo "Error: binary not found or not executable: $BIN_PATH" >&2
  exit 1
fi

echo "==> Probing remote node: $TARGET"
REMOTE_INFO="$(zterm exec --device "$TARGET" -- 'uname -sm && echo HOME=$HOME')"
echo "$REMOTE_INFO"

TMP_TAR="$(ha_mktemp_file ha-deploy)"
STAGE_DIR="$(ha_mktemp_dir ha-stage)"
trap 'rm -rf "$TMP_TAR" "$STAGE_DIR"' EXIT

echo "==> Packaging $([[ "$LEGACY_MODE" -eq 1 ]] && echo 'legacy humanagent-rs' || echo 'mini-daemon + active plugins') + ui/"
mkdir -p "$STAGE_DIR/bin" "$STAGE_DIR/ui"
cp "$BIN_PATH" "$STAGE_DIR/bin/humanagent-rs"
chmod +x "$STAGE_DIR/bin/humanagent-rs"

if [[ -d "$UI_DIR" ]]; then
  rsync -a --delete "$UI_DIR/" "$STAGE_DIR/ui/"
fi

TAR_ITEMS=(bin ui)
if [[ "$LEGACY_MODE" -eq 0 && -d "$PLUGINS_DIR" ]]; then
  mkdir -p "$STAGE_DIR/plugins"
  for pid in "${ACTIVE_PLUGINS[@]}"; do
    if [[ -d "$PLUGINS_DIR/$pid" ]]; then
      rsync -a "$PLUGINS_DIR/$pid/" "$STAGE_DIR/plugins/$pid/"
    fi
  done
  TAR_ITEMS+=(plugins)
fi
tar -czf "$TMP_TAR" -C "$STAGE_DIR" "${TAR_ITEMS[@]}"

echo "==> Transferring bundle to $TARGET (~/.humanagent/)"
B64_PAYLOAD="$(base64 < "$TMP_TAR" | tr -d '\n')"
zterm exec --device "$TARGET" -- "mkdir -p ~/.humanagent/bin ~/.humanagent/ui ~/.humanagent/plugins && echo '$B64_PAYLOAD' | base64 -d | tar -xzf - -C ~/.humanagent && chmod +x ~/.humanagent/bin/humanagent-rs"

echo "==> Installing persistent daemon on $TARGET (role=$ROLE, port=$PORT)"
zterm exec --device "$TARGET" -- "~/.humanagent/bin/humanagent-rs daemon install --node-id '$TARGET' --role '$ROLE' --port '$PORT'"

echo "==> Verifying remote daemon status"
zterm exec --device "$TARGET" -- "~/.humanagent/bin/humanagent-rs daemon status --port '$PORT'"
