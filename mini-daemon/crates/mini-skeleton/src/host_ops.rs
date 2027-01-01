//! Host operations: `launchd` plist & `systemd` unit rendering, macOS TCC probe,
//! and daemon install/uninstall/status helpers.

use serde_json::{json, Value};
use std::path::Path;
use std::process::Command;

/// Render a macOS `launchd` LaunchAgent plist for `humanagent-mini`.
pub fn render_launchd_plist(
    label: &str,
    binary_path: &Path,
    data_root: &Path,
    bind: &str,
) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{label}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{bin}</string>
    <string>serve</string>
    <string>--data-root</string>
    <string>{data}</string>
    <string>--bind</string>
    <string>{bind}</string>
  </array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>StandardOutPath</key><string>{data}/daemon.out.log</string>
  <key>StandardErrorPath</key><string>{data}/daemon.err.log</string>
</dict>
</plist>
"#,
        bin = binary_path.display(),
        data = data_root.display(),
    )
}

/// Render a Linux `systemd --user` service unit for `humanagent-mini`.
pub fn render_systemd_unit(binary_path: &Path, data_root: &Path, bind: &str) -> String {
    format!(
        "[Unit]\nDescription=HumanAgent Mini-Daemon Zero-Logic Kernel\nAfter=network.target\n\n[Service]\nExecStart={} serve --data-root {} --bind {}\nRestart=on-failure\nRestartSec=2\n\n[Install]\nWantedBy=default.target\n",
        binary_path.display(),
        data_root.display(),
        bind,
    )
}

/// Read-only probe reporting macOS Accessibility / Screen Recording readiness without triggering prompts.
pub fn probe_macos_permissions() -> Value {
    if !cfg!(target_os = "macos") {
        return json!({
            "platform": std::env::consts::OS,
            "supported": false,
            "accessibility": "n/a",
            "screenRecording": "n/a",
        });
    }
    let codesign_ok = Command::new("/usr/bin/codesign")
        .args(["-dv", "/usr/bin/true"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    json!({
        "platform": "macos",
        "supported": true,
        "codesignToolAvailable": codesign_ok,
        "accessibility": "check_via_plugin_cua",
        "screenRecording": "check_via_plugin_cua",
    })
}

/// Mask sensitive fields inside a `VaultSecretEntry` for read-only `/api/query/vault/list`.
pub fn redact_vault_entry(entry: &mini_config::VaultSecretEntry) -> Value {
    json!({
        "deviceKey": entry.device_key,
        "label": entry.label,
        "username": entry.username,
        "hasSudoPassword": entry.sudo_password.as_deref().is_some_and(|s| !s.is_empty()),
        "hasSshPassword": entry.ssh_password.as_deref().is_some_and(|s| !s.is_empty()),
        "hasStorageSecret": entry.storage_secret.as_deref().is_some_and(|s| !s.is_empty()),
        "envSecretKeys": entry.env_secrets.keys().cloned().collect::<Vec<_>>(),
        "updatedAt": entry.updated_at,
    })
}
