#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
IDENTITY="46132DEF70D4C4C52D3E1D983FD58EA1943402F6"
KEYCHAIN="/Users/fanzhang/Library/Keychains/login.keychain-db"
INSTALL_ROOT="${HA_CUA_HOME:-$HOME/.humanagent/cua}/app"
TARGET_DIR="${CARGO_TARGET_DIR:-/Volumes/extension/tmp/humanagent/ha-cua-release-target}"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --identity)
      IDENTITY="$2"
      shift 2
      ;;
    --keychain)
      KEYCHAIN="$2"
      shift 2
      ;;
    --install-root)
      INSTALL_ROOT="$2"
      shift 2
      ;;
    --target-dir)
      TARGET_DIR="$2"
      shift 2
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 1
      ;;
  esac
done

mkdir -p "$TARGET_DIR" "$INSTALL_ROOT"
MACOSX_DEPLOYMENT_TARGET=14.0 CARGO_TARGET_DIR="$TARGET_DIR" cargo build --release --manifest-path "$REPO_ROOT/Cargo.toml" -p ha-cua --bin ha-cua

APP_NAME="HumanAgent CUA.app"
STAGE_DIR="$INSTALL_ROOT/.stage-$$"
FINAL_APP="$INSTALL_ROOT/$APP_NAME"
rm -rf "$STAGE_DIR"
mkdir -p "$STAGE_DIR/$APP_NAME/Contents/MacOS"

cp "$TARGET_DIR/release/ha-cua" "$STAGE_DIR/$APP_NAME/Contents/MacOS/ha-cua"
chmod 755 "$STAGE_DIR/$APP_NAME/Contents/MacOS/ha-cua"

cat > "$STAGE_DIR/$APP_NAME/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleExecutable</key>
  <string>ha-cua</string>
  <key>CFBundleIdentifier</key>
  <string>ai.humanagent.cua</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>HumanAgent CUA</string>
  <key>CFBundleDisplayName</key>
  <string>HumanAgent CUA</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>0.1.0</string>
  <key>CFBundleVersion</key>
  <string>1</string>
  <key>LSMinimumSystemVersion</key>
  <string>14.0</string>
  <key>LSUIElement</key>
  <true/>
  <key>NSHumanReadableCopyright</key>
  <string>HumanAgent</string>
</dict>
</plist>
PLIST

CODESIGN_ARGS=(--force --sign "$IDENTITY" --options runtime --timestamp=none)
if [[ "$IDENTITY" != "-" && -n "$KEYCHAIN" ]]; then
  CODESIGN_ARGS+=(--keychain "$KEYCHAIN")
fi

/usr/bin/codesign "${CODESIGN_ARGS[@]}" "$STAGE_DIR/$APP_NAME"
/usr/bin/codesign --verify --strict --deep --verbose=2 "$STAGE_DIR/$APP_NAME"

if [[ -d "$FINAL_APP" ]]; then
  rm -rf "$FINAL_APP"
fi
mv "$STAGE_DIR/$APP_NAME" "$FINAL_APP"
rmdir "$STAGE_DIR"

echo "APP=$FINAL_APP"
echo "BIN=$FINAL_APP/Contents/MacOS/ha-cua"
