#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ANDROID_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
UPDATES_DIR="${HUMANAGENT_UPDATES_DIR:-$HOME/.humanagent/updates}"
GRADLE_BIN="${GRADLE_BIN:-$(find "$HOME/.gradle/wrapper/dists/gradle-8.14.3-bin" -name gradle -path '*/bin/gradle' 2>/dev/null | head -n 1 || which gradle)}"
JAVA_HOME_EFF="${JAVA_HOME:-/opt/homebrew/opt/openjdk@17/libexec/openjdk.jdk/Contents/Home}"
ANDROID_HOME_EFF="${ANDROID_HOME:-$HOME/Library/Android/sdk}"

VERSION_CODE="$(grep -E 'versionCode[[:space:]]*=' "$ANDROID_DIR/app/build.gradle.kts" | head -n 1 | sed -E 's/.*=[[:space:]]*([0-9]+).*/\1/')"
VERSION_NAME="$(grep -E 'versionName[[:space:]]*=' "$ANDROID_DIR/app/build.gradle.kts" | head -n 1 | sed -E 's/.*=[[:space:]]*"([^"]+)".*/\1/')"
NOTES="${1:-HumanAgent Android Remote UI v${VERSION_NAME}}"

cd "$ANDROID_DIR"
JAVA_HOME="$JAVA_HOME_EFF" ANDROID_HOME="$ANDROID_HOME_EFF" "$GRADLE_BIN" :app:assembleDebug --offline --no-daemon --console=plain

APK_SRC="$ANDROID_DIR/app/build/outputs/apk/debug/app-debug.apk"
APK_NAME="humanagent-${VERSION_NAME}.apk"
mkdir -p "$UPDATES_DIR"
cp "$APK_SRC" "$UPDATES_DIR/${APK_NAME}.tmp"
mv -f "$UPDATES_DIR/${APK_NAME}.tmp" "$UPDATES_DIR/${APK_NAME}"

cat > "$UPDATES_DIR/latest.json.tmp" <<EOF
{
  "versionCode": ${VERSION_CODE},
  "versionName": "${VERSION_NAME}",
  "apkUrl": "${APK_NAME}",
  "notes": "${NOTES}"
}
EOF
mv -f "$UPDATES_DIR/latest.json.tmp" "$UPDATES_DIR/latest.json"

echo "Published Android OTA:"
ls -lh "$UPDATES_DIR/${APK_NAME}" "$UPDATES_DIR/latest.json"
cat "$UPDATES_DIR/latest.json"
