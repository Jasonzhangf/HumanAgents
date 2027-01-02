#!/usr/bin/env bash
set -euo pipefail

# Standard OTA Stage-First release script for HumanAgent Daemon (`mini-daemon` by default) + Web UI.
#
# Builds `humanagent-mini` (staged as `humanagent-rs`) + all 8 active plugins:
#   plugin-http-llm, plugin-agy, plugin-qqbot, plugin-patrol,
#   plugin-cua, plugin-zterm, plugin-browser, plugin-mcp
# Signs every binary on macOS via scripts/lib/macos-codesign.sh (non-ad-hoc ONLY),
# validates via scripts/mini-cutover-gate.py --shadow, and stages into
# ~/.humanagent/releases/ preserving lkg.ptr rollback — NEVER calling `daemon restart`!
#
# Partial modes:
#   scripts/stage-ota-release.sh --plugin <id> [--plugin-version <ver>] [--manifest <path>]
#   scripts/stage-ota-release.sh --ui-only [--force]
#   scripts/stage-ota-release.sh --legacy [version] [notes]

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

# shellcheck source=lib/tmp-root.sh
. "$ROOT_DIR/scripts/lib/tmp-root.sh"

ACTIVE_PLUGINS=(
  "plugin-http-llm"
  "plugin-agy"
  "plugin-qqbot"
  "plugin-patrol"
  "plugin-cua"
  "plugin-zterm"
  "plugin-browser"
  "plugin-mcp"
  "plugin-telemetry"
)

SEAL_BEDROCK=0
UI_ONLY=0
FORCE_OVERWRITE=0
LEGACY_MODE=0
PLUGIN_ID=""
PLUGIN_VERSION=""
PLUGIN_MANIFEST=""
POSITIONAL=()
while [ $# -gt 0 ]; do
  case "$1" in
    --seal-bedrock) SEAL_BEDROCK=1; shift ;;
    --ui-only) UI_ONLY=1; shift ;;
    --force) FORCE_OVERWRITE=1; shift ;;
    --legacy) LEGACY_MODE=1; shift ;;
    --plugin)
      [ $# -ge 2 ] && [ -n "${2:-}" ] || { echo "ERROR: --plugin requires a plugin ID" >&2; exit 2; }
      PLUGIN_ID="$2"; shift 2 ;;
    --plugin=*)
      PLUGIN_ID="${1#--plugin=}"
      [ -n "$PLUGIN_ID" ] || { echo "ERROR: --plugin= requires a non-empty plugin ID" >&2; exit 2; }
      shift ;;
    --plugin-version)
      [ $# -ge 2 ] && [ -n "${2:-}" ] || { echo "ERROR: --plugin-version requires a version string" >&2; exit 2; }
      PLUGIN_VERSION="$2"; shift 2 ;;
    --plugin-version=*)
      PLUGIN_VERSION="${1#--plugin-version=}"
      [ -n "$PLUGIN_VERSION" ] || { echo "ERROR: --plugin-version= requires a non-empty version string" >&2; exit 2; }
      shift ;;
    --manifest)
      [ $# -ge 2 ] && [ -n "${2:-}" ] || { echo "ERROR: --manifest requires a manifest path" >&2; exit 2; }
      PLUGIN_MANIFEST="$2"; shift 2 ;;
    --manifest=*)
      PLUGIN_MANIFEST="${1#--manifest=}"
      [ -n "$PLUGIN_MANIFEST" ] || { echo "ERROR: --manifest= requires a non-empty manifest path" >&2; exit 2; }
      shift ;;
    *) POSITIONAL+=("$1"); shift ;;
  esac
done

PORT="${HA_PORT:-10086}"
DATA_ROOT="${HA_DATA_ROOT:-$HOME/.humanagent}"
GIT_SHA="$(git rev-parse --short HEAD 2>/dev/null || echo 'dev')"
PKG_VER="$(grep -m1 '^version' Cargo.toml | sed -E 's/.*"([^"]+)".*/\1/' || echo '0.2.0')"
MINI_MANIFEST="$ROOT_DIR/mini-daemon/Cargo.toml"

resolve_target_dir() {
  local manifest="$1"
  cargo metadata --manifest-path "$manifest" --format-version=1 --no-deps \
    | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])' 2>/dev/null \
    || echo "${CARGO_TARGET_DIR:-$ROOT_DIR/target}"
}

sign_macos_if_darwin() {
  local bin_path="$1"
  local ident="$2"
  local ent_plist="${3:-}"
  if [ "$(uname -s)" = "Darwin" ]; then
    # shellcheck source=lib/macos-codesign.sh
    . "$ROOT_DIR/scripts/lib/macos-codesign.sh"
    ha_codesign_macos_binary "$bin_path" "$ident" "${HUMANAGENT_MAC_SIGN_IDENTITY:-}" "" "$ent_plist"
    echo "==> Signed macOS binary (non-ad-hoc): $bin_path ($ident)"
  fi
}

atomic_write_ptr() {
  local path="$1"
  local val="$2"
  local dir tmp
  dir="$(dirname "$path")"
  mkdir -p "$dir"
  tmp="${dir}/.$(basename "$path").tmp.$$"
  printf '%s\n' "$val" > "$tmp"
  mv -f "$tmp" "$path"
}

stage_plugin_bundle() {
  local pid="$1"
  local pver="$2"
  local target_dir="$3"
  local src_manifest="${4:-}"
  local pbin="$target_dir/release/$pid"
  [ -x "$pbin" ] || { echo "ERROR: built plugin binary missing or not executable at $pbin" >&2; exit 1; }

  local pstage="$DATA_ROOT/plugins/$pid/versions/$pver"
  mkdir -p "$pstage"
  local tmp_bin="$pstage/.${pid}.tmp.$$"
  cp "$pbin" "$tmp_bin"
  chmod 755 "$tmp_bin"
  mv -f "$tmp_bin" "$pstage/$pid"
  sign_macos_if_darwin "$pstage/$pid" "ai.humanagent.plugin.${pid}"

  if [ -z "$src_manifest" ] && [ -f "$ROOT_DIR/mini-daemon/plugins/$pid/plugin.manifest.json" ]; then
    src_manifest="$ROOT_DIR/mini-daemon/plugins/$pid/plugin.manifest.json"
  fi
  local manifest_out="$pstage/plugin.manifest.json"
  python3 - "$pid" "$pver" "$src_manifest" "$manifest_out" <<'PY'
import json, os, sys

plugin_id, version, src_manifest, out_path = sys.argv[1:5]
if src_manifest:
    with open(src_manifest, "r", encoding="utf-8") as fh:
        manifest = json.load(fh)
    manifest["pluginId"] = manifest.get("pluginId") or plugin_id
    manifest["version"] = version
    manifest.setdefault("protocolVersion", 1)
    manifest.setdefault("entrypoint", plugin_id)
else:
    raise SystemExit(f"ERROR: missing manifest for plugin '{plugin_id}' (pass --manifest <path>)")

for req_key in ("pluginId", "version", "kind", "riskTier", "transport", "entrypoint"):
    val = manifest.get(req_key)
    if not isinstance(val, str) or not val.strip():
        raise SystemExit(f"ERROR: manifest missing required string field '{req_key}'")
if manifest.get("kind") == "edge_gateway":
    if manifest.get("riskTier") not in ("high", "kernel"):
        raise SystemExit("ERROR: edge_gateway plugin riskTier must be 'high' or 'kernel'")
    if manifest.get("externalChannelRehearsalMode") not in ("loopback_mock", "dry_run_sink"):
        raise SystemExit("ERROR: edge_gateway externalChannelRehearsalMode must be 'loopback_mock' or 'dry_run_sink'")

tmp_path = f"{out_path}.tmp.{os.getpid()}"
with open(tmp_path, "w", encoding="utf-8") as fh:
    json.dump(manifest, fh, indent=2)
    fh.write("\n")
os.replace(tmp_path, out_path)
PY
  echo "==> Staged plugin: $pstage/$pid ($(stat -f '%z' "$pstage/$pid" 2>/dev/null || stat -c '%s' "$pstage/$pid") bytes)"
}

if [ "$UI_ONLY" -eq 1 ]; then
  [ -z "$PLUGIN_ID" ] || { echo "ERROR: --ui-only cannot be combined with --plugin" >&2; exit 2; }
  UI_DIR="$ROOT_DIR/docs/ui"
  UI_V2_DIR="$UI_DIR/v2"
  echo "==> Building ha-ui WebAssembly bundle (--ui-only; kernel binary untouched)"
  cargo build --release --target wasm32-unknown-unknown -p ha-ui

  TARGET_DIR="$(resolve_target_dir "$ROOT_DIR/Cargo.toml")"
  WASM_PATH="$TARGET_DIR/wasm32-unknown-unknown/release/ha_ui.wasm"
  [ -f "$WASM_PATH" ] || { echo "ERROR: built ha_ui.wasm missing at $WASM_PATH" >&2; exit 1; }
  cp "$WASM_PATH" "$UI_V2_DIR/ha_ui.wasm"
  node scripts/sync-client-wasm-ui.mjs --write-manifest >/dev/null
  node scripts/sync-client-wasm-ui.mjs --dest "$ROOT_DIR/clients/ios/Sources/HumanAgentIOSApp/Resources/OfflineUI" >/dev/null
  node scripts/sync-client-wasm-ui.mjs --dest "$ROOT_DIR/clients/harmony/entry/src/main/resources/rawfile/web" >/dev/null

  UI_VER="$(python3 - "$UI_V2_DIR" "${PKG_VER}-${GIT_SHA}" <<'PY'
import json, os, re, sys
ui_dir, fallback_ver = sys.argv[1:3]
with open(os.path.join(ui_dir, "ui-version.json"), "r", encoding="utf-8") as fh:
    data = json.load(fh)
assets = data.get("bundleAssets")
if not isinstance(assets, dict) or not assets:
    raise SystemExit("ERROR: ui-version.json must define non-empty bundleAssets object")
for rel in assets:
    if not isinstance(rel, str) or not rel or ".." in rel or rel.startswith("/"):
        raise SystemExit(f"ERROR: invalid asset path in ui-version.json: {rel!r}")
    if not os.path.isfile(os.path.join(ui_dir, rel)):
        raise SystemExit(f"ERROR: listed UI asset missing: {rel}")
ui_ver = str(data.get("uiVersion") or "").strip()
build_id = str(data.get("buildId") or "").strip()
ver = f"{ui_ver}-{build_id}" if (ui_ver and build_id) else (ui_ver or fallback_ver)
ver = re.sub(r"[^a-zA-Z0-9._+-]", "-", ver).strip(".-")
if not ver or ".." in ver:
    raise SystemExit(f"ERROR: invalid derived UI version: {ver!r}")
print(ver)
PY
)"
  VERSIONS_ROOT="$DATA_ROOT/plugins/ha-ui/versions"
  SNAP_DIR="$VERSIONS_ROOT/$UI_VER"
  mkdir -p "$VERSIONS_ROOT"
  if [ -d "$SNAP_DIR" ] && [ -n "$(ls -A "$SNAP_DIR" 2>/dev/null || true)" ]; then
    [ "$FORCE_OVERWRITE" -eq 1 ] || { echo "ERROR: immutable UI snapshot exists at $SNAP_DIR (pass --force)" >&2; exit 1; }
    rm -rf "$SNAP_DIR"
  fi
  SNAP_TMP="$VERSIONS_ROOT/.${UI_VER}.staging.$$"
  rm -rf "$SNAP_TMP"
  cp -R "$UI_V2_DIR" "$SNAP_TMP"
  mv "$SNAP_TMP" "$SNAP_DIR"

  LIVE_UI_PARENT="$DATA_ROOT/ui"
  LIVE_UI_DIR="$LIVE_UI_PARENT/v2"
  STAGING_UI_DIR="$LIVE_UI_PARENT/.v2.staging.$$"
  PREV_UI_DIR="$LIVE_UI_PARENT/.v2.prev.$$"
  mkdir -p "$LIVE_UI_PARENT"
  rm -rf "$STAGING_UI_DIR" "$PREV_UI_DIR"
  cp -R "$UI_V2_DIR" "$STAGING_UI_DIR"
  [ -e "$LIVE_UI_DIR" ] && mv "$LIVE_UI_DIR" "$PREV_UI_DIR"
  if ! mv "$STAGING_UI_DIR" "$LIVE_UI_DIR"; then
    [ -e "$PREV_UI_DIR" ] && mv "$PREV_UI_DIR" "$LIVE_UI_DIR" || true
    rm -rf "$STAGING_UI_DIR"
    echo "ERROR: atomic UI swap failed; rolled back previous $LIVE_UI_DIR" >&2
    exit 1
  fi
  rm -rf "$PREV_UI_DIR"
  echo "==> UI-only hot swap complete (${UI_VER}); kernel daemon untouched."
  exit 0
fi

if [ -n "$PLUGIN_ID" ]; then
  if [ "$PLUGIN_ID" = "plugin-pi" ] || [ "$PLUGIN_ID" = "ha-plugin-pi" ]; then
    echo "ERROR: plugin-pi has been retired and removed from rel-mini-0.2.0." >&2
    exit 2
  fi
  if ! printf '%s' "$PLUGIN_ID" | grep -Eq '^[a-z0-9][a-z0-9._-]{0,63}$' || printf '%s' "$PLUGIN_ID" | grep -q '\.\.'; then
    echo "ERROR: invalid plugin ID '$PLUGIN_ID'" >&2
    exit 2
  fi
  [ -z "$PLUGIN_MANIFEST" ] || [ -f "$PLUGIN_MANIFEST" ] || { echo "ERROR: manifest not found: $PLUGIN_MANIFEST" >&2; exit 2; }
  if [ -z "$PLUGIN_VERSION" ] && [ -n "$PLUGIN_MANIFEST" ]; then
    PLUGIN_VERSION="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("version",""))' "$PLUGIN_MANIFEST" 2>/dev/null || true)"
  fi
  PLUGIN_VERSION="${PLUGIN_VERSION:-${PKG_VER}-${GIT_SHA}}"

  if [ "$LEGACY_MODE" -eq 1 ]; then
    cargo build --release --bin "$PLUGIN_ID"
    TARGET_DIR="$(resolve_target_dir "$ROOT_DIR/Cargo.toml")"
  else
    cargo build --manifest-path "$MINI_MANIFEST" --release --bin "$PLUGIN_ID"
    TARGET_DIR="$(resolve_target_dir "$MINI_MANIFEST")"
  fi
  stage_plugin_bundle "$PLUGIN_ID" "$PLUGIN_VERSION" "$TARGET_DIR" "$PLUGIN_MANIFEST"
  echo "==> Kernel daemon binary was NOT rebuilt or restarted."
  exit 0
fi

VERSION_TAG="${POSITIONAL[0]:-${PKG_VER}-${GIT_SHA}}"
NOTES="${POSITIONAL[1]:-Local OTA build ${VERSION_TAG}}"
UI_DIR="$ROOT_DIR/docs/ui"
ENT_PLIST=""
[ -f "$DATA_ROOT/daemon-entitlements.plist" ] && ENT_PLIST="$DATA_ROOT/daemon-entitlements.plist"

if [ "$LEGACY_MODE" -eq 1 ]; then
  echo "==> Building LEGACY humanagent-rs release (${VERSION_TAG})"
  cargo build --release --bin humanagent-rs
  TARGET_DIR="$(resolve_target_dir "$ROOT_DIR/Cargo.toml")"
  BIN_PATH="$TARGET_DIR/release/humanagent-rs"
  [ -x "$BIN_PATH" ] || { echo "ERROR: built binary missing at $BIN_PATH" >&2; exit 1; }
  sign_macos_if_darwin "$BIN_PATH" "ai.humanagent.daemon" "$ENT_PLIST"
  echo "==> Building ha-ui WebAssembly bundle"
  cargo build --release --target wasm32-unknown-unknown -p ha-ui
  cp "$TARGET_DIR/wasm32-unknown-unknown/release/ha_ui.wasm" "$UI_DIR/v2/ha_ui.wasm"
  node scripts/sync-client-wasm-ui.mjs --write-manifest >/dev/null
  "$BIN_PATH" daemon stage --binary "$BIN_PATH" --ui-dir "$UI_DIR" --version "$VERSION_TAG" --notes "$NOTES" --port "$PORT" --data-root "$DATA_ROOT"
  echo "==> Legacy OTA release ${VERSION_TAG} staged."
  exit 0
fi

# Default: mini-daemon (`humanagent-mini` -> `humanagent-rs` + all 8 active plugins).
echo "==> Building mini-daemon release (${VERSION_TAG}): humanagent-mini + ${#ACTIVE_PLUGINS[@]} plugins"
PLUGIN_BIN_ARGS=()
for pid in "${ACTIVE_PLUGINS[@]}"; do
  PLUGIN_BIN_ARGS+=(--bin "$pid")
done
cargo build --manifest-path "$MINI_MANIFEST" --release --bin humanagent-mini "${PLUGIN_BIN_ARGS[@]}"

MINI_TARGET_DIR="$(resolve_target_dir "$MINI_MANIFEST")"
MINI_BIN="$MINI_TARGET_DIR/release/humanagent-mini"
[ -x "$MINI_BIN" ] || { echo "ERROR: built humanagent-mini missing at $MINI_BIN" >&2; exit 1; }

RELEASE_VER_DIR="$DATA_ROOT/releases/versions/$VERSION_TAG"
STAGE_TMP="$DATA_ROOT/releases/versions/.${VERSION_TAG}.staging.$$"
rm -rf "$STAGE_TMP"
mkdir -p "$STAGE_TMP/plugins" "$STAGE_TMP/ui"

STAGED_DAEMON="$STAGE_TMP/humanagent-rs"
cp "$MINI_BIN" "$STAGED_DAEMON"
chmod 755 "$STAGED_DAEMON"
sign_macos_if_darwin "$STAGED_DAEMON" "ai.humanagent.daemon" "$ENT_PLIST"

echo "==> Building ha-ui WebAssembly bundle"
cargo build --release --target wasm32-unknown-unknown -p ha-ui
ROOT_TARGET_DIR="$(resolve_target_dir "$ROOT_DIR/Cargo.toml")"
WASM_PATH="$ROOT_TARGET_DIR/wasm32-unknown-unknown/release/ha_ui.wasm"
[ -f "$WASM_PATH" ] || { echo "ERROR: built ha_ui.wasm missing at $WASM_PATH" >&2; exit 1; }
cp "$WASM_PATH" "$UI_DIR/v2/ha_ui.wasm"
node scripts/sync-client-wasm-ui.mjs --write-manifest >/dev/null
node scripts/sync-client-wasm-ui.mjs --dest "$ROOT_DIR/clients/ios/Sources/HumanAgentIOSApp/Resources/OfflineUI" >/dev/null
node scripts/sync-client-wasm-ui.mjs --dest "$ROOT_DIR/clients/harmony/entry/src/main/resources/rawfile/web" >/dev/null
cp -R "$UI_DIR/." "$STAGE_TMP/ui/"

# Stage & sign all 8 active plugin binaries into both release bundle and plugin slots.
for pid in "${ACTIVE_PLUGINS[@]}"; do
  stage_plugin_bundle "$pid" "$VERSION_TAG" "$MINI_TARGET_DIR"
  mkdir -p "$STAGE_TMP/plugins/$pid"
  cp "$DATA_ROOT/plugins/$pid/versions/$VERSION_TAG/$pid" "$STAGE_TMP/plugins/$pid/$pid"
  cp "$DATA_ROOT/plugins/$pid/versions/$VERSION_TAG/plugin.manifest.json" "$STAGE_TMP/plugins/$pid/plugin.manifest.json"
done

# Run shadow cutover gate before promoting pending pointer (preserves lkg.ptr on failure).
HA_TMP="$(ha_tmp_root_or_die)"
GOLDEN_DIR="${HA_GOLDEN_DIR:-$HA_TMP/legacy-golden}"
if [ -d "$GOLDEN_DIR" ] && [ -f "$GOLDEN_DIR/meta.json" ] && [ -f "$GOLDEN_DIR/runtime-status.json" ]; then
  echo "==> Running mini-cutover-gate.py --shadow against staged binary"
  python3 "$ROOT_DIR/scripts/mini-cutover-gate.py" --shadow --binary "$STAGED_DAEMON" --golden-dir "$GOLDEN_DIR"
else
  echo "==> WARN: golden dir missing at $GOLDEN_DIR; skipping --shadow cutover gate (set HA_GOLDEN_DIR to enforce)." >&2
fi

# Atomically move immutable release version directory into place.
if [ -e "$RELEASE_VER_DIR" ]; then
  [ "$FORCE_OVERWRITE" -eq 1 ] || { echo "ERROR: immutable release version exists at $RELEASE_VER_DIR (pass --force)" >&2; exit 1; }
  rm -rf "$RELEASE_VER_DIR"
fi
mv "$STAGE_TMP" "$RELEASE_VER_DIR"

# Atomically update releases/pending/ link/copy and pointers while preserving lkg.ptr.
RELEASES_DIR="$DATA_ROOT/releases"
PENDING_DIR="$RELEASES_DIR/pending"
PENDING_TMP="$RELEASES_DIR/.pending.staging.$$"
rm -rf "$PENDING_TMP"
cp -R "$RELEASE_VER_DIR" "$PENDING_TMP"
rm -rf "$PENDING_DIR"
mv "$PENDING_TMP" "$PENDING_DIR"

if [ ! -s "$RELEASES_DIR/lkg.ptr" ] && [ -s "$RELEASES_DIR/active.ptr" ]; then
  atomic_write_ptr "$RELEASES_DIR/lkg.ptr" "$(tr -d '[:space:]' < "$RELEASES_DIR/active.ptr")"
fi
atomic_write_ptr "$RELEASES_DIR/pending.ptr" "$VERSION_TAG"
DEADLINE_MS="$(( $(python3 -c 'import time; print(int(time.time()*1000))') + 300000 ))"
atomic_write_ptr "$RELEASES_DIR/deadline.ms" "$DEADLINE_MS"
printf '%s\n' "{\"version\":\"${VERSION_TAG}\",\"notes\":$(python3 -c 'import json,sys; print(json.dumps(sys.argv[1]))' "$NOTES"),\"engine\":\"mini-daemon\"}" > "$RELEASES_DIR/pending/release.json"

# Register local platform artifact onto running daemon (never restarts daemon).
OS_NAME="$(uname -s | tr '[:upper:]' '[:lower:]')"
[ "$OS_NAME" = "darwin" ] && OS_NAME="macos"
ARCH_NAME="$(uname -m)"
[ "$ARCH_NAME" = "arm64" ] && ARCH_NAME="aarch64"
if curl -sf --connect-timeout 3 --max-time 10 "http://127.0.0.1:${PORT}/api/health" >/dev/null 2>&1; then
  echo "==> Registering cluster OTA artifact (${OS_NAME}/${ARCH_NAME} @ ${VERSION_TAG})"
  curl -sf --connect-timeout 5 --max-time 30 -X PUT \
    --data-binary "@${RELEASE_VER_DIR}/humanagent-rs" \
    "http://127.0.0.1:${PORT}/api/daemon/releases/artifacts/${OS_NAME}/${ARCH_NAME}?version=${VERSION_TAG}" \
    >/dev/null || true
fi

if [ "$SEAL_BEDROCK" -eq 1 ]; then
  echo "==> NOTE: --seal-bedrock requested; preserving existing lkg.ptr at $RELEASES_DIR/lkg.ptr (promote via mini-rollback confirm after health check)."
fi

echo "==> mini-daemon OTA release ${VERSION_TAG} staged at $PENDING_DIR (lkg.ptr preserved; NO daemon restart performed)."
