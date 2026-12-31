//! Append-only audit logging (`guardian-events.jsonl`), bounded rotation,
//! control-plane snapshot/restore, and disk usage helpers for Dual-Runtime Guardian.

use ha_operators::guardian_op::GuardianEventRecord;
use serde_json::json;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

const MAX_AUDIT_LOG_BYTES: u64 = 4 * 1024 * 1024;
const CONTROL_PLANE_FILES: &[&str] = &[
    "config.toml",
    "node.json",
    "workspaces.json",
    "cluster-state.json",
    "power-mode.json",
];

pub fn releases_root(data_root: &Path) -> PathBuf {
    data_root.join("releases")
}

pub fn bedrock_dir(data_root: &Path) -> PathBuf {
    releases_root(data_root).join("bedrock")
}

pub fn bedrock_binary_path(data_root: &Path) -> PathBuf {
    bedrock_dir(data_root).join("humanagent-rs")
}

pub fn bedrock_config_path(data_root: &Path) -> PathBuf {
    bedrock_dir(data_root).join("config.bedrock.toml")
}

pub fn canary_root(data_root: &Path) -> PathBuf {
    data_root.join("canary")
}

pub fn audit_log_path(data_root: &Path) -> PathBuf {
    releases_root(data_root).join("guardian-events.jsonl")
}

pub fn now_iso() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{secs}")
}

/// Appends one JSONL audit entry to `<data_root>/releases/guardian-events.jsonl`,
/// rotating at 4 MiB (retaining at most one `.prev` archive -> max 8 MiB on disk).
pub fn append_audit_event(data_root: &Path, record: &GuardianEventRecord) {
    let path = audit_log_path(data_root);
    if let Some(parent) = path.parent() {
        if let Err(err) = fs::create_dir_all(parent) {
            eprintln!("[guardian][audit] create_dir_all {} failed: {err}", parent.display());
            return;
        }
    }
    if let Ok(meta) = fs::metadata(&path) {
        if meta.len() >= MAX_AUDIT_LOG_BYTES {
            let prev = path.with_extension("jsonl.prev");
            if let Err(err) = fs::rename(&path, &prev) {
                eprintln!("[guardian][audit] rotate {} failed: {err}", path.display());
            }
        }
    }
    let Ok(line) = serde_json::to_string(record) else {
        return;
    };
    match OpenOptions::new().create(true).append(true).open(&path) {
        Ok(mut f) => {
            if let Err(err) = writeln!(f, "{line}") {
                eprintln!("[guardian][audit] write failed: {err}");
            }
        }
        Err(err) => {
            eprintln!("[guardian][audit] open {} failed: {err}", path.display());
        }
    }
}

/// Reads up to the latest `limit` entries from `guardian-events.jsonl`.
pub fn read_audit_events_tail(data_root: &Path, limit: usize) -> Vec<GuardianEventRecord> {
    let path = audit_log_path(data_root);
    let Ok(raw) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    let cap = limit.clamp(1, 500);
    let mut parsed: Vec<GuardianEventRecord> = raw
        .lines()
        .rev()
        .take(cap)
        .filter_map(|line| serde_json::from_str::<GuardianEventRecord>(line).ok())
        .collect();
    parsed.reverse();
    parsed
}

/// Computes recursive directory size in bytes (best-effort, zero panics).
pub fn dir_size_bytes(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.file_type().is_symlink() {
        return 0;
    }
    if meta.is_file() {
        return meta.len();
    }
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    entries
        .flatten()
        .map(|ent| dir_size_bytes(&ent.path()))
        .sum()
}

/// Snapshots mutable control-plane files before Phase B probation starts.
pub fn snapshot_control_plane(data_root: &Path, release_id: &str) -> Result<PathBuf, String> {
    let snap_dir = releases_root(data_root)
        .join("snapshots")
        .join(release_id);
    if snap_dir.exists() {
        let _err = fs::remove_dir_all(&snap_dir);
    }
    fs::create_dir_all(&snap_dir)
        .map_err(|e| format!("failed to create snapshot dir {}: {e}", snap_dir.display()))?;
    for name in CONTROL_PLANE_FILES {
        let src = data_root.join(name);
        if src.is_file() {
            fs::copy(&src, snap_dir.join(name))
                .map_err(|e| format!("failed to snapshot {name}: {e}"))?;
        }
    }
    Ok(snap_dir)
}

/// Restores control-plane files captured prior to a failed Phase B probation.
pub fn restore_control_plane(data_root: &Path, snap_dir: &Path) -> Result<usize, String> {
    if !snap_dir.is_dir() {
        return Ok(0);
    }
    let mut restored = 0usize;
    for name in CONTROL_PLANE_FILES {
        let src = snap_dir.join(name);
        if src.is_file() {
            let dst = data_root.join(name);
            let tmp = data_root.join(format!("{name}.guardian-restore"));
            fs::copy(&src, &tmp).map_err(|e| format!("failed to copy snapshot {name}: {e}"))?;
            fs::rename(&tmp, &dst).map_err(|e| format!("failed to restore {name}: {e}"))?;
            restored += 1;
        }
    }
    Ok(restored)
}

/// Copies read-only config and node identity into an isolated Canary sandbox directory.
/// Never shares production `runtime.lock` or WAL directories.
pub fn prepare_canary_sandbox(data_root: &Path, release_id: &str) -> Result<PathBuf, String> {
    let sandbox = canary_root(data_root).join(release_id);
    fs::create_dir_all(&sandbox)
        .map_err(|e| format!("failed to create canary sandbox {}: {e}", sandbox.display()))?;
    for name in ["config.toml", "node.json", "power-mode.json"] {
        let src = data_root.join(name);
        let dst = sandbox.join(name);
        if src.is_file() && !dst.exists() {
            if let Err(err) = fs::copy(&src, &dst) {
                eprintln!("[guardian][canary] copy {name} to sandbox failed: {err}");
            }
        }
    }
    // Isolate node_id slightly so a sandbox canary never clobbers the Active node's lease.
    let node_path = sandbox.join("node.json");
    if let Ok(raw) = fs::read_to_string(&node_path) {
        if let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(obj) = v.as_object_mut() {
                if let Some(id) = obj.get("nodeId").and_then(|x| x.as_str()) {
                    obj.insert("nodeId".into(), json!(format!("{id}-canary")));
                }
            }
            if let Ok(body) = serde_json::to_string_pretty(&v) {
                if let Err(err) = fs::write(&node_path, body) {
                    eprintln!("[guardian][canary] rewrite sandbox node.json failed: {err}");
                }
            }
        }
    }
    Ok(sandbox)
}

/// Reads `ceoUrl` from `<data_root>/config.toml` if present, without initializing `KernelRuntime`.
pub fn read_ceo_url_from_config(data_root: &Path) -> Option<String> {
    let raw = fs::read_to_string(data_root.join("config.toml")).ok()?;
    for line in raw.lines() {
        let trimmed = line.split('#').next().unwrap_or("").trim();
        if let Some((k, v)) = trimmed.split_once('=') {
            let key = k.trim();
            if ha_operators::server_wire_op::is_guardian_ceo_url_config_key(key) {
                let val = v.trim().trim_matches('"').trim_matches('\'').trim();
                if !val.is_empty() {
                    return Some(val.trim_end_matches('/').to_string());
                }
            }
        }
    }
    None
}

/// Best-effort async notification to CEO on fallback/rollback events.
pub fn notify_ceo_async(
    client: reqwest::Client,
    data_root: PathBuf,
    subject: String,
    detail: String,
) {
    let Some(ceo_url) = read_ceo_url_from_config(&data_root) else {
        return;
    };
    let node_id = fs::read_to_string(data_root.join("node.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v.get("nodeId").and_then(|x| x.as_str()).map(ToString::to_string))
        .unwrap_or_else(|| "guardian-node".to_string());
    tokio::spawn(async move {
        let url = format!("{ceo_url}/api/op/agent/global");
        let payload = json!({
            "op": "send",
            "from": format!("guardian:{node_id}"),
            "to": ha_types::DEFAULT_CEO_AGENT_KEY,
            "subject": subject,
            "message": detail,
        });
        if let Err(err) = client
            .post(&url)
            .timeout(std::time::Duration::from_secs(6))
            .json(&payload)
            .send()
            .await
        {
            eprintln!("[guardian][notify] CEO alert post failed: {err}");
        }
    });
}
