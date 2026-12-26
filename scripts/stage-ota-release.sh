#!/usr/bin/env bash
set -euo pipefail

# Standard OTA Stage-First release script for HumanAgent Daemon + Web UI.
#
# Builds the release binary, stages binary + docs/ui into ~/.humanagent/releases/pending/
# (superseding any older pending version), registers the local platform artifact for remote
# cluster peers, and notifies the running daemon over SSE so the user sees "重启更新 ->"
# and chooses when to restart — NEVER violently killing active inference!

# Also supports partial Sidecar Plugin OTA without touching or restarting humanagent-rs:
#   scripts/stage-ota-release.sh --plugin <id> [--plugin-version <ver>] [--manifest <path>]

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

SEAL_BEDROCK=0
PLUGIN_ID=""
PLUGIN_VERSION=""
PLUGIN_MANIFEST=""
POSITIONAL=()
while [ $# -gt 0 ]; do
  case "$1" in
    --seal-bedrock)
      SEAL_BEDROCK=1
      shift
      ;;
    --plugin)
      if [ $# -lt 2 ] || [ -z "${2:-}" ]; then
        echo "ERROR: --plugin requires a plugin ID" >&2
        exit 2
      fi
      PLUGIN_ID="$2"
      shift 2
      ;;
    --plugin=*)
      PLUGIN_ID="${1#--plugin=}"
      if [ -z "$PLUGIN_ID" ]; then
        echo "ERROR: --plugin= requires a non-empty plugin ID" >&2
        exit 2
      fi
      shift
      ;;
    --plugin-version)
      if [ $# -lt 2 ] || [ -z "${2:-}" ]; then
        echo "ERROR: --plugin-version requires a version string" >&2
        exit 2
      fi
      PLUGIN_VERSION="$2"
      shift 2
      ;;
    --plugin-version=*)
      PLUGIN_VERSION="${1#--plugin-version=}"
      if [ -z "$PLUGIN_VERSION" ]; then
        echo "ERROR: --plugin-version= requires a non-empty version string" >&2
        exit 2
      fi
      shift
      ;;
    --manifest)
      if [ $# -lt 2 ] || [ -z "${2:-}" ]; then
        echo "ERROR: --manifest requires a manifest path" >&2
        exit 2
      fi
      PLUGIN_MANIFEST="$2"
      shift 2
      ;;
    --manifest=*)
      PLUGIN_MANIFEST="${1#--manifest=}"
      if [ -z "$PLUGIN_MANIFEST" ]; then
        echo "ERROR: --manifest= requires a non-empty manifest path" >&2
        exit 2
      fi
      shift
      ;;
    *)
      POSITIONAL+=("$1")
      shift
      ;;
  esac
done

PORT="${HA_PORT:-10086}"
DATA_ROOT="${HA_DATA_ROOT:-$HOME/.humanagent}"
GIT_SHA="$(git rev-parse --short HEAD 2>/dev/null || echo 'dev')"
PKG_VER="$(grep -m1 '^version' Cargo.toml | sed -E 's/.*"([^"]+)".*/\1/' || echo '0.1.0')"

if [ -n "$PLUGIN_ID" ]; then
  if ! printf '%s' "$PLUGIN_ID" | grep -Eq '^[a-z0-9][a-z0-9._-]{0,63}$' || printf '%s' "$PLUGIN_ID" | grep -q '\.\.'; then
    echo "ERROR: invalid plugin ID '$PLUGIN_ID'" >&2
    exit 2
  fi
  if [ -n "$PLUGIN_MANIFEST" ] && [ ! -f "$PLUGIN_MANIFEST" ]; then
    echo "ERROR: manifest file not found: $PLUGIN_MANIFEST" >&2
    exit 2
  fi
  if [ -z "$PLUGIN_VERSION" ] && [ -n "$PLUGIN_MANIFEST" ]; then
    PLUGIN_VERSION="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("version",""))' "$PLUGIN_MANIFEST" 2>/dev/null || true)"
  fi
  if [ -z "$PLUGIN_VERSION" ]; then
    PLUGIN_VERSION="${PKG_VER}-${GIT_SHA}"
  fi
  if ! printf '%s' "$PLUGIN_VERSION" | grep -Eq '^[a-zA-Z0-9][a-zA-Z0-9._+-]{0,63}$' || printf '%s' "$PLUGIN_VERSION" | grep -q '\.\.'; then
    echo "ERROR: invalid plugin version '$PLUGIN_VERSION'" >&2
    exit 2
  fi

  echo "==> Building Sidecar plugin binary ${PLUGIN_ID} (${PLUGIN_VERSION}) — kernel untouched"
  cargo build --release --bin "$PLUGIN_ID"

  TARGET_DIR="$(cargo metadata --format-version=1 --no-deps | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])' 2>/dev/null || echo "${CARGO_TARGET_DIR:-$ROOT_DIR/target}")"
  PLUGIN_BIN="$TARGET_DIR/release/$PLUGIN_ID"
  if [ ! -x "$PLUGIN_BIN" ]; then
    echo "ERROR: built plugin binary missing or not executable at $PLUGIN_BIN" >&2
    exit 1
  fi

  STAGE_DIR="$DATA_ROOT/plugins/$PLUGIN_ID/versions/$PLUGIN_VERSION"
  mkdir -p "$STAGE_DIR"
  TMP_BIN="$STAGE_DIR/.${PLUGIN_ID}.tmp.$$"
  cp "$PLUGIN_BIN" "$TMP_BIN"
  chmod 755 "$TMP_BIN"
  mv -f "$TMP_BIN" "$STAGE_DIR/$PLUGIN_ID"

  MANIFEST_OUT="$STAGE_DIR/plugin.manifest.json"
  python3 - "$PLUGIN_ID" "$PLUGIN_VERSION" "$PLUGIN_MANIFEST" "$MANIFEST_OUT" <<'PY'
import json, os, sys

plugin_id, version, src_manifest, out_path = sys.argv[1:5]

defaults = {
    "ha-plugin-agy": {
        "kind": "execution_backend",
        "riskTier": "medium",
        "transport": "sidecar_uds",
        "capabilities": [
            "backend.describe",
            "backend.resolve_binary",
            "backend.list_models",
            "backend.clear_session",
            "backend.invoke_probe",
        ],
    },
    "ha-plugin-pi": {
        "kind": "execution_backend",
        "riskTier": "medium",
        "transport": "sidecar_uds",
        "capabilities": [
            "backend.describe",
            "backend.resolve_binary",
            "backend.list_models",
            "backend.clear_session",
            "backend.invoke_probe",
        ],
    },
    "ha-plugin-qqbot": {
        "kind": "edge_gateway",
        "riskTier": "high",
        "transport": "sidecar_uds",
        "externalChannelRehearsalMode": "loopback_mock",
        "capabilities": [
            "gateway.status",
            "gateway.send",
        ],
    },
}

if src_manifest:
    with open(src_manifest, "r", encoding="utf-8") as fh:
        manifest = json.load(fh)
    if manifest.get("pluginId") != plugin_id:
        raise SystemExit(
            f"ERROR: manifest pluginId '{manifest.get('pluginId')}' does not match --plugin '{plugin_id}'"
        )
    if manifest.get("protocolVersion", 1) != 1:
        raise SystemExit(
            f"ERROR: manifest protocolVersion '{manifest.get('protocolVersion')}' must equal 1"
        )
    manifest["version"] = version
    manifest.setdefault("protocolVersion", 1)
    manifest.setdefault("entrypoint", plugin_id)
else:
    if plugin_id not in defaults:
        raise SystemExit(
            f"ERROR: unknown plugin '{plugin_id}' without --manifest <path>"
        )
    spec = defaults[plugin_id]
    manifest = {
        "pluginId": plugin_id,
        "version": version,
        "kind": spec["kind"],
        "riskTier": spec["riskTier"],
        "transport": spec["transport"],
        "entrypoint": plugin_id,
        "args": [],
        "capabilities": spec["capabilities"],
        "drainTimeoutMs": 15000,
        "healthTimeoutMs": 5000,
        "protocolVersion": 1,
    }
    if "externalChannelRehearsalMode" in spec:
        manifest["externalChannelRehearsalMode"] = spec["externalChannelRehearsalMode"]

for req_key in ("pluginId", "version", "kind", "riskTier", "transport", "entrypoint"):
    val = manifest.get(req_key)
    if not isinstance(val, str) or not val.strip():
        raise SystemExit(f"ERROR: manifest missing required string field '{req_key}'")
if manifest.get("kind") == "edge_gateway":
    if manifest.get("riskTier") not in ("high", "kernel"):
        raise SystemExit("ERROR: edge_gateway plugin riskTier must be 'high' or 'kernel'")
    if manifest.get("externalChannelRehearsalMode") not in ("loopback_mock", "dry_run_sink"):
        raise SystemExit(
            "ERROR: edge_gateway plugin externalChannelRehearsalMode must be 'loopback_mock' or 'dry_run_sink'"
        )

tmp_path = f"{out_path}.tmp.{os.getpid()}"
with open(tmp_path, "w", encoding="utf-8") as fh:
    json.dump(manifest, fh, indent=2)
    fh.write("\n")
os.replace(tmp_path, out_path)
PY

  BIN_BYTES="$(stat -f '%z' "$STAGE_DIR/$PLUGIN_ID" 2>/dev/null || stat -c '%s' "$STAGE_DIR/$PLUGIN_ID")"
  echo "==> Staged Sidecar plugin: $STAGE_DIR/$PLUGIN_ID ($BIN_BYTES bytes)"
  echo "==> Manifest written:      $MANIFEST_OUT"
  echo "==> Kernel daemon binary was NOT rebuilt or restarted."
  echo "==> Next steps (rehearse & promote via HTTP governance API or TechMaster kernel tools):"
  echo "    1. Rehearse: curl -sS -X POST http://127.0.0.1:${PORT}/api/op/plugin/${PLUGIN_ID} -H 'content-type: application/json' -d '{\"op\":\"rehearse\",\"version\":\"${PLUGIN_VERSION}\"}'"
  echo "    2. Promote:  curl -sS -X POST http://127.0.0.1:${PORT}/api/op/plugin/${PLUGIN_ID} -H 'content-type: application/json' -d '{\"op\":\"promote\",\"version\":\"${PLUGIN_VERSION}\"}'"
  exit 0
fi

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
