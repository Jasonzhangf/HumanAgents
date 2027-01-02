#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")" && pwd)"
DIST="${ROOT}/dist"
if [[ -d "/Volumes/extension/tmp/humanagent" && -w "/Volumes/extension/tmp/humanagent" ]]; then
  BUILD_TMP="/Volumes/extension/tmp/humanagent/wasm-chips-build-$$"
else
  BUILD_TMP="${TMPDIR:-/tmp}/wasm-chips-build-$$"
fi
mkdir -p "${DIST}" "${BUILD_TMP}"
trap 'rm -rf "${BUILD_TMP}"' EXIT

if [[ -x "${HOME}/.rustup/toolchains/stable-aarch64-apple-darwin/bin/rustc" ]]; then
  RUSTC_BIN="${HOME}/.rustup/toolchains/stable-aarch64-apple-darwin/bin/rustc"
else
  RUSTC_BIN="rustc"
fi

COMMON_RLIB="${BUILD_TMP}/libwasm_chip_common.rlib"
"${RUSTC_BIN}" \
  --target wasm32-unknown-unknown \
  --crate-type rlib \
  --crate-name wasm_chip_common \
  --edition 2021 \
  -C opt-level=z \
  -C panic=abort \
  -o "${COMMON_RLIB}" \
  "${ROOT}/wasm-chip-common/src/lib.rs"

build_chip() {
  local name="$1"
  local src="${ROOT}/${name}/src/lib.rs"
  local out="${DIST}/${name//-/_}.wasm"
  "${RUSTC_BIN}" \
    --target wasm32-unknown-unknown \
    --crate-type cdylib \
    --edition 2021 \
    -C opt-level=z \
    -C lto=yes \
    -C panic=abort \
    --extern "wasm_chip_common=${COMMON_RLIB}" \
    -o "${out}" \
    "${src}"
  echo "[wasm-chips] built ${out}"
}

build_chip "wasm-chip-v1"
build_chip "wasm-chip-v2-faulty"
build_chip "wasm-chip-legacy"
