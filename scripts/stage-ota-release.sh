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

SEAL_BEDROCK=0
POSITIONAL=()
for arg in "$@"; do
  case "$arg" in
    --seal-bedrock) SEAL_BEDROCK=1 ;;
    *) POSITIONAL+=("$arg") ;;
  esac
done

PORT="${HA_PORT:-10086}"
DATA_ROOT="${HA_DATA_ROOT:-$HOME/.humanagent}"
GIT_SHA="$(git rev-parse --short HEAD 2>/dev/null || echo 'dev')"
PKG_VER="$(grep -m1 '^version' Cargo.toml | sed -E 's/.*"([^"]+)".*/\1/' || echo '0.1.0')"
VERSION_TAG="${POSITIONAL[0]:-${PKG_VER}-${GIT_SHA}}"
NOTES="${POSITIONAL[1]:-Local OTA build ${VERSION_TAG}}"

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

echo "==> Building ha-ui WebAssembly bundle"
cargo build --release --target wasm32-unknown-unknown -p ha-ui
WASM_PATH="$TARGET_DIR/wasm32-unknown-unknown/release/ha_ui.wasm"
if [ ! -f "$WASM_PATH" ]; then
  echo "ERROR: built ha_ui.wasm missing at $WASM_PATH" >&2
  exit 1
fi
cp "$WASM_PATH" "$UI_DIR/v2/ha_ui.wasm"
node scripts/sync-client-wasm-ui.mjs --write-manifest >/dev/null
node scripts/sync-client-wasm-ui.mjs --dest "$ROOT_DIR/clients/ios/Sources/HumanAgentIOSApp/Resources/OfflineUI" >/dev/null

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

if [ "$SEAL_BEDROCK" -eq 1 ]; then
  echo "==> Sealing immutable Bedrock baseline (${VERSION_TAG}, no restart)"
  "$BIN_PATH" guardian seal-bedrock \
    --binary "$BIN_PATH" \
    --data-root "$DATA_ROOT" \
    --version "$VERSION_TAG" \
    --normal-power \
    --confirm
fi

echo "==> OTA release ${VERSION_TAG} staged cleanly. Click '重启更新 →' in UI when ready to restart."
