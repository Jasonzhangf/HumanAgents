use super::{
    current_uid, home_dir, linux_is_root, permissions_setup_path, releases_dir, unix_now_string,
};
use ha_operators::daemon_permission_op::{
    plan_daemon_permissions, resolve_daemon_permission_activation, DaemonPermissionSignal,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const LAUNCHD_LABEL: &str = "ai.humanagent.daemon";
pub const SYSTEMD_SERVICE: &str = "humanagent-rs.service";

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
    std::fs::create_dir_all(data_root)
        .map_err(|e| format!("failed to create {}: {e}", data_root.display()))?;
    let body = serde_json::to_string_pretty(state)
        .map_err(|e| format!("failed to serialize permissions-setup.json: {e}"))?;
    std::fs::write(permissions_setup_path(data_root), body)
        .map_err(|e| format!("failed to write permissions-setup.json: {e}"))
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
    std::fs::File::open(&tcc_db).is_ok()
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


pub fn render_macos_info_plist() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>zh_CN</string>
  <key>CFBundleDisplayName</key>
  <string>HumanAgent Daemon</string>
  <key>CFBundleExecutable</key>
  <string>humanagent-rs</string>
  <key>CFBundleIdentifier</key>
  <string>{LAUNCHD_LABEL}</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>HumanAgent Daemon</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>0.1.0</string>
  <key>CFBundleVersion</key>
  <string>1</string>
  <key>LSUIElement</key>
  <true/>
  <key>NSAppleEventsUsageDescription</key>
  <string>HumanAgent Daemon 需要应用自动化权限以协同终端和桌面应用完成任务。</string>
  <key>NSDesktopFolderUsageDescription</key>
  <string>HumanAgent Daemon 需要访问桌面目录以读写项目文件。</string>
  <key>NSDocumentsFolderUsageDescription</key>
  <string>HumanAgent Daemon 需要访问文稿目录以读写项目文件。</string>
  <key>NSDownloadsFolderUsageDescription</key>
  <string>HumanAgent Daemon 需要访问下载目录以读取任务附件。</string>
  <key>NSRemovableVolumesUsageDescription</key>
  <string>HumanAgent Daemon 需要访问外置卷目录以读取发布包、工作区和任务日志。</string>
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
            if let Err(err) = std::fs::set_permissions(&tmp_bin, std::fs::Permissions::from_mode(0o755)) {
                eprintln!("[ha-server][daemon] set_permissions {} failed: {err}", tmp_bin.display());
            }
        }
        std::fs::rename(&tmp_bin, &dest_bin)
            .map_err(|e| format!("failed to place bundled binary: {e}"))?;
    }
    let explicit_identity = std::env::var("HUMANAGENT_MAC_SIGN_IDENTITY")
        .or_else(|_| std::env::var("APPLE_SIGN_IDENTITY"))
        .ok();
    let keychain_path = std::env::var("HUMANAGENT_MAC_KEYCHAIN")
        .map(PathBuf::from)
        .unwrap_or_else(|_| home_dir().join("Library/Keychains/login.keychain-db"));
    let keychain_exists = keychain_path.is_file();

    let mut sec_cmd = Command::new("/usr/bin/security");
    sec_cmd.args(["find-identity", "-v", "-p", "codesigning"]);
    if keychain_exists {
        sec_cmd.arg(&keychain_path);
    }
    let find_stdout = sec_cmd
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();

    let sign_identity = ha_operators::daemon_permission_op::resolve_macos_signing_identity(
        explicit_identity.as_deref(),
        &find_stdout,
    )?;

    let entitlements_dir = home_dir().join(".humanagent");
    std::fs::create_dir_all(&entitlements_dir)
        .map_err(|e| format!("failed to create {}: {e}", entitlements_dir.display()))?;
    let entitlements_path = entitlements_dir.join("daemon-entitlements.plist");
    std::fs::write(
        &entitlements_path,
        ha_operators::daemon_permission_op::render_macos_daemon_jit_entitlements_plist(),
    )
    .map_err(|e| format!("failed to write {}: {e}", entitlements_path.display()))?;
    let entitlements_path_str = entitlements_path.display().to_string();

    let app_dir_str = app_dir.display().to_string();
    let src_canonical = src_bin.canonicalize().ok();
    let dest_canonical = dest_bin.canonicalize().ok();
    if src_bin.is_file() && src_canonical != dest_canonical {
        sign_and_verify_macos_daemon_target(
            src_bin,
            &sign_identity,
            &keychain_path,
            keychain_exists,
            &entitlements_path_str,
            false,
        )?;
    }
    sign_and_verify_macos_daemon_target(
        &app_dir,
        &sign_identity,
        &keychain_path,
        keychain_exists,
        &entitlements_path_str,
        true,
    )?;
    drop(app_dir_str);
    Ok(dest_bin)
}

fn sign_and_verify_macos_daemon_target(
    target: &Path,
    sign_identity: &str,
    keychain_path: &Path,
    keychain_exists: bool,
    entitlements_path_str: &str,
    deep: bool,
) -> Result<(), String> {
    let target_str = target.display().to_string();
    let keychain_str = keychain_path.display().to_string();
    let mut sign_cmd = Command::new("/usr/bin/codesign");
    sign_cmd.arg("--force");
    if deep {
        sign_cmd.arg("--deep");
    }
    sign_cmd.args([
        "--sign",
        sign_identity,
        "--options",
        "runtime",
        "--entitlements",
        entitlements_path_str,
        "--timestamp=none",
        "--identifier",
        LAUNCHD_LABEL,
    ]);
    if keychain_exists {
        sign_cmd.args(["--keychain", &keychain_str]);
    }
    sign_cmd.arg(&target_str);
    let sign_out = sign_cmd
        .output()
        .map_err(|e| format!("failed to run codesign for {}: {e}", target.display()))?;
    if !sign_out.status.success() {
        return Err(format!(
            "codesign {} with identity `{sign_identity}` failed: {}",
            target.display(),
            String::from_utf8_lossy(&sign_out.stderr).trim()
        ));
    }

    let mut verify_cmd = Command::new("/usr/bin/codesign");
    verify_cmd.args(["--verify", "--strict"]);
    if deep {
        verify_cmd.arg("--deep");
    }
    verify_cmd.arg(&target_str);
    let verify_out = verify_cmd
        .output()
        .map_err(|e| format!("failed to verify codesign for {}: {e}", target.display()))?;
    if !verify_out.status.success() {
        return Err(format!(
            "codesign --verify failed for {}: {}",
            target.display(),
            String::from_utf8_lossy(&verify_out.stderr).trim()
        ));
    }

    let dv_out = Command::new("/usr/bin/codesign")
        .args(["-dv", "--verbose=2", &target_str])
        .output()
        .map_err(|e| format!("failed to inspect codesign for {}: {e}", target.display()))?;
    let dv_combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&dv_out.stdout),
        String::from_utf8_lossy(&dv_out.stderr)
    );
    ha_operators::daemon_permission_op::validate_macos_codesign_verify_output(&dv_combined)?;

    let ent_out = Command::new("/usr/bin/codesign")
        .args(["-d", "--entitlements", ":-", &target_str])
        .output()
        .map_err(|e| format!("failed to inspect entitlements for {}: {e}", target.display()))?;
    let ent_combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&ent_out.stdout),
        String::from_utf8_lossy(&ent_out.stderr)
    );
    ha_operators::daemon_permission_op::validate_macos_daemon_entitlements_output(&ent_combined)?;
    Ok(())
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

    let mut signals: Vec<DaemonPermissionSignal> = Vec::new();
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

        signals.extend([
            DaemonPermissionSignal { id: "full_disk_access", granted: fda_ok, in_process_granted: in_proc_fda, },
            DaemonPermissionSignal { id: "files_and_folders", granted: folders_ok, in_process_granted: in_proc_folders, },
            DaemonPermissionSignal { id: "accessibility", granted: acc_ok, in_process_granted: in_proc_acc, },
            DaemonPermissionSignal { id: "automation", granted: auto_ok, in_process_granted: in_proc_auto, },
            DaemonPermissionSignal { id: "screen_recording", granted: screen_ok, in_process_granted: in_proc_screen, },
        ]);
    } else {
        let folders_ok = probe_files_and_folders();
        signals.push(DaemonPermissionSignal {
            id: "files_and_folders",
            granted: folders_ok,
            in_process_granted: folders_ok,
        });
    }
    let zterm_ok = probe_zterm_ready();
    signals.push(DaemonPermissionSignal {
        id: "zterm_daemon",
        granted: zterm_ok,
        in_process_granted: zterm_ok,
    });
    let rcc_ok = probe_rcc_ready();
    signals.push(DaemonPermissionSignal {
        id: "rcc_provider",
        granted: rcc_ok,
        in_process_granted: rcc_ok,
    });

    let items: Vec<PermissionCheckItem> = plan_daemon_permissions(
        if is_macos { "macos" } else { "other" },
        &signals,
    )
    .into_iter()
    .map(|item| PermissionCheckItem {
        id: item.id.into(),
        name: item.name.into(),
        category: item.category.into(),
        required: item.required,
        status: item.status.into(),
        needs_restart: item.needs_restart,
        reason: item.reason.into(),
        action_hint: item.action_hint.into(),
        settings_url: item.settings_url.map(str::to_string),
        can_activate: item.can_activate,
    })
    .collect();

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

    let spec = resolve_daemon_permission_activation(id)
        .ok_or_else(|| format!("unknown permission id: {id}"))?;

    let mut tcc_already = false;
    if cfg!(target_os = "macos") {
        match ha_operators::server_wire_op::parse_macos_tcc_request_kind(spec.tcc_request) {
            Some(ha_operators::server_wire_op::MacosTccRequestKind::Accessibility) => {
                tcc_already = crate::macos_tcc::request_accessibility();
            }
            Some(ha_operators::server_wire_op::MacosTccRequestKind::ScreenRecording) => {
                tcc_already = crate::macos_tcc::request_screen_recording();
            }
            Some(ha_operators::server_wire_op::MacosTccRequestKind::Automation) => {
                std::thread::spawn(|| {
                    let _ignored = crate::macos_tcc::request_automation();
                });
            }
            None => {}
        }
        let should_open_settings = !spec.settings_url.is_empty()
            && (spec.open_settings_always
                || (spec.open_settings_if_not_already && !tcc_already));
        if should_open_settings {
            if let Err(err) = Command::new("open").arg(spec.settings_url).output() {
                eprintln!(
                    "[ha-server][daemon] open {} failed: {err}",
                    spec.settings_url
                );
            }
        }
        if spec.reveal_binary {
            if let Err(err) = Command::new("open").args(["-R", &reveal_target]).output() {
                eprintln!("[ha-server][daemon] open -R {reveal_target} failed: {err}");
            }
        }
    }

    let message = pipeline_runtime::operators::parse_gate::render_template(
        spec.message_template,
        &[("target", &reveal_target)],
    )
    .map_err(|err| format!("invalid daemon permission message template: {err}"))?;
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
    let has_systemd =
        cfg!(target_os = "linux") && !is_openwrt && Path::new("/run/systemd/system").exists();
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
    for row in ha_operators::daemon_permission_op::daemon_auto_permission_dirs() {
        let p = data_root.join(row.0);
        if let Err(err) = std::fs::create_dir_all(&p) {
            eprintln!("[ha-server][daemon] create_dir_all {} failed: {err}", p.display());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Err(err) = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(row.1)) {
                eprintln!("[ha-server][daemon] set_permissions {} failed: {err}", p.display());
            }
        }
    }
    let current_bin = releases_dir(data_root).join("current");
    if current_bin.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Err(err) = std::fs::set_permissions(&current_bin, std::fs::Permissions::from_mode(0o755)) {
                eprintln!("[ha-server][daemon] set_permissions {} failed: {err}", current_bin.display());
            }
        }
    }
    let mut setup = read_permissions_setup(data_root);
    if !setup.setup_completed {
        setup.setup_completed = true;
        setup.updated_at = Some(unix_now_string());
        if let Err(err) = write_permissions_setup(data_root, &setup) {
            eprintln!("[ha-server][daemon] write_permissions_setup failed: {err}");
        }
    }
    json!({
        "ok": true,
        "autoReconciled": true,
        "platformPolicy": policy,
    })
}

fn shell_single_quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', "'\\''"))
}

fn build_macos_launchd_kickstart_cmd(uid: &str, plist_path: &Path) -> String {
    let target = format!("gui/{uid}/{LAUNCHD_LABEL}");
    let plist_q = shell_single_quote(&plist_path.to_string_lossy());
    format!(
        "sleep 0.7; launchctl bootstrap gui/{uid} {plist_q} >/dev/null 2>&1 || true; launchctl kickstart -k {target} >/dev/null 2>&1 || true"
    )
}

fn parse_data_root_from_args(args: &[std::ffi::OsString], fallback: PathBuf) -> PathBuf {
    let mut i = 0;
    while i < args.len() {
        let s = args[i].to_string_lossy();
        if s == "--data-root" {
            if let Some(next) = args.get(i + 1) {
                let p = PathBuf::from(next);
                if !p.as_os_str().is_empty() {
                    return p;
                }
            }
        } else if let Some(rest) = s.strip_prefix("--data-root=") {
            if !rest.is_empty() {
                return PathBuf::from(rest);
            }
        }
        i += 1;
    }
    fallback
}

fn resolve_macos_self_restart_binary(
    data_root: &Path,
    current_exe: Option<PathBuf>,
) -> Option<PathBuf> {
    let current_link = releases_dir(data_root).join("current");
    if current_link.is_file() {
        return Some(current_link);
    }
    current_exe
}

fn build_macos_standalone_respawn_args(
    bin: &Path,
    forwarded_args: &[std::ffi::OsString],
) -> Vec<std::ffi::OsString> {
    let mut argv = Vec::with_capacity(forwarded_args.len() + 4);
    argv.push(std::ffi::OsString::from("-c"));
    argv.push(std::ffi::OsString::from("sleep 0.7; exec \"$@\""));
    argv.push(std::ffi::OsString::from("_"));
    argv.push(bin.as_os_str().to_os_string());
    argv.extend(forwarded_args.iter().cloned());
    argv
}

pub fn trigger_daemon_self_restart() -> Value {
    if cfg!(target_os = "macos") {
        let under_launchd = std::env::var("XPC_SERVICE_NAME")
            .ok()
            .is_some_and(|v| v.trim() == LAUNCHD_LABEL);
        let plist_path = home_dir()
            .join("Library/LaunchAgents")
            .join(format!("{LAUNCHD_LABEL}.plist"));
        let plan = ha_operators::ota_op::resolve_macos_self_restart_plan(
            under_launchd,
            plist_path.exists(),
        );
        if plan.kickstart_launchd {
            let uid = current_uid();
            // Detach bootstrap+kickstart so launchd loads/re-launches the new release AFTER this
            // process exits and releases runtime.lock instead of racing the live holder.
            let cmd = build_macos_launchd_kickstart_cmd(&uid, &plist_path);
            if let Err(err) = Command::new("/bin/sh")
                .args(["-c", &cmd])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
            {
                eprintln!("[ha-server][daemon] detached launchctl kickstart spawn failed: {err}");
            }
        } else if !under_launchd && plan.exit_self {
            // Standalone macOS daemon with no LaunchAgent plist: spawn a detached successor
            // running the newly activated `releases/current` binary so exiting never strands 10086.
            let forwarded_args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
            let data_root =
                parse_data_root_from_args(&forwarded_args, home_dir().join(".humanagent"));
            let current_exe = std::env::current_exe().ok();
            match resolve_macos_self_restart_binary(&data_root, current_exe) {
                Some(bin) => {
                    let log_path = data_root.join("daemon.err.log");
                    let (stdout_cfg, stderr_cfg) = match std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&log_path)
                    {
                        Ok(out_f) => match out_f.try_clone() {
                            Ok(err_f) => (
                                std::process::Stdio::from(out_f),
                                std::process::Stdio::from(err_f),
                            ),
                            Err(err) => {
                                eprintln!(
                                    "[ha-server][daemon] clone {} failed: {err}",
                                    log_path.display()
                                );
                                (std::process::Stdio::from(out_f), std::process::Stdio::null())
                            }
                        },
                        Err(err) => {
                            eprintln!(
                                "[ha-server][daemon] open {} failed: {err}",
                                log_path.display()
                            );
                            (std::process::Stdio::null(), std::process::Stdio::null())
                        }
                    };
                    let mut cmd = Command::new("/bin/sh");
                    cmd.args(build_macos_standalone_respawn_args(&bin, &forwarded_args))
                        .stdin(std::process::Stdio::null())
                        .stdout(stdout_cfg)
                        .stderr(stderr_cfg);
                    #[cfg(unix)]
                    {
                        use std::os::unix::process::CommandExt;
                        cmd.process_group(0);
                    }
                    if let Err(err) = cmd.spawn() {
                        eprintln!(
                            "[ha-server][daemon] detached standalone respawn failed for {}: {err}",
                            bin.display()
                        );
                    }
                }
                None => {
                    eprintln!("[ha-server][daemon] detached standalone respawn skipped: no binary resolved");
                }
            }
        }
        if plan.exit_self {
            let delay_ms = plan.exit_delay_ms;
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                std::process::exit(0);
            });
        }
        return json!({
            "ok": true,
            "restarting": true,
            "platform": plan.platform_tag,
            "exitSelf": plan.exit_self,
            "kickstartLaunchd": plan.kickstart_launchd,
        });
    }
    if cfg!(target_os = "linux") {
        let openwrt_init = if Path::new("/etc/init.d/humanagent-rs").exists() {
            Some("/etc/init.d/humanagent-rs")
        } else if Path::new("/etc/init.d/humanagent").exists() {
            Some("/etc/init.d/humanagent")
        } else {
            None
        };
        if is_openwrt_host() {
            if let Some(init_script) = openwrt_init {
                let script = format!(
                    "sleep 0.3; {init_script} stop >/dev/null 2>&1; sleep 0.6; {init_script} start >/dev/null 2>&1"
                );
                // Detach from procd's process group (`setsid` when present, else background subshell
                // with closed stdio) so `init_script stop` killing this daemon PID never aborts `start`.
                let detached_cmd = format!(
                    "if command -v setsid >/dev/null 2>&1; then setsid sh -c '{script}' </dev/null >/dev/null 2>&1 & else (trap '' HUP TERM; {script}) </dev/null >/dev/null 2>&1 & fi"
                );
                let (_, shell_path) = ha_runtime::platform::default_shell();
                if let Err(err) = Command::new(shell_path)
                    .args(["-c", &detached_cmd])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                {
                    eprintln!("[ha-server][daemon] openwrt detached restart spawn failed: {err}");
                }
                return json!({ "ok": true, "restarting": true, "platform": "openwrt-procd" });
            }
        }
        let is_root = linux_is_root();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(250));
            let sys_args: &[&str] = if is_root { &[] } else { &["--user"] };
            if let Err(err) = Command::new("systemctl")
                .args(sys_args)
                .args(["restart", SYSTEMD_SERVICE])
                .output()
            {
                eprintln!("[ha-server][daemon] systemctl restart {SYSTEMD_SERVICE} failed: {err}");
            }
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

pub fn macos_plist_path() -> PathBuf {
    home_dir()
        .join("Library")
        .join("LaunchAgents")
        .join(format!("{LAUNCHD_LABEL}.plist"))
}

/// Ensures an existing macOS LaunchAgent plist on disk carries `<key>ThrottleInterval</key><integer>1</integer>`
/// and `<key>ExitTimeOut</key><integer>2</integer>` so `launchd` does not impose a 10s throttle penalty
/// or 20s exit timeout across restarts. Never runs `launchctl bootout`; purely updates the plist atomically.
pub fn sync_macos_plist_tuning_on_disk() -> Result<bool, String> {
    if !cfg!(target_os = "macos") {
        return Ok(false);
    }
    let plist = macos_plist_path();
    if !plist.is_file() {
        return Ok(false);
    }
    let raw = std::fs::read_to_string(&plist)
        .map_err(|e| format!("failed to read {}: {e}", plist.display()))?;
    let has_throttle = raw.contains("<key>ThrottleInterval</key>");
    let has_exit_timeout = raw.contains("<key>ExitTimeOut</key>");
    if has_throttle && has_exit_timeout {
        return Ok(false);
    }
    let mut additions = String::new();
    if !has_throttle {
        additions.push_str("  <key>ThrottleInterval</key>\n  <integer>1</integer>\n");
    }
    if !has_exit_timeout {
        additions.push_str("  <key>ExitTimeOut</key>\n  <integer>2</integer>\n");
    }
    let patched = if let Some(idx) = raw.rfind("</dict>") {
        let mut out = String::with_capacity(raw.len() + additions.len());
        out.push_str(&raw[..idx]);
        out.push_str(&additions);
        out.push_str(&raw[idx..]);
        out
    } else {
        return Ok(false);
    };
    ha_types::atomic_write_str(&plist, &patched)
        .map_err(|e| format!("failed to update {}: {e}", plist.display()))?;
    Ok(true)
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
  <key>ThrottleInterval</key>
  <integer>1</integer>
  <key>ExitTimeOut</key>
  <integer>2</integer>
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

pub fn render_linux_systemd_unit(
    bin_path: &Path,
    data_root: &Path,
    ui_root: &Path,
    port: u16,
) -> String {
    let home = home_dir();
    let zterm_rt = home.join(".zterm").join("daemon-runtime.json");
    let wanted_by = if linux_is_root() {
        "multi-user.target"
    } else {
        "default.target"
    };
    format!(
        "[Unit]\nDescription=HumanAgent Rust Kernel Daemon\nAfter=network-online.target\n\n[Service]\nType=simple\nEnvironment=HOME={}\nEnvironment=ZTERM_DAEMON_RUNTIME_FILE={}\nEnvironment=PATH=/usr/local/bin:/usr/bin:/bin\nExecStart={} serve --port {port} --data-root {} --ui-root {}\nRestart=always\nRestartSec=2\n\n[Install]\nWantedBy={wanted_by}\n",
        home.display(),
        zterm_rt.display(),
        bin_path.display(),
        data_root.display(),
        ui_root.display()
    )
}

#[cfg(test)]
mod macos_self_restart_tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn launchd_kickstart_cmd_bootstraps_before_kickstart() {
        let cmd = build_macos_launchd_kickstart_cmd(
            "501",
            Path::new("/Users/test's/Library/LaunchAgents/ai.humanagent.daemon.plist"),
        );
        assert!(cmd.contains("launchctl bootstrap gui/501 '/Users/test'\\''s/Library/LaunchAgents/ai.humanagent.daemon.plist'"));
        assert!(cmd.contains("launchctl kickstart -k gui/501/ai.humanagent.daemon"));
        assert!(cmd.find("bootstrap").unwrap() < cmd.find("kickstart").unwrap());
    }

    #[test]
    fn standalone_respawn_prefers_releases_current_and_preserves_args() {
        let tmp = PathBuf::from(format!(
            "/Volumes/extension/tmp/humanagent/ha-respawn-test-{}",
            std::process::id()
        ));
        let rel_dir = releases_dir(&tmp);
        std::fs::create_dir_all(&rel_dir).unwrap();
        let current = rel_dir.join("current");
        std::fs::write(&current, b"bin").unwrap();

        let chosen = resolve_macos_self_restart_binary(&tmp, Some(PathBuf::from("/old/exe")));
        assert_eq!(chosen, Some(current.clone()));

        let forwarded = vec![
            OsString::from("serve"),
            OsString::from("--port"),
            OsString::from("10086"),
            OsString::from("--data-root"),
            tmp.as_os_str().to_os_string(),
        ];
        assert_eq!(
            parse_data_root_from_args(&forwarded, PathBuf::from("/fallback")),
            tmp
        );
        let argv = build_macos_standalone_respawn_args(&current, &forwarded);
        assert_eq!(argv[0], OsString::from("-c"));
        assert_eq!(argv[1], OsString::from("sleep 0.7; exec \"$@\""));
        assert_eq!(argv[2], OsString::from("_"));
        assert_eq!(argv[3], current.as_os_str().to_os_string());
        assert_eq!(&argv[4..], forwarded.as_slice());

        std::fs::remove_dir_all(&tmp).unwrap();
    }
}
