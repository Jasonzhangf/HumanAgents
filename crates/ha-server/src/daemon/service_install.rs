use super::{
    current_uid, home_dir, linux_is_root, permissions_setup_path, releases_dir, unix_now_string,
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
    let req = format!("-r=designated => identifier \"{LAUNCHD_LABEL}\"");
    if let Err(err) = Command::new("codesign")
        .args([
            "--force",
            "--sign",
            "-",
            "--identifier",
            LAUNCHD_LABEL,
            &req,
            &app_dir.display().to_string(),
        ])
        .output()
    {
        eprintln!("[ha-server][daemon] codesign {} failed: {err}", app_dir.display());
    }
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
            status: if folders_ok {
                "granted".into()
            } else {
                "needs_approval".into()
            },
            needs_restart: folders_ok && !in_proc_folders,
            reason: "允许任务读写桌面、文稿与工作区中的项目源码和文档。".into(),
            action_hint:
                "点击「去激活」将直接触发系统目录授权弹窗并自动注册到「文件和文件夹」列表。".into(),
            settings_url: Some(
                "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders"
                    .into(),
            ),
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
            status: if probe_files_and_folders() {
                "granted".into()
            } else {
                "needs_approval".into()
            },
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
        status: if zterm_ok {
            "granted".into()
        } else {
            "unavailable".into()
        },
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
        status: if rcc_ok {
            "granted".into()
        } else {
            "unavailable".into()
        },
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
            if let Err(err) = Command::new("open").args(["-R", &reveal_target]).output() {
                eprintln!("[ha-server][daemon] open -R {reveal_target} failed: {err}");
            }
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
                    if let Err(err) = Command::new("open")
                        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
                        .output()
                    {
                        eprintln!("[ha-server][daemon] open Privacy_Accessibility failed: {err}");
                    }
                }
            }
            "已向 macOS 注册 HumanAgent 到「辅助功能」列表并触发系统授权提示，请开启开关（本面板将自动实时检测生效）。".to_string()
        }
        "screen_recording" => {
            if cfg!(target_os = "macos") {
                let already = crate::macos_tcc::request_screen_recording();
                if !already {
                    if let Err(err) = Command::new("open")
                        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
                        .output()
                    {
                        eprintln!("[ha-server][daemon] open Privacy_ScreenCapture failed: {err}");
                    }
                }
            }
            "已向 macOS 注册 HumanAgent 到「录屏与系统录音」列表并弹出系统提示；开启开关后点击「重启守护进程生效」。".to_string()
        }
        "automation" => {
            if cfg!(target_os = "macos") {
                std::thread::spawn(|| {
                    let _ignored = crate::macos_tcc::request_automation();
                });
                if let Err(err) = Command::new("open")
                    .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Automation")
                    .output()
                {
                    eprintln!("[ha-server][daemon] open Privacy_Automation failed: {err}");
                }
            }
            "已触发 macOS「自动化」系统授权弹窗并打开设置页，请在弹窗中点击「允许」（本面板将自动实时检测生效）。".to_string()
        }
        "files_and_folders" => {
            if cfg!(target_os = "macos") {
                // Only open Privacy_FilesAndFolders settings without proactively reading
                // Desktop/Documents/Downloads so macOS never prompts for unneeded folders.
                if let Err(err) = Command::new("open")
                    .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders")
                    .output()
                {
                    eprintln!("[ha-server][daemon] open Privacy_FilesAndFolders failed: {err}");
                }
            }
            "已打开 macOS「文件和文件夹」设置页，可按需为实际工作区所在目录开启权限（不再主动探测无关系统目录）。".to_string()
        }
        "full_disk_access" => {
            if cfg!(target_os = "macos") {
                if let Err(err) = Command::new("open")
                    .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles")
                    .output()
                {
                    eprintln!("[ha-server][daemon] open Privacy_AllFiles failed: {err}");
                }
                if let Err(err) = Command::new("open").args(["-R", &reveal_target]).output() {
                    eprintln!("[ha-server][daemon] open -R {reveal_target} failed: {err}");
                }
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
    for sub in ["releases", "logs", "tasks", "workspace", "security"] {
        let p = data_root.join(sub);
        if let Err(err) = std::fs::create_dir_all(&p) {
            eprintln!("[ha-server][daemon] create_dir_all {} failed: {err}", p.display());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = if sub == "security" { 0o700 } else { 0o755 };
            if let Err(err) = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)) {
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

pub fn trigger_daemon_self_restart() -> Value {
    if cfg!(target_os = "macos") {
        let uid = current_uid();
        let target = format!("gui/{uid}/{LAUNCHD_LABEL}");
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(120));
            if let Err(err) = Command::new("launchctl")
                .args(["kickstart", "-k", &target])
                .output()
            {
                eprintln!("[ha-server][daemon] launchctl kickstart -k {target} failed: {err}");
            }
        });
        return json!({ "ok": true, "restarting": true, "platform": "macos-launchd" });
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
