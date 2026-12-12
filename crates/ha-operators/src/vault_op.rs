use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct MachineVaultEntry {
    pub device_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sudo_password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_password: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env_secrets: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct MachineVaultStore {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub machines: BTreeMap<String, MachineVaultEntry>,
}

fn default_schema_version() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RedactedMachineVaultEntry {
    pub device_key: String,
    pub label: Option<String>,
    pub username: Option<String>,
    pub has_sudo_password: bool,
    pub has_ssh_password: bool,
    pub env_keys: Vec<String>,
    pub updated_at: Option<String>,
}

pub fn vault_file_path(data_root: &Path) -> PathBuf {
    data_root.join("security").join("machine-vault.json")
}

pub fn load_machine_vault(data_root: &Path) -> MachineVaultStore {
    let path = vault_file_path(data_root);
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<MachineVaultStore>(&raw).ok())
        .unwrap_or_default()
}

pub fn save_machine_vault(data_root: &Path, store: &MachineVaultStore) -> Result<(), String> {
    let path = vault_file_path(data_root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("failed to create security dir: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    let body = serde_json::to_string_pretty(store)
        .map_err(|e| format!("failed to serialize machine vault: {e}"))?;
    ha_types::atomic_write_bytes_with_mode(&path, body.as_bytes(), Some(0o600))
        .map_err(|e| format!("failed to commit machine vault: {e}"))
}

pub fn list_vault_entries_redacted(store: &MachineVaultStore) -> Vec<RedactedMachineVaultEntry> {
    store
        .machines
        .values()
        .map(|entry| RedactedMachineVaultEntry {
            device_key: entry.device_key.clone(),
            label: entry.label.clone(),
            username: entry.username.clone(),
            has_sudo_password: entry
                .sudo_password
                .as_deref()
                .map(|s| !s.is_empty())
                .unwrap_or(false),
            has_ssh_password: entry
                .ssh_password
                .as_deref()
                .map(|s| !s.is_empty())
                .unwrap_or(false),
            env_keys: entry.env_secrets.keys().cloned().collect(),
            updated_at: entry.updated_at.clone(),
        })
        .collect()
}

/// Resolves a stored sudo password for `device_key` (or case-insensitive label/alias match).
pub fn resolve_vault_sudo_password<'a>(
    store: &'a MachineVaultStore,
    device_key: &str,
) -> Option<&'a str> {
    let key = device_key.trim();
    if key.is_empty() {
        return None;
    }
    if let Some(pw) = store
        .machines
        .get(key)
        .and_then(|e| e.sudo_password.as_deref())
        .filter(|s| !s.is_empty())
    {
        return Some(pw);
    }
    store.machines.values().find_map(|entry| {
        let matches_key = entry.device_key.eq_ignore_ascii_case(key);
        let matches_label = entry
            .label
            .as_deref()
            .map(|l| l.eq_ignore_ascii_case(key))
            .unwrap_or(false);
        if matches_key || matches_label {
            entry.sudo_password.as_deref().filter(|s| !s.is_empty())
        } else {
            None
        }
    })
}

fn sh_single_quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', "'\"'\"'"))
}

/// Wraps a remote shell command to feed the local vault sudo password via stdin (`sudo -S -p ''`).
/// Never passes the password as a CLI argument to sudo.
pub fn wrap_command_with_vault_sudo(command: &str, sudo_password: &str) -> String {
    let quoted_pw = sh_single_quote(sudo_password);
    let quoted_cmd = sh_single_quote(command);
    format!("printf '%s\\n' {quoted_pw} | sudo -S -p '' sh -lc {quoted_cmd}")
}

/// Scrubs any stored secret values from captured stdout/stderr before returning to the LLM or logs.
pub fn redact_secrets_from_output(output: &str, secrets: &[&str]) -> String {
    let mut scrubbed = output.to_string();
    for secret in secrets {
        let s = secret.trim();
        if s.len() >= 3 && scrubbed.contains(s) {
            scrubbed = scrubbed.replace(s, "[REDACTED_VAULT_SECRET]");
        }
    }
    scrubbed
}

pub use ha_types::base64_encode as encode_base64;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_redacts_and_wraps_sudo_without_leaking_secrets() {
        let mut store = MachineVaultStore::default();
        store.machines.insert(
            "hk-vps".into(),
            MachineVaultEntry {
                device_key: "hk-vps".into(),
                label: Some("HongKong VPS".into()),
                username: Some("root".into()),
                sudo_password: Some("s3cr3t'pw!".into()),
                ssh_password: None,
                env_secrets: BTreeMap::from([("API_TOKEN".into(), "tok-123".into())]),
                updated_at: Some("2026-12-05T00:00:00Z".into()),
            },
        );

        let redacted = list_vault_entries_redacted(&store);
        assert_eq!(redacted.len(), 1);
        assert!(redacted[0].has_sudo_password);
        assert!(!redacted[0].has_ssh_password);
        assert_eq!(redacted[0].env_keys, vec!["API_TOKEN"]);

        let pw = resolve_vault_sudo_password(&store, "HongKong VPS").unwrap();
        assert_eq!(pw, "s3cr3t'pw!");

        let wrapped = wrap_command_with_vault_sudo("systemctl restart humanagent", pw);
        assert!(wrapped.contains("sudo -S -p '' sh -lc"));
        assert!(wrapped.contains("systemctl restart humanagent"));

        let cleaned = redact_secrets_from_output("error with s3cr3t'pw! in log", &[pw]);
        assert!(!cleaned.contains("s3cr3t'pw!"));
        assert!(cleaned.contains("[REDACTED_VAULT_SECRET]"));
        assert_eq!(encode_base64(b"hello"), "aGVsbG8=");
        assert_eq!(encode_base64(b"hi"), "aGk=");
        assert_eq!(encode_base64(b"abc"), "YWJj");
    }
}
