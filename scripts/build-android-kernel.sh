#!/usr/bin/env bash
set -euo pipefail

# Cross-compiles `humanagent-rs` (crates/ha-server) for Android arm64-v8a (`aarch64-linux-android`)
# and stages it as `clients/android/app/src/main/jniLibs/arm64-v8a/libhumanagent_kernel.so`
# so Android packages it into `nativeLibraryDir` (compatible with Android 10+ W^X SELinux rules
# when `android:extractNativeLibs="true"` / `useLegacyPackaging = true` is enabled).
#
# Note on features & allocator:
# - `ha-server` has no `wasm-jit` / `wasmtime` / `cranelift` feature enabled, so default features
#   compile directly without disabling any crate features.
# - `mimalloc` (`libmimalloc-sys`) is cross-compiled and linked with NDK 28 API 26 clang; if a
#   future NDK upgrade breaks Bionic linking, guard `#[global_allocator]` in
#   `crates/ha-server/src/main.rs` with `#[cfg(not(target_os = "android"))]`.

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
TARGET="aarch64-linux-android"
API_LEVEL="${HA_ANDROID_API_LEVEL:-26}"
CARGO_PROFILE="${HA_ANDROID_KERNEL_PROFILE:-release}"
STAGE_PATH="$ROOT_DIR/clients/android/app/src/main/jniLibs/arm64-v8a/libhumanagent_kernel.so"

resolve_ndk_dir() {
  for candidate in "${ANDROID_NDK_HOME:-}" "${ANDROID_NDK_ROOT:-}" "$HOME/Library/Android/sdk/ndk/28.2.13676358"; do
    if [ -n "$candidate" ] && [ -d "$candidate/toolchains/llvm/prebuilt" ]; then
      echo "$candidate"
      return 0
    fi
  done
  local found
  found="$(find "$HOME/Library/Android/sdk/ndk" -maxdepth 1 -mindepth 1 -type d 2>/dev/null | sort -V | tail -n 1 || true)"
  if [ -n "$found" ] && [ -d "$found/toolchains/llvm/prebuilt" ]; then
    echo "$found"
    return 0
  fi
  echo "ERROR: Android NDK not found. Set ANDROID_NDK_HOME (expected NDK 28+)." >&2
  return 1
}

NDK_DIR="$(resolve_ndk_dir)"
PREBUILT_DIR="$(find "$NDK_DIR/toolchains/llvm/prebuilt" -maxdepth 1 -mindepth 1 -type d | head -n 1)"
BIN_DIR="$PREBUILT_DIR/bin"
CLANG="$BIN_DIR/${TARGET}${API_LEVEL}-clang"
CLANGXX="$BIN_DIR/${TARGET}${API_LEVEL}-clang++"
AR_BIN="$BIN_DIR/llvm-ar"

if [ ! -x "$CLANG" ]; then
  echo "ERROR: Expected NDK clang wrapper not found or not executable: $CLANG" >&2
  exit 1
fi

echo "==> Building humanagent-rs for $TARGET (NDK=$NDK_DIR, API=$API_LEVEL, profile=$CARGO_PROFILE)"
(
  cd "$ROOT_DIR"
  CC_aarch64_linux_android="$CLANG" \
  CXX_aarch64_linux_android="$CLANGXX" \
  AR_aarch64_linux_android="$AR_BIN" \
  CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$CLANG" \
  cargo build -p ha-server --bin humanagent-rs --target "$TARGET" --profile "$CARGO_PROFILE"
)

TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT_DIR/target}"
BUILT_BIN="$TARGET_DIR/$TARGET/$CARGO_PROFILE/humanagent-rs"
if [ ! -f "$BUILT_BIN" ]; then
  echo "ERROR: Expected built binary missing: $BUILT_BIN" >&2
  exit 1
fi

mkdir -p "$(dirname "$STAGE_PATH")"
cp -f "$BUILT_BIN" "$STAGE_PATH"
chmod 0755 "$STAGE_PATH"

FILE_OUT="$(file "$STAGE_PATH")"
echo "==> Staged kernel binary:"
echo "    $FILE_OUT"
ls -lh "$STAGE_PATH"

if ! grep -qiE "ELF 64-bit.*ARM aarch64" <<< "$FILE_OUT"; then
  echo "ERROR: Staged binary is not an ELF 64-bit ARM aarch64 executable!" >&2
  exit 1
fi
