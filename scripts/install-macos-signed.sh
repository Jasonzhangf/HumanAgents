#!/usr/bin/env bash
set -euo pipefail

# Single fixed build + Apple-certificate sign + verify + install/stage workflow
# for HumanAgent on macOS. Strictly forbids ad-hoc ('-') code signing.
#
# Usage:
#   ./scripts/install-macos-signed.sh [--target all|mac-app|cua|daemon-ota] [--identity <id>] [--keychain <path>]

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
# shellcheck source=lib/macos-codesign.sh
. "$REPO_ROOT/scripts/lib/macos-codesign.sh"

TARGET="all"
IDENTITY="${HUMANAGENT_MAC_SIGN_IDENTITY:-}"
KEYCHAIN="$(ha_default_macos_keychain)"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --target)
      TARGET="${2:-}"
      shift 2
      ;;
    --identity)
      IDENTITY="${2:-}"
      shift 2
      ;;
    --keychain)
      KEYCHAIN="${2:-}"
      shift 2
      ;;
    -h|--help)
      echo "Usage: $0 [--target all|mac-app|cua|daemon-ota] [--identity <sha1-or-name>] [--keychain <path>]"
      exit 0
      ;;
    *)
      echo "error: unknown option: $1" >&2
      exit 1
      ;;
  esac
done

case "$TARGET" in
  all|mac-app|cua|daemon-ota) ;;
  *)
    echo "error: invalid --target '$TARGET' (expected: all, mac-app, cua, daemon-ota)" >&2
    exit 1
    ;;
esac

# Fail fast BEFORE any compilation if ad-hoc ('-') or no valid cert is provided.
SIGN_ID="$(ha_resolve_macos_sign_identity "$IDENTITY" "$KEYCHAIN")"
echo "==> Resolved non-ad-hoc macOS signing identity: $SIGN_ID"

verify_installed_bundle() {
  local bundle="$1"
  echo "==> Verifying signed bundle: $bundle"
  /usr/bin/codesign --verify --deep --strict "$bundle"
  local dv_out
  dv_out="$(/usr/bin/codesign -dv --verbose=4 "$bundle" 2>&1)"
  if printf '%s\n' "$dv_out" | grep -qi "Signature=adhoc"; then
    echo "error: bundle is ad-hoc signed: $bundle" >&2
    exit 1
  fi
  if ! printf '%s\n' "$dv_out" | grep -qi "Authority="; then
    echo "error: bundle lacks Authority= certificate chain: $bundle" >&2
    exit 1
  fi
  printf '%s\n' "$dv_out" | grep -E "Identifier=|Authority=|TeamIdentifier=|Signature="
}

if [[ "$TARGET" == "all" || "$TARGET" == "mac-app" ]]; then
  echo "==> Building, signing, and installing native macOS app (/Applications/HumanAgent.app)"
  HUMANAGENT_MAC_SIGN_IDENTITY="$SIGN_ID" \
    HUMANAGENT_MAC_KEYCHAIN="$KEYCHAIN" \
    "$REPO_ROOT/clients/macos/scripts/install-mac.sh"
  verify_installed_bundle "${HUMANAGENT_MAC_INSTALL_DIR:-/Applications}/HumanAgent.app"
fi

if [[ "$TARGET" == "all" || "$TARGET" == "cua" ]]; then
  echo "==> Building, signing, and installing HumanAgent CUA.app"
  cua_args=(--identity "$SIGN_ID")
  if [[ -n "$KEYCHAIN" ]]; then
    cua_args+=(--keychain "$KEYCHAIN")
  fi
  "$REPO_ROOT/scripts/build-cua-app.sh" "${cua_args[@]}"
  verify_installed_bundle "${HA_CUA_HOME:-$HOME/.humanagent/cua}/app/HumanAgent CUA.app"
fi

if [[ "$TARGET" == "all" || "$TARGET" == "daemon-ota" ]]; then
  echo "==> Building and staging signed-capable daemon OTA release (no violent restart)"
  "$REPO_ROOT/scripts/stage-ota-release.sh"
fi

echo "==> Fixed macOS signed workflow completed for target=$TARGET."
