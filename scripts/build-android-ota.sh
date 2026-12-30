#!/usr/bin/env bash
set -euo pipefail

# Standard repeatable build, v1+v2+v3 signing (HarmonyOS/Huawei compatible), verification,
# and OTA publication script for HumanAgent Android Remote Client.

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
ANDROID_DIR="$ROOT_DIR/clients/android"
OUT_DIR="${HA_UPDATES_DIR:-$HOME/.humanagent/updates}"
KEYSTORE="${HA_ANDROID_KEYSTORE:-$HOME/.android/debug.keystore}"

JAVA_HOME_CANDIDATE="/opt/homebrew/opt/openjdk@17/libexec/openjdk.jdk/Contents/Home"
if [ -d "$JAVA_HOME_CANDIDATE" ]; then
  export JAVA_HOME="$JAVA_HOME_CANDIDATE"
fi

GRADLE_BIN="$(find "$HOME/.gradle/wrapper/dists" -type f -path "*/gradle-8.*/bin/gradle" 2>/dev/null | sort -V | tail -n 1 || true)"
if [ -z "$GRADLE_BIN" ]; then
  GRADLE_BIN="$(command -v gradle)"
fi

APKSIGNER="$(find "$HOME/Library/Android/sdk/build-tools" -type f -name apksigner 2>/dev/null | sort -V | tail -n 1 || true)"
if [ -z "$APKSIGNER" ]; then
  APKSIGNER="$(command -v apksigner)"
fi

VERSION_CODE="$(grep -E 'versionCode\s*=' "$ANDROID_DIR/app/build.gradle.kts" | head -n 1 | sed -E 's/[^0-9]//g')"
VERSION_NAME="$(grep -E 'versionName\s*=' "$ANDROID_DIR/app/build.gradle.kts" | head -n 1 | sed -E 's/.*"([^"]+)".*/\1/')"
NOTES="${1:-Android client v${VERSION_NAME}}"

if [ -z "$VERSION_CODE" ] || [ -z "$VERSION_NAME" ]; then
  echo "Failed to parse versionCode/versionName from build.gradle.kts" >&2
  exit 1
fi

mkdir -p "$OUT_DIR"
APK_OUT="$OUT_DIR/humanagent-${VERSION_NAME}.apk"

KERNEL_SO="$ANDROID_DIR/app/src/main/jniLibs/arm64-v8a/libhumanagent_kernel.so"
if [ "${HA_SKIP_KERNEL_BUILD:-0}" != "1" ] || [ ! -f "$KERNEL_SO" ]; then
  echo "==> Building ARM64 Android Rust kernel (libhumanagent_kernel.so)"
  bash "$ROOT_DIR/scripts/build-android-kernel.sh"
fi

if [ "${HA_SKIP_SANDBOX_ASSETS:-0}" != "1" ]; then
  echo "==> Staging PRoot + Alpine minirootfs sandbox assets"
  bash "$ROOT_DIR/scripts/prepare-android-sandbox.sh"
fi

echo "==> Building Android v${VERSION_NAME} (versionCode=${VERSION_CODE}) with $GRADLE_BIN"
(cd "$ANDROID_DIR" && "$GRADLE_BIN" assembleDebug --no-daemon)

echo "==> Signing APK with v1 + v2 + v3 (--min-sdk-version 21) for HarmonyOS/Huawei compatibility"
"$APKSIGNER" sign \
  --ks "$KEYSTORE" \
  --ks-pass pass:android \
  --key-pass pass:android \
  --ks-key-alias androiddebugkey \
  --min-sdk-version 21 \
  --v1-signing-enabled true \
  --v2-signing-enabled true \
  --v3-signing-enabled true \
  --out "$APK_OUT" \
  "$ANDROID_DIR/app/build/outputs/apk/debug/app-debug.apk"

echo "==> Verifying v1 + v2 + v3 signatures and META-INF JAR cert"
VERIFY_OUT="$("$APKSIGNER" verify --verbose --min-sdk-version 21 "$APK_OUT")"
echo "$VERIFY_OUT" | sed -n '1,6p'
grep -q "Verified using v1 scheme (JAR signing): true" <<< "$VERIFY_OUT"
grep -q "Verified using v2 scheme (APK Signature Scheme v2): true" <<< "$VERIFY_OUT"
grep -q "Verified using v3 scheme (APK Signature Scheme v3): true" <<< "$VERIFY_OUT"
UNZIP_OUT="$(unzip -l "$APK_OUT")"
grep -q -E "META-INF/.*\.RSA" <<< "$UNZIP_OUT"

APK_SHA256="$(shasum -a 256 "$APK_OUT" | awk '{print $1}')"
APK_SIZE="$(stat -f%z "$APK_OUT")"
MAC_ZIP="$(ls -1 "$OUT_DIR"/HumanAgent-macOS-*.zip 2>/dev/null | sort -V | tail -n 1 | xargs -I{} basename {} || echo "HumanAgent-macOS-0.2.2.zip")"
cat > "$OUT_DIR/latest.json" <<EOF
{
  "versionCode": ${VERSION_CODE},
  "versionName": "${VERSION_NAME}",
  "apkUrl": "humanagent-${VERSION_NAME}.apk",
  "sha256": "${APK_SHA256}",
  "size": ${APK_SIZE},
  "macZipUrl": "${MAC_ZIP}",
  "notes": "${NOTES}"
}
EOF

echo "==> Published $APK_OUT (size=${APK_SIZE}, sha256=${APK_SHA256}) and updated $OUT_DIR/latest.json"
