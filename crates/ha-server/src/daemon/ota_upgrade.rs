use super::unix_now_string;
use super::service_install::SYSTEMD_SERVICE;
use ha_operators::ota_op::{
    evaluate_lkg_promotion, insert_lkg_backup_bounded, select_disaster_recovery_target,
    DisasterRollbackState, LkgBackupEntry, LKG_MAX_BACKUPS,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

pub(super) fn linux_is_root() -> bool {
    cfg!(target_os = "linux") && current_uid() == "0"
}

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

pub(super) fn probe_health(port: u16) -> Option<Value> {
    let url = format!("http://127.0.0.1:{port}/api/health");
    let out = Command::new("curl")
        .args(["-sS", "--max-time", "2", &url])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_slice::<Value>(&out.stdout).ok()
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
    let dir = releases_dir(data_root);
    std::fs::create_dir_all(&dir).map_err(|e| format!("failed to create releases dir: {e}"))?;
    let body = serde_json::to_string_pretty(manifest)
        .map_err(|e| format!("failed to serialize release manifest: {e}"))?;
    let tmp = dir.join(format!("manifest.json.tmp.{}", std::process::id()));
    std::fs::write(&tmp, body).map_err(|e| format!("failed to write temp manifest: {e}"))?;
    std::fs::rename(&tmp, dir.join("manifest.json"))
        .map_err(|e| format!("failed to commit release manifest: {e}"))
}

pub(super) fn atomic_replace_symlink(link_path: &Path, target: &Path) -> Result<(), String> {
    if let Some(parent) = link_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create symlink parent: {e}"))?;
    }
    let tmp = link_path.with_extension(format!("tmp.{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, &tmp)
        .map_err(|e| format!("failed to create temp symlink {}: {e}", tmp.display()))?;
    #[cfg(not(unix))]
    {
        // Windows cannot overwrite a running .exe in-place; rename existing to .old first.
        if link_path.exists() {
            let old = link_path.with_extension("old");
            let _ = std::fs::remove_file(&old);
            let _ = std::fs::rename(link_path, &old);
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
    json!({
        "ok": true,
        "releasesDir": dir.display().to_string(),
        "currentVersion": env!("CARGO_PKG_VERSION"),
        "currentReleaseId": manifest.current_release_id,
        "previousReleaseId": manifest.previous_release_id,
        "currentTarget": current_target,
        "previousTarget": previous_target,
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
    std::fs::copy(source_binary, &dest_bin)
        .map_err(|e| format!("failed to copy binary into {}: {e}", dest_bin.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dest_bin, std::fs::Permissions::from_mode(0o755));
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
        DaemonReleaseEntry {
            release_id: release_id.clone(),
            version: ver.clone(),
            binary_path: dest_bin.display().to_string(),
            installed_at: ts,
        },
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
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755));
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
                let _ = std::fs::remove_dir_all(parent);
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

/// Atomically rolls `current` back to a verified LKG backup (newest LKG differing from current,
/// or an explicit `target_release_id`). Preserves `from_release_id` and `from_binary_path` in
/// `rollback_state` so the rollback is 100% reversible via `reverse_rollback_release`.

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
    let out = Command::new("curl")
        .args([
            "-sS",
            "--max-time",
            "2",
            "http://127.0.0.1:3333/api/v1/status",
        ])
        .output()
        .ok();
    let Some(o) = out else {
        return (None, None);
    };
    if !o.status.success() {
        return (None, None);
    }
    let Ok(v) = serde_json::from_slice::<Value>(&o.stdout) else {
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

pub fn ensure_node_identity(
    data_root: &Path,
    node_id_override: Option<&str>,
    role_override: Option<&str>,
    port: u16,
) -> Result<NodeIdentity, String> {
    let _ = std::fs::create_dir_all(data_root);
    let existing = read_node_identity(data_root);
    let (z_dev, z_acct) = detect_zterm_identity();
    let now = format!(
        "{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    );

    let node_id = node_id_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| existing.as_ref().map(|e| e.node_id.clone()))
        .or(z_dev)
        .unwrap_or_else(detect_hostname);

    let account_id = z_acct.or_else(|| existing.as_ref().and_then(|e| e.account_id.clone()));
    let role = role_override
        .map(str::trim)
        .filter(|s| matches!(*s, "active_ceo" | "local_president"))
        .map(ToString::to_string)
        .or_else(|| existing.as_ref().map(|e| e.role.clone()))
        .unwrap_or_else(|| "active_ceo".to_string());
    let lease_epoch = existing.as_ref().map(|e| e.lease_epoch.max(1)).unwrap_or(1);
    let installed_at = existing
        .as_ref()
        .map(|e| e.installed_at.clone())
        .unwrap_or_else(|| now.clone());

    let ident = NodeIdentity {
        node_id,
        account_id,
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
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
    let _ = std::fs::create_dir_all(data_root);
    let mut out = lines.join("\n");
    out.push('\n');
    std::fs::write(&cfg_path, out)
        .map_err(|e| format!("failed to write {}: {e}", cfg_path.display()))
}

