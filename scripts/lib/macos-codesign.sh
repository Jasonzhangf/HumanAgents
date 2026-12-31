#!/usr/bin/env bash
# Shared macOS code signing helper for HumanAgent apps and helpers.
# Enforces a real Keychain certificate identity and strictly forbids ad-hoc ('-').

ha_default_macos_keychain() {
  local candidate="${HUMANAGENT_MAC_KEYCHAIN:-$HOME/Library/Keychains/login.keychain-db}"
  if [[ -f "$candidate" ]]; then
    echo "$candidate"
  fi
}

ha_resolve_macos_sign_identity() {
  local explicit="${1:-}"
  local keychain="${2:-}"
  if [[ -z "$keychain" ]]; then
    keychain="$(ha_default_macos_keychain)"
  fi

  local trimmed
  trimmed="$(printf '%s' "$explicit" | sed -E 's/^[[:space:]]+//; s/[[:space:]]+$//')"
  if [[ -n "$trimmed" ]]; then
    local lower
    lower="$(printf '%s' "$trimmed" | tr '[:upper:]' '[:lower:]')"
    case "$lower" in
      -|adhoc|ad-hoc)
        echo "error: ad-hoc ('-') code signing is forbidden for HumanAgent; use a real Apple Development / Developer ID certificate." >&2
        return 1
        ;;
    esac
    echo "$trimmed"
    return 0
  fi

  if [[ "$(uname -s)" != "Darwin" ]]; then
    echo "error: macOS codesign identity auto-discovery requires Darwin (set HUMANAGENT_MAC_SIGN_IDENTITY explicitly)." >&2
    return 1
  fi

  local sec_args=(find-identity -v -p codesigning)
  if [[ -n "$keychain" && -f "$keychain" ]]; then
    sec_args+=("$keychain")
  fi
  local listing
  listing="$(/usr/bin/security "${sec_args[@]}" 2>/dev/null || true)"
  if [[ -z "$listing" ]]; then
    listing="$(/usr/bin/security find-identity -v -p codesigning 2>/dev/null || true)"
  fi

  local chosen
  chosen="$(printf '%s\n' "$listing" | python3 -c '
import re, sys

PRIORITIES = [
    ("Developer ID Application:", 1),
    ("Apple Development:", 2),
    ("Mac Developer:", 3),
    ("Apple Distribution:", 4),
]

best = None
for line in sys.stdin:
    s = line.strip()
    if "CSSMERR_" in s or "REVOKED" in s:
        continue
    m = re.match(r"^\d+\)\s+([0-9A-Fa-f]{40})\s+\"([^\"]+)\"", s)
    if not m:
        continue
    sha1, label = m.group(1).upper(), m.group(2).strip()
    if not label:
        continue
    prio = 9
    for prefix, p in PRIORITIES:
        if label.startswith(prefix):
            prio = p
            break
    if best is None or prio < best[0]:
        best = (prio, sha1)

if best is not None:
    print(best[1])
')"

  if [[ -z "$chosen" ]]; then
    echo "error: no valid non-ad-hoc macOS code signing identity found in keychain (install Apple Development / Developer ID Application or set HUMANAGENT_MAC_SIGN_IDENTITY)." >&2
    return 1
  fi
  echo "$chosen"
}

ha_codesign_macos_app() {
  local app_path="$1"
  local bundle_id="$2"
  local explicit_identity="${3:-}"
  local keychain="${4:-}"
  local entitlements_path="${5:-}"
  if [[ -z "$keychain" ]]; then
    keychain="$(ha_default_macos_keychain)"
  fi

  local sign_id
  sign_id="$(ha_resolve_macos_sign_identity "$explicit_identity" "$keychain")"

  local args=(--force --deep --sign "$sign_id" --options runtime --timestamp=none --identifier "$bundle_id")
  if [[ -n "$entitlements_path" ]]; then
    args+=(--entitlements "$entitlements_path")
  fi
  if [[ -n "$keychain" && -f "$keychain" ]]; then
    args+=(--keychain "$keychain")
  fi

  /usr/bin/codesign "${args[@]}" "$app_path"
  /usr/bin/codesign --verify --deep --strict --verbose=2 "$app_path"

  local dv_out
  dv_out="$(/usr/bin/codesign -dv --verbose=2 "$app_path" 2>&1)"
  if printf '%s\n' "$dv_out" | grep -qi "Signature=adhoc"; then
    echo "error: verification failed — bundle ended up ad-hoc signed: $app_path" >&2
    return 1
  fi
  if ! printf '%s\n' "$dv_out" | grep -qi "Authority="; then
    echo "error: verification failed — missing Authority= certificate chain for: $app_path" >&2
    return 1
  fi
}

ha_codesign_macos_binary() {
  local bin_path="$1"
  local identifier="$2"
  local explicit_identity="${3:-}"
  local keychain="${4:-}"
  local entitlements_path="${5:-}"
  if [[ -z "$keychain" ]]; then
    keychain="$(ha_default_macos_keychain)"
  fi

  local sign_id
  sign_id="$(ha_resolve_macos_sign_identity "$explicit_identity" "$keychain")"

  local args=(--force --sign "$sign_id" --options runtime --timestamp=none --identifier "$identifier")
  if [[ -n "$entitlements_path" && -f "$entitlements_path" ]]; then
    args+=(--entitlements "$entitlements_path")
  fi
  if [[ -n "$keychain" && -f "$keychain" ]]; then
    args+=(--keychain "$keychain")
  fi

  /usr/bin/codesign "${args[@]}" "$bin_path"
  /usr/bin/codesign --verify --strict --verbose=2 "$bin_path"

  local dv_out
  dv_out="$(/usr/bin/codesign -dv --verbose=2 "$bin_path" 2>&1)"
  if printf '%s\n' "$dv_out" | grep -qi "Signature=adhoc"; then
    echo "error: verification failed — binary ended up ad-hoc signed: $bin_path" >&2
    return 1
  fi
  if ! printf '%s\n' "$dv_out" | grep -qi "Authority="; then
    echo "error: verification failed — missing Authority= certificate chain for: $bin_path" >&2
    return 1
  fi
}
