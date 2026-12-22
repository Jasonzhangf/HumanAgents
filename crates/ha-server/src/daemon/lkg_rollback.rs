use super::ota_upgrade::{
    atomic_replace_symlink, ensure_node_identity, list_daemon_releases, read_node_identity,
    read_release_manifest, write_release_manifest,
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
    is_startup_crash_loop_disaster, select_disaster_recovery_target, DisasterRollbackState,
    DISASTER_CRASH_THRESHOLD, DISASTER_CRASH_WINDOW_SECS,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use pipeline_runtime::operators::parse_gate;

pub fn rollback_to_lkg_release(
    data_root: &Path,
    reason: &str,
    target_release_id: Option<&str>,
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
    let manifest = read_release_manifest(data_root);
    if let Some(target) = select_disaster_recovery_target(
        manifest.current_release_id.as_deref(),
        &manifest.lkg_backups,
    ) {
        if Path::new(&target.binary_path).exists() {
            return rollback_to_lkg_release(
                data_root,
                "manual_lkg_rollback",
                Some(&target.release_id),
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
    match sub {
        "install" => {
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
        "restart" => {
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
        "uninstall" => {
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
