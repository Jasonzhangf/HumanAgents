#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
MAC_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../../.." && pwd -P)"
INSTALL_DIR="${HUMANAGENT_MAC_INSTALL_DIR:-/Applications}"
UPDATES_DIR="${HA_UPDATES_DIR:-$HOME/.humanagent/updates}"
MAC_VERSION="${HUMANAGENT_MAC_VERSION:-0.2.3}"
MAC_BUILD="${HUMANAGENT_MAC_BUILD:-3}"
APP_BUNDLE="$INSTALL_DIR/HumanAgent.app"
BUNDLE_ID="ai.humanagent.mac"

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

STAGE_ROOT="$(ha_mktemp_dir ha-mac-stage)"
trap 'rm -rf "$STAGE_ROOT"' EXIT
STAGE_APP="$STAGE_ROOT/HumanAgent.app"
mkdir -p "$STAGE_APP/Contents/MacOS" "$STAGE_APP/Contents/Resources"
cp "$BIN_PATH" "$STAGE_APP/Contents/MacOS/HumanAgentMac"
chmod +x "$STAGE_APP/Contents/MacOS/HumanAgentMac"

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
  <key>NSAppTransportSecurity</key>
  <dict>
    <key>NSAllowsArbitraryLoads</key>
    <true/>
  </dict>
</dict>
</plist>
EOF

ha_codesign_macos_app "$STAGE_APP" "$BUNDLE_ID" "$SIGN_ID" "$KEYCHAIN"

rm -rf "$APP_BUNDLE"
mv "$STAGE_APP" "$APP_BUNDLE"
/usr/bin/codesign --verify --deep --strict "$APP_BUNDLE"
mkdir -p "$UPDATES_DIR"
MAC_ZIP="$UPDATES_DIR/HumanAgent-macOS-${MAC_VERSION}.zip"
rm -f "$MAC_ZIP"
ditto -c -k --keepParent "$APP_BUNDLE" "$MAC_ZIP"
echo "Installed & signed: $APP_BUNDLE (v${MAC_VERSION} build ${MAC_BUILD})"
echo "Archived macOS OTA zip: $MAC_ZIP"
