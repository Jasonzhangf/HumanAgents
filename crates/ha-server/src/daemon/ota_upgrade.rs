use super::unix_now_string;
use super::service_install::SYSTEMD_SERVICE;
use ha_operators::ota_op::{
    evaluate_lkg_promotion, insert_lkg_backup_bounded, select_disaster_recovery_target,
    DisasterRollbackState, LkgBackupEntry, NetworkTransportKind, PendingReleaseEntry,
    LKG_MAX_BACKUPS,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

pub(super) fn linux_is_root() -> bool {
    cfg!(target_os = "linux") && current_uid() == "0"
}
use pipeline_runtime::operators::parse_gate;

pub fn linux_service_path() -> PathBuf {
    if linux_is_root() {
        PathBuf::from("/etc/systemd/system").join(SYSTEMD_SERVICE)
    } else {
        super::home_dir()
            .join(".config")
            .join("systemd")
            .join("user")
            .join(SYSTEMD_SERVICE)
    }
}

pub(super) fn current_uid() -> String {
    Command::new("id")
        .arg("-u")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "501".to_string())
}

/// In-process HTTP/1.1 GET on loopback; avoids spawning an external `curl` subprocess
/// for daemon health probes and identity detection.
fn loopback_http_get_json(port: u16, path: &str, connect_timeout: std::time::Duration, total_timeout: std::time::Duration) -> Option<Value> {
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
    use std::time::Instant;
    let addr: SocketAddr = ("127.0.0.1", port).to_socket_addrs().ok()?.next()?;
    let mut stream = TcpStream::connect_timeout(&addr, connect_timeout).ok()?;
    stream.set_read_timeout(Some(total_timeout)).ok()?;
    stream.set_write_timeout(Some(total_timeout)).ok()?;
    let started = Instant::now();
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nAccept: application/json\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).ok()?;
    let mut raw = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        if started.elapsed() >= total_timeout {
            break;
        }
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => break,
            Err(_) => return None,
        }
    }
    let header_end = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&raw[..header_end]);
    let mut status_line = head.lines().next()?.split_whitespace();
    let _http = status_line.next()?;
    let status = status_line.next()?;
    if status != "200" {
        return None;
    }
    let body_raw = &raw[header_end + 4..];
    let mut is_chunked = false;
    let mut content_length: Option<usize> = None;
    for line in head.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if key == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
                is_chunked = true;
            } else if key == "content-length" {
                content_length = val.parse::<usize>().ok();
            }
        }
    }
    let body: Vec<u8> = if is_chunked {
        let mut out = Vec::new();
        let mut pos = 0usize;
        loop {
            let line_end = match body_raw[pos..].windows(2).position(|w| w == b"\r\n") {
                Some(off) => pos + off,
                None => break,
            };
            let size_str = String::from_utf8_lossy(&body_raw[pos..line_end]);
            let size = usize::from_str_radix(size_str.trim().split(';').next().unwrap_or("0"), 16).ok()?;
            pos = line_end + 2;
            if size == 0 {
                break;
            }
            if pos + size > body_raw.len() {
                break;
            }
            out.extend_from_slice(&body_raw[pos..pos + size]);
            pos += size + 2;
        }
        out
    } else if let Some(len) = content_length {
        body_raw[..len.min(body_raw.len())].to_vec()
    } else {
        body_raw.to_vec()
    };
    serde_json::from_slice::<Value>(&body).ok()
}

pub(super) fn probe_health(port: u16) -> Option<Value> {
    loopback_http_get_json(
        port,
        "/api/health",
        std::time::Duration::from_secs(2),
        std::time::Duration::from_secs(2),
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeIdentity {
    pub node_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub os: String,
    pub arch: String,
    pub role: String, // "active_ceo" | "local_president"
    pub lease_epoch: u64,
    pub port: u16,
    pub installed_at: String,
    pub updated_at: String,
}

pub fn node_identity_path(data_root: &Path) -> PathBuf {
    data_root.join("node.json")
}

pub fn permissions_setup_path(data_root: &Path) -> PathBuf {
    data_root.join("permissions-setup.json")
}

pub fn releases_dir(data_root: &Path) -> PathBuf {
    data_root.join("releases")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonReleaseEntry {
    pub release_id: String,
    pub version: String,
    pub binary_path: String,
    pub installed_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonReleaseManifest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_release_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_release_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub history: Vec<DaemonReleaseEntry>,
    /// Verified Last-Known-Good (LKG) backups promoted after >= 24h continuous uptime
    /// or >= 1,000 successful requests (retains strictly the latest 2 versions).
    #[serde(default)]
    pub lkg_backups: Vec<LkgBackupEntry>,
    /// Reversible rollback state recording the pre-rollback release so any disaster or
    /// manual rollback can be cleanly undone/reversed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollback_state: Option<DisasterRollbackState>,
    /// Latest OTA release downloaded/staged on disk waiting for the user to click "Restart to Update".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_release: Option<PendingReleaseEntry>,
}

pub(super) fn read_release_manifest(data_root: &Path) -> DaemonReleaseManifest {
    std::fs::read_to_string(releases_dir(data_root).join("manifest.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<DaemonReleaseManifest>(&raw).ok())
        .unwrap_or_default()
}

pub(super) fn write_release_manifest(
    data_root: &Path,
    manifest: &DaemonReleaseManifest,
) -> Result<(), String> {
    let path = releases_dir(data_root).join("manifest.json");
    let body = serde_json::to_string_pretty(manifest)
        .map_err(|e| format!("failed to serialize release manifest: {e}"))?;
    ha_types::atomic_write_str(&path, &body)
        .map_err(|e| format!("failed to commit release manifest: {e}"))
}

pub(super) fn atomic_replace_symlink(link_path: &Path, target: &Path) -> Result<(), String> {
    if let Some(parent) = link_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create symlink parent: {e}"))?;
    }
    let tmp = link_path.with_extension(format!("tmp.{}", std::process::id()));
    if let Err(err) = std::fs::remove_file(&tmp) {
        if err.kind() != std::io::ErrorKind::NotFound {
            eprintln!("[ha-server][daemon] remove_file {} failed: {err}", tmp.display());
        }
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, &tmp)
        .map_err(|e| format!("failed to create temp symlink {}: {e}", tmp.display()))?;
    #[cfg(not(unix))]
    {
        // Windows cannot overwrite a running .exe in-place; rename existing to .old first.
        if link_path.exists() {
            let old = link_path.with_extension("old");
            if let Err(err) = std::fs::remove_file(&old) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("[ha-server][daemon] remove_file {} failed: {err}", old.display());
                }
            }
            if let Err(err) = std::fs::rename(link_path, &old) {
                eprintln!("[ha-server][daemon] rename {} -> {} failed: {err}", link_path.display(), old.display());
            }
        }
        std::fs::copy(target, &tmp)
            .map_err(|e| format!("failed to copy target {}: {e}", tmp.display()))?;
    }
    std::fs::rename(&tmp, link_path)
        .map_err(|e| format!("failed to atomically swap {}: {e}", link_path.display()))
}

pub fn list_daemon_releases(data_root: &Path) -> Value {
    let dir = releases_dir(data_root);
    let manifest = read_release_manifest(data_root);
    let current_version = manifest
        .current_release_id
        .as_deref()
        .and_then(|rid| manifest.history.iter().find(|h| h.release_id == rid))
        .map(|h| h.version.clone())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
    let current_target = std::fs::read_link(dir.join("current"))
        .ok()
        .map(|p| p.display().to_string());
    let previous_target = std::fs::read_link(dir.join("previous"))
        .ok()
        .map(|p| p.display().to_string());
    let can_rollback_to_lkg = select_disaster_recovery_target(
        manifest.current_release_id.as_deref(),
        &manifest.lkg_backups,
    )
    .map(|e| Path::new(&e.binary_path).exists())
    .unwrap_or(false);
    let can_reverse_rollback = manifest
        .rollback_state
        .as_ref()
        .map(|s| {
            s.active
                && s.from_binary_path
                    .as_deref()
                    .map(|p| Path::new(p).exists())
                    .unwrap_or(false)
        })
        .unwrap_or(false);
    let pending_ready = manifest
        .pending_release
        .as_ref()
        .map(|p| Path::new(&p.binary_path).is_file())
        .unwrap_or(false);
    json!({
        "ok": true,
        "releasesDir": dir.display().to_string(),
        "currentVersion": current_version,
        "currentReleaseId": manifest.current_release_id,
        "previousReleaseId": manifest.previous_release_id,
        "currentTarget": current_target,
        "previousTarget": previous_target,
        "pendingUpdateReady": pending_ready,
        "pendingRelease": if pending_ready { manifest.pending_release } else { None },
        "canRollback": can_rollback_to_lkg || previous_target.is_some(),
        "canRollbackToLkg": can_rollback_to_lkg,
        "canReverseRollback": can_reverse_rollback,
        "lkgBackups": manifest.lkg_backups,
        "rollbackState": manifest.rollback_state,
        "updatedAt": manifest.updated_at,
        "history": manifest.history,
    })
}

/// Stages a new daemon binary into `<data_root>/releases/<release_id>/humanagent-rs` and
/// atomically rotates `previous` <- old `current` and `current` <- new binary.
pub fn stage_and_activate_release(
    data_root: &Path,
    source_binary: &Path,
    version_label: Option<&str>,
) -> Result<Value, String> {
    stage_and_activate_release_inner(data_root, source_binary, version_label, false)
}

fn stage_and_activate_release_inner(
    data_root: &Path,
    source_binary: &Path,
    version_label: Option<&str>,
    move_source: bool,
) -> Result<Value, String> {
    if !source_binary.is_file() {
        return Err(format!(
            "source binary does not exist: {}",
            source_binary.display()
        ));
    }
    let dir = releases_dir(data_root);
    std::fs::create_dir_all(&dir).map_err(|e| format!("failed to create releases dir: {e}"))?;

    let ver = version_label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(env!("CARGO_PKG_VERSION"))
        .to_string();

    let ts = unix_now_string();
    let short_uid = &uuid::Uuid::new_v4().simple().to_string()[..6];
    let safe_ver: String = ver
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let release_id = format!("rel-{safe_ver}-{ts}-{short_uid}");
    let rel_dir = dir.join(&release_id);
    std::fs::create_dir_all(&rel_dir).map_err(|e| format!("failed to create release dir: {e}"))?;
    let dest_bin = rel_dir.join("humanagent-rs");
    if !move_source || std::fs::rename(source_binary, &dest_bin).is_err() {
        std::fs::copy(source_binary, &dest_bin)
            .map_err(|e| format!("failed to copy binary into {}: {e}", dest_bin.display()))?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(err) = std::fs::set_permissions(&dest_bin, std::fs::Permissions::from_mode(0o755)) {
            eprintln!("[ha-server][daemon] set_permissions {} failed: {err}", dest_bin.display());
        }
    }

    let current_link = dir.join("current");
    let previous_link = dir.join("previous");
    let old_current_target = std::fs::read_link(&current_link).ok();
    if let Some(ref old_target) = old_current_target {
        atomic_replace_symlink(&previous_link, old_target)?;
    }
    atomic_replace_symlink(&current_link, &dest_bin)?;

    let mut manifest = read_release_manifest(data_root);
    manifest.previous_release_id = manifest.current_release_id.take();
    manifest.current_release_id = Some(release_id.clone());
    manifest.updated_at = Some(ts.clone());
    manifest.history.insert(
        0,
        DaemonReleaseEntry { release_id: release_id.clone(), version: ver.clone(), binary_path: dest_bin.display().to_string(), installed_at: ts, },
    );
    manifest.history.truncate(20);
    write_release_manifest(data_root, &manifest)?;

    Ok(json!({
        "ok": true,
        "releaseId": release_id,
        "version": ver,
        "currentTarget": dest_bin.display().to_string(),
        "previousTarget": old_current_target.map(|p| p.display().to_string()),
        "canRollback": manifest.previous_release_id.is_some(),
    }))
}

/// Detects the active default network transport so background OTA downloads only run on
/// unmetered WiFi / wired LAN connections (never cellular/metered tethering).
pub fn detect_network_transport() -> NetworkTransportKind {
    if cfg!(target_os = "macos") {
        let route_out = Command::new("route").args(["-n", "get", "default"]).output().ok();
        let Some(ro) = route_out else {
            return NetworkTransportKind::Unknown;
        };
        if !ro.status.success() {
            return NetworkTransportKind::Offline;
        }
        let route_text = String::from_utf8_lossy(&ro.stdout);
        let iface = route_text
            .lines()
            .find_map(|line| line.trim().strip_prefix("interface:").map(|s| s.trim().to_string()));
        let Some(iface) = iface else {
            return NetworkTransportKind::Offline;
        };
        if iface.starts_with("pdp_ip") || iface.starts_with("ipsec") {
            return NetworkTransportKind::CellularOrMetered;
        }
        if let Ok(hw) = Command::new("networksetup")
            .arg("-listallhardwareports")
            .output()
        {
            if hw.status.success() {
                let text = String::from_utf8_lossy(&hw.stdout);
                let mut last_port = String::new();
                for line in text.lines() {
                    let t = line.trim();
                    if let Some(p) = t.strip_prefix("Hardware Port:") {
                        last_port = p.trim().to_ascii_lowercase();
                    } else if let Some(dev) = t.strip_prefix("Device:") {
                        if dev.trim() == iface {
                            if last_port.contains("iphone")
                                || last_port.contains("cellular")
                                || last_port.contains("wwan")
                                || last_port.contains("modem")
                            {
                                return NetworkTransportKind::CellularOrMetered;
                            }
                            if last_port.contains("wi-fi")
                                || last_port.contains("wifi")
                                || last_port.contains("ethernet")
                                || last_port.contains("lan")
                                || last_port.contains("thunderbolt")
                            {
                                return NetworkTransportKind::WifiOrWired;
                            }
                        }
                    }
                }
            }
        }
        if iface.starts_with("en") || iface.starts_with("bridge") || iface.starts_with("utun") {
            return NetworkTransportKind::WifiOrWired;
        }
        return NetworkTransportKind::Unknown;
    }

    if cfg!(target_os = "linux") {
        let Ok(raw) = std::fs::read_to_string("/proc/net/route") else {
            return NetworkTransportKind::Unknown;
        };
        let iface = raw.lines().skip(1).find_map(|line| {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() >= 2 && cols[1] == "00000000" {
                Some(cols[0].to_string())
            } else {
                None
            }
        });
        let Some(iface) = iface else {
            return NetworkTransportKind::Offline;
        };
        let lower = iface.to_ascii_lowercase();
        if lower.starts_with("wwan")
            || lower.starts_with("rmnet")
            || lower.starts_with("ppp")
            || lower.starts_with("ccmni")
            || lower.starts_with("usb")
        {
            return NetworkTransportKind::CellularOrMetered;
        }
        return NetworkTransportKind::WifiOrWired;
    }

    NetworkTransportKind::WifiOrWired
}

/// Stages a downloaded/built release into `<data_root>/releases/pending/<release_id>/` without
/// touching the active daemon binary or interrupting running inference. Always supersedes and
/// removes any older pending release so only the latest version is queued for user-chosen restart.
pub fn stage_pending_release(
    data_root: &Path,
    source_binary: &Path,
    source_ui_dir: Option<&Path>,
    version_label: Option<&str>,
    notes: Option<&str>,
    source: &str,
    published_at: Option<u64>,
) -> Result<PendingReleaseEntry, String> {
    if !source_binary.is_file() {
        return Err(format!(
            "source binary does not exist: {}",
            source_binary.display()
        ));
    }
    let size_bytes = std::fs::metadata(source_binary)
        .map(|m| m.len())
        .unwrap_or(0);
    if size_bytes < 1024 {
        return Err(format!("source binary too small ({size_bytes} bytes)"));
    }

    let pending_root = releases_dir(data_root).join("pending");
    std::fs::create_dir_all(&pending_root)
        .map_err(|e| format!("failed to create pending releases dir: {e}"))?;

    let ver = version_label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(env!("CARGO_PKG_VERSION"))
        .to_string();

    // Never let a binary-only WiFi auto-download clobber a locally staged release
    // (which carries its synced `ui/` bundle) for the same or older version.
    let existing_manifest = read_release_manifest(data_root);
    if source == "wifi_auto_download" && source_ui_dir.is_none() {
        if let Some(existing) = existing_manifest.pending_release {
            let existing_has_valid_ui_bundle = existing.source == "local_stage"
                && existing.ui_dir.as_deref().is_some_and(|p| Path::new(p).is_dir())
                && Path::new(&existing.binary_path).is_file();
            let incoming_rank = ha_operators::ota_op::parse_version_rank(&ver);
            let existing_rank = ha_operators::ota_op::parse_version_rank(&existing.version);
            let same_or_older = incoming_rank < existing_rank
                || (incoming_rank == existing_rank
                    && (ver == existing.version
                        || published_at.unwrap_or(0) <= existing.published_at.unwrap_or(0)));
            if existing_has_valid_ui_bundle && same_or_older {
                return Ok(existing);
            }
        }
    }

    let ts = unix_now_string();
    let short_uid = &uuid::Uuid::new_v4().simple().to_string()[..6];
    let safe_ver: String = ver
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let release_id = format!("rel-{safe_ver}-{ts}-{short_uid}");
    let stage_dir = pending_root.join(&release_id);
    std::fs::create_dir_all(&stage_dir)
        .map_err(|e| format!("failed to create pending release dir: {e}"))?;

    let dest_bin = stage_dir.join("humanagent-rs");
    std::fs::copy(source_binary, &dest_bin)
        .map_err(|e| format!("failed to copy pending binary: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(err) = std::fs::set_permissions(&dest_bin, std::fs::Permissions::from_mode(0o755)) {
            eprintln!("[ha-server][daemon] set_permissions {} failed: {err}", dest_bin.display());
        }
    }

    let staged_ui_dir = if let Some(ui_src) = source_ui_dir.filter(|p| p.is_dir()) {
        let ui_dst = stage_dir.join("ui");
        ha_types::atomic_fs::copy_dir_recursive(ui_src, &ui_dst, true, true)
            .map(|_| ())
            .map_err(|e| {
                format!(
                    "failed to copy dir {} -> {}: {e}",
                    ui_src.display(),
                    ui_dst.display()
                )
            })?;
        Some(ui_dst.display().to_string())
    } else {
        None
    };

    let entry = PendingReleaseEntry {
        release_id: release_id.clone(),
        version: ver,
        binary_path: dest_bin.display().to_string(),
        ui_dir: staged_ui_dir,
        staged_at: ts.clone(),
        notes:parse_gate::first_non_empty(&[notes.as_deref()]).map(ToString::to_string),
        source: source.to_string(),
        size_bytes,
        published_at: published_at.or_else(|| ts.parse::<u64>().ok()),
    };

    let mut manifest = read_release_manifest(data_root);
    manifest.pending_release = Some(entry.clone());
    manifest.updated_at = Some(ts);
    write_release_manifest(data_root, &manifest)?;

    // Prune any older superseded pending directories so only the latest version remains staged.
    if let Ok(entries) = std::fs::read_dir(&pending_root) {
        for ent in entries.flatten() {
            let p = ent.path();
            if p.is_dir() && p.file_name().and_then(|n| n.to_str()) != Some(release_id.as_str()) {
                if let Err(err) = std::fs::remove_dir_all(&p) {
                    if err.kind() != std::io::ErrorKind::NotFound {
                        eprintln!("[ha-server][daemon] remove_dir_all {} failed: {err}", p.display());
                    }
                }
            }
        }
    }

    if cfg!(target_os = "macos") {
        if let Err(err) = super::service_install::sync_macos_plist_tuning_on_disk() {
            eprintln!("[ha-daemon] sync_macos_plist_tuning_on_disk failed: {err}");
        }
    }

    let _pruned = prune_historical_releases(data_root, DEFAULT_KEEP_RECENT_RELEASES);

    Ok(entry)
}

/// Default number of historical `rel-*` directories retained in `<data_root>/releases/`
/// in addition to protected `current`, `previous`, `lkg/`, and `pending/` entries.
pub const DEFAULT_KEEP_RECENT_RELEASES: usize = 10;

fn release_dir_name_from_path(path: &Path) -> Option<String> {
    path.file_name()
        .and_then(|n| n.to_str())
        .filter(|s| s.starts_with("rel-"))
        .map(ToString::to_string)
        .or_else(|| {
            path.parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .filter(|s| s.starts_with("rel-"))
                .map(ToString::to_string)
        })
}

/// Safely prunes historical `<data_root>/releases/rel-*` directories, always preserving
/// `current` / `previous` symlink targets, manifest-recorded release IDs, and the newest
/// `keep_recent` unprotected directories. Never touches `pending/`, `lkg/`, `artifacts/`,
/// `linux/`, symlinks, or manifest files.
pub fn prune_historical_releases(data_root: &Path, keep_recent: usize) -> usize {
    let dir = releases_dir(data_root);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return 0;
    };

    let mut protected = std::collections::BTreeSet::<String>::new();
    for link_name in ["current", "previous"] {
        let link = dir.join(link_name);
        if let Ok(target) = std::fs::read_link(&link) {
            if let Some(name) = release_dir_name_from_path(&target) {
                protected.insert(name);
            }
        }
        if let Ok(canon) = std::fs::canonicalize(&link) {
            if let Some(name) = release_dir_name_from_path(&canon) {
                protected.insert(name);
            }
        }
    }
    let manifest = read_release_manifest(data_root);
    for id in [manifest.current_release_id, manifest.previous_release_id]
        .into_iter()
        .flatten()
    {
        if id.starts_with("rel-") {
            protected.insert(id);
        }
    }
    for lkg in manifest.lkg_backups {
        if lkg.release_id.starts_with("rel-") {
            protected.insert(lkg.release_id);
        }
    }

    let mut candidates: Vec<(std::time::SystemTime, String, PathBuf)> = Vec::new();
    for ent in entries.flatten() {
        let path = ent.path();
        let Ok(ft) = ent.file_type() else {
            continue;
        };
        if !ft.is_dir() {
            continue;
        }
        let Some(name) = ent.file_name().to_str().map(ToString::to_string) else {
            continue;
        };
        if !name.starts_with("rel-") || protected.contains(&name) {
            continue;
        }
        let mtime = ent
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        candidates.push((mtime, name, path));
    }

    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));

    let mut removed = 0usize;
    for (_, name, path) in candidates.into_iter().skip(keep_recent) {
        match std::fs::remove_dir_all(&path) {
            Ok(()) => removed += 1,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                eprintln!(
                    "[ha-server][daemon] prune_historical_releases remove {} ({name}) failed: {err}",
                    path.display()
                );
            }
        }
    }
    removed
}

/// Atomically rotates the active UI root from a validated local bundle directory.
pub fn sync_ui_root_from_dir(ui_root: &Path, src_ui: &Path) -> Result<bool, String> {
    let v2_ui = src_ui.join("v2/index.html").is_file();
    let legacy_ui = src_ui.join("index.html").is_file();
    if !v2_ui && !legacy_ui {
        return Err(format!(
            "UI bundle {} is missing index.html",
            src_ui.display()
        ));
    }
    if v2_ui {
        let manifest_path = src_ui.join("v2/ui-version.json");
        let manifest = std::fs::read_to_string(&manifest_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
            .ok_or_else(|| {
                format!(
                    "UI bundle {} is missing a valid v2/ui-version.json",
                    src_ui.display()
                )
            })?;
        let assets = crate::ui_bundle::bundle_assets_from_manifest(&manifest).map_err(|err| {
            format!(
                "UI bundle {} has an invalid v2/ui-version.json: {err}",
                src_ui.display()
            )
        })?;
        let problems = crate::ui_bundle::audit_bundle_assets(&src_ui.join("v2"), &assets);
        if !problems.is_empty() {
            return Err(format!(
                "UI bundle {} is invalid: {}",
                src_ui.display(),
                problems.join(", ")
            ));
        }
    }
    let tmp_ui = ui_root.with_extension(format!("ota-new.{}", std::process::id()));
    if let Err(err) = std::fs::remove_dir_all(&tmp_ui) {
        if err.kind() != std::io::ErrorKind::NotFound {
            eprintln!("[ha-server][daemon] remove_dir_all {} failed: {err}", tmp_ui.display());
        }
    }
    ha_types::atomic_fs::copy_dir_recursive(src_ui, &tmp_ui, true, true)
        .map(|_| ())
        .map_err(|e| {
            format!(
                "failed to copy dir {} -> {}: {e}",
                src_ui.display(),
                tmp_ui.display()
            )
        })?;
    let old_ui = ui_root.with_extension(format!("ota-old.{}", std::process::id()));
    if let Err(err) = std::fs::remove_dir_all(&old_ui) {
        if err.kind() != std::io::ErrorKind::NotFound {
            eprintln!("[ha-server][daemon] remove_dir_all {} failed: {err}", old_ui.display());
        }
    }
    if ui_root.exists() {
        std::fs::rename(ui_root, &old_ui)
            .map_err(|e| format!("failed to rotate existing ui dir: {e}"))?;
    }
    if let Err(e) = std::fs::rename(&tmp_ui, ui_root) {
        if old_ui.exists() {
            if let Err(restore_err) = std::fs::rename(&old_ui, ui_root) {
                eprintln!(
                    "[ha-server][daemon] restore {} -> {} failed: {restore_err}",
                    old_ui.display(),
                    ui_root.display()
                );
            }
        }
        return Err(format!("failed to activate new ui dir: {e}"));
    }
    if let Err(err) = std::fs::remove_dir_all(&old_ui) {
        if err.kind() != std::io::ErrorKind::NotFound {
            eprintln!("[ha-server][daemon] remove_dir_all {} failed: {err}", old_ui.display());
        }
    }
    Ok(true)
}

/// Applies the staged `pending_release` (binary + macOS App Bundle codesign + staged UI sync),
/// clears `pending_release`, and leaves the caller to trigger daemon self-restart.
pub fn apply_pending_release(
    data_root: &Path,
    ui_root: &Path,
    expected_release_id: &str,
) -> Result<Value, String> {
    let manifest = read_release_manifest(data_root);
    let Some(pending) = manifest.pending_release else {
        return Err("当前没有就绪的待更新版本，请重新确认更新。".to_string());
    };
    if pending.release_id != expected_release_id {
        return Err("待更新版本已更换，请重新确认更新。".to_string());
    }
    let pending_bin = PathBuf::from(&pending.binary_path);
    if !pending_bin.is_file() {
        return Err(format!(
            "待更新二进制文件不存在或已失效：{}",
            pending_bin.display()
        ));
    }

    let activated =
        stage_and_activate_release_inner(data_root, &pending_bin, Some(&pending.version), true)?;
    let activated_bin = activated
        .get("currentTarget")
        .and_then(|v| v.as_str())
        .map(PathBuf::from)
        .unwrap_or_else(|| pending_bin.clone());

    let mut macos_bundle_bin: Option<String> = None;
    if cfg!(target_os = "macos") {
        let bundled = super::service_install::ensure_macos_app_bundle(&activated_bin)?;
        if let Err(err) = super::service_install::sync_macos_plist_tuning_on_disk() {
            eprintln!("[ha-daemon] sync_macos_plist_tuning_on_disk failed: {err}");
        }
        macos_bundle_bin = Some(bundled.display().to_string());
    }

    let mut ui_synced = false;
    if let Some(ref staged_ui) = pending.ui_dir {
        let src_ui = Path::new(staged_ui);
        if src_ui.is_dir() {
            ui_synced = sync_ui_root_from_dir(ui_root, src_ui)?;
        }
    }

    let mut refreshed = read_release_manifest(data_root);
    refreshed.pending_release = None;
    refreshed.updated_at = Some(unix_now_string());
    write_release_manifest(data_root, &refreshed)?;

    if let Some(pending_dir) = pending_bin.parent() {
        if pending_dir.starts_with(releases_dir(data_root).join("pending")) {
            if let Err(err) = std::fs::remove_dir_all(pending_dir) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    eprintln!(
                        "[ha-server][daemon] remove_dir_all {} failed: {err}",
                        pending_dir.display()
                    );
                }
            }
        }
    }

    let _pruned = prune_historical_releases(data_root, DEFAULT_KEEP_RECENT_RELEASES);
    ha_runtime::write_planned_restart_marker(data_root, "planned_ota_restart");

    Ok(json!({
        "ok": true,
        "applied": pending,
        "activated": activated,
        "macosBundleBinary": macos_bundle_bin,
        "uiSynced": ui_synced,
    }))
}

/// Promotes the currently running release into the pinned Last-Known-Good (LKG) backup set
/// under `<data_root>/releases/lkg/<release_id>/humanagent-rs`, retaining strictly the latest
/// 2 verified LKG versions and removing evicted LKG directories.
pub fn promote_current_to_lkg(
    data_root: &Path,
    reason: &str,
    uptime_secs: u64,
    ok_requests: u64,
) -> Result<Value, String> {
    let dir = releases_dir(data_root);
    let current_link = dir.join("current");
    let source_bin = std::fs::read_link(&current_link)
        .ok()
        .filter(|p| p.is_file())
        .or_else(|| std::env::current_exe().ok().filter(|p| p.is_file()))
        .ok_or_else(|| "unable to locate current daemon binary for LKG backup".to_string())?;

    let mut manifest = read_release_manifest(data_root);
    let ts = unix_now_string();
    let release_id = manifest
        .current_release_id
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("lkg-{}-{ts}", env!("CARGO_PKG_VERSION")));
    let version = manifest
        .history
        .iter()
        .find(|h| h.release_id == release_id)
        .map(|h| h.version.clone())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());

    let lkg_dir = dir.join("lkg").join(&release_id);
    std::fs::create_dir_all(&lkg_dir)
        .map_err(|e| format!("failed to create LKG dir {}: {e}", lkg_dir.display()))?;
    let dest_bin = lkg_dir.join("humanagent-rs");
    if source_bin != dest_bin {
        let tmp = lkg_dir.join(format!("humanagent-rs.tmp.{}", std::process::id()));
        std::fs::copy(&source_bin, &tmp).map_err(|e| format!("failed to copy LKG binary: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Err(err) = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)) {
                eprintln!("[ha-server][daemon] set_permissions {} failed: {err}", tmp.display());
            }
        }
        std::fs::rename(&tmp, &dest_bin)
            .map_err(|e| format!("failed to commit LKG binary: {e}"))?;
    }

    let entry = LkgBackupEntry {
        release_id: release_id.clone(),
        version: version.clone(),
        binary_path: dest_bin.display().to_string(),
        promoted_at: ts.clone(),
        reason: reason.to_string(),
        uptime_secs,
        ok_requests,
    };
    let evicted =
        insert_lkg_backup_bounded(&mut manifest.lkg_backups, entry.clone(), LKG_MAX_BACKUPS);
    for old in &evicted {
        if let Some(parent) = Path::new(&old.binary_path).parent() {
            if parent.starts_with(dir.join("lkg")) {
                if let Err(err) = std::fs::remove_dir_all(parent) {
                    if err.kind() != std::io::ErrorKind::NotFound {
                        eprintln!(
                            "[ha-server][daemon] remove_dir_all {} failed: {err}",
                            parent.display()
                        );
                    }
                }
            }
        }
    }
    manifest.updated_at = Some(ts);
    write_release_manifest(data_root, &manifest)?;

    Ok(json!({
        "ok": true,
        "promoted": true,
        "entry": entry,
        "lkgCount": manifest.lkg_backups.len(),
        "lkgBackups": manifest.lkg_backups,
        "evicted": evicted,
    }))
}

/// Evaluates whether the running release meets the 24h uptime OR 1,000 OK requests threshold
/// and automatically promotes it to LKG when eligible.
pub fn maybe_auto_promote_lkg(
    data_root: &Path,
    uptime_secs: u64,
    ok_requests: u64,
) -> Option<Value> {
    let manifest = read_release_manifest(data_root);
    let current_id = manifest
        .current_release_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(env!("CARGO_PKG_VERSION"));
    let elig = evaluate_lkg_promotion(uptime_secs, ok_requests, current_id, &manifest.lkg_backups);
    if !elig.eligible {
        return None;
    }
    let reason = elig.reason.unwrap_or("uptime_24h");
    promote_current_to_lkg(data_root, reason, uptime_secs, ok_requests).ok()
}

pub fn read_node_identity(data_root: &Path) -> Option<NodeIdentity> {
    let raw = std::fs::read_to_string(node_identity_path(data_root)).ok()?;
    serde_json::from_str::<NodeIdentity>(&raw).ok()
}

fn detect_hostname() -> String {
    Command::new("hostname")
        .arg("-s")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "local-node".to_string())
}

fn detect_zterm_identity() -> (Option<String>, Option<String>) {
    let Some(v) = loopback_http_get_json(
        3333,
        "/api/v1/status",
        std::time::Duration::from_millis(200),
        std::time::Duration::from_millis(500),
    ) else {
        return (None, None);
    };
    let dev = v
        .get("deviceId")
        .or_else(|| v.get("device_id"))
        .or_else(|| v.get("name"))
        .and_then(|x| x.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let acct = v
        .get("username")
        .or_else(|| v.get("account"))
        .or_else(|| v.get("user").and_then(|u| u.get("username")))
        .and_then(|x| x.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    (dev, acct)
}

fn read_env_node_id_override() -> Option<String> {
    std::env::var("HA_NODE_ID")
        .or_else(|_| std::env::var("HA_NODE_NAME"))
        .ok()
        .map(|s| {
            s.trim()
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                        c
                    } else {
                        '-'
                    }
                })
                .collect::<String>()
        })
        .map(|s| s.trim_matches('-').to_string())
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("localhost"))
}

pub fn ensure_node_identity(
    data_root: &Path,
    node_id_override: Option<&str>,
    role_override: Option<&str>,
    port: u16,
) -> Result<NodeIdentity, String> {
    std::fs::create_dir_all(data_root)
        .map_err(|e| format!("failed to create {}: {e}", data_root.display()))?;
    let existing = read_node_identity(data_root);
    let env_node_id = read_env_node_id_override();
    let has_valid_existing_id = existing.as_ref().is_some_and(|e| {
        let id = e.node_id.trim();
        !id.is_empty() && !id.eq_ignore_ascii_case("localhost") && id != "local-node"
    });
    let need_zterm_probe = !has_valid_existing_id
        || ((node_id_override.is_some() || role_override.is_some())
            && existing.as_ref().is_some_and(|e| e.account_id.is_none()));
    let (z_dev, z_acct) = if need_zterm_probe {
        detect_zterm_identity()
    } else {
        (None, None)
    };
    let now = format!(
        "{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    );

    let existing_non_localhost = existing
        .as_ref()
        .map(|e| e.node_id.trim())
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("localhost") && *s != "local-node")
        .map(ToString::to_string);

    let node_id = node_id_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or(existing_non_localhost)
        .or(env_node_id)
        .or(z_dev)
        .or_else(|| {
            existing
                .as_ref()
                .map(|e| e.node_id.trim())
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        })
        .unwrap_or_else(detect_hostname);

    let account_id = z_acct.or_else(|| existing.as_ref().and_then(|e| e.account_id.clone()));
    let role = role_override
        .map(str::trim)
        .filter(|s| matches!(*s, "active_ceo" | "local_president"))
        .map(ToString::to_string)
        .or_else(|| existing.as_ref().map(|e| e.role.clone()))
        .unwrap_or_else(|| "active_ceo".to_string());
    let lease_epoch = existing.as_ref().map(|e| e.lease_epoch.max(1)).unwrap_or(1);
    let os = std::env::consts::OS.to_string();
    let arch = std::env::consts::ARCH.to_string();

    if let Some(prev) = existing.as_ref() {
        if prev.node_id == node_id
            && prev.account_id == account_id
            && prev.os == os
            && prev.arch == arch
            && prev.role == role
            && prev.lease_epoch == lease_epoch
            && prev.port == port
        {
            return Ok(prev.clone());
        }
    }

    let installed_at = existing
        .as_ref()
        .map(|e| e.installed_at.clone())
        .unwrap_or_else(|| now.clone());

    let ident = NodeIdentity {
        node_id,
        account_id,
        os,
        arch,
        role,
        lease_epoch,
        port,
        installed_at,
        updated_at: now,
    };
    let body = serde_json::to_string_pretty(&ident)
        .map_err(|e| format!("failed to serialize node.json: {e}"))?;
    std::fs::write(node_identity_path(data_root), body)
        .map_err(|e| format!("failed to write node.json: {e}"))?;
    Ok(ident)
}

pub fn set_headless_in_config_toml(data_root: &Path, headless: bool) -> Result<(), String> {
    let cfg_path = data_root.join("config.toml");
    let raw = std::fs::read_to_string(&cfg_path).unwrap_or_default();
    let mut lines: Vec<String> = raw.lines().map(ToString::to_string).collect();
    let mut in_serve = false;
    let mut updated = false;
    let mut serve_idx: Option<usize> = None;
    for (idx, line) in lines.iter_mut().enumerate() {
        let trim = line.trim();
        if trim.starts_with('[') && trim.ends_with(']') {
            in_serve = trim == "[serve]" || trim == "[server]";
            if in_serve {
                serve_idx = Some(idx);
            }
            continue;
        }
        if in_serve && trim.starts_with("headless") && trim.contains('=') {
            *line = format!("headless = {headless}");
            updated = true;
            break;
        }
    }
    if !updated {
        if let Some(sidx) = serve_idx {
            lines.insert(sidx + 1, format!("headless = {headless}"));
        } else {
            if !lines.is_empty() && !lines.last().unwrap().is_empty() {
                lines.push(String::new());
            }
            lines.push("[serve]".to_string());
            lines.push(format!("headless = {headless}"));
        }
    }
    std::fs::create_dir_all(data_root)
        .map_err(|e| format!("failed to create {}: {e}", data_root.display()))?;
    let mut out = lines.join("\n");
    out.push('\n');
    std::fs::write(&cfg_path, out)
        .map_err(|e| format!("failed to write {}: {e}", cfg_path.display()))
}

#[cfg(test)]
mod gc_tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn prune_historical_releases_keeps_protected_and_recent() {
        let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            std::path::PathBuf::from("/Volumes/extension/tmp/humanagent")
        } else {
            std::env::temp_dir().join("humanagent")
        };
        let base = temp_root.join(format!("ota-gc-test-{}", uuid::Uuid::new_v4().simple()));
        let rel_dir = base.join("releases");
        std::fs::create_dir_all(rel_dir.join("pending").join("rel-pending")).unwrap();
        std::fs::create_dir_all(rel_dir.join("lkg").join("rel-lkg")).unwrap();
        std::fs::create_dir_all(rel_dir.join("artifacts")).unwrap();
        std::fs::create_dir_all(rel_dir.join("linux")).unwrap();

        for i in 0..15 {
            let d = rel_dir.join(format!("rel-0.1.0-fake-{i:02}"));
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("humanagent-rs"), b"bin").unwrap();
            // Ensure deterministic mtime order: i=0 oldest, i=14 newest
            let mtime = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000 + i as u64 * 10);
            let f = std::fs::File::open(d.join("humanagent-rs")).unwrap();
            f.set_modified(mtime).unwrap();
            let dir_file = std::fs::File::open(&d).unwrap();
            let _ = dir_file.set_modified(mtime);
        }

        // Protect oldest two (00 and 01) via current/previous symlinks.
        std::os::unix::fs::symlink(
            rel_dir.join("rel-0.1.0-fake-00/humanagent-rs"),
            rel_dir.join("current"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            rel_dir.join("rel-0.1.0-fake-01/humanagent-rs"),
            rel_dir.join("previous"),
        )
        .unwrap();

        let removed = prune_historical_releases(&base, 10);
        assert_eq!(removed, 3, "15 - 2 protected - 10 kept = 3 removed");
        assert!(rel_dir.join("rel-0.1.0-fake-00").is_dir());
        assert!(rel_dir.join("rel-0.1.0-fake-01").is_dir());
        assert!(rel_dir.join("pending/rel-pending").is_dir());
        assert!(rel_dir.join("lkg/rel-lkg").is_dir());
        assert!(rel_dir.join("artifacts").is_dir());
        assert!(rel_dir.join("linux").is_dir());
        for i in 2..5 {
            assert!(!rel_dir.join(format!("rel-0.1.0-fake-{i:02}")).exists());
        }
        for i in 5..15 {
            assert!(rel_dir.join(format!("rel-0.1.0-fake-{i:02}")).is_dir());
        }

        let _ = std::fs::remove_dir_all(&base);
    }
}


