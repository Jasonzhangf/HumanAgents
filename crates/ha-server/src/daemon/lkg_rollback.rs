use super::ota_upgrade::{
    atomic_replace_symlink, confirm_post_upgrade_boot_healthy, ensure_node_identity,
    is_valid_ui_dir, list_daemon_releases, post_upgrade_watchdog_path, read_node_identity,
    read_post_upgrade_watchdog, read_release_manifest, write_post_upgrade_watchdog,
    write_release_manifest, DaemonReleaseManifest,
};
use super::service_install::{
    ensure_macos_app_bundle, is_openwrt_host, macos_app_bundle_path, macos_plist_path,
    probe_daemon_permissions, read_permissions_setup, reconcile_auto_permissions,
    render_linux_systemd_unit, render_macos_plist, sync_macos_plist_tuning_on_disk,
    write_permissions_setup, LAUNCHD_LABEL, SYSTEMD_SERVICE,
};
use super::{
    current_uid, linux_is_root, linux_service_path, probe_health, releases_dir, unix_now_string,
};
use ha_operators::ota_op::{
    evaluate_post_upgrade_watchdog, is_startup_crash_loop_disaster,
    select_disaster_recovery_target, DisasterRollbackState, PostUpgradeWatchdogDecision,
    DISASTER_CRASH_THRESHOLD, DISASTER_CRASH_WINDOW_SECS, POST_UPGRADE_WATCHDOG_WINDOW_SECS,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use pipeline_runtime::operators::parse_gate;

/// Injectable post-rollback hooks so macOS app-bundle re-signing and LaunchAgent plist
/// tuning run in production and remain deterministically testable without touching `~/Applications`.
pub struct RollbackHooks<'a> {
    pub sync_macos_bundle: Option<&'a dyn Fn(&Path) -> Result<PathBuf, String>>,
    pub sync_macos_plist: Option<&'a dyn Fn() -> Result<bool, String>>,
}

impl<'a> RollbackHooks<'a> {
    pub const fn platform_default() -> Self {
        Self {
            sync_macos_bundle: None,
            sync_macos_plist: None,
        }
    }
}

fn resolve_paired_ui_dir(
    explicit_ui: Option<&str>,
    manifest: &DaemonReleaseManifest,
    release_id: Option<&str>,
    binary_path: &Path,
) -> Option<PathBuf> {
    explicit_ui
        .map(PathBuf::from)
        .filter(|p| is_valid_ui_dir(p))
        .or_else(|| {
            release_id.and_then(|rid| {
                manifest
                    .history
                    .iter()
                    .find(|h| h.release_id == rid)
                    .and_then(|h| h.ui_dir.as_deref())
                    .map(PathBuf::from)
                    .filter(|p| is_valid_ui_dir(p))
            })
        })
        .or_else(|| {
            binary_path
                .parent()
                .map(|p| p.join("ui"))
                .filter(|p| is_valid_ui_dir(p))
        })
}

fn apply_rollback_target_side_effects(
    target_bin: &Path,
    paired_ui: Option<&Path>,
    ui_root: Option<&Path>,
    hooks: &RollbackHooks<'_>,
) -> Result<(bool, Option<String>), String> {
    let mut ui_restored = false;
    if let (Some(dst_ui), Some(src_ui)) = (ui_root, paired_ui) {
        ui_restored = super::ota_upgrade::sync_ui_root_from_dir(dst_ui, src_ui)?;
    }
    let mut macos_bundle_bin: Option<String> = None;
    if let Some(bundle_fn) = hooks.sync_macos_bundle {
        let bundled = bundle_fn(target_bin)?;
        macos_bundle_bin = Some(bundled.display().to_string());
    } else if cfg!(target_os = "macos") {
        let bundled = ensure_macos_app_bundle(target_bin)?;
        macos_bundle_bin = Some(bundled.display().to_string());
    }
    if let Some(plist_fn) = hooks.sync_macos_plist {
        if let Err(err) = plist_fn() {
            eprintln!("[ha-server][daemon] rollback plist tuning hook failed: {err}");
        }
    } else if cfg!(target_os = "macos") {
        if let Err(err) = sync_macos_plist_tuning_on_disk() {
            eprintln!("[ha-server][daemon] sync_macos_plist_tuning_on_disk failed: {err}");
        }
    }
    Ok((ui_restored, macos_bundle_bin))
}

fn append_disaster_recovery_log(data_root: &Path, line: &str) {
    let dir = releases_dir(data_root);
    if let Err(err) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("disaster-recovery.log"))
        .and_then(|mut f| {
            use std::io::Write;
            f.write_all(line.as_bytes())
        })
    {
        eprintln!("[ha-server][daemon] write disaster-recovery.log failed: {err}");
    }
}

pub fn rollback_to_lkg_release(
    data_root: &Path,
    reason: &str,
    target_release_id: Option<&str>,
) -> Result<Value, String> {
    let default_ui = data_root.join("ui");
    rollback_to_lkg_release_with_options(
        data_root,
        Some(&default_ui),
        reason,
        target_release_id,
        &RollbackHooks::platform_default(),
    )
}

pub fn rollback_to_lkg_release_with_options(
    data_root: &Path,
    ui_root: Option<&Path>,
    reason: &str,
    target_release_id: Option<&str>,
    hooks: &RollbackHooks<'_>,
) -> Result<Value, String> {
    let dir = releases_dir(data_root);
    let current_link = dir.join("current");
    let previous_link = dir.join("previous");
    let mut manifest = read_release_manifest(data_root);

    let target_entry = if let Some(tid) = parse_gate::first_non_empty(&[target_release_id.as_deref()])
    {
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
        return Err(format!(
            "LKG backup binary missing: {}",
            target_path.display()
        ));
    }

    let old_current_target = std::fs::read_link(&current_link).ok();
    let old_cur_id = manifest.current_release_id.clone();
    let old_ui_dir = old_current_target.as_deref().and_then(|old_bin| {
        resolve_paired_ui_dir(None, &manifest, old_cur_id.as_deref(), old_bin)
    });
    let target_ui_dir = resolve_paired_ui_dir(
        target_entry.ui_dir.as_deref(),
        &manifest,
        Some(&target_entry.release_id),
        &target_path,
    );

    let (ui_restored, macos_bundle_bin) = apply_rollback_target_side_effects(
        &target_path,
        target_ui_dir.as_deref(),
        ui_root,
        hooks,
    )?;

    atomic_replace_symlink(&current_link, &target_path)?;
    if let Some(ref old_cur) = old_current_target {
        if let Err(err) = atomic_replace_symlink(&previous_link, old_cur) {
            eprintln!("[ha-server][daemon] update previous symlink failed: {err}");
        }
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
        from_ui_dir: old_ui_dir.as_ref().map(|p| p.display().to_string()),
        to_lkg_release_id: Some(target_entry.release_id.clone()),
        to_lkg_binary_path: Some(target_entry.binary_path.clone()),
        to_lkg_ui_dir: target_ui_dir.as_ref().map(|p| p.display().to_string()),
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
        "uiRestored": ui_restored,
        "uiDir": target_ui_dir.map(|p| p.display().to_string()),
        "macosBundleBinary": macos_bundle_bin,
        "rollbackState": manifest.rollback_state,
    }))
}

/// Reverses an active rollback, restoring `current` back to the pre-rollback release recorded
/// in `rollback_state.from_binary_path`, together with paired UI and macOS app bundle.
pub fn reverse_rollback_release(data_root: &Path) -> Result<Value, String> {
    let default_ui = data_root.join("ui");
    reverse_rollback_release_with_options(
        data_root,
        Some(&default_ui),
        &RollbackHooks::platform_default(),
    )
}

pub fn reverse_rollback_release_with_options(
    data_root: &Path,
    ui_root: Option<&Path>,
    hooks: &RollbackHooks<'_>,
) -> Result<Value, String> {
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

    let restore_ui_dir = resolve_paired_ui_dir(
        rb.from_ui_dir.as_deref(),
        &manifest,
        rb.from_release_id.as_deref(),
        &restore_path,
    );
    let (ui_restored, macos_bundle_bin) = apply_rollback_target_side_effects(
        &restore_path,
        restore_ui_dir.as_deref(),
        ui_root,
        hooks,
    )?;

    let cur_lkg_target = std::fs::read_link(&current_link).ok();
    atomic_replace_symlink(&current_link, &restore_path)?;
    if let Some(ref lkg_t) = cur_lkg_target {
        if let Err(err) = atomic_replace_symlink(&previous_link, lkg_t) {
            eprintln!("[ha-server][daemon] update previous symlink failed: {err}");
        }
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
        "uiRestored": ui_restored,
        "uiDir": restore_ui_dir.map(|p| p.display().to_string()),
        "macosBundleBinary": macos_bundle_bin,
        "rollbackState": next_rb,
    }))
}

/// Evaluates the armed short-window post-upgrade boot watchdog (`releases/upgrade-pending-verify.json`).
/// When >= 3 boots happen within 90s without reaching healthy serve, executes REAL automatic
/// rollback to LKG (or `previous`), restoring paired binary + UI + macOS app bundle and logging
/// to `releases/disaster-recovery.log`.
pub fn check_and_trigger_post_upgrade_watchdog(data_root: &Path, ui_root: &Path) -> Option<Value> {
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    check_and_trigger_post_upgrade_watchdog_with_options(
        data_root,
        ui_root,
        now_secs,
        &RollbackHooks::platform_default(),
    )
}

pub fn check_and_trigger_post_upgrade_watchdog_with_options(
    data_root: &Path,
    ui_root: &Path,
    now_secs: u64,
    hooks: &RollbackHooks<'_>,
) -> Option<Value> {
    let mut state = read_post_upgrade_watchdog(data_root)?;
    let cutoff = now_secs.saturating_sub(POST_UPGRADE_WATCHDOG_WINDOW_SECS);
    state.crash_timestamps.retain(|&ts| ts >= cutoff);
    state.crash_timestamps.push(now_secs);
    if let Err(err) = write_post_upgrade_watchdog(data_root, &state) {
        eprintln!(
            "[ha-server][daemon] failed to update {}: {err}",
            post_upgrade_watchdog_path(data_root).display()
        );
    }

    let manifest = read_release_manifest(data_root);
    let rollback_already_active = manifest.rollback_state.as_ref().is_some_and(|s| {
        s.active && s.from_release_id.as_deref() == Some(state.release_id.as_str())
    });
    let has_lkg_target = select_disaster_recovery_target(
        manifest.current_release_id.as_deref(),
        &manifest.lkg_backups,
    )
    .is_some_and(|e| Path::new(&e.binary_path).exists());
    let has_prev_target = std::fs::read_link(releases_dir(data_root).join("previous"))
        .ok()
        .is_some_and(|p| p.exists());
    let has_rollback_target = has_lkg_target || has_prev_target;

    match evaluate_post_upgrade_watchdog(
        Some(&state),
        now_secs,
        has_rollback_target,
        rollback_already_active,
    ) {
        PostUpgradeWatchdogDecision::Ignore | PostUpgradeWatchdogDecision::KeepArmed => None,
        PostUpgradeWatchdogDecision::TriggerRollback => {
            let crash_count = state.crash_timestamps.len();
            match rollback_daemon_release_with_options(
                data_root,
                Some(ui_root),
                "post_upgrade_watchdog_crash_loop",
                None,
                hooks,
            ) {
                Ok(mut res) => {
                    let _cleared = confirm_post_upgrade_boot_healthy(data_root);
                    if let Some(obj) = res.as_object_mut() {
                        obj.insert("autoRollback".into(), Value::Bool(true));
                        obj.insert("crashCount".into(), json!(crash_count));
                        obj.insert("windowSecs".into(), json!(POST_UPGRADE_WATCHDOG_WINDOW_SECS));
                        obj.insert("failedReleaseId".into(), json!(state.release_id));
                    }
                    let log_line = format!(
                        "[{}] POST-UPGRADE WATCHDOG AUTO-ROLLBACK ({} crashes in {}s): {}\n",
                        unix_now_string(),
                        crash_count,
                        POST_UPGRADE_WATCHDOG_WINDOW_SECS,
                        res
                    );
                    append_disaster_recovery_log(data_root, &log_line);
                    Some(res)
                }
                Err(err) => {
                    let log_line = format!(
                        "[{}] POST-UPGRADE WATCHDOG AUTO-ROLLBACK FAILED for {}: {}\n",
                        unix_now_string(),
                        state.release_id,
                        err
                    );
                    append_disaster_recovery_log(data_root, &log_line);
                    None
                }
            }
        }
    }
}

/// Checks startup crash-loop history at daemon boot. If >= 30 starts occurred within 5 minutes
/// (system-level disaster) and a verified LKG backup exists (and we haven't already rolled back):
/// - Defaults to DRY-RUN + logging (`releases/disaster-recovery.log`), never auto-overwriting
///   `releases/current` during active development.
/// - Only executes live LKG swap when `HUMANAGENT_AUTO_ROLLBACK_EXECUTE=1` is explicitly set.
pub fn check_and_trigger_startup_disaster_recovery(data_root: &Path) -> Option<Value> {
    let execute_live = std::env::var("HUMANAGENT_AUTO_ROLLBACK_EXECUTE")
        .ok()
        .is_some_and(|v| ha_types::is_truthy_flag(&v));
    check_and_trigger_startup_disaster_recovery_with_mode(data_root, !execute_live)
}

pub fn check_and_trigger_startup_disaster_recovery_with_mode(
    data_root: &Path,
    dry_run: bool,
) -> Option<Value> {
    let dir = releases_dir(data_root);
    if let Err(err) = std::fs::create_dir_all(&dir) {
        eprintln!("[ha-server][daemon] create_dir_all {} failed: {err}", dir.display());
    }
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
        if let Err(e) = std::fs::write(&hist_path, &body) {
            eprintln!("lkg_rollback warning: failed to write startup history {}: {e}", hist_path.display());
        }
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
    if manifest
        .rollback_state
        .as_ref()
        .map(|s| s.active)
        .unwrap_or(false)
    {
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
        if let Err(e) = std::fs::write(&hist_path, "[]") {
            eprintln!("lkg_rollback warning: failed to reset startup history {}: {e}", hist_path.display());
        }
        let log_line = format!(
            "[{}] [DRY-RUN] DISASTER DETECTED (no overwrite; set HUMANAGENT_AUTO_ROLLBACK_EXECUTE=1 to auto-rollback): {}\n",
            unix_now_string(),
            report
        );
        if let Err(err) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("disaster-recovery.log"))
            .and_then(|mut f| {
                use std::io::Write;
                f.write_all(log_line.as_bytes())
            })
        {
            eprintln!("[ha-server][daemon] write disaster-recovery.log failed: {err}");
        }
        return Some(report);
    }

    match rollback_to_lkg_release(data_root, "system_disaster_crash_loop", None) {
        Ok(mut res) => {
            if let Some(obj) = res.as_object_mut() {
                obj.insert("dryRun".into(), Value::Bool(false));
            }
            if let Err(e) = std::fs::write(&hist_path, "[]") {
            eprintln!("lkg_rollback warning: failed to reset startup history {}: {e}", hist_path.display());
        }
            let log_line = format!(
                "[{}] DISASTER AUTO-RECOVERY -> LKG: {}\n",
                unix_now_string(),
                res
            );
            if let Err(err) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("disaster-recovery.log"))
                .and_then(|mut f| {
                    use std::io::Write;
                    f.write_all(log_line.as_bytes())
                })
            {
                eprintln!("[ha-server][daemon] write disaster-recovery.log failed: {err}");
            }
            Some(res)
        }
        Err(_) => None,
    }
}

/// Atomically rolls `current` symlink back — prioritizing verified LKG backups first
/// (reversibly!), and falling back to `previous` when no LKG backup exists yet.
pub fn rollback_daemon_release(data_root: &Path) -> Result<Value, String> {
    let default_ui = data_root.join("ui");
    rollback_daemon_release_with_ui(data_root, Some(&default_ui), "manual_lkg_rollback", None)
}

pub fn rollback_daemon_release_with_ui(
    data_root: &Path,
    ui_root: Option<&Path>,
    reason: &str,
    target_release_id: Option<&str>,
) -> Result<Value, String> {
    rollback_daemon_release_with_options(
        data_root,
        ui_root,
        reason,
        target_release_id,
        &RollbackHooks::platform_default(),
    )
}

pub fn rollback_daemon_release_with_options(
    data_root: &Path,
    ui_root: Option<&Path>,
    reason: &str,
    target_release_id: Option<&str>,
    hooks: &RollbackHooks<'_>,
) -> Result<Value, String> {
    let manifest = read_release_manifest(data_root);
    if let Some(tid) = parse_gate::first_non_empty(&[target_release_id.as_deref()]) {
        return rollback_to_lkg_release_with_options(data_root, ui_root, reason, Some(tid), hooks);
    }
    if let Some(target) = select_disaster_recovery_target(
        manifest.current_release_id.as_deref(),
        &manifest.lkg_backups,
    ) {
        if Path::new(&target.binary_path).exists() {
            return rollback_to_lkg_release_with_options(
                data_root,
                ui_root,
                reason,
                Some(&target.release_id),
                hooks,
            );
        }
    }

    let dir = releases_dir(data_root);
    let current_link = dir.join("current");
    let previous_link = dir.join("previous");
    let prev_target = std::fs::read_link(&previous_link)
        .map_err(|_| "no previous release or LKG backup available for rollback".to_string())?;
    if !prev_target.exists() {
        return Err(format!(
            "previous release target missing: {}",
            prev_target.display()
        ));
    }
    let old_current_target = std::fs::read_link(&current_link).ok();
    let old_cur_id = manifest.current_release_id.clone();
    let new_cur_id = manifest.previous_release_id.clone();
    let old_ui_dir = old_current_target.as_deref().and_then(|old_bin| {
        resolve_paired_ui_dir(None, &manifest, old_cur_id.as_deref(), old_bin)
    });
    let prev_ui_dir = resolve_paired_ui_dir(None, &manifest, new_cur_id.as_deref(), &prev_target);
    let (ui_restored, macos_bundle_bin) = apply_rollback_target_side_effects(
        &prev_target,
        prev_ui_dir.as_deref(),
        ui_root,
        hooks,
    )?;

    atomic_replace_symlink(&current_link, &prev_target)?;
    if let Some(ref old_cur) = old_current_target {
        if let Err(err) = atomic_replace_symlink(&previous_link, old_cur) {
            eprintln!("[ha-server][daemon] update previous symlink failed: {err}");
        }
    }

    let mut manifest = read_release_manifest(data_root);
    let old_cur_id = manifest.current_release_id.take();
    let new_cur_id = manifest.previous_release_id.take();
    manifest.current_release_id = new_cur_id.clone();
    manifest.previous_release_id = old_cur_id.clone();
    let ts = unix_now_string();
    let fallback_reason = if reason == "manual_lkg_rollback" {
        "manual_previous_rollback"
    } else {
        reason
    };
    manifest.rollback_state = Some(DisasterRollbackState {
        active: true,
        rolled_back_at: Some(ts.clone()),
        reason: Some(fallback_reason.into()),
        from_release_id: old_cur_id.clone(),
        from_binary_path: old_current_target.as_ref().map(|p| p.display().to_string()),
        from_ui_dir: old_ui_dir.as_ref().map(|p| p.display().to_string()),
        to_lkg_release_id: new_cur_id.clone(),
        to_lkg_binary_path: Some(prev_target.display().to_string()),
        to_lkg_ui_dir: prev_ui_dir.as_ref().map(|p| p.display().to_string()),
    });
    manifest.updated_at = Some(ts);
    write_release_manifest(data_root, &manifest)?;

    Ok(json!({
        "ok": true,
        "rolledBack": true,
        "usedLkg": false,
        "reversible": old_current_target.is_some(),
        "reason": fallback_reason,
        "currentReleaseId": new_cur_id,
        "previousReleaseId": old_cur_id,
        "currentTarget": prev_target.display().to_string(),
        "uiRestored": ui_restored,
        "uiDir": prev_ui_dir.map(|p| p.display().to_string()),
        "macosBundleBinary": macos_bundle_bin,
        "rollbackState": manifest.rollback_state,
    }))
}

pub fn run_daemon_subcommand(
    sub: &str,
    data_root: &Path,
    ui_root: &Path,
    port: u16,
    node_id_ov: Option<&str>,
    role_ov: Option<&str>,
) -> Result<Value, String> {
    let exe =
        std::env::current_exe().map_err(|e| format!("cannot locate current executable: {e}"))?;
    use ha_operators::server_wire_op::{parse_daemon_cli_action, DaemonCliAction};
    match parse_daemon_cli_action(sub) {
        Some(DaemonCliAction::Install) => {
            let ident = ensure_node_identity(data_root, node_id_ov, role_ov, port)?;
            // Reset setup_completed = false on install so the post-install permission checklist pops up automatically.
            let mut perm_setup = read_permissions_setup(data_root);
            perm_setup.setup_completed = false;
            perm_setup.updated_at = Some(unix_now_string());
            if let Err(err) = write_permissions_setup(data_root, &perm_setup) {
                eprintln!("[ha-daemon] write_permissions_setup failed: {err}");
            }
            if cfg!(target_os = "macos") {
                let plist = macos_plist_path();
                if let Some(parent) = plist.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
                }
                let bundled_exe = ensure_macos_app_bundle(&exe)?;
                let content = render_macos_plist(&bundled_exe, data_root, ui_root, port);
                std::fs::write(&plist, content)
                    .map_err(|e| format!("failed to write {}: {e}", plist.display()))?;
                let uid = current_uid();
                let domain = format!("gui/{uid}");
                let target = format!("{domain}/{LAUNCHD_LABEL}");
                if let Err(err) = Command::new("launchctl")
                    .args(["bootout", &target])
                    .output()
                {
                    eprintln!("[ha-server][daemon] launchctl bootout {target} failed: {err}");
                }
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
                    if let Err(err) = Command::new("launchctl")
                        .args(["load", "-w", &plist.display().to_string()])
                        .output()
                    {
                        eprintln!("[ha-server][daemon] launchctl load -w {} failed: {err}", plist.display());
                    }
                }
                if let Err(err) = Command::new("launchctl")
                    .args(["kickstart", "-k", &target])
                    .output()
                {
                    eprintln!("[ha-server][daemon] launchctl kickstart -k {target} failed: {err}");
                }
                std::thread::sleep(std::time::Duration::from_millis(1200));
                let health = probe_health(port);
                let perms = probe_daemon_permissions(data_root);
                let setup_url = format!("http://127.0.0.1:{port}/?setup=permissions");
                if std::env::var("SSH_CONNECTION").is_err()
                    && std::env::var("HA_NO_OPEN_UI").is_err()
                {
                    if let Err(err) = Command::new("open").arg(&setup_url).output() {
                        eprintln!("[ha-server][daemon] open {setup_url} failed: {err}");
                    }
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
                        if let Err(err) = std::fs::set_permissions(&init_path, std::fs::Permissions::from_mode(0o755)) {
                            eprintln!("[ha-server][daemon] set_permissions {} failed: {err}", init_path.display());
                        }
                    }
                    if let Err(err) = Command::new(&init_path).arg("enable").output() {
                        eprintln!("[ha-server][daemon] {} enable failed: {err}", init_path.display());
                    }
                    if let Err(err) = Command::new(&init_path).arg("restart").output() {
                        eprintln!("[ha-server][daemon] {} restart failed: {err}", init_path.display());
                    }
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
                        std::fs::create_dir_all(parent)
                            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
                    }
                    let content = render_linux_systemd_unit(&effective_bin, data_root, ui_root, port);
                    std::fs::write(&unit, content)
                        .map_err(|e| format!("failed to write {}: {e}", unit.display()))?;
                    let sys_args: &[&str] = if linux_is_root() { &[] } else { &["--user"] };
                    if let Err(err) = Command::new("systemctl")
                        .args(sys_args)
                        .arg("daemon-reload")
                        .output()
                    {
                        eprintln!("[ha-server][daemon] systemctl daemon-reload failed: {err}");
                    }
                    if let Err(err) = Command::new("systemctl")
                        .args(sys_args)
                        .args(["enable", "--now", SYSTEMD_SERVICE])
                        .output()
                    {
                        eprintln!("[ha-server][daemon] systemctl enable --now {SYSTEMD_SERVICE} failed: {err}");
                    }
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
                if let Err(err) = Command::new("schtasks")
                    .args(["/Run", "/TN", "HumanAgentDaemon"])
                    .output()
                {
                    eprintln!("[ha-server][daemon] schtasks /Run failed: {err}");
                }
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
        Some(DaemonCliAction::Restart) => {
            if cfg!(target_os = "macos") {
                let uid = current_uid();
                let domain = format!("gui/{uid}");
                let target = format!("{domain}/{LAUNCHD_LABEL}");
                let plist = macos_plist_path();
                let plist_upgraded = sync_macos_plist_tuning_on_disk().unwrap_or(false);
                let daemon_pid = std::fs::read_to_string(data_root.join("runtime.lock"))
                    .ok()
                    .and_then(|s| s.lines().next()?.trim().parse::<u32>().ok());
                let is_external_cli = daemon_pid != Some(std::process::id());
                if plist_upgraded && is_external_cli && plist.is_file() {
                    if let Err(err) = Command::new("launchctl")
                        .args(["bootout", &target])
                        .output()
                    {
                        eprintln!("[ha-server][daemon] launchctl bootout {target} failed: {err}");
                    }
                    std::thread::sleep(std::time::Duration::from_millis(450));
                    if let Err(err) = Command::new("launchctl")
                        .args(["bootstrap", &domain, &plist.display().to_string()])
                        .output()
                    {
                        eprintln!("[ha-server][daemon] launchctl bootstrap {} failed: {err}", plist.display());
                    }
                }
                let out = Command::new("launchctl")
                    .args(["kickstart", "-k", &target])
                    .output()
                    .map_err(|e| format!("launchctl kickstart failed: {e}"))?;
                std::thread::sleep(std::time::Duration::from_millis(1200));
                Ok(json!({
                    "ok": out.status.success(),
                    "platform": "macos-launchd",
                    "plistUpgraded": plist_upgraded,
                    "health": probe_health(port),
                }))
            } else if cfg!(target_os = "linux") {
                drop(reconcile_auto_permissions(data_root));
                let openwrt_init = if Path::new("/etc/init.d/humanagent-rs").exists() {
                    Some("/etc/init.d/humanagent-rs")
                } else if Path::new("/etc/init.d/humanagent").exists() {
                    Some("/etc/init.d/humanagent")
                } else {
                    None
                };
                if let Some(init_script) = openwrt_init.filter(|_| is_openwrt_host()) {
                    if let Err(err) = Command::new(init_script).arg("stop").output() {
                        eprintln!("[ha-server][daemon] {init_script} stop failed: {err}");
                    }
                    std::thread::sleep(std::time::Duration::from_millis(400));
                    let out = Command::new(init_script)
                        .arg("start")
                        .output()
                        .map_err(|e| format!("openwrt init start failed: {e}"))?;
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
                if let Err(err) = Command::new("schtasks")
                    .args(["/End", "/TN", "HumanAgentDaemon"])
                    .output()
                {
                    eprintln!("[ha-server][daemon] schtasks /End failed: {err}");
                }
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
        Some(DaemonCliAction::Uninstall) => {
            if cfg!(target_os = "macos") {
                let plist = macos_plist_path();
                let uid = current_uid();
                let target = format!("gui/{uid}/{LAUNCHD_LABEL}");
                if let Err(err) = Command::new("launchctl")
                    .args(["bootout", &target])
                    .output()
                {
                    eprintln!("[ha-server][daemon] launchctl bootout {target} failed: {err}");
                }
                if let Err(err) = std::fs::remove_file(&plist) {
                    if err.kind() != std::io::ErrorKind::NotFound {
                        eprintln!("[ha-server][daemon] remove_file {} failed: {err}", plist.display());
                    }
                }
                Ok(json!({ "ok": true, "removed": plist.display().to_string() }))
            } else if cfg!(target_os = "linux") {
                let unit = linux_service_path();
                if let Err(err) = Command::new("systemctl")
                    .args(["--user", "disable", "--now", SYSTEMD_SERVICE])
                    .output()
                {
                    eprintln!("[ha-server][daemon] systemctl disable --now {SYSTEMD_SERVICE} failed: {err}");
                }
                if let Err(err) = std::fs::remove_file(&unit) {
                    if err.kind() != std::io::ErrorKind::NotFound {
                        eprintln!("[ha-server][daemon] remove_file {} failed: {err}", unit.display());
                    }
                }
                if let Err(err) = Command::new("systemctl")
                    .args(["--user", "daemon-reload"])
                    .output()
                {
                    eprintln!("[ha-server][daemon] systemctl daemon-reload failed: {err}");
                }
                Ok(json!({ "ok": true, "removed": unit.display().to_string() }))
            } else {
                Err("unsupported OS".into())
            }
        }
        Some(DaemonCliAction::Releases) => Ok(list_daemon_releases(data_root)),
        Some(DaemonCliAction::Rollback) => {
            let rb = rollback_daemon_release_with_ui(
                data_root,
                Some(ui_root),
                "manual_lkg_rollback",
                None,
            )?;
            let restarted = run_daemon_subcommand("restart", data_root, ui_root, port, None, None).ok();
            Ok(json!({
                "ok": true,
                "rollback": rb,
                "restart": restarted,
            }))
        }
        Some(DaemonCliAction::Status) => {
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
        None => Err(format!(
            "unknown daemon subcommand: {sub} (expected install|status|restart|uninstall|releases|rollback|upgrade)"
        )),
    }
}

#[cfg(test)]
mod rollback_watchdog_tests {
    use super::*;
    use crate::daemon::{
        arm_post_upgrade_watchdog, promote_current_to_lkg_with_ui, read_post_upgrade_watchdog,
        stage_and_activate_release_with_ui,
    };
    use std::cell::RefCell;

    fn temp_base(tag: &str) -> PathBuf {
        let temp_root = if Path::new("/Volumes/extension/tmp").exists() {
            PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir().join("humanagent")
        };
        let base = temp_root.join(format!("lkg-rb-{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    fn seed_release(base: &Path, label: &str, html: &str) -> (PathBuf, PathBuf) {
        let bin = base.join(format!("src-bin-{label}"));
        std::fs::write(&bin, format!("binary-{label}").repeat(200)).unwrap();
        let ui = base.join(format!("src-ui-{label}"));
        std::fs::create_dir_all(&ui).unwrap();
        std::fs::write(ui.join("index.html"), html).unwrap();
        (bin, ui)
    }

    #[test]
    fn rollback_and_reverse_rollback_restore_ui_and_invoke_macos_hooks() {
        let base = temp_base("ui-and-hooks");
        let ui_root = base.join("ui");
        let (bin1, ui1) = seed_release(&base, "v1", "<html>v1</html>");
        let (bin2, ui2) = seed_release(&base, "v2", "<html>v2</html>");

        let r1 = stage_and_activate_release_with_ui(&base, &bin1, Some(&ui1), Some("1.0.0")).unwrap();
        let r1_id = r1["releaseId"].as_str().unwrap().to_string();
        super::super::ota_upgrade::sync_ui_root_from_dir(&ui_root, &ui1).unwrap();
        promote_current_to_lkg_with_ui(&base, &ui_root, "manual", 100, 10).unwrap();

        let r2 = stage_and_activate_release_with_ui(&base, &bin2, Some(&ui2), Some("2.0.0")).unwrap();
        let r2_id = r2["releaseId"].as_str().unwrap().to_string();
        super::super::ota_upgrade::sync_ui_root_from_dir(&ui_root, &ui2).unwrap();

        let bundled_targets = RefCell::new(Vec::<PathBuf>::new());
        let plist_calls = RefCell::new(0usize);
        let bundle_hook = |p: &Path| {
            bundled_targets.borrow_mut().push(p.to_path_buf());
            Ok(base.join("HumanAgent.app/Contents/MacOS/humanagent-rs"))
        };
        let plist_hook = || {
            *plist_calls.borrow_mut() += 1;
            Ok(true)
        };
        let hooks = RollbackHooks {
            sync_macos_bundle: Some(&bundle_hook),
            sync_macos_plist: Some(&plist_hook),
        };

        let rb = rollback_daemon_release_with_options(
            &base,
            Some(&ui_root),
            "manual_lkg_rollback",
            None,
            &hooks,
        )
        .unwrap();
        assert_eq!(rb["rolledBack"], json!(true));
        assert_eq!(rb["usedLkg"], json!(true));
        assert_eq!(rb["uiRestored"], json!(true));
        assert_eq!(rb["currentReleaseId"], json!(r1_id));
        assert_eq!(std::fs::read_to_string(ui_root.join("index.html")).unwrap(), "<html>v1</html>");
        assert_eq!(bundled_targets.borrow().len(), 1);
        assert!(bundled_targets.borrow()[0].ends_with("humanagent-rs"));
        assert!(bundled_targets.borrow()[0].to_string_lossy().contains(&r1_id));
        assert_eq!(*plist_calls.borrow(), 1);

        let rev = reverse_rollback_release_with_options(&base, Some(&ui_root), &hooks).unwrap();
        assert_eq!(rev["reversed"], json!(true));
        assert_eq!(rev["uiRestored"], json!(true));
        assert_eq!(rev["currentReleaseId"], json!(r2_id));
        assert_eq!(std::fs::read_to_string(ui_root.join("index.html")).unwrap(), "<html>v2</html>");
        assert_eq!(bundled_targets.borrow().len(), 2);
        assert!(bundled_targets.borrow()[1].to_string_lossy().contains(&r2_id));
        assert_eq!(*plist_calls.borrow(), 2);

        if let Err(err) = std::fs::remove_dir_all(&base) {
            eprintln!("[test] cleanup {} failed: {err}", base.display());
        }
    }

    #[test]
    fn previous_fallback_rollback_restores_paired_ui_and_invokes_macos_hooks() {
        let base = temp_base("prev-fallback");
        let ui_root = base.join("ui");
        let (bin1, ui1) = seed_release(&base, "v1", "<html>v1-prev</html>");
        let (bin2, ui2) = seed_release(&base, "v2", "<html>v2-cur</html>");

        let r1 = stage_and_activate_release_with_ui(&base, &bin1, Some(&ui1), Some("1.0.0")).unwrap();
        let r1_id = r1["releaseId"].as_str().unwrap().to_string();
        super::super::ota_upgrade::sync_ui_root_from_dir(&ui_root, &ui1).unwrap();
        stage_and_activate_release_with_ui(&base, &bin2, Some(&ui2), Some("2.0.0")).unwrap();
        super::super::ota_upgrade::sync_ui_root_from_dir(&ui_root, &ui2).unwrap();

        let bundled_targets = RefCell::new(Vec::<PathBuf>::new());
        let bundle_hook = |p: &Path| {
            bundled_targets.borrow_mut().push(p.to_path_buf());
            Ok(base.join("HumanAgent.app/Contents/MacOS/humanagent-rs"))
        };
        let plist_hook = || Ok(true);
        let hooks = RollbackHooks {
            sync_macos_bundle: Some(&bundle_hook),
            sync_macos_plist: Some(&plist_hook),
        };

        let rb = rollback_daemon_release_with_options(
            &base,
            Some(&ui_root),
            "manual_lkg_rollback",
            None,
            &hooks,
        )
        .unwrap();
        assert_eq!(rb["usedLkg"], json!(false));
        assert_eq!(rb["uiRestored"], json!(true));
        assert_eq!(rb["currentReleaseId"], json!(r1_id));
        assert_eq!(std::fs::read_to_string(ui_root.join("index.html")).unwrap(), "<html>v1-prev</html>");
        assert_eq!(bundled_targets.borrow().len(), 1);

        if let Err(err) = std::fs::remove_dir_all(&base) {
            eprintln!("[test] cleanup {} failed: {err}", base.display());
        }
    }

    #[test]
    fn post_upgrade_watchdog_rolls_back_on_3_crashes_in_90s_and_disarms_on_healthy_boot() {
        let base = temp_base("watchdog-auto-rb");
        let ui_root = base.join("ui");
        let (bin1, ui1) = seed_release(&base, "v1", "<html>v1-lkg</html>");
        let (bin2, ui2) = seed_release(&base, "v2", "<html>v2-broken</html>");

        let r1 = stage_and_activate_release_with_ui(&base, &bin1, Some(&ui1), Some("1.0.0")).unwrap();
        let r1_id = r1["releaseId"].as_str().unwrap().to_string();
        super::super::ota_upgrade::sync_ui_root_from_dir(&ui_root, &ui1).unwrap();
        promote_current_to_lkg_with_ui(&base, &ui_root, "manual", 100, 10).unwrap();

        let r2 = stage_and_activate_release_with_ui(&base, &bin2, Some(&ui2), Some("2.0.0")).unwrap();
        let r2_id = r2["releaseId"].as_str().unwrap().to_string();
        super::super::ota_upgrade::sync_ui_root_from_dir(&ui_root, &ui2).unwrap();

        arm_post_upgrade_watchdog(&base, &r2_id, Some(&r1_id), 1_000).unwrap();
        assert!(read_post_upgrade_watchdog(&base).is_some());

        let bundle_calls = RefCell::new(0usize);
        let bundle_hook = |_p: &Path| {
            *bundle_calls.borrow_mut() += 1;
            Ok(base.join("HumanAgent.app/Contents/MacOS/humanagent-rs"))
        };
        let plist_hook = || Ok(true);
        let hooks = RollbackHooks {
            sync_macos_bundle: Some(&bundle_hook),
            sync_macos_plist: Some(&plist_hook),
        };

        // First two crashes within 90s keep watchdog armed and do not roll back.
        assert!(check_and_trigger_post_upgrade_watchdog_with_options(&base, &ui_root, 1_010, &hooks).is_none());
        assert!(check_and_trigger_post_upgrade_watchdog_with_options(&base, &ui_root, 1_040, &hooks).is_none());
        assert_eq!(*bundle_calls.borrow(), 0);
        assert_eq!(std::fs::read_to_string(ui_root.join("index.html")).unwrap(), "<html>v2-broken</html>");

        // Third crash within 90s triggers REAL automatic rollback + bundle hook + UI restore + log.
        let recovered = check_and_trigger_post_upgrade_watchdog_with_options(&base, &ui_root, 1_080, &hooks)
            .expect("3rd crash in 90s must trigger auto-rollback");
        assert_eq!(recovered["rolledBack"], json!(true));
        assert_eq!(recovered["autoRollback"], json!(true));
        assert_eq!(recovered["crashCount"], json!(3));
        assert_eq!(recovered["currentReleaseId"], json!(r1_id));
        assert_eq!(recovered["uiRestored"], json!(true));
        assert_eq!(std::fs::read_to_string(ui_root.join("index.html")).unwrap(), "<html>v1-lkg</html>");
        assert_eq!(*bundle_calls.borrow(), 1);
        assert!(read_post_upgrade_watchdog(&base).is_none(), "watchdog must be cleared after rollback");
        let log = std::fs::read_to_string(releases_dir(&base).join("disaster-recovery.log")).unwrap();
        assert!(log.contains("POST-UPGRADE WATCHDOG AUTO-ROLLBACK"));

        // Healthy boot disarms an armed watchdog.
        arm_post_upgrade_watchdog(&base, &r2_id, Some(&r1_id), 2_000).unwrap();
        assert!(confirm_post_upgrade_boot_healthy(&base));
        assert!(!confirm_post_upgrade_boot_healthy(&base));
        assert!(read_post_upgrade_watchdog(&base).is_none());

        if let Err(err) = std::fs::remove_dir_all(&base) {
            eprintln!("[test] cleanup {} failed: {err}", base.display());
        }
    }
}
