#!/usr/bin/env bash
set -euo pipefail

# Clean-room MIT staging script for HumanAgent Android bundled PRoot + Alpine Linux sandbox assets.
# Stages:
#   - clients/android/app/src/main/assets/sandbox/alpine-minirootfs.tar.gz (SHA-256 verified)
#   - clients/android/app/src/main/jniLibs/arm64-v8a/libproot.so (from Termux aarch64 package index)
#   - clients/android/app/src/main/jniLibs/arm64-v8a/libtalloc.so (if DT_NEEDED by libproot.so)
#   - clients/android/app/src/main/jniLibs/arm64-v8a/libproot-loader.so (if shipped in package)
#
# All temporary work stays strictly under /Volumes/extension/tmp/humanagent/.

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
ASSETS_DIR="$ROOT_DIR/clients/android/app/src/main/assets/sandbox"
JNILIBS_DIR="$ROOT_DIR/clients/android/app/src/main/jniLibs/arm64-v8a"
TMP_ROOT="/Volumes/extension/tmp/humanagent/sandbox-stage-$$"
CACHE_DIR="${HA_SANDBOX_CACHE_DIR:-/Volumes/extension/tmp/humanagent/sandbox-cache}"

ALPINE_BRANCH="${HA_ALPINE_BRANCH:-v3.21}"
ALPINE_VERSION="${HA_ALPINE_VERSION:-3.21.3}"
ALPINE_BASE="https://dl-cdn.alpinelinux.org/alpine/${ALPINE_BRANCH}/releases/aarch64"
ALPINE_TAR_NAME="alpine-minirootfs-${ALPINE_VERSION}-aarch64.tar.gz"
ALPINE_URL="${ALPINE_BASE}/${ALPINE_TAR_NAME}"
ALPINE_SHA_URL="${ALPINE_URL}.sha256"

TERMUX_BASE="https://packages.termux.dev/apt/termux-main"
TERMUX_INDEX_URL="${TERMUX_BASE}/dists/stable/main/binary-aarch64/Packages"

mkdir -p "$ASSETS_DIR" "$JNILIBS_DIR" "$TMP_ROOT" "$CACHE_DIR"
trap 'rm -rf "$TMP_ROOT"' EXIT

resolve_readelf() {
  local candidates=(
    "${ANDROID_NDK_HOME:-}/toolchains/llvm/prebuilt/darwin-x86_64/bin/llvm-readelf"
    "${ANDROID_NDK_HOME:-}/toolchains/llvm/prebuilt/linux-x86_64/bin/llvm-readelf"
    "$HOME/Library/Android/sdk/ndk/28.2.13676358/toolchains/llvm/prebuilt/darwin-x86_64/bin/llvm-readelf"
  )
  for c in "${candidates[@]}"; do
    if [ -n "$c" ] && [ -x "$c" ]; then
      echo "$c"
      return 0
    fi
  done
  local found
  found="$(find "$HOME/Library/Android/sdk/ndk" -type f -name llvm-readelf 2>/dev/null | sort -V | tail -n 1 || true)"
  if [ -n "$found" ] && [ -x "$found" ]; then
    echo "$found"
    return 0
  fi
  command -v readelf || command -v llvm-readelf || true
}

extract_deb() {
  local deb_file="$1"
  local out_dir="$2"
  mkdir -p "$out_dir"
  (
    cd "$out_dir"
    # Use bsdtar/python instead of macOS BSD ar (which chokes on trailing '/' in GNU ar headers).
    python3 - "$deb_file" <<'PY'
import sys
path = sys.argv[1]
with open(path, "rb") as f:
    magic = f.read(8)
    if magic != b"!<arch>\n":
        raise SystemExit(f"Not a valid ar archive: {path}")
    while True:
        hdr = f.read(60)
        if not hdr:
            break
        if len(hdr) < 60:
            raise SystemExit("Truncated ar header")
        name = hdr[0:16].decode("ascii", "replace").strip().rstrip("/")
        size = int(hdr[48:58].decode("ascii").strip())
        data = f.read(size)
        if size % 2 == 1:
            f.read(1)
        if name.startswith("data.tar"):
            with open(name, "wb") as out:
                out.write(data)
PY
    if [ -f data.tar.xz ]; then
      tar -xf data.tar.xz
    elif [ -f data.tar.gz ]; then
      tar -xzf data.tar.gz
    elif [ -f data.tar.zst ]; then
      zstd -dc data.tar.zst | tar -xf -
    else
      echo "ERROR: No data.tar.* found in $deb_file" >&2
      ls -la "$out_dir" >&2
      exit 1
    fi
  )
}

resolve_termux_pkg_relpath() {
  local index_file="$1"
  local pkg_name="$2"
  awk -v pkg="$pkg_name" '
    $0 == "Package: " pkg { in_pkg = 1; next }
    /^Package: / { in_pkg = 0 }
    in_pkg && /^Filename: / { print $2; exit }
  ' "$index_file"
}

resolve_termux_pkg_sha256() {
  local index_file="$1"
  local pkg_name="$2"
  awk -v pkg="$pkg_name" '
    $0 == "Package: " pkg { in_pkg = 1; next }
    /^Package: / { in_pkg = 0 }
    in_pkg && /^SHA256: / { print $2; exit }
  ' "$index_file"
}

verify_sha256() {
  local file_path="$1"
  local expected="$2"
  local actual
  actual="$(shasum -a 256 "$file_path" | awk '{print tolower($1)}')"
  expected="$(printf '%s' "$expected" | tr 'A-F' 'a-f' | awk '{print $1}')"
  if [ "$actual" != "$expected" ]; then
    echo "ERROR: SHA-256 mismatch for $file_path (expected=$expected actual=$actual)" >&2
    return 1
  fi
}

echo "==> [1/3] Staging Alpine ${ALPINE_VERSION} aarch64 minirootfs"
ROOTFS_CACHE="$CACHE_DIR/$ALPINE_TAR_NAME"
ROOTFS_SHA_CACHE="$CACHE_DIR/${ALPINE_TAR_NAME}.sha256"
# Use .tgz (paired with gradle noCompress += "tgz") because AGP aapt2 strips/gunzips .tar.gz assets.
ROOTFS_DEST="$ASSETS_DIR/alpine-minirootfs.tgz"
rm -f "$ASSETS_DIR/alpine-minirootfs.tar.gz"

if [ ! -s "$ROOTFS_SHA_CACHE" ]; then
  curl -fsSL --retry 3 --retry-delay 2 -o "$ROOTFS_SHA_CACHE" "$ALPINE_SHA_URL"
fi
EXPECTED_ALPINE_SHA="$(awk '{print $1}' "$ROOTFS_SHA_CACHE")"

if [ -s "$ROOTFS_DEST" ] && verify_sha256 "$ROOTFS_DEST" "$EXPECTED_ALPINE_SHA" 2>/dev/null; then
  echo "    reusing verified $ROOTFS_DEST"
elif [ -s "$ROOTFS_CACHE" ] && verify_sha256 "$ROOTFS_CACHE" "$EXPECTED_ALPINE_SHA" 2>/dev/null; then
  cp -f "$ROOTFS_CACHE" "$ROOTFS_DEST"
  echo "    copied verified cached rootfs -> $ROOTFS_DEST"
else
  curl -fsSL --retry 3 --retry-delay 2 -o "$ROOTFS_CACHE" "$ALPINE_URL"
  verify_sha256 "$ROOTFS_CACHE" "$EXPECTED_ALPINE_SHA"
  cp -f "$ROOTFS_CACHE" "$ROOTFS_DEST"
  echo "    downloaded & verified $ROOTFS_DEST"
fi

echo "==> [2/3] Resolving & extracting Termux aarch64 proot"
PACKAGES_INDEX="$TMP_ROOT/Packages"
curl -fsSL --retry 3 --retry-delay 2 -o "$PACKAGES_INDEX" "$TERMUX_INDEX_URL"

PROOT_REL="$(resolve_termux_pkg_relpath "$PACKAGES_INDEX" "proot")"
PROOT_SHA="$(resolve_termux_pkg_sha256 "$PACKAGES_INDEX" "proot")"
if [ -z "$PROOT_REL" ]; then
  echo "ERROR: Failed to resolve Termux package 'proot' from $TERMUX_INDEX_URL" >&2
  exit 1
fi
PROOT_DEB="$CACHE_DIR/$(basename "$PROOT_REL")"
if [ ! -s "$PROOT_DEB" ] || [ -n "$PROOT_SHA" ] && ! verify_sha256 "$PROOT_DEB" "$PROOT_SHA" 2>/dev/null; then
  curl -fsSL --retry 3 --retry-delay 2 -o "$PROOT_DEB" "${TERMUX_BASE}/${PROOT_REL}"
  if [ -n "$PROOT_SHA" ]; then
    verify_sha256 "$PROOT_DEB" "$PROOT_SHA"
  fi
fi

PROOT_EXTRACT="$TMP_ROOT/proot-extract"
extract_deb "$PROOT_DEB" "$PROOT_EXTRACT"
PROOT_BIN="$(find "$PROOT_EXTRACT" -path '*/bin/proot' -type f | head -n 1)"
if [ -z "$PROOT_BIN" ]; then
  echo "ERROR: Could not find bin/proot inside $PROOT_DEB" >&2
  exit 1
fi
cp -f "$PROOT_BIN" "$JNILIBS_DIR/libproot.so"
chmod 0755 "$JNILIBS_DIR/libproot.so"

LOADER_BIN="$(find "$PROOT_EXTRACT" -path '*/libexec/proot/loader' -type f | head -n 1 || true)"
if [ -n "$LOADER_BIN" ]; then
  cp -f "$LOADER_BIN" "$JNILIBS_DIR/libproot-loader.so"
  chmod 0755 "$JNILIBS_DIR/libproot-loader.so"
  echo "    staged libproot-loader.so"
fi

echo "==> [3/3] Inspecting DT_NEEDED dependencies & verifying ELF aarch64"
READELF_BIN="$(resolve_readelf)"
if [ -z "$READELF_BIN" ]; then
  echo "ERROR: Could not locate llvm-readelf/readelf to verify libproot.so dependencies" >&2
  exit 1
fi
NEEDED_OUT="$("$READELF_BIN" -d "$JNILIBS_DIR/libproot.so")"
echo "$NEEDED_OUT" | grep -E 'NEEDED' || true

if echo "$NEEDED_OUT" | grep -q 'libtalloc\.so'; then
  TALLOC_REL="$(resolve_termux_pkg_relpath "$PACKAGES_INDEX" "libtalloc")"
  TALLOC_SHA="$(resolve_termux_pkg_sha256 "$PACKAGES_INDEX" "libtalloc")"
  if [ -z "$TALLOC_REL" ]; then
    echo "ERROR: libproot.so requires libtalloc.so, but package 'libtalloc' was not found in index" >&2
    exit 1
  fi
  TALLOC_DEB="$CACHE_DIR/$(basename "$TALLOC_REL")"
  if [ ! -s "$TALLOC_DEB" ] || [ -n "$TALLOC_SHA" ] && ! verify_sha256 "$TALLOC_DEB" "$TALLOC_SHA" 2>/dev/null; then
    curl -fsSL --retry 3 --retry-delay 2 -o "$TALLOC_DEB" "${TERMUX_BASE}/${TALLOC_REL}"
    if [ -n "$TALLOC_SHA" ]; then
      verify_sha256 "$TALLOC_DEB" "$TALLOC_SHA"
    fi
  fi
  TALLOC_EXTRACT="$TMP_ROOT/talloc-extract"
  extract_deb "$TALLOC_DEB" "$TALLOC_EXTRACT"
  TALLOC_SO="$(find "$TALLOC_EXTRACT" -name 'libtalloc.so*' \( -type f -o -type l \) | sort | while read -r cand; do
    if [ -f "$cand" ] && [ ! -L "$cand" ]; then
      echo "$cand"
      break
    fi
  done)"
  if [ -z "$TALLOC_SO" ]; then
    echo "ERROR: Could not find libtalloc.so binary inside $TALLOC_DEB" >&2
    exit 1
  fi
  cp -f "$TALLOC_SO" "$JNILIBS_DIR/libtalloc.so"
  chmod 0755 "$JNILIBS_DIR/libtalloc.so"
  echo "    staged libtalloc.so (from $(basename "$TALLOC_REL"))"
fi

if echo "$NEEDED_OUT" | grep -q 'libandroid-shmem\.so'; then
  SHMEM_REL="$(resolve_termux_pkg_relpath "$PACKAGES_INDEX" "libandroid-shmem")"
  SHMEM_SHA="$(resolve_termux_pkg_sha256 "$PACKAGES_INDEX" "libandroid-shmem")"
  if [ -z "$SHMEM_REL" ]; then
    echo "ERROR: libproot.so requires libandroid-shmem.so, but package 'libandroid-shmem' was not found in index" >&2
    exit 1
  fi
  SHMEM_DEB="$CACHE_DIR/$(basename "$SHMEM_REL")"
  if [ ! -s "$SHMEM_DEB" ] || [ -n "$SHMEM_SHA" ] && ! verify_sha256 "$SHMEM_DEB" "$SHMEM_SHA" 2>/dev/null; then
    curl -fsSL --retry 3 --retry-delay 2 -o "$SHMEM_DEB" "${TERMUX_BASE}/${SHMEM_REL}"
    if [ -n "$SHMEM_SHA" ]; then
      verify_sha256 "$SHMEM_DEB" "$SHMEM_SHA"
    fi
  fi
  SHMEM_EXTRACT="$TMP_ROOT/shmem-extract"
  extract_deb "$SHMEM_DEB" "$SHMEM_EXTRACT"
  SHMEM_SO="$(find "$SHMEM_EXTRACT" -name 'libandroid-shmem.so' -type f | head -n 1)"
  if [ -z "$SHMEM_SO" ]; then
    echo "ERROR: Could not find libandroid-shmem.so inside $SHMEM_DEB" >&2
    exit 1
  fi
  cp -f "$SHMEM_SO" "$JNILIBS_DIR/libandroid-shmem.so"
  chmod 0755 "$JNILIBS_DIR/libandroid-shmem.so"
  echo "    staged libandroid-shmem.so (from $(basename "$SHMEM_REL"))"
fi

# Verify ELF aarch64 architecture for all staged native binaries
for bin in "$JNILIBS_DIR/libproot.so" "$JNILIBS_DIR/libtalloc.so" "$JNILIBS_DIR/libandroid-shmem.so" "$JNILIBS_DIR/libproot-loader.so"; do
  if [ -f "$bin" ]; then
    desc="$(file "$bin")"
    echo "    $desc"
    if ! echo "$desc" | grep -q 'ARM aarch64'; then
      echo "ERROR: $bin is not ARM aarch64 ELF: $desc" >&2
      exit 1
    fi
    if [ "$(basename "$bin")" != "libproot-loader.so" ]; then
      echo "    deps($(basename "$bin")): $("$READELF_BIN" -d "$bin" | awk '/NEEDED/ {print $NF}' | tr '\n' ' ')"
    fi
  fi
done

echo "==> Sandbox assets staged:"
ls -lh "$ASSETS_DIR/alpine-minirootfs.tgz" "$JNILIBS_DIR"
