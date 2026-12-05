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
    for rel in ["Library/Safari", "Library/Messages", "Library/Mail"] {
        let p = home.join(rel);
        match std::fs::read_dir(&p) {
            Ok(_) => return true,
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return false,
            Err(_) => continue,
        }
    }
    true
}

fn probe_files_and_folders() -> bool {
    let home = home_dir();
    for rel in ["Desktop", "Documents"] {
        let p = home.join(rel);
        if let Err(e) = std::fs::read_dir(&p) {
            if e.kind() == std::io::ErrorKind::PermissionDenied {
                return false;
            }
        }
    }
    true
}

fn probe_zterm_ready() -> bool {
    let home = home_dir();
    home.join(".zterm").join("daemon-runtime.json").exists()
}

fn probe_rcc_ready() -> bool {
    let home = home_dir();
    let rcc = home.join(".rcc");
    rcc.exists() && std::fs::read_dir(&rcc).map(|mut it| it.next().is_some()).unwrap_or(false)
}

pub fn probe_daemon_permissions(data_root: &Path) -> Value {
    let setup = read_permissions_setup(data_root);
    let is_macos = cfg!(target_os = "macos");
    let bin_path = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "/opt/homebrew/bin/humanagent-rs".to_string());

    let mut items: Vec<PermissionCheckItem> = Vec::new();

    if is_macos {
        let fda_ok = probe_macos_full_disk_access();
        items.push(PermissionCheckItem {
            id: "full_disk_access".into(),
            name: "完全磁盘访问权限".into(),
            category: "system_permission".into(),
            required: true,
            status: if fda_ok { "granted".into() } else { "needs_approval".into() },
            reason: "后台守护进程读写项目目录、外接磁盘和配置文件时不再触发权限拦截。".into(),
            action_hint: format!("在「系统设置 -> 隐私与安全性 -> 完全磁盘访问权限」中添加并开启 {bin_path}。"),
            settings_url: Some("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles".into()),
            can_activate: true,
        });

        let folders_ok = probe_files_and_folders();
        items.push(PermissionCheckItem {
            id: "files_and_folders".into(),
            name: "桌面与文稿目录访问".into(),
            category: "system_permission".into(),
            required: true,
            status: if folders_ok { "granted".into() } else { "needs_approval".into() },
            reason: "允许任务读写桌面、文稿与工作区中的项目源码和文档。".into(),
            action_hint: "点击激活后在系统弹窗或「文件和文件夹」列表中勾选允许。".into(),
            settings_url: Some("x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders".into()),
            can_activate: true,
        });

        let acc_ok = setup.activated_ids.iter().any(|x| x == "accessibility");
        items.push(PermissionCheckItem {
            id: "accessibility".into(),
            name: "辅助功能权限".into(),
            category: "system_permission".into(),
            required: false,
            status: if acc_ok { "granted".into() } else { "needs_approval".into() },
            reason: "用于桌面窗口控制、终端自动化与界面交互操作，提前开启避免执行中途中断。".into(),
            action_hint: format!("在「隐私与安全性 -> 辅助功能」中添加并开启 {bin_path}。"),
            settings_url: Some("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility".into()),
            can_activate: true,
        });

        let auto_ok = setup.activated_ids.iter().any(|x| x == "automation");
        items.push(PermissionCheckItem {
            id: "automation".into(),
            name: "应用自动化控制".into(),
            category: "system_permission".into(),
            required: false,
            status: if auto_ok { "granted".into() } else { "needs_approval".into() },
            reason: "允许守护进程通过系统事件协同终端、访达或浏览器完成本地任务。".into(),
            action_hint: "点击激活将触发系统授权或打开「自动化」面板进行勾选。".into(),
            settings_url: Some("x-apple.systempreferences:com.apple.preference.security?Privacy_Automation".into()),
            can_activate: true,
        });

        let screen_ok = setup.activated_ids.iter().any(|x| x == "screen_recording");
        items.push(PermissionCheckItem {
            id: "screen_recording".into(),
            name: "屏幕录制与截图权限".into(),
            category: "system_permission".into(),
            required: false,
            status: if screen_ok { "granted".into() } else { "needs_approval".into() },
            reason: "用于前端验收、界面截图取证与视觉排障。".into(),
            action_hint: format!("在「隐私与安全性 -> 录屏与系统录音」中添加并开启 {bin_path}。"),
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
        reason: "为后台 Agent 推理提供可用的模型路由配置。".into(),
        action_hint: "请确认 ~/.rcc 已完成初始化配置。".into(),
        settings_url: None,
        can_activate: false,
    });

    let pending_system_count = items
        .iter()
        .filter(|it| it.category == "system_permission" && it.status != "granted")
        .count();

    json!({
        "ok": true,
        "os": std::env::consts::OS,
        "binaryPath": bin_path,
        "setupCompleted": setup.setup_completed,
        "pendingSystemCount": pending_system_count,
        "items": items,
    })
}

pub fn activate_daemon_permission(data_root: &Path, id: &str) -> Result<Value, String> {
    let bin_path = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "/opt/homebrew/bin/humanagent-rs".to_string());

    if id == "reveal_binary" {
        if cfg!(target_os = "macos") {
            let _ = Command::new("open").args(["-R", &bin_path]).output();
        }
        return Ok(json!({
            "ok": true,
            "id": id,
            "message": format!("已在访达中定位程序：{bin_path}"),
            "permissions": probe_daemon_permissions(data_root),
        }));
    }

    let settings_url = match id {
        "full_disk_access" => Some("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles"),
        "files_and_folders" => Some("x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders"),
        "accessibility" => Some("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"),
        "automation" => Some("x-apple.systempreferences:com.apple.preference.security?Privacy_Automation"),
        "screen_recording" => Some("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"),
        _ => return Err(format!("unknown permission id: {id}")),
    };

    if cfg!(target_os = "macos") {
        if id == "files_and_folders" {
            let _ = std::fs::read_dir(home_dir().join("Desktop"));
            let _ = std::fs::read_dir(home_dir().join("Documents"));
        } else if id == "automation" {
            let _ = Command::new("osascript")
                .args(["-e", "tell application \"System Events\" to return \"ok\""])
                .output();
        }
        if let Some(url) = settings_url {
            let _ = Command::new("open").arg(url).output();
        }
    }

    let mut setup = read_permissions_setup(data_root);
    if !setup.activated_ids.iter().any(|x| x == id) {
        setup.activated_ids.push(id.to_string());
    }
    setup.updated_at = Some(unix_now_string());
    write_permissions_setup(data_root, &setup)?;

    Ok(json!({
        "ok": true,
        "id": id,
        "opened": cfg!(target_os = "macos"),
        "message": format!("已打开系统隐私设置，请开启 {bin_path} 对应权限后点击「重新检测状态」。"),
        "permissions": probe_daemon_permissions(data_root),
    }))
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
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
}

pub fn macos_plist_path() -> PathBuf {
    home_dir()
        .join("Library")
        .join("LaunchAgents")
        .join(format!("{LAUNCHD_LABEL}.plist"))
}

pub fn linux_service_path() -> PathBuf {
    home_dir()
        .join(".config")
        .join("systemd")
        .join("user")
        .join(SYSTEMD_SERVICE)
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
    format!(
        "[Unit]\nDescription=HumanAgent Rust Kernel Daemon\nAfter=network-online.target\n\n[Service]\nType=simple\nExecStart={} serve --port {port} --data-root {} --ui-root {}\nRestart=always\nRestartSec=2\nEnvironment=PATH=/usr/local/bin:/usr/bin:/bin\n\n[Install]\nWantedBy=default.target\n",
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
                let content = render_macos_plist(&exe, data_root, ui_root, port);
                std::fs::write(&plist, content)
                    .map_err(|e| format!("failed to write {}: {e}", plist.display()))?;
                let uid = current_uid();
                let domain = format!("gui/{uid}");
                let target = format!("{domain}/{LAUNCHD_LABEL}");
                let _ = Command::new("launchctl")
                    .args(["bootout", &target])
                    .output();
                let boot = Command::new("launchctl")
                    .args(["bootstrap", &domain, &plist.display().to_string()])
                    .output()
                    .map_err(|e| format!("launchctl bootstrap failed: {e}"))?;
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
                    "binary": exe.display().to_string(),
                    "node": ident,
                    "health": health,
                    "permissions": perms,
                    "permissionsSetupUrl": setup_url,
                }))
            } else if cfg!(target_os = "linux") {
                let unit = linux_service_path();
                if let Some(parent) = unit.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let content = render_linux_systemd_unit(&exe, data_root, ui_root, port);
                std::fs::write(&unit, content)
                    .map_err(|e| format!("failed to write {}: {e}", unit.display()))?;
                let _ = Command::new("systemctl")
                    .args(["--user", "daemon-reload"])
                    .output();
                let _ = Command::new("systemctl")
                    .args(["--user", "enable", "--now", SYSTEMD_SERVICE])
                    .output();
                std::thread::sleep(std::time::Duration::from_millis(1200));
                let health = probe_health(port);
                Ok(json!({
                    "ok": true,
                    "platform": "linux-systemd-user",
                    "unit": unit.display().to_string(),
                    "binary": exe.display().to_string(),
                    "node": ident,
                    "health": health,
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
                let out = Command::new("systemctl")
                    .args(["--user", "restart", SYSTEMD_SERVICE])
                    .output()
                    .map_err(|e| format!("systemctl restart failed: {e}"))?;
                std::thread::sleep(std::time::Duration::from_millis(1200));
                Ok(json!({
                    "ok": out.status.success(),
                    "platform": "linux-systemd-user",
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
            "unknown daemon subcommand: {other} (expected install|status|restart|uninstall)"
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
        let _ = std::fs::remove_dir_all(&dir);
    }
}
