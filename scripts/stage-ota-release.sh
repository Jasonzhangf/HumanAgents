#!/usr/bin/env bash
set -euo pipefail

# Standard OTA Stage-First release script for HumanAgent Daemon + Web UI.
#
# Builds the release binary, stages binary + docs/ui into ~/.humanagent/releases/pending/
# (superseding any older pending version), registers the local platform artifact for remote
# cluster peers, and notifies the running daemon over SSE so the user sees "重启更新 ->"
# and chooses when to restart — NEVER violently killing active inference!

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

PORT="${HA_PORT:-10086}"
DATA_ROOT="${HA_DATA_ROOT:-$HOME/.humanagent}"
GIT_SHA="$(git rev-parse --short HEAD 2>/dev/null || echo 'dev')"
PKG_VER="$(grep -m1 '^version' Cargo.toml | sed -E 's/.*"([^"]+)".*/\1/' || echo '0.1.0')"
VERSION_TAG="${1:-${PKG_VER}-${GIT_SHA}}"
NOTES="${2:-Local OTA build ${VERSION_TAG}}"

echo "==> Building humanagent-rs release (${VERSION_TAG})"
cargo build --release --bin humanagent-rs

TARGET_DIR="$(cargo metadata --format-version=1 --no-deps | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])' 2>/dev/null || echo "${CARGO_TARGET_DIR:-$ROOT_DIR/target}")"
BIN_PATH="$TARGET_DIR/release/humanagent-rs"
UI_DIR="$ROOT_DIR/docs/ui"

if [ ! -x "$BIN_PATH" ]; then
  echo "ERROR: built release binary missing or not executable at $BIN_PATH" >&2
  exit 1
fi
echo "==> Resolved built binary: $BIN_PATH ($(stat -f '%z' "$BIN_PATH" 2>/dev/null || stat -c '%s' "$BIN_PATH") bytes)"

echo "==> Staging OTA pending release (no violent restart)"
"$BIN_PATH" daemon stage \
  --binary "$BIN_PATH" \
  --ui-dir "$UI_DIR" \
  --version "$VERSION_TAG" \
  --notes "$NOTES" \
  --port "$PORT" \
  --data-root "$DATA_ROOT"

# Also publish local platform artifact onto running daemon so remote peers on WiFi can pull latest.
OS_NAME="$(uname -s | tr '[:upper:]' '[:lower:]')"
[ "$OS_NAME" = "darwin" ] && OS_NAME="macos"
ARCH_NAME="$(uname -m)"
[ "$ARCH_NAME" = "arm64" ] && ARCH_NAME="aarch64"
if curl -sf --connect-timeout 3 --max-time 10 "http://127.0.0.1:${PORT}/api/health" >/dev/null 2>&1; then
  echo "==> Registering cluster OTA artifact (${OS_NAME}/${ARCH_NAME} @ ${VERSION_TAG})"
  curl -sf --connect-timeout 5 --max-time 30 -X PUT \
    --data-binary "@${BIN_PATH}" \
    "http://127.0.0.1:${PORT}/api/daemon/releases/artifacts/${OS_NAME}/${ARCH_NAME}?version=${VERSION_TAG}" \
    >/dev/null || true
fi

echo "==> OTA release ${VERSION_TAG} staged cleanly. Click '重启更新 →' in UI when ready to restart."
