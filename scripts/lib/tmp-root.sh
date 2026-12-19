#!/usr/bin/env bash
# Single owner for temporary-directory placement in project scripts.
#
# Policy
#   Every temporary artifact produced by scripts/ must live on the `extension`
#   volume (default mount: /Volumes/extension). The home-system temp area
#   (/tmp, /private/tmp, $TMPDIR, which all resolve to /System/Volumes/Data) is
#   never used by these scripts.
#
#   The root is validated against the *mounting volume*, not merely against
#   "directory exists". A root that fails validation is a hard error with a
#   non-zero exit status. There is deliberately no fallback: silently landing a
#   multi-gigabyte deploy bundle on the system volume is the defect this entry
#   point exists to prevent.
#
# Resolution order
#   1. $HA_TMP_ROOT, when set and non-empty.
#   2. $TMPDIR, when $HA_TMP_PREFER_TMPDIR=1 and $TMPDIR is set and non-empty.
#   3. $HA_TMP_DEFAULT_ROOT, which defaults to $HA_TMP_MOUNT/tmp/humanagent.
#
#   Consumers that must honour a caller-supplied $TMPDIR (the wt-* worktree
#   tools) set HA_TMP_PREFER_TMPDIR=1 before sourcing this file. Consumers that
#   do not (scripts/ tooling) leave it at 0 and never read $TMPDIR.
#
#   $HA_TMP_DEFAULT_ROOT may be preset by a consumer to pin its own subroot on
#   the same mount (the wt-* tools use /Volumes/extension/tmp/wt). Presetting it
#   does not replace the validation below; it only moves the default.
#
# Worktree parent directory (same owner, second root)
#   New Git worktrees land under ha_worktree_root/<project>/. Resolution order
#   1. $HA_WORKTREE_ROOT, when set and non-empty.
#   2. $APPSDK_PLAYGROUND_ROOT, when set and non-empty (legacy alias).
#   3. $HA_WORKTREE_DEFAULT_ROOT, which defaults to $HA_TMP_MOUNT/worktrees.
#
#   $TMPDIR takes no part in this resolution, and there is no fallback to
#   /Volumes/extension/playground, $HA_TMP_DEFAULT_ROOT or a system temp
#   directory: an unusable worktree root is a hard error. Validation is the same
#   volume check used for the temporary root.
#
# System temp area rule (applies to every origin above)
#   /tmp, /private/tmp, /var/folders and /private/var/folders are never a valid
#   temporary root. A $TMPDIR that resolves into that area is honoured only when
#   it is byte-identical to the inherited platform default
#   (getconf DARWIN_USER_TEMP_DIR): that value is the login session's ambient
#   setting, not a caller choice, so the default root is used. Every other
#   system-temp value is a hard error. Nothing ever relocates into that area.
#
#   An accepted root must satisfy all of:
#     - it resolves (after symlinks) onto $HA_TMP_MOUNT, and the device id read
#       from the root equals the device id read from $HA_TMP_MOUNT;
#     - it is creatable, and a real write probe inside it succeeds.
#
#   Result of a validated resolution is echoed on stdout as a canonical
#   (symlink-free) absolute path.
#
# Exit status
#   0  validated root echoed
#   78 (EX_CONFIG, overridable via $HA_TMP_EXIT_CODE)  validation failed
#
# Consumers must use ha_tmp_root / ha_worktree_root / ha_mktemp_dir /
# ha_mktemp_file. Do not call mktemp with an explicit temp path anywhere else
# in scripts/, and do not write a second worktree-location default anywhere
# else in the tools.
#
# Note for BSD mktemp (macOS): the XXXXXX run must be the LAST characters of the
# template, otherwise mktemp does not substitute it and silently returns the
# literal name. Helpers here therefore never append a suffix after XXXXXX.

HA_TMP_MOUNT="${HA_TMP_MOUNT:-/Volumes/extension}"
HA_TMP_DEFAULT_ROOT="${HA_TMP_DEFAULT_ROOT:-${HA_TMP_MOUNT}/tmp/humanagent}"
HA_TMP_EXIT_CODE="${HA_TMP_EXIT_CODE:-78}"
HA_TMP_PREFER_TMPDIR="${HA_TMP_PREFER_TMPDIR:-0}"

# Default parent of newly created Git worktrees: <mount>/worktrees, so a new
# task tree lands on <mount>/worktrees/<project>/. This is the only place the
# worktree-location default is written down; the wt-* tools read it through
# ha_worktree_root and carry no constant of their own.
HA_WORKTREE_DEFAULT_ROOT="${HA_WORKTREE_DEFAULT_ROOT:-${HA_TMP_MOUNT}/worktrees}"

# Print a diagnostic and return non-zero. Never exits: callers decide.
_ha_tmp_fail() {
  printf 'ha-tmp-root: %s\n' "$*" >&2
  return 1
}

# Device id of a path. macOS stat uses -f, GNU coreutils uses -c.
# A probe that cannot read the device id on either platform is a hard error,
# never an assumed value.
_ha_tmp_dev_of() {
  local path="$1" dev
  if dev="$(stat -f '%d' "$path" 2>/dev/null)" && [[ -n "$dev" ]]; then
    printf '%s\n' "$dev"
    return 0
  fi
  if dev="$(stat -c '%d' "$path" 2>/dev/null)" && [[ -n "$dev" ]]; then
    printf '%s\n' "$dev"
    return 0
  fi
  _ha_tmp_fail "cannot read device id of ${path} (stat -f and stat -c both failed)"
}

# Mount point backing a path, per POSIX df -P. Trailing fields of the data row
# are the mount point, which may itself contain spaces.
_ha_tmp_mount_of() {
  local path="$1" mp
  if ! mp="$(df -P "$path" 2>/dev/null | awk 'NR > 1 { sub(/^[^ ]+ +[0-9]+ +[0-9]+ +[0-9]+ +[0-9]+% +/, ""); print; exit }')"; then
    _ha_tmp_fail "cannot determine mount point of ${path} (df -P failed)"
    return 1
  fi
  if [[ -z "$mp" ]]; then
    _ha_tmp_fail "cannot determine mount point of ${path} (df -P returned no data row)"
    return 1
  fi
  printf '%s\n' "$mp"
}

# Nearest existing ancestor of a (possibly not yet created) path.
_ha_tmp_existing_ancestor() {
  local p="$1" parent
  while [[ ! -e "$p" ]]; do
    parent="$(dirname "$p")"
    if [[ "$parent" == "$p" ]]; then
      break
    fi
    p="$parent"
  done
  printf '%s\n' "$p"
}

# Canonical, symlink-free absolute form of an existing directory.
_ha_tmp_canonical() {
  local dir="$1"
  ( cd "$dir" && pwd -P )
}

# Validate that $1 sits on the extension volume.
_ha_tmp_assert_on_volume() {
  local path="$1" probe dev_here dev_mount mount_here

  probe="$(_ha_tmp_existing_ancestor "$path")" || return 1

  mount_here="$(_ha_tmp_mount_of "$probe")" || return 1
  if [[ "$mount_here" != "$HA_TMP_MOUNT" ]]; then
    _ha_tmp_fail "refusing ${path}: nearest existing ancestor ${probe} is mounted from ${mount_here}, expected ${HA_TMP_MOUNT}"
    return 1
  fi

  dev_here="$(_ha_tmp_dev_of "$probe")" || return 1
  dev_mount="$(_ha_tmp_dev_of "$HA_TMP_MOUNT")" || return 1
  if [[ "$dev_here" != "$dev_mount" ]]; then
    _ha_tmp_fail "refusing ${path}: device id ${dev_here} differs from ${HA_TMP_MOUNT} device id ${dev_mount}"
    return 1
  fi

  return 0
}

# True when the absolute path sits in a system temp area. Matched on the
# lexical form so that a value is judged before any symlink resolution happens.
_ha_tmp_is_system_temp() {
  case "$1" in
    /tmp|/tmp/*|/private/tmp|/private/tmp/*) return 0 ;;
    /var/folders|/var/folders/*|/private/var/folders|/private/var/folders/*) return 0 ;;
  esac
  return 1
}

# Canonical form of the inherited platform temp default, used to tell the
# ambient login-session setting apart from a deliberate caller choice. Empty
# when the platform cannot report one.
_ha_tmp_platform_default() {
  local raw
  raw="$(getconf DARWIN_USER_TEMP_DIR 2>/dev/null)" || raw=""
  [[ -n "$raw" ]] || return 0
  ( cd "$raw" 2>/dev/null && pwd -P ) 2>/dev/null || printf '%s\n' "$raw"
}

# Shared validator for every volume-pinned root (temporary root, worktree root).
# $1 lexical root, $2 label used in diagnostics. Echoes the canonical root;
# returns non-zero with stderr diagnostics when the root is unusable. Never
# falls back anywhere. The lexical system-temp rejection is made by each caller
# before this call, so that each root keeps its own wording.
_ha_tmp_validate_volume_root() {
  local root="$1" what="$2" ancestor mount_here probe_dir

  if [[ -z "$root" ]]; then
    _ha_tmp_fail "${what} is empty"
    return 1
  fi
  if [[ "$root" != /* ]]; then
    _ha_tmp_fail "${what} must be an absolute path, got ${root}"
    return 1
  fi

  if [[ -e "$root" && ! -d "$root" ]]; then
    _ha_tmp_fail "refusing ${what} ${root}: it exists and is not a directory"
    return 1
  fi

  # Validate the volume before creating anything, using the nearest existing
  # ancestor so that a missing root directory is reported as "wrong volume"
  # rather than being silently created on the system disk.
  _ha_tmp_assert_on_volume "$root" || return 1

  if [[ ! -d "$root" ]]; then
    if ! mkdir -p "$root" 2>/dev/null; then
      _ha_tmp_fail "cannot create ${what} ${root}"
      return 1
    fi
  fi

  # Re-check now that the directory itself exists on the pinned volume.
  _ha_tmp_assert_on_volume "$root" || return 1
  mount_here="$(_ha_tmp_mount_of "$root")" || return 1
  if [[ "$mount_here" != "$HA_TMP_MOUNT" ]]; then
    _ha_tmp_fail "refusing ${root}: mounted from ${mount_here}, expected ${HA_TMP_MOUNT}"
    return 1
  fi

  # Real write probe. A permission bit check alone does not prove the volume is
  # writable (read-only remount, full disk, ACL).
  if ! probe_dir="$(mktemp -d "${root}/.ha-write-probe-XXXXXX" 2>/dev/null)"; then
    _ha_tmp_fail "${what} ${root} is not writable"
    return 1
  fi
  rm -rf "$probe_dir" || _ha_tmp_fail "cannot remove write probe ${probe_dir}" || return 1

  ancestor="$(_ha_tmp_canonical "$root")" || return 1
  # Defence in depth: the mount check above already pins the root to
  # $HA_TMP_MOUNT, but a symlink could still have carried the lexical form
  # elsewhere. Reject the resolved form explicitly.
  if _ha_tmp_is_system_temp "$ancestor"; then
    _ha_tmp_fail "refusing ${root}: resolves to system temp path ${ancestor}"
    return 1
  fi
  printf '%s\n' "$ancestor"
}

# Echo the validated temporary root. Returns non-zero with stderr diagnostics
# when the root is unusable. Never falls back to a system temp directory.
ha_tmp_root() {
  local root platform_default

  if [[ -n "${HA_TMP_ROOT:-}" ]]; then
    root="$HA_TMP_ROOT"
  elif [[ "$HA_TMP_PREFER_TMPDIR" == 1 && -n "${TMPDIR:-}" ]]; then
    # Caller-supplied TMPDIR wins over the default root, but only after the
    # system-temp-area rule below has rejected the ambient setting.
    root="${TMPDIR%/}"
    [[ -n "$root" ]] || root="/"
  else
    root="$HA_TMP_DEFAULT_ROOT"
  fi

  if [[ -z "$root" ]]; then
    _ha_tmp_fail "temporary root is empty"
    return 1
  fi
  if [[ "$root" != /* ]]; then
    _ha_tmp_fail "temporary root must be an absolute path, got ${root}"
    return 1
  fi

  # The system temp area is never a valid temporary root. An explicit TMPDIR
  # pointing there is a hard error; the inherited platform default is treated
  # as ambient and the default root is used instead. Nothing is ever written
  # to the system temp area by this entry point.
  #
  # The comparison is made on canonical forms: macOS reports the login default
  # as /var/folders/... while $TMPDIR carries the same path, so a lexical
  # compare would misread the ambient setting as a caller choice.
  if _ha_tmp_is_system_temp "$root"; then
    platform_default="$(_ha_tmp_platform_default)"
    if [[ -z "${HA_TMP_ROOT:-}" ]] && [[ -n "$platform_default" ]]; then
      if [[ "$(_ha_tmp_canonical "$root" 2>/dev/null || printf '%s' "$root")" == "$platform_default" ]]; then
        root="$HA_TMP_DEFAULT_ROOT"
      fi
    fi
  fi

  if _ha_tmp_is_system_temp "$root"; then
    _ha_tmp_fail "refusing system temp root ${root}; set HA_TMP_ROOT (or TMPDIR) to a directory on ${HA_TMP_MOUNT}"
    return 1
  fi

  _ha_tmp_validate_volume_root "$root" "temporary root"
}

# Echo the validated parent directory for newly created Git worktrees: the
# directory that holds <project>/. Same volume rule and same hard-failure rule
# as the temporary root, but with its own resolution order and no TMPDIR term.
#
# Resolution order
#   1. $HA_WORKTREE_ROOT, when set and non-empty          (caller override)
#   2. $APPSDK_PLAYGROUND_ROOT, when set and non-empty    (legacy alias)
#   3. $HA_WORKTREE_DEFAULT_ROOT = <mount>/worktrees      (default)
#
# There is no /tmp, $TMPDIR or /var/folders term and no fallback to a legacy
# location: an unusable root is a hard error.
ha_worktree_root() {
  local root

  if [[ -n "${HA_WORKTREE_ROOT:-}" ]]; then
    root="${HA_WORKTREE_ROOT%/}"
  elif [[ -n "${APPSDK_PLAYGROUND_ROOT:-}" ]]; then
    root="${APPSDK_PLAYGROUND_ROOT%/}"
  else
    root="$HA_WORKTREE_DEFAULT_ROOT"
  fi
  [[ -n "$root" ]] || root="/"

  # Same system temp area rule as the temporary root, and never a fallback.
  if _ha_tmp_is_system_temp "$root"; then
    _ha_tmp_fail "refusing system temp worktree root ${root}; set HA_WORKTREE_ROOT to a directory on ${HA_TMP_MOUNT}"
    return 1
  fi

  _ha_tmp_validate_volume_root "$root" "worktree root"
}

# Echo a validated temporary root or terminate the process with
# $HA_TMP_EXIT_CODE. Intended for use inside command substitution; on failure
# the substitution is empty and the caller aborts because the subshell exited
# non-zero under `set -e`.
ha_tmp_root_or_die() {
  local root
  if ! root="$(ha_tmp_root)"; then
    exit "$HA_TMP_EXIT_CODE"
  fi
  printf '%s\n' "$root"
}

# Same contract as ha_tmp_root_or_die, for the worktree parent directory.
ha_worktree_root_or_die() {
  local root
  if ! root="$(ha_worktree_root)"; then
    exit "$HA_TMP_EXIT_CODE"
  fi
  printf '%s\n' "$root"
}

# ha_mktemp_dir <prefix>            -> new directory under the validated root
# ha_mktemp_file <prefix>           -> new empty file under the validated root
# Both terminate with $HA_TMP_EXIT_CODE when the root is unusable.
ha_mktemp_dir() {
  local prefix="${1:?ha_mktemp_dir requires a prefix}" root path
  root="$(ha_tmp_root_or_die)" || exit "$HA_TMP_EXIT_CODE"
  if ! path="$(mktemp -d "${root}/${prefix}-XXXXXX" 2>/dev/null)"; then
    _ha_tmp_fail "cannot create temporary directory under ${root}" || true
    exit "$HA_TMP_EXIT_CODE"
  fi
  printf '%s\n' "$path"
}

ha_mktemp_file() {
  local prefix="${1:?ha_mktemp_file requires a prefix}" root path
  root="$(ha_tmp_root_or_die)" || exit "$HA_TMP_EXIT_CODE"
  if ! path="$(mktemp "${root}/${prefix}-XXXXXX" 2>/dev/null)"; then
    _ha_tmp_fail "cannot create temporary file under ${root}" || true
    exit "$HA_TMP_EXIT_CODE"
  fi
  printf '%s\n' "$path"
}
