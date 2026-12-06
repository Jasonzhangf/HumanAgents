use ha_operators::ota_op::{
    evaluate_lkg_promotion, insert_lkg_backup_bounded, is_startup_crash_loop_disaster,
    select_disaster_recovery_target, DisasterRollbackState, LkgBackupEntry,
    DISASTER_CRASH_THRESHOLD, DISASTER_CRASH_WINDOW_SECS, LKG_MAX_BACKUPS,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const LAUNCHD_LABEL: &str = "ai.humanagent.daemon";
pub const SYSTEMD_SERVICE: &str = "humanagent-rs.service";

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

fn read_release_manifest(data_root: &Path) -> DaemonReleaseManifest {
    std::fs::read_to_string(releases_dir(data_root).join("manifest.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<DaemonReleaseManifest>(&raw).ok())
        .unwrap_or_default()
}

fn write_release_manifest(data_root: &Path, manifest: &DaemonReleaseManifest) -> Result<(), String> {
    let dir = releases_dir(data_root);
    std::fs::create_dir_all(&dir).map_err(|e| format!("failed to create releases dir: {e}"))?;
    let body = serde_json::to_string_pretty(manifest)
        .map_err(|e| format!("failed to serialize release manifest: {e}"))?;
    let tmp = dir.join(format!("manifest.json.tmp.{}", std::process::id()));
    std::fs::write(&tmp, body).map_err(|e| format!("failed to write temp manifest: {e}"))?;
    std::fs::rename(&tmp, dir.join("manifest.json"))
        .map_err(|e| format!("failed to commit release manifest: {e}"))
}

fn atomic_replace_symlink(link_path: &Path, target: &Path) -> Result<(), String> {
    if let Some(parent) = link_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("failed to create symlink parent: {e}"))?;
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
        return Err(format!("source binary does not exist: {}", source_binary.display()));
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
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '-' })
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
        std::fs::copy(&source_bin, &tmp)
            .map_err(|e| format!("failed to copy LKG binary: {e}"))?;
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
    let evicted = insert_lkg_backup_bounded(&mut manifest.lkg_backups, entry.clone(), LKG_MAX_BACKUPS);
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
pub fn rollback_to_lkg_release(
    data_root: &Path,
    reason: &str,
    target_release_id: Option<&str>,
) -> Result<Value, String> {
    let dir = releases_dir(data_root);
    let current_link = dir.join("current");
    let previous_link = dir.join("previous");
    let mut manifest = read_release_manifest(data_root);

    let target_entry = if let Some(tid) = target_release_id.map(str::trim).filter(|s| !s.is_empty()) {
        manifest
            .lkg_backups
            .iter()
            .find(|e| e.release_id == tid)
            .cloned()
            .ok_or_else(|| format!("LKG backup `{tid}` not found"))?
    } else {
        select_disaster_recovery_target(
            manifest.current_release_id.as_deref(),
            &manifest.lkg_backups,
        )
        .cloned()
        .ok_or_else(|| "no verified LKG backup available for rollback".to_string())?
    };

    let target_path = PathBuf::from(&target_entry.binary_path);
    if !target_path.exists() {
        return Err(format!("LKG backup binary missing: {}", target_path.display()));
    }

    let old_current_target = std::fs::read_link(&current_link).ok();
    let old_cur_id = manifest.current_release_id.clone();
    atomic_replace_symlink(&current_link, &target_path)?;
    if let Some(ref old_cur) = old_current_target {
        let _ = atomic_replace_symlink(&previous_link, old_cur);
    }

    let ts = unix_now_string();
    manifest.previous_release_id = old_cur_id.clone();
    manifest.current_release_id = Some(target_entry.release_id.clone());
    manifest.rollback_state = Some(DisasterRollbackState {
        active: true,
        rolled_back_at: Some(ts.clone()),
        reason: Some(reason.to_string()),
        from_release_id: old_cur_id.clone(),
        from_binary_path: old_current_target.as_ref().map(|p| p.display().to_string()),
        to_lkg_release_id: Some(target_entry.release_id.clone()),
        to_lkg_binary_path: Some(target_entry.binary_path.clone()),
    });
    manifest.updated_at = Some(ts);
    write_release_manifest(data_root, &manifest)?;

    Ok(json!({
        "ok": true,
        "rolledBack": true,
        "usedLkg": true,
        "reversible": old_current_target.is_some(),
        "reason": reason,
        "currentReleaseId": target_entry.release_id,
        "previousReleaseId": old_cur_id,
        "currentTarget": target_entry.binary_path,
        "rollbackState": manifest.rollback_state,
    }))
}

/// Reverses an active rollback, restoring `current` back to the pre-rollback release recorded
/// in `rollback_state.from_binary_path`.
pub fn reverse_rollback_release(data_root: &Path) -> Result<Value, String> {
    let dir = releases_dir(data_root);
    let current_link = dir.join("current");
    let previous_link = dir.join("previous");
    let mut manifest = read_release_manifest(data_root);

    let rb = manifest
        .rollback_state
        .clone()
        .filter(|s| s.active)
        .ok_or_else(|| "no active rollback to reverse".to_string())?;
    let restore_path_str = rb
        .from_binary_path
        .clone()
        .ok_or_else(|| "rollback state has no pre-rollback binary path to restore".to_string())?;
    let restore_path = PathBuf::from(&restore_path_str);
    if !restore_path.exists() {
        return Err(format!(
            "pre-rollback binary no longer exists: {}",
            restore_path.display()
        ));
    }

    let cur_lkg_target = std::fs::read_link(&current_link).ok();
    atomic_replace_symlink(&current_link, &restore_path)?;
    if let Some(ref lkg_t) = cur_lkg_target {
        let _ = atomic_replace_symlink(&previous_link, lkg_t);
    }

    let ts = unix_now_string();
    manifest.previous_release_id = manifest.current_release_id.clone();
    manifest.current_release_id = rb.from_release_id.clone();
    let mut next_rb = rb;
    next_rb.active = false;
    manifest.rollback_state = Some(next_rb.clone());
    manifest.updated_at = Some(ts);
    write_release_manifest(data_root, &manifest)?;

    Ok(json!({
        "ok": true,
        "reversed": true,
        "currentReleaseId": manifest.current_release_id,
        "previousReleaseId": manifest.previous_release_id,
        "currentTarget": restore_path_str,
        "rollbackState": next_rb,
    }))
}

/// Checks startup crash-loop history at daemon boot. If >= 30 starts occurred within 5 minutes
/// (system-level disaster) and a verified LKG backup exists (and we haven't already rolled back):
/// - Defaults to DRY-RUN + logging (`releases/disaster-recovery.log`), never auto-overwriting
///   `releases/current` during active development.
/// - Only executes live LKG swap when `HUMANAGENT_AUTO_ROLLBACK_EXECUTE=1` is explicitly set.
pub fn check_and_trigger_startup_disaster_recovery(data_root: &Path) -> Option<Value> {
    let execute_live = std::env::var("HUMANAGENT_AUTO_ROLLBACK_EXECUTE")
        .ok()
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
        .unwrap_or(false);
    check_and_trigger_startup_disaster_recovery_with_mode(data_root, !execute_live)
}

pub fn check_and_trigger_startup_disaster_recovery_with_mode(
    data_root: &Path,
    dry_run: bool,
) -> Option<Value> {
    let dir = releases_dir(data_root);
    let _ = std::fs::create_dir_all(&dir);
    let hist_path = dir.join("startup-history.json");
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let mut starts: Vec<u64> = std::fs::read_to_string(&hist_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Vec<u64>>(&raw).ok())
        .unwrap_or_default();
    let cutoff = now_secs.saturating_sub(DISASTER_CRASH_WINDOW_SECS);
    starts.retain(|&ts| ts >= cutoff);
    starts.push(now_secs);
    if let Ok(body) = serde_json::to_string(&starts) {
        let _ = std::fs::write(&hist_path, body);
    }

    if !is_startup_crash_loop_disaster(
        &starts,
        now_secs,
        DISASTER_CRASH_WINDOW_SECS,
        DISASTER_CRASH_THRESHOLD,
    ) {
        return None;
    }

    let manifest = read_release_manifest(data_root);
    if manifest.rollback_state.as_ref().map(|s| s.active).unwrap_or(false) {
        return None;
    }
    let target = select_disaster_recovery_target(
        manifest.current_release_id.as_deref(),
        &manifest.lkg_backups,
    )?;

    if dry_run {
        let report = json!({
            "ok": true,
            "dryRun": true,
            "rolledBack": false,
            "reason": "system_disaster_crash_loop",
            "recentStarts": starts.len(),
            "windowSecs": DISASTER_CRASH_WINDOW_SECS,
            "threshold": DISASTER_CRASH_THRESHOLD,
            "currentReleaseId": manifest.current_release_id,
            "wouldRollbackToReleaseId": target.release_id,
            "wouldRollbackToBinaryPath": target.binary_path,
        });
        let _ = std::fs::write(&hist_path, "[]");
        let log_line = format!(
            "[{}] [DRY-RUN] DISASTER DETECTED (no overwrite; set HUMANAGENT_AUTO_ROLLBACK_EXECUTE=1 to auto-rollback): {}\n",
            unix_now_string(),
            report
        );
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("disaster-recovery.log"))
            .and_then(|mut f| {
                use std::io::Write;
                f.write_all(log_line.as_bytes())
            });
        return Some(report);
    }

    match rollback_to_lkg_release(data_root, "system_disaster_crash_loop", None) {
        Ok(mut res) => {
            if let Some(obj) = res.as_object_mut() {
                obj.insert("dryRun".into(), Value::Bool(false));
            }
            let _ = std::fs::write(&hist_path, "[]");
            let log_line = format!(
                "[{}] DISASTER AUTO-RECOVERY -> LKG: {}\n",
                unix_now_string(),
                res
            );
            let _ = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("disaster-recovery.log"))
                .and_then(|mut f| {
                    use std::io::Write;
                    f.write_all(log_line.as_bytes())
                });
            Some(res)
        }
        Err(_) => None,
    }
}

/// Atomically rolls `current` symlink back — prioritizing verified LKG backups first
/// (reversibly!), and falling back to `previous` when no LKG backup exists yet.
pub fn rollback_daemon_release(data_root: &Path) -> Result<Value, String> {
    let manifest = read_release_manifest(data_root);
    if let Some(target) = select_disaster_recovery_target(
        manifest.current_release_id.as_deref(),
        &manifest.lkg_backups,
    ) {
        if Path::new(&target.binary_path).exists() {
            return rollback_to_lkg_release(data_root, "manual_lkg_rollback", Some(&target.release_id));
        }
    }

    let dir = releases_dir(data_root);
    let current_link = dir.join("current");
    let previous_link = dir.join("previous");
    let prev_target = std::fs::read_link(&previous_link)
        .map_err(|_| "no previous release or LKG backup available for rollback".to_string())?;
    if !prev_target.exists() {
        return Err(format!("previous release target missing: {}", prev_target.display()));
    }
    let old_current_target = std::fs::read_link(&current_link).ok();
    atomic_replace_symlink(&current_link, &prev_target)?;
    if let Some(ref old_cur) = old_current_target {
        let _ = atomic_replace_symlink(&previous_link, old_cur);
    }

    let mut manifest = read_release_manifest(data_root);
    let old_cur_id = manifest.current_release_id.take();
    let new_cur_id = manifest.previous_release_id.take();
    manifest.current_release_id = new_cur_id.clone();
    manifest.previous_release_id = old_cur_id.clone();
    let ts = unix_now_string();
    manifest.rollback_state = Some(DisasterRollbackState {
        active: true,
        rolled_back_at: Some(ts.clone()),
        reason: Some("manual_previous_rollback".into()),
        from_release_id: old_cur_id.clone(),
        from_binary_path: old_current_target.as_ref().map(|p| p.display().to_string()),
        to_lkg_release_id: new_cur_id.clone(),
        to_lkg_binary_path: Some(prev_target.display().to_string()),
    });
    manifest.updated_at = Some(ts);
    write_release_manifest(data_root, &manifest)?;

    Ok(json!({
        "ok": true,
        "rolledBack": true,
        "usedLkg": false,
        "reversible": old_current_target.is_some(),
        "currentReleaseId": new_cur_id,
        "previousReleaseId": old_cur_id,
        "currentTarget": prev_target.display().to_string(),
        "rollbackState": manifest.rollback_state,
    }))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionsSetupState {
    pub setup_completed: bool,
    #[serde(default)]
    pub activated_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionCheckItem {
    pub id: String,
    pub name: String,
    pub category: String, // "system_permission" | "runtime_service"
    pub required: bool,
    pub status: String, // "granted" | "needs_approval" | "unavailable"
    #[serde(default)]
    pub needs_restart: bool,
    pub reason: String,
    pub action_hint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings_url: Option<String>,
    pub can_activate: bool,
}

pub fn read_permissions_setup(data_root: &Path) -> PermissionsSetupState {
    std::fs::read_to_string(permissions_setup_path(data_root))
        .ok()
        .and_then(|raw| serde_json::from_str::<PermissionsSetupState>(&raw).ok())
        .unwrap_or_default()
}

pub fn write_permissions_setup(
    data_root: &Path,
    state: &PermissionsSetupState,
) -> Result<(), String> {
    let _ = std::fs::create_dir_all(data_root);
    let body = serde_json::to_string_pretty(state)
        .map_err(|e| format!("failed to serialize permissions-setup.json: {e}"))?;
    std::fs::write(permissions_setup_path(data_root), body)
        .map_err(|e| format!("failed to write permissions-setup.json: {e}"))
}

fn unix_now_string() -> String {
    format!(
        "{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    )
}

fn probe_macos_full_disk_access() -> bool {
    if !cfg!(target_os = "macos") {
        return true;
    }
    let home = home_dir();
    // Only check TCC.db silently; NEVER read_dir Safari/Messages/Mail/Desktop/Documents/Downloads
    // which triggers unwanted macOS TCC popups for directories HumanAgent does not need.
    let tcc_db = home
        .join("Library")
        .join("Application Support")
        .join("com.apple.TCC")
        .join("TCC.db");
    matches!(std::fs::File::open(&tcc_db), Ok(_))
}

fn probe_files_and_folders() -> bool {
    // Never proactively probe ~/Desktop, ~/Documents, or ~/Downloads.
    true
}

fn probe_zterm_ready() -> bool {
    let home = home_dir();
    home.join(".zterm").join("daemon-runtime.json").exists()
}

fn probe_rcc_ready() -> bool {
    home_dir().join(".rcc").exists()
}

pub fn macos_app_bundle_path() -> PathBuf {
    home_dir().join("Applications").join("HumanAgent.app")
}

pub fn macos_app_binary_path() -> PathBuf {
    macos_app_bundle_path()
        .join("Contents")
        .join("MacOS")
        .join("humanagent-rs")
}

pub fn render_macos_info_plist() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>zh_CN</string>
  <key>CFBundleDisplayName</key>
  <string>HumanAgent</string>
  <key>CFBundleExecutable</key>
  <string>humanagent-rs</string>
  <key>CFBundleIdentifier</key>
  <string>{LAUNCHD_LABEL}</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>HumanAgent</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>0.1.0</string>
  <key>CFBundleVersion</key>
  <string>1</string>
  <key>LSUIElement</key>
  <true/>
  <key>NSAppleEventsUsageDescription</key>
  <string>HumanAgent 需要应用自动化权限以协同终端和桌面应用完成任务。</string>
  <key>NSDesktopFolderUsageDescription</key>
  <string>HumanAgent 需要访问桌面目录以读写项目文件。</string>
  <key>NSDocumentsFolderUsageDescription</key>
  <string>HumanAgent 需要访问文稿目录以读写项目文件。</string>
  <key>NSDownloadsFolderUsageDescription</key>
  <string>HumanAgent 需要访问下载目录以读取任务附件。</string>
</dict>
</plist>
"#
    )
}

pub fn ensure_macos_app_bundle(src_bin: &Path) -> Result<PathBuf, String> {
    let app_dir = macos_app_bundle_path();
    let contents_dir = app_dir.join("Contents");
    let macos_dir = contents_dir.join("MacOS");
    std::fs::create_dir_all(&macos_dir)
        .map_err(|e| format!("failed to create {}: {e}", macos_dir.display()))?;
    std::fs::write(contents_dir.join("Info.plist"), render_macos_info_plist())
        .map_err(|e| format!("failed to write Info.plist: {e}"))?;
    let dest_bin = macos_dir.join("humanagent-rs");
    if src_bin.canonicalize().ok() != dest_bin.canonicalize().ok() {
        let tmp_bin = macos_dir.join("humanagent-rs.new");
        std::fs::copy(src_bin, &tmp_bin)
            .map_err(|e| format!("failed to copy binary to app bundle: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp_bin, std::fs::Permissions::from_mode(0o755));
        }
        std::fs::rename(&tmp_bin, &dest_bin)
            .map_err(|e| format!("failed to place bundled binary: {e}"))?;
    }
    let req = format!("-r=designated => identifier \"{LAUNCHD_LABEL}\"");
    let _ = Command::new("codesign")
        .args([
            "--force",
            "--sign",
            "-",
            "--identifier",
            LAUNCHD_LABEL,
            &req,
            &app_dir.display().to_string(),
        ])
        .output();
    Ok(dest_bin)
}

pub fn probe_tcc_in_current_process() -> Value {
    json!({
        "fullDiskAccess": probe_macos_full_disk_access(),
        "filesAndFolders": probe_files_and_folders(),
        "accessibility": crate::macos_tcc::probe_accessibility(),
        "automation": crate::macos_tcc::probe_automation(),
        "screenRecording": crate::macos_tcc::probe_screen_recording(),
    })
}

fn probe_tcc_fresh_subprocess() -> Option<Value> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    if exe.file_name().and_then(|s| s.to_str()) != Some("humanagent-rs") {
        return None;
    }
    let out = Command::new(&exe).arg("probe-tcc").output().ok()?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_slice::<Value>(&out.stdout).ok()
}

pub fn probe_daemon_permissions(data_root: &Path) -> Value {
    let setup = read_permissions_setup(data_root);
    let is_macos = cfg!(target_os = "macos");
    let app_bundle = macos_app_bundle_path();
    let display_target = if is_macos && app_bundle.exists() {
        app_bundle.display().to_string()
    } else {
        std::env::current_exe()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| "/opt/homebrew/bin/humanagent-rs".to_string())
    };

    let mut items: Vec<PermissionCheckItem> = Vec::new();

    if is_macos {
        let in_proc_fda = probe_macos_full_disk_access();
        let in_proc_folders = probe_files_and_folders();
        let in_proc_acc = crate::macos_tcc::probe_accessibility();
        let in_proc_auto = crate::macos_tcc::probe_automation();
        let in_proc_screen = crate::macos_tcc::probe_screen_recording();

        // Spawn a fresh same-signed subprocess (`humanagent-rs probe-tcc`) so macOS TCC
        // returns uncached real-time grant states even before the long-lived daemon restarts.
        let fresh = probe_tcc_fresh_subprocess();
        let fda_ok = fresh
            .as_ref()
            .and_then(|v| v.get("fullDiskAccess").and_then(|x| x.as_bool()))
            .unwrap_or(in_proc_fda);
        let folders_ok = fresh
            .as_ref()
            .and_then(|v| v.get("filesAndFolders").and_then(|x| x.as_bool()))
            .unwrap_or(in_proc_folders);
        let acc_ok = fresh
            .as_ref()
            .and_then(|v| v.get("accessibility").and_then(|x| x.as_bool()))
            .unwrap_or(in_proc_acc);
        let auto_ok = fresh
            .as_ref()
            .and_then(|v| v.get("automation").and_then(|x| x.as_bool()))
            .unwrap_or(in_proc_auto);
        let screen_ok = fresh
            .as_ref()
            .and_then(|v| v.get("screenRecording").and_then(|x| x.as_bool()))
            .unwrap_or(in_proc_screen);

        items.push(PermissionCheckItem {
            id: "full_disk_access".into(),
            name: "完全磁盘访问权限".into(),
            category: "system_permission".into(),
            required: true,
            status: if fda_ok { "granted".into() } else { "needs_approval".into() },
            needs_restart: fda_ok && !in_proc_fda,
            reason: "后台守护进程读写项目目录、外接磁盘和配置文件时不再触发权限拦截。".into(),
            action_hint: "点击「去激活」将同时打开「完全磁盘访问权限」与访达中的 HumanAgent 应用，将其拖入列表并开启开关后点击重启生效。".into(),
            settings_url: Some("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles".into()),
            can_activate: true,
        });

        items.push(PermissionCheckItem {
            id: "files_and_folders".into(),
            name: "桌面与文稿目录访问".into(),
            category: "system_permission".into(),
            required: true,
            status: if folders_ok { "granted".into() } else { "needs_approval".into() },
            needs_restart: folders_ok && !in_proc_folders,
            reason: "允许任务读写桌面、文稿与工作区中的项目源码和文档。".into(),
            action_hint: "点击「去激活」将直接触发系统目录授权弹窗并自动注册到「文件和文件夹」列表。".into(),
            settings_url: Some("x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders".into()),
            can_activate: true,
        });

        items.push(PermissionCheckItem {
            id: "accessibility".into(),
            name: "辅助功能权限".into(),
            category: "system_permission".into(),
            required: false,
            status: if acc_ok { "granted".into() } else { "needs_approval".into() },
            needs_restart: acc_ok && !in_proc_acc,
            reason: "用于桌面窗口控制、终端自动化与界面交互操作，提前开启避免执行中途中断。".into(),
            action_hint: "点击「去激活」将自动把 HumanAgent 注册进「辅助功能」列表并弹出系统授权提示，勾选开关后自动变为已授权。".into(),
            settings_url: Some("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility".into()),
            can_activate: true,
        });

        items.push(PermissionCheckItem {
            id: "automation".into(),
            name: "应用自动化控制".into(),
            category: "system_permission".into(),
            required: false,
            status: if auto_ok { "granted".into() } else { "needs_approval".into() },
            needs_restart: auto_ok && !in_proc_auto,
            reason: "允许守护进程通过系统事件协同终端、访达或浏览器完成本地任务。".into(),
            action_hint: "点击「去激活」将直接弹出系统自动化授权框并自动写入「自动化」列表，点击「允许」后自动变为已授权。".into(),
            settings_url: Some("x-apple.systempreferences:com.apple.preference.security?Privacy_Automation".into()),
            can_activate: true,
        });

        items.push(PermissionCheckItem {
            id: "screen_recording".into(),
            name: "屏幕录制与截图权限".into(),
            category: "system_permission".into(),
            required: false,
            status: if screen_ok { "granted".into() } else { "needs_approval".into() },
            needs_restart: screen_ok && !in_proc_screen,
            reason: "用于前端验收、界面截图取证与视觉排障。".into(),
            action_hint: "点击「去激活」将自动把 HumanAgent 注册进「录屏与系统录音」列表并弹出系统提示，勾选后点击重启生效。".into(),
            settings_url: Some("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture".into()),
            can_activate: true,
        });
    } else {
        items.push(PermissionCheckItem {
            id: "files_and_folders".into(),
            name: "本地工作区读写权限".into(),
            category: "system_permission".into(),
            required: true,
            status: if probe_files_and_folders() { "granted".into() } else { "needs_approval".into() },
            needs_restart: false,
            reason: "允许守护进程读写当前用户主目录与项目工作区。".into(),
            action_hint: "请确认运行守护进程的系统用户对工作区目录具备读写权限。".into(),
            settings_url: None,
            can_activate: false,
        });
    }

    let zterm_ok = probe_zterm_ready();
    items.push(PermissionCheckItem {
        id: "zterm_daemon".into(),
        name: "跨机器通信通道（ZTerm）".into(),
        category: "runtime_service".into(),
        required: false,
        status: if zterm_ok { "granted".into() } else { "unavailable".into() },
        needs_restart: false,
        reason: "用于多机心跳、底层状态同步与跨机器任务派发。".into(),
        action_hint: "请确保本机已安装并登录 ZTerm Daemon（~/.zterm/daemon-runtime.json）。".into(),
        settings_url: None,
        can_activate: false,
    });

    let rcc_ok = probe_rcc_ready();
    items.push(PermissionCheckItem {
        id: "rcc_provider".into(),
        name: "模型服务配置（~/.rcc）".into(),
        category: "runtime_service".into(),
        required: true,
        status: if rcc_ok { "granted".into() } else { "unavailable".into() },
        needs_restart: false,
        reason: "为后台 Agent 推理提供可用的模型路由配置。".into(),
        action_hint: "请确认 ~/.rcc 已完成初始化配置。".into(),
        settings_url: None,
        can_activate: false,
    });

    let pending_system_count = items
        .iter()
        .filter(|it| it.category == "system_permission" && it.status != "granted")
        .count();
    let any_needs_restart = items.iter().any(|it| it.needs_restart);
    let policy = detect_platform_update_policy();

    json!({
        "ok": true,
        "os": std::env::consts::OS,
        "binaryPath": display_target,
        "bundledApp": is_macos && app_bundle.exists(),
        "setupCompleted": setup.setup_completed || !policy.requires_manual_permission_verification,
        "pendingSystemCount": pending_system_count,
        "anyNeedsRestart": any_needs_restart,
        "platformPolicy": policy,
        "items": items,
    })
}

pub fn activate_daemon_permission(data_root: &Path, id: &str) -> Result<Value, String> {
    let app_bundle = macos_app_bundle_path();
    let reveal_target = if cfg!(target_os = "macos") && app_bundle.exists() {
        app_bundle.display().to_string()
    } else {
        std::env::current_exe()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| "/opt/homebrew/bin/humanagent-rs".to_string())
    };

    if id == "reveal_binary" {
        if cfg!(target_os = "macos") {
            let _ = Command::new("open").args(["-R", &reveal_target]).output();
        }
        return Ok(json!({
            "ok": true,
            "id": id,
            "message": format!("已在访达中定位：{reveal_target}"),
            "permissions": probe_daemon_permissions(data_root),
        }));
    }

    let message = match id {
        "accessibility" => {
            if cfg!(target_os = "macos") {
                let already = crate::macos_tcc::request_accessibility();
                if !already {
                    let _ = Command::new("open")
                        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
                        .output();
                }
            }
            "已向 macOS 注册 HumanAgent 到「辅助功能」列表并触发系统授权提示，请开启开关（本面板将自动实时检测生效）。".to_string()
        }
        "screen_recording" => {
            if cfg!(target_os = "macos") {
                let already = crate::macos_tcc::request_screen_recording();
                if !already {
                    let _ = Command::new("open")
                        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
                        .output();
                }
            }
            "已向 macOS 注册 HumanAgent 到「录屏与系统录音」列表并弹出系统提示；开启开关后点击「重启守护进程生效」。".to_string()
        }
        "automation" => {
            if cfg!(target_os = "macos") {
                std::thread::spawn(|| {
                    let _ = crate::macos_tcc::request_automation();
                });
                let _ = Command::new("open")
                    .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Automation")
                    .output();
            }
            "已触发 macOS「自动化」系统授权弹窗并打开设置页，请在弹窗中点击「允许」（本面板将自动实时检测生效）。".to_string()
        }
        "files_and_folders" => {
            if cfg!(target_os = "macos") {
                // Only open Privacy_FilesAndFolders settings without proactively reading
                // Desktop/Documents/Downloads so macOS never prompts for unneeded folders.
                let _ = Command::new("open")
                    .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders")
                    .output();
            }
            "已打开 macOS「文件和文件夹」设置页，可按需为实际工作区所在目录开启权限（不再主动探测无关系统目录）。".to_string()
        }
        "full_disk_access" => {
            if cfg!(target_os = "macos") {
                let _ = Command::new("open")
                    .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles")
                    .output();
                let _ = Command::new("open").args(["-R", &reveal_target]).output();
            }
            format!("已打开「完全磁盘访问权限」并定位 {reveal_target}（苹果限制应用无法自动加入该项，请直接将 HumanAgent 拖入列表并开启开关，随后点击「重启守护进程生效」）。")
        }
        _ => return Err(format!("unknown permission id: {id}")),
    };

    Ok(json!({
        "ok": true,
        "id": id,
        "opened": cfg!(target_os = "macos"),
        "message": message,
        "permissions": probe_daemon_permissions(data_root),
    }))
}

pub fn is_openwrt_host() -> bool {
    if !cfg!(target_os = "linux") {
        return false;
    }
    let os_rel = std::fs::read_to_string("/etc/os-release").ok();
    let has_openwrt_file = Path::new("/etc/openwrt_release").exists();
    let has_procd = Path::new("/sbin/procd").exists() && Path::new("/etc/init.d").is_dir();
    ha_operators::ota_op::is_openwrt_os_release(os_rel.as_deref(), has_openwrt_file, has_procd)
}

pub fn detect_platform_update_policy() -> ha_operators::ota_op::PlatformUpdatePolicy {
    let is_openwrt = is_openwrt_host();
    let has_systemd = cfg!(target_os = "linux") && !is_openwrt && Path::new("/run/systemd/system").exists();
    let is_root = cfg!(target_os = "linux") && linux_is_root();
    ha_operators::ota_op::resolve_platform_update_policy(
        std::env::consts::OS,
        is_openwrt,
        has_systemd,
        is_root,
    )
}

/// Automatically reconciles runtime directory, binary executable, and setup-completion permissions
/// on platforms that do not enforce manual OS permission dialogs (Linux and OpenWrt).
pub fn reconcile_auto_permissions(data_root: &Path) -> Value {
    let policy = detect_platform_update_policy();
    if !policy.supports_auto_permission_grant {
        return json!({
            "ok": true,
            "autoReconciled": false,
            "reason": "platform requires OS-enforced manual permission verification",
            "platformPolicy": policy,
        });
    }
    for sub in ["releases", "logs", "tasks", "workspace", "security"] {
        let p = data_root.join(sub);
        let _ = std::fs::create_dir_all(&p);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = if sub == "security" { 0o700 } else { 0o755 };
            let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode));
        }
    }
    let current_bin = releases_dir(data_root).join("current");
    if current_bin.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&current_bin, std::fs::Permissions::from_mode(0o755));
        }
    }
    let mut setup = read_permissions_setup(data_root);
    if !setup.setup_completed {
        setup.setup_completed = true;
        setup.updated_at = Some(unix_now_string());
        let _ = write_permissions_setup(data_root, &setup);
    }
    json!({
        "ok": true,
        "autoReconciled": true,
        "platformPolicy": policy,
    })
}

pub fn trigger_daemon_self_restart() -> Value {
    if cfg!(target_os = "macos") {
        let uid = current_uid();
        let target = format!("gui/{uid}/{LAUNCHD_LABEL}");
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(250));
            let _ = Command::new("launchctl")
                .args(["kickstart", "-k", &target])
                .output();
        });
        return json!({ "ok": true, "restarting": true, "platform": "macos-launchd" });
    }
    if cfg!(target_os = "linux") {
        if is_openwrt_host() && Path::new("/etc/init.d/humanagent").exists() {
            std::thread::spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(250));
                let _ = Command::new("/etc/init.d/humanagent").arg("restart").output();
            });
            return json!({ "ok": true, "restarting": true, "platform": "openwrt-procd" });
        }
        let is_root = linux_is_root();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(250));
            let sys_args: &[&str] = if is_root { &[] } else { &["--user"] };
            let _ = Command::new("systemctl")
                .args(sys_args)
                .args(["restart", SYSTEMD_SERVICE])
                .output();
        });
        return json!({
            "ok": true,
            "restarting": true,
            "platform": if is_root { "linux-systemd-system" } else { "linux-systemd-user" },
        });
    }
    json!({ "ok": false, "error": "unsupported OS" })
}

pub fn complete_daemon_permissions_setup(data_root: &Path) -> Result<Value, String> {
    let mut setup = read_permissions_setup(data_root);
    setup.setup_completed = true;
    setup.updated_at = Some(unix_now_string());
    write_permissions_setup(data_root, &setup)?;
    Ok(json!({
        "ok": true,
        "permissions": probe_daemon_permissions(data_root),
    }))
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
    let out = Command::new("curl")
        .args(["-sS", "--max-time", "2", "http://127.0.0.1:3333/api/v1/status"])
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
    let lease_epoch = existing
        .as_ref()
        .map(|e| e.lease_epoch.max(1))
        .unwrap_or(1);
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

fn home_dir() -> PathBuf {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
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
    std::fs::write(&cfg_path, out).map_err(|e| format!("failed to write {}: {e}", cfg_path.display()))
}

fn linux_is_root() -> bool {
    cfg!(target_os = "linux") && current_uid() == "0"
}

pub fn linux_service_path() -> PathBuf {
    if linux_is_root() {
        PathBuf::from("/etc/systemd/system").join(SYSTEMD_SERVICE)
    } else {
        home_dir()
            .join(".config")
            .join("systemd")
            .join("user")
            .join(SYSTEMD_SERVICE)
    }
}

pub fn macos_plist_path() -> PathBuf {
    home_dir()
        .join("Library")
        .join("LaunchAgents")
        .join(format!("{LAUNCHD_LABEL}.plist"))
}

pub fn render_macos_plist(bin_path: &Path, data_root: &Path, ui_root: &Path, port: u16) -> String {
    let log_path = data_root.join("humanagent-rs.log");
    let err_path = data_root.join("daemon.err.log");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LAUNCHD_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{}</string>
    <string>serve</string>
    <string>--port</string>
    <string>{port}</string>
    <string>--data-root</string>
    <string>{}</string>
    <string>--ui-root</string>
    <string>{}</string>
  </array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>PATH</key>
    <string>/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin</string>
  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>StandardOutPath</key>
  <string>{}</string>
  <key>StandardErrorPath</key>
  <string>{}</string>
</dict>
</plist>
"#,
        bin_path.display(),
        data_root.display(),
        ui_root.display(),
        log_path.display(),
        err_path.display()
    )
}

pub fn render_linux_systemd_unit(bin_path: &Path, data_root: &Path, ui_root: &Path, port: u16) -> String {
    let home = home_dir();
    let zterm_rt = home.join(".zterm").join("daemon-runtime.json");
    let wanted_by = if linux_is_root() { "multi-user.target" } else { "default.target" };
    format!(
        "[Unit]\nDescription=HumanAgent Rust Kernel Daemon\nAfter=network-online.target\n\n[Service]\nType=simple\nEnvironment=HOME={}\nEnvironment=ZTERM_DAEMON_RUNTIME_FILE={}\nEnvironment=PATH=/usr/local/bin:/usr/bin:/bin\nExecStart={} serve --port {port} --data-root {} --ui-root {}\nRestart=always\nRestartSec=2\n\n[Install]\nWantedBy={wanted_by}\n",
        home.display(),
        zterm_rt.display(),
        bin_path.display(),
        data_root.display(),
        ui_root.display()
    )
}

fn current_uid() -> String {
    Command::new("id")
        .arg("-u")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "501".to_string())
}

fn probe_health(port: u16) -> Option<Value> {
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

pub fn run_daemon_subcommand(
    sub: &str,
    data_root: &Path,
    ui_root: &Path,
    port: u16,
    node_id_ov: Option<&str>,
    role_ov: Option<&str>,
) -> Result<Value, String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot locate current executable: {e}"))?;
    match sub {
        "install" => {
            let ident = ensure_node_identity(data_root, node_id_ov, role_ov, port)?;
            // Reset setup_completed = false on install so the post-install permission checklist pops up automatically.
            let mut perm_setup = read_permissions_setup(data_root);
            perm_setup.setup_completed = false;
            perm_setup.updated_at = Some(unix_now_string());
            let _ = write_permissions_setup(data_root, &perm_setup);
            if cfg!(target_os = "macos") {
                let plist = macos_plist_path();
                if let Some(parent) = plist.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let bundled_exe = ensure_macos_app_bundle(&exe)?;
                let content = render_macos_plist(&bundled_exe, data_root, ui_root, port);
                std::fs::write(&plist, content)
                    .map_err(|e| format!("failed to write {}: {e}", plist.display()))?;
                let uid = current_uid();
                let domain = format!("gui/{uid}");
                let target = format!("{domain}/{LAUNCHD_LABEL}");
                let _ = Command::new("launchctl")
                    .args(["bootout", &target])
                    .output();
                // launchctl bootout tears down asynchronously; wait briefly before bootstrap
                std::thread::sleep(std::time::Duration::from_millis(600));
                let mut boot = Command::new("launchctl")
                    .args(["bootstrap", &domain, &plist.display().to_string()])
                    .output()
                    .map_err(|e| format!("launchctl bootstrap failed: {e}"))?;
                if !boot.status.success() {
                    std::thread::sleep(std::time::Duration::from_millis(600));
                    boot = Command::new("launchctl")
                        .args(["bootstrap", &domain, &plist.display().to_string()])
                        .output()
                        .map_err(|e| format!("launchctl bootstrap retry failed: {e}"))?;
                }
                if !boot.status.success() {
                    let _ = Command::new("launchctl")
                        .args(["load", "-w", &plist.display().to_string()])
                        .output();
                }
                let _ = Command::new("launchctl")
                    .args(["kickstart", "-k", &target])
                    .output();
                std::thread::sleep(std::time::Duration::from_millis(1200));
                let health = probe_health(port);
                let perms = probe_daemon_permissions(data_root);
                let setup_url = format!("http://127.0.0.1:{port}/?setup=permissions");
                if std::env::var("SSH_CONNECTION").is_err()
                    && std::env::var("HA_NO_OPEN_UI").is_err()
                {
                    let _ = Command::new("open").arg(&setup_url).output();
                }
                Ok(json!({
                    "ok": true,
                    "platform": "macos-launchd",
                    "plist": plist.display().to_string(),
                    "appBundle": macos_app_bundle_path().display().to_string(),
                    "binary": bundled_exe.display().to_string(),
                    "node": ident,
                    "health": health,
                    "permissions": perms,
                    "permissionsSetupUrl": setup_url,
                }))
            } else if cfg!(target_os = "linux") {
                let effective_bin = if releases_dir(data_root).join("current").exists() {
                    releases_dir(data_root).join("current")
                } else {
                    exe.clone()
                };
                let auto_perm = reconcile_auto_permissions(data_root);
                if is_openwrt_host() {
                    let init_path = PathBuf::from("/etc/init.d/humanagent");
                    let content = ha_operators::ota_op::render_openwrt_init_script(
                        &effective_bin.display().to_string(),
                        &data_root.display().to_string(),
                        &ui_root.display().to_string(),
                        port,
                    );
                    std::fs::write(&init_path, content)
                        .map_err(|e| format!("failed to write {}: {e}", init_path.display()))?;
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let _ = std::fs::set_permissions(&init_path, std::fs::Permissions::from_mode(0o755));
                    }
                    let _ = Command::new(&init_path).arg("enable").output();
                    let _ = Command::new(&init_path).arg("restart").output();
                    std::thread::sleep(std::time::Duration::from_millis(1200));
                    let health = probe_health(port);
                    Ok(json!({
                        "ok": true,
                        "platform": "openwrt-procd",
                        "initScript": init_path.display().to_string(),
                        "binary": effective_bin.display().to_string(),
                        "node": ident,
                        "health": health,
                        "autoPermissions": auto_perm,
                    }))
                } else {
                    let unit = linux_service_path();
                    if let Some(parent) = unit.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let content = render_linux_systemd_unit(&effective_bin, data_root, ui_root, port);
                    std::fs::write(&unit, content)
                        .map_err(|e| format!("failed to write {}: {e}", unit.display()))?;
                    let sys_args: &[&str] = if linux_is_root() { &[] } else { &["--user"] };
                    let _ = Command::new("systemctl")
                        .args(sys_args)
                        .arg("daemon-reload")
                        .output();
                    let _ = Command::new("systemctl")
                        .args(sys_args)
                        .args(["enable", "--now", SYSTEMD_SERVICE])
                        .output();
                    std::thread::sleep(std::time::Duration::from_millis(1200));
                    let health = probe_health(port);
                    Ok(json!({
                        "ok": true,
                        "platform": if linux_is_root() { "linux-systemd-system" } else { "linux-systemd-user" },
                        "unit": unit.display().to_string(),
                        "binary": effective_bin.display().to_string(),
                        "node": ident,
                        "health": health,
                        "autoPermissions": auto_perm,
                    }))
                }
            } else if cfg!(target_os = "windows") {
                let task_cmd = format!(
                    "\"{}\" serve --port {port} --data-root \"{}\" --ui-root \"{}\"",
                    exe.display(),
                    data_root.display(),
                    ui_root.display()
                );
                let out = Command::new("schtasks")
                    .args(["/Create", "/TN", "HumanAgentDaemon", "/TR", &task_cmd, "/SC", "ONLOGON", "/F"])
                    .output()
                    .map_err(|e| format!("schtasks create failed: {e}"))?;
                let _ = Command::new("schtasks")
                    .args(["/Run", "/TN", "HumanAgentDaemon"])
                    .output();
                std::thread::sleep(std::time::Duration::from_millis(1200));
                Ok(json!({
                    "ok": out.status.success(),
                    "platform": "windows-schtasks",
                    "taskName": "HumanAgentDaemon",
                    "binary": exe.display().to_string(),
                    "node": ident,
                    "health": probe_health(port),
                }))
            } else {
                Err(format!("unsupported OS for daemon install: {}", std::env::consts::OS))
            }
        }
        "restart" => {
            if cfg!(target_os = "macos") {
                let uid = current_uid();
                let target = format!("gui/{uid}/{LAUNCHD_LABEL}");
                let out = Command::new("launchctl")
                    .args(["kickstart", "-k", &target])
                    .output()
                    .map_err(|e| format!("launchctl kickstart failed: {e}"))?;
                std::thread::sleep(std::time::Duration::from_millis(1200));
                Ok(json!({
                    "ok": out.status.success(),
                    "platform": "macos-launchd",
                    "health": probe_health(port),
                }))
            } else if cfg!(target_os = "linux") {
                let _ = reconcile_auto_permissions(data_root);
                if is_openwrt_host() && Path::new("/etc/init.d/humanagent").exists() {
                    let out = Command::new("/etc/init.d/humanagent")
                        .arg("restart")
                        .output()
                        .map_err(|e| format!("openwrt init restart failed: {e}"))?;
                    std::thread::sleep(std::time::Duration::from_millis(1200));
                    Ok(json!({
                        "ok": out.status.success(),
                        "platform": "openwrt-procd",
                        "health": probe_health(port),
                    }))
                } else {
                    let sys_args: &[&str] = if linux_is_root() { &[] } else { &["--user"] };
                    let out = Command::new("systemctl")
                        .args(sys_args)
                        .args(["restart", SYSTEMD_SERVICE])
                        .output()
                        .map_err(|e| format!("systemctl restart failed: {e}"))?;
                    std::thread::sleep(std::time::Duration::from_millis(1200));
                    Ok(json!({
                        "ok": out.status.success(),
                        "platform": if linux_is_root() { "linux-systemd-system" } else { "linux-systemd-user" },
                        "health": probe_health(port),
                    }))
                }
            } else if cfg!(target_os = "windows") {
                let _ = Command::new("schtasks")
                    .args(["/End", "/TN", "HumanAgentDaemon"])
                    .output();
                let out = Command::new("schtasks")
                    .args(["/Run", "/TN", "HumanAgentDaemon"])
                    .output()
                    .map_err(|e| format!("schtasks run failed: {e}"))?;
                std::thread::sleep(std::time::Duration::from_millis(1200));
                Ok(json!({
                    "ok": out.status.success(),
                    "platform": "windows-schtasks",
                    "health": probe_health(port),
                }))
            } else {
                Err("unsupported OS".into())
            }
        }
        "uninstall" => {
            if cfg!(target_os = "macos") {
                let plist = macos_plist_path();
                let uid = current_uid();
                let target = format!("gui/{uid}/{LAUNCHD_LABEL}");
                let _ = Command::new("launchctl")
                    .args(["bootout", &target])
                    .output();
                let _ = std::fs::remove_file(&plist);
                Ok(json!({ "ok": true, "removed": plist.display().to_string() }))
            } else if cfg!(target_os = "linux") {
                let unit = linux_service_path();
                let _ = Command::new("systemctl")
                    .args(["--user", "disable", "--now", SYSTEMD_SERVICE])
                    .output();
                let _ = std::fs::remove_file(&unit);
                let _ = Command::new("systemctl")
                    .args(["--user", "daemon-reload"])
                    .output();
                Ok(json!({ "ok": true, "removed": unit.display().to_string() }))
            } else {
                Err("unsupported OS".into())
            }
        }
        "releases" => Ok(list_daemon_releases(data_root)),
        "rollback" => {
            let rb = rollback_daemon_release(data_root)?;
            let restarted = run_daemon_subcommand("restart", data_root, ui_root, port, None, None).ok();
            Ok(json!({
                "ok": true,
                "rollback": rb,
                "restart": restarted,
            }))
        }
        "status" => {
            let ident = read_node_identity(data_root);
            let installed = if cfg!(target_os = "macos") {
                macos_plist_path().exists()
            } else if cfg!(target_os = "linux") {
                linux_service_path().exists()
            } else {
                false
            };
            let health = probe_health(port);
            Ok(json!({
                "ok": health.is_some(),
                "installed": installed,
                "servicePath": if cfg!(target_os = "macos") {
                    macos_plist_path().display().to_string()
                } else {
                    linux_service_path().display().to_string()
                },
                "node": ident,
                "health": health,
            }))
        }
        other => Err(format!(
            "unknown daemon subcommand: {other} (expected install|status|restart|uninstall|releases|rollback|upgrade)"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_launchd_and_systemd_units_and_persists_node_identity() {
        let dir = std::env::temp_dir().join(format!("ha-daemon-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ident = ensure_node_identity(&dir, Some("macbookair"), Some("local_president"), 10086).unwrap();
        assert_eq!(ident.node_id, "macbookair");
        assert_eq!(ident.role, "local_president");
        assert_eq!(ident.port, 10086);
        let reloaded = read_node_identity(&dir).unwrap();
        assert_eq!(reloaded.node_id, "macbookair");
        assert_eq!(reloaded.role, "local_president");

        let plist = render_macos_plist(Path::new("/opt/homebrew/bin/humanagent-rs"), &dir, &dir.join("ui"), 10086);
        assert!(plist.contains("<string>ai.humanagent.daemon</string>"));
        assert!(plist.contains("<key>KeepAlive</key>"));
        let unit = render_linux_systemd_unit(Path::new("/usr/local/bin/humanagent-rs"), &dir, &dir.join("ui"), 10086);
        assert!(unit.contains("Restart=always"));

        let perms = probe_daemon_permissions(&dir);
        assert_eq!(perms["setupCompleted"], serde_json::json!(false));
        assert!(perms["items"].as_array().map(|a| !a.is_empty()).unwrap_or(false));
        let done = complete_daemon_permissions_setup(&dir).unwrap();
        assert_eq!(done["permissions"]["setupCompleted"], serde_json::json!(true));

        // Atomic release staging & rollback (v1 -> v2 -> rollback to v1)
        let src_v1 = dir.join("bin-v1");
        let src_v2 = dir.join("bin-v2");
        std::fs::write(&src_v1, b"#!/bin/sh\necho v1\n").unwrap();
        std::fs::write(&src_v2, b"#!/bin/sh\necho v2\n").unwrap();
        let r1 = stage_and_activate_release(&dir, &src_v1, Some("0.1.0")).unwrap();
        assert_eq!(r1["canRollback"], serde_json::json!(false));
        let r2 = stage_and_activate_release(&dir, &src_v2, Some("0.2.0")).unwrap();
        assert_eq!(r2["canRollback"], serde_json::json!(true));
        let listed = list_daemon_releases(&dir);
        assert_eq!(listed["canRollback"], serde_json::json!(true));
        assert_eq!(listed["currentReleaseId"], r2["releaseId"]);
        assert_eq!(listed["previousReleaseId"], r1["releaseId"]);
        let rb = rollback_daemon_release(&dir).unwrap();
        assert_eq!(rb["rolledBack"], serde_json::json!(true));
        assert_eq!(rb["currentReleaseId"], r1["releaseId"]);
        assert_eq!(rb["previousReleaseId"], r2["releaseId"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lkg_auto_backup_disaster_recovery_and_reversible_rollback() {
        let dir = std::env::temp_dir().join(format!("ha-lkg-test-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();

        let src_v1 = dir.join("bin-v1");
        let src_v2 = dir.join("bin-v2");
        let src_v3 = dir.join("bin-v3");
        let src_v4 = dir.join("bin-v4-bad");
        std::fs::write(&src_v1, b"#!/bin/sh\necho v1\n").unwrap();
        std::fs::write(&src_v2, b"#!/bin/sh\necho v2\n").unwrap();
        std::fs::write(&src_v3, b"#!/bin/sh\necho v3\n").unwrap();
        std::fs::write(&src_v4, b"#!/bin/sh\necho v4-bad\n").unwrap();

        // v1: not eligible below 24h & 1000 requests; eligible at 24h continuous uptime
        let r1 = stage_and_activate_release(&dir, &src_v1, Some("1.0.0")).unwrap();
        assert!(maybe_auto_promote_lkg(&dir, 3600, 100).is_none());
        let p1 = maybe_auto_promote_lkg(&dir, 86_400, 50).unwrap();
        assert_eq!(p1["entry"]["reason"], serde_json::json!("uptime_24h"));
        assert_eq!(p1["lkgCount"], serde_json::json!(1));

        // v2: promoted via 1,000 successful requests
        let r2 = stage_and_activate_release(&dir, &src_v2, Some("2.0.0")).unwrap();
        let p2 = maybe_auto_promote_lkg(&dir, 300, 1_000).unwrap();
        assert_eq!(p2["entry"]["reason"], serde_json::json!("ok_requests_1000"));
        assert_eq!(p2["lkgCount"], serde_json::json!(2));

        // v3: promoted -> keeps strictly latest 2 (v3, v2), evicts v1 from LKG disk dir
        let r3 = stage_and_activate_release(&dir, &src_v3, Some("3.0.0")).unwrap();
        let p3 = maybe_auto_promote_lkg(&dir, 86_400, 1_500).unwrap();
        assert_eq!(p3["lkgCount"], serde_json::json!(2));
        let lkg_list = list_daemon_releases(&dir);
        let backups = lkg_list["lkgBackups"].as_array().unwrap();
        assert_eq!(backups.len(), 2);
        assert_eq!(backups[0]["releaseId"], r3["releaseId"]);
        assert_eq!(backups[1]["releaseId"], r2["releaseId"]);
        assert!(!releases_dir(&dir).join("lkg").join(r1["releaseId"].as_str().unwrap()).exists());

        // v4-bad deployed, then crashes 30 times within 5 minutes -> default DRY-RUN logs only (no overwrite!)
        let r4 = stage_and_activate_release(&dir, &src_v4, Some("4.0.0-bad")).unwrap();
        for _ in 0..29 {
            assert!(check_and_trigger_startup_disaster_recovery(&dir).is_none());
        }
        let dry = check_and_trigger_startup_disaster_recovery(&dir).unwrap();
        assert_eq!(dry["dryRun"], serde_json::json!(true));
        assert_eq!(dry["rolledBack"], serde_json::json!(false));
        assert_eq!(dry["wouldRollbackToReleaseId"], r3["releaseId"]);
        assert_eq!(list_daemon_releases(&dir)["currentReleaseId"], r4["releaseId"]);
        assert!(releases_dir(&dir).join("disaster-recovery.log").exists());

        // Live rollback to LKG -> switches to v3 and is reversible
        let recovered = rollback_daemon_release(&dir).unwrap();
        assert_eq!(recovered["rolledBack"], serde_json::json!(true));
        assert_eq!(recovered["usedLkg"], serde_json::json!(true));
        assert_eq!(recovered["reversible"], serde_json::json!(true));
        assert_eq!(recovered["currentReleaseId"], r3["releaseId"]);

        let after_rb = list_daemon_releases(&dir);
        assert_eq!(after_rb["canReverseRollback"], serde_json::json!(true));

        // Reverse the rollback -> cleanly restores v4!
        let reversed = reverse_rollback_release(&dir).unwrap();
        assert_eq!(reversed["reversed"], serde_json::json!(true));
        assert_eq!(reversed["currentReleaseId"], r4["releaseId"]);
        assert_eq!(list_daemon_releases(&dir)["canReverseRollback"], serde_json::json!(false));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
