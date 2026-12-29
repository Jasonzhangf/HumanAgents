#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
MAC_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../../.." && pwd -P)"
INSTALL_DIR="${HUMANAGENT_MAC_INSTALL_DIR:-/Applications}"
UPDATES_DIR="${HA_UPDATES_DIR:-$HOME/.humanagent/updates}"
APP_BUNDLE="$INSTALL_DIR/HumanAgent.app"
BUNDLE_ID="ai.humanagent.mac"
HELPER_ID="ai.humanagent.mac.daemon"
LEGACY_PLIST="$HOME/Library/LaunchAgents/ai.humanagent.daemon.plist"
LEGACY_APP="$HOME/Applications/HumanAgent.app"
REPO_VERSION="$(node -p "require('${REPO_ROOT}/package.json').version")"
MAC_VERSION="${HUMANAGENT_MAC_VERSION:-$REPO_VERSION}"
MAC_BUILD="${HUMANAGENT_MAC_BUILD:-$(git -C "$REPO_ROOT" rev-list --count HEAD 2>/dev/null || echo 1)}"
SKIP_LEGACY_MIGRATION="${HUMANAGENT_MAC_SKIP_LEGACY_MIGRATION:-0}"

# shellcheck source=../../../scripts/lib/macos-codesign.sh
. "$REPO_ROOT/scripts/lib/macos-codesign.sh"
KEYCHAIN="$(ha_default_macos_keychain)"
SIGN_ID="$(ha_resolve_macos_sign_identity "${HUMANAGENT_MAC_SIGN_IDENTITY:-}" "$KEYCHAIN")"

# Staging lives on the extension volume only; see scripts/lib/tmp-root.sh for
# the single owner of temporary-directory placement. A missing or unusable root
# is a hard error (exit 78), never a relocation to a system temp directory.
# shellcheck source=../../../scripts/lib/tmp-root.sh
. "$REPO_ROOT/scripts/lib/tmp-root.sh"

cd "$MAC_DIR"
swift build -c release
BIN_PATH="$MAC_DIR/.build/release/HumanAgentMac"
if [[ ! -x "$BIN_PATH" ]]; then
  echo "error: built binary not found at $BIN_PATH" >&2
  exit 1
fi

DAEMON_BIN="${HUMANAGENT_DAEMON_BIN:-}"
if [[ -z "$DAEMON_BIN" ]]; then
  (cd "$REPO_ROOT" && CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}" cargo build --release --bin humanagent-rs)
  DAEMON_BIN="${CARGO_TARGET_DIR:-$REPO_ROOT/target}/release/humanagent-rs"
fi
if [[ ! -x "$DAEMON_BIN" ]]; then
  echo "error: daemon binary not found or not executable at $DAEMON_BIN" >&2
  exit 1
fi

STAGE_ROOT="$(ha_mktemp_dir ha-mac-stage)"
trap 'rm -rf "$STAGE_ROOT"' EXIT
STAGE_APP="$STAGE_ROOT/HumanAgent.app"
mkdir -p \
  "$STAGE_APP/Contents/MacOS" \
  "$STAGE_APP/Contents/Helpers" \
  "$STAGE_APP/Contents/Resources/ui/v2"
cp "$BIN_PATH" "$STAGE_APP/Contents/MacOS/HumanAgentMac"
cp "$DAEMON_BIN" "$STAGE_APP/Contents/Helpers/humanagent-rs"
chmod +x "$STAGE_APP/Contents/MacOS/HumanAgentMac" "$STAGE_APP/Contents/Helpers/humanagent-rs"

# Offline first-screen bundle (UI V2 WASM) synced from the single docs/ui/v2 source of truth.
node "$REPO_ROOT/scripts/sync-client-wasm-ui.mjs" --dest "$STAGE_APP/Contents/Resources/ui/v2" >/dev/null
for icon in favicon.png apple-touch-icon.png; do
  if [[ -f "$REPO_ROOT/docs/ui/$icon" ]]; then
    cp "$REPO_ROOT/docs/ui/$icon" "$STAGE_APP/Contents/Resources/ui/$icon"
  fi
done

APP_ICON="$MAC_DIR/Resources/AppIcon.icns"
if [[ ! -f "$APP_ICON" ]]; then
  echo "error: app icon not found at $APP_ICON" >&2
  exit 1
fi
cp "$APP_ICON" "$STAGE_APP/Contents/Resources/AppIcon.icns"

cat > "$STAGE_APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key>
  <string>HumanAgent</string>
  <key>CFBundleDisplayName</key>
  <string>HumanAgent</string>
  <key>CFBundleIdentifier</key>
  <string>${BUNDLE_ID}</string>
  <key>CFBundleExecutable</key>
  <string>HumanAgentMac</string>
  <key>CFBundleIconFile</key>
  <string>AppIcon</string>
  <key>CFBundleIconName</key>
  <string>AppIcon</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleVersion</key>
  <string>${MAC_BUILD}</string>
  <key>CFBundleShortVersionString</key>
  <string>${MAC_VERSION}</string>
  <key>LSMinimumSystemVersion</key>
  <string>13.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSAppleEventsUsageDescription</key>
  <string>HumanAgent 需要应用自动化权限以协同终端和桌面应用完成任务。</string>
  <key>NSDesktopFolderUsageDescription</key>
  <string>HumanAgent 需要访问桌面目录以读写项目文件。</string>
  <key>NSDocumentsFolderUsageDescription</key>
  <string>HumanAgent 需要访问文稿目录以读写项目文件。</string>
  <key>NSDownloadsFolderUsageDescription</key>
  <string>HumanAgent 需要访问下载目录以读取任务附件。</string>
  <key>NSRemovableVolumesUsageDescription</key>
  <string>HumanAgent 需要访问外置卷目录以读取发布包、工作区和任务日志。</string>
  <key>NSAppTransportSecurity</key>
  <dict>
    <key>NSAllowsArbitraryLoads</key>
    <true/>
  </dict>
</dict>
</plist>
EOF

HELPER_SIGN_ARGS=(--force --sign "$SIGN_ID" --options runtime --timestamp=none --identifier "$HELPER_ID")
if [[ -n "$KEYCHAIN" && -f "$KEYCHAIN" ]]; then
  HELPER_SIGN_ARGS+=(--keychain "$KEYCHAIN")
fi
/usr/bin/codesign "${HELPER_SIGN_ARGS[@]}" "$STAGE_APP/Contents/Helpers/humanagent-rs"
ha_codesign_macos_app "$STAGE_APP" "$BUNDLE_ID" "$SIGN_ID" "$KEYCHAIN"

# Replace any running legacy WKWebView shell so the new bundle can take its place.
if [[ -d "$APP_BUNDLE" ]]; then
  /usr/bin/pkill -f "$APP_BUNDLE/Contents/MacOS/HumanAgentMac" >/dev/null 2>&1 || true
fi
rm -rf "$APP_BUNDLE"
mv "$STAGE_APP" "$APP_BUNDLE"
/usr/bin/codesign --verify --deep --strict "$APP_BUNDLE"

migrate_legacy_daemon_install() {
  if [[ "$SKIP_LEGACY_MIGRATION" == "1" ]]; then
    echo "Skipping legacy daemon migration (HUMANAGENT_MAC_SKIP_LEGACY_MIGRATION=1)."
    return 0
  fi
  local domain
  domain="gui/$(id -u)"
  if [[ -f "$LEGACY_PLIST" ]]; then
    /bin/launchctl bootout "${domain}/ai.humanagent.daemon" >/dev/null 2>&1 || true
    /bin/launchctl bootout "${domain}" "$LEGACY_PLIST" >/dev/null 2>&1 || true
    rm -f "$LEGACY_PLIST"
  fi
  if [[ -d "$LEGACY_APP" ]]; then
    local legacy_id
    legacy_id="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$LEGACY_APP/Contents/Info.plist" 2>/dev/null || true)"
    if [[ "$legacy_id" == "ai.humanagent.daemon" ]]; then
      rm -rf "$LEGACY_APP"
    fi
  fi
}
migrate_legacy_daemon_install

mkdir -p "$UPDATES_DIR"
MAC_ZIP="$UPDATES_DIR/HumanAgent-macOS-${MAC_VERSION}.zip"
rm -f "$MAC_ZIP"
ditto -c -k --keepParent "$APP_BUNDLE" "$MAC_ZIP"
MAC_ZIP_SHA256="$(shasum -a 256 "$MAC_ZIP" | awk '{print $1}')"
MAC_RELEASE_NOTES="${HUMANAGENT_MAC_RELEASE_NOTES:-HumanAgent macOS ${MAC_VERSION} (build ${MAC_BUILD})}"
LATEST_MACOS_JSON="$UPDATES_DIR/latest-macos.json"
python3 - "$LATEST_MACOS_JSON" "$MAC_VERSION" "$MAC_BUILD" "/updates/$(basename "$MAC_ZIP")" "$MAC_ZIP_SHA256" "$MAC_RELEASE_NOTES" <<'PYMANIFEST'
import datetime
import json
import sys

path, version, build, zip_url, sha256, notes = sys.argv[1:7]
manifest = {
    "version": version,
    "build": build,
    "zipUrl": zip_url,
    "sha256": sha256,
    "notes": notes,
    "minSystemVersion": "13.0",
    "publishedAt": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
}
with open(path, "w", encoding="utf-8") as handle:
    json.dump(manifest, handle, ensure_ascii=False, indent=2)
    handle.write("\n")
PYMANIFEST
echo "Installed & signed: $APP_BUNDLE (v${MAC_VERSION} build ${MAC_BUILD})"
echo "Archived update package: $MAC_ZIP (sha256 ${MAC_ZIP_SHA256})"
echo "Published macOS update manifest: $LATEST_MACOS_JSON"