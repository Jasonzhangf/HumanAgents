//! Durable dual-write telemetry storage (`local` + `zterm_hub`) and ZTerm Relay pull.
//!
//! Uses configured ZTerm File Hub (`zterm hub config show --json`, currently `t2s` NAS):
//! - Direct atomic write/read when `localMountRoot` is mounted locally.
//! - Automatic `zterm hub put` / `zterm hub list` / `zterm hub get` fallback when unmounted.

use chrono::Utc;
use plugin_common::{
    atomic_write_json_file, locate_zterm_binary, now_ms, read_json_file_or_default,
    run_cli_capture, RpcServiceError,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StorageMode {
    #[default]
    Dual,
    Local,
    ZtermHub,
}

// @table:decisions object=StorageMode module=plugin_telemetry_storage
const STORAGE_MODE_TABLE: &[(&str, StorageMode)] = &[
    ("dual", StorageMode::Dual),
    ("local", StorageMode::Local),
    ("zterm_hub", StorageMode::ZtermHub),
    ("hub", StorageMode::ZtermHub),
];

pub fn parse_storage_mode(raw: &str) -> Option<StorageMode> {
    mini_config::lookup_kv_rule(STORAGE_MODE_TABLE, raw, true)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryStorageConfig {
    #[serde(default)]
    pub mode: StorageMode,
    #[serde(default = "default_hub_route")]
    pub hub_route: String,
    #[serde(default = "default_hub_target")]
    pub hub_target: String,
    #[serde(default = "default_hub_prefix")]
    pub hub_prefix: String,
    #[serde(default = "default_retention_days")]
    pub retention_days: u64,
    #[serde(default = "default_true")]
    pub auto_sync: bool,
    #[serde(default)]
    pub disabled_modules: Vec<String>,
    #[serde(default)]
    pub extra: BTreeMap<String, Value>,
}

fn default_hub_route() -> String {
    "hub".to_string()
}
fn default_hub_target() -> String {
    "all".to_string()
}
fn default_hub_prefix() -> String {
    "telemetry".to_string()
}
fn default_retention_days() -> u64 {
    14
}
fn default_true() -> bool {
    true
}

impl Default for TelemetryStorageConfig {
    fn default() -> Self {
        Self {
            mode: StorageMode::Dual,
            hub_route: default_hub_route(),
            hub_target: default_hub_target(),
            hub_prefix: default_hub_prefix(),
            retention_days: default_retention_days(),
            auto_sync: true,
            disabled_modules: Vec::new(),
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubStorageDiscovery {
    pub available: bool,
    pub device_id: Option<String>,
    pub default_root: Option<String>,
    pub share_dir: String,
    pub local_mount_root: Option<String>,
    pub mount_writable: bool,
    pub binary_path: Option<String>,
    pub error: Option<String>,
}

impl Default for HubStorageDiscovery {
    fn default() -> Self {
        Self {
            available: false,
            device_id: None,
            default_root: None,
            share_dir: "share".to_string(),
            local_mount_root: None,
            mount_writable: false,
            binary_path: None,
            error: None,
        }
    }
}

pub fn telemetry_root(data_root: &Path) -> PathBuf {
    data_root.join("telemetry")
}

pub fn config_path(data_root: &Path) -> PathBuf {
    telemetry_root(data_root).join("config.json")
}

pub fn history_path(data_root: &Path) -> PathBuf {
    telemetry_root(data_root).join("history.jsonl")
}

pub fn hub_index_path(data_root: &Path) -> PathBuf {
    telemetry_root(data_root).join("hub-index.jsonl")
}

pub fn validate_safe_segment(raw: &str, label: &str) -> Result<String, RpcServiceError> {
    let trimmed = raw.trim();
    let ok = !trimmed.is_empty()
        && trimmed.len() <= 96
        && !trimmed.contains("..")
        && !trimmed.contains('/')
        && !trimmed.contains('\\')
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if !ok {
        return Err(RpcServiceError::invalid_params(format!(
            "invalid {label}: `{raw}`"
        )));
    }
    Ok(trimmed.to_string())
}

pub fn load_config(data_root: &Path) -> Result<TelemetryStorageConfig, RpcServiceError> {
    read_json_file_or_default(&config_path(data_root))
}

pub fn save_config(
    data_root: &Path,
    cfg: &TelemetryStorageConfig,
) -> Result<(), RpcServiceError> {
    atomic_write_json_file(&config_path(data_root), cfg)
}

pub fn resolve_node_id(data_root: &Path) -> String {
    let node_val: Value =
        read_json_file_or_default(&data_root.join("node.json")).unwrap_or(Value::Null);
    if let Some(id) = node_val
        .get("nodeId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return id.to_string();
    }
    std::env::var("HA_NODE_ID")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "local".to_string())
}

fn append_jsonl(path: &Path, value: &Value) -> Result<(), RpcServiceError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            RpcServiceError::internal(format!("mkdir {} failed: {e}", parent.display()))
        })?;
    }
    let mut line = serde_json::to_vec(value)
        .map_err(|e| RpcServiceError::internal(format!("serialize jsonl failed: {e}")))?;
    line.push(b'\n');
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| RpcServiceError::internal(format!("open {} failed: {e}", path.display())))?;
    file.write_all(&line)
        .map_err(|e| RpcServiceError::internal(format!("write {} failed: {e}", path.display())))?;
    file.sync_data()
        .map_err(|e| RpcServiceError::internal(format!("sync {} failed: {e}", path.display())))
}

fn is_dir_writable(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    let probe = dir.join(format!(".telemetry-probe-{}", now_ms()));
    match fs::write(&probe, b"ok") {
        Ok(()) => {
            if let Err(err) = fs::remove_file(&probe) {
                eprintln!("[plugin-telemetry] cleanup probe failed: {err}");
            }
            true
        }
        Err(_) => false,
    }
}

pub async fn discover_zterm_hub_config(timeout_ms: u64, hermetic: bool) -> HubStorageDiscovery {
    if hermetic {
        return HubStorageDiscovery {
            available: true,
            device_id: Some("hermetic-hub".to_string()),
            default_root: Some("/hermetic/zterm-hub".to_string()),
            share_dir: "share".to_string(),
            local_mount_root: None,
            mount_writable: false,
            binary_path: Some("hermetic".to_string()),
            error: None,
        };
    }
    let Some(bin) = locate_zterm_binary() else {
        return HubStorageDiscovery {
            error: Some("zterm CLI binary not found".to_string()),
            ..HubStorageDiscovery::default()
        };
    };
    let bin_str = bin.display().to_string();
    let args = ["hub", "config", "show", "--json"];
    match run_cli_capture(&bin, &args, timeout_ms.max(2_000)).await {
        Ok((true, _, stdout, _)) => {
            let Ok(parsed) = serde_json::from_str::<Value>(&stdout) else {
                return HubStorageDiscovery {
                    binary_path: Some(bin_str),
                    error: Some("invalid JSON from zterm hub config show".to_string()),
                    ..HubStorageDiscovery::default()
                };
            };
            let cfg = parsed.get("config").unwrap_or(&parsed);
            let device_id = cfg
                .get("defaultStorageDeviceId")
                .and_then(Value::as_str)
                .map(str::to_string);
            let default_root = cfg
                .get("defaultStorageRoot")
                .and_then(Value::as_str)
                .map(str::to_string);
            let share_dir = cfg
                .get("shareDirName")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("share")
                .to_string();
            let local_mount_root = cfg
                .get("localMountRoot")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let mount_writable = local_mount_root
                .as_deref()
                .map(Path::new)
                .is_some_and(is_dir_writable);
            HubStorageDiscovery {
                available: device_id.is_some() || default_root.is_some(),
                device_id,
                default_root,
                share_dir,
                local_mount_root,
                mount_writable,
                binary_path: Some(bin_str),
                error: None,
            }
        }
        Ok((false, code, stdout, stderr)) => HubStorageDiscovery {
            binary_path: Some(bin_str),
            error: Some(format!("zterm hub config show exited {code}: {stderr} {stdout}")),
            ..HubStorageDiscovery::default()
        },
        Err(err) => HubStorageDiscovery {
            binary_path: Some(bin_str),
            error: Some(err.message),
            ..HubStorageDiscovery::default()
        },
    }
}

pub fn persist_snapshot_local(
    data_root: &Path,
    node_id: &str,
    snapshot: &Value,
) -> Result<PathBuf, RpcServiceError> {
    let safe_node = validate_safe_segment(node_id, "nodeId")?;
    let day = Utc::now().format("%Y-%m-%d").to_string();
    let day_path = telemetry_root(data_root)
        .join("snapshots")
        .join(&safe_node)
        .join(format!("{day}.jsonl"));
    append_jsonl(&day_path, snapshot)?;
    let summary_row = json!({
        "nodeId": safe_node,
        "collectedAt": snapshot.get("collectedAt").cloned().unwrap_or(Value::Null),
        "tsMs": snapshot.get("tsMs").cloned().unwrap_or(Value::Null),
        "summary": snapshot.get("summary").cloned().unwrap_or(Value::Null),
        "localPath": day_path.display().to_string(),
    });
    append_jsonl(&history_path(data_root), &summary_row)?;
    let latest_path = telemetry_root(data_root).join(format!("latest-{safe_node}.json"));
    atomic_write_json_file(&latest_path, snapshot)?;
    Ok(day_path)
}

pub fn load_history(
    data_root: &Path,
    node_id_filter: Option<&str>,
    limit: usize,
) -> Vec<Value> {
    let path = history_path(data_root);
    let Ok(raw) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    let cap = limit.clamp(1, 200);
    let mut rows: Vec<Value> = raw
        .lines()
        .filter_map(|ln| serde_json::from_str::<Value>(ln.trim()).ok())
        .filter(|v| {
            node_id_filter.is_none_or(|f| v.get("nodeId").and_then(Value::as_str) == Some(f))
        })
        .collect();
    if rows.len() > cap {
        let start = rows.len() - cap;
        rows = rows.split_off(start);
    }
    rows
}

pub fn load_latest_summary(data_root: &Path, node_id: &str) -> Option<Value> {
    let rows = load_history(data_root, Some(node_id), 1);
    rows.into_iter().next()
}

pub async fn push_snapshot_to_hub(
    data_root: &Path,
    cfg: &TelemetryStorageConfig,
    node_id: &str,
    snapshot: &Value,
    hermetic: bool,
) -> Result<Value, RpcServiceError> {
    let safe_node = validate_safe_segment(node_id, "nodeId")?;
    let safe_prefix = validate_safe_segment(&cfg.hub_prefix, "hubPrefix")?;
    let ts_ms = snapshot.get("tsMs").and_then(Value::as_u64).unwrap_or_else(now_ms);
    let fname = format!("telemetry-{safe_node}-{ts_ms}.json");

    if hermetic {
        let rec = json!({
            "ok": true,
            "transport": "hermetic",
            "nodeId": safe_node,
            "fileName": fname,
            "hubRelPath": format!("share/{safe_prefix}/{safe_node}/{fname}"),
            "tsMs": ts_ms,
        });
        append_jsonl(&hub_index_path(data_root), &rec)?;
        return Ok(rec);
    }

    let hub = discover_zterm_hub_config(10_000, false).await;
    if hub.mount_writable {
        if let Some(mount_root) = hub.local_mount_root.as_deref() {
            let dest = PathBuf::from(mount_root)
                .join(&hub.share_dir)
                .join(&safe_prefix)
                .join(&safe_node)
                .join(&fname);
            atomic_write_json_file(&dest, snapshot)?;
            let rec = json!({
                "ok": true,
                "transport": "local_mount",
                "deviceId": hub.device_id,
                "nodeId": safe_node,
                "fileName": fname,
                "path": dest.display().to_string(),
                "hubRelPath": format!("{}/{safe_prefix}/{safe_node}/{fname}", hub.share_dir),
                "tsMs": ts_ms,
            });
            append_jsonl(&hub_index_path(data_root), &rec)?;
            return Ok(rec);
        }
    }

    let bin = locate_zterm_binary().ok_or_else(|| {
        RpcServiceError::internal("zterm CLI not found and local hub mount unavailable")
    })?;
    let staged = telemetry_root(data_root).join("staging").join(&fname);
    atomic_write_json_file(&staged, snapshot)?;
    let staged_str = staged.display().to_string();
    let msg = format!("telemetry:{safe_node}:{ts_ms}");
    let args = [
        "hub",
        "put",
        staged_str.as_str(),
        "--route",
        cfg.hub_route.as_str(),
        "--to",
        cfg.hub_target.as_str(),
        "--message",
        msg.as_str(),
        "--json",
    ];
    let run_res = run_cli_capture(&bin, &args, 30_000).await;
    if let Err(err) = fs::remove_file(&staged) {
        eprintln!("[plugin-telemetry] cleanup staged {} failed: {err}", staged.display());
    }
    let (ok, code, stdout, stderr) = run_res?;
    if !ok {
        return Err(RpcServiceError::internal(format!(
            "zterm hub put exited {code}: {stderr} {stdout}"
        )));
    }
    let parsed = serde_json::from_str::<Value>(&stdout).unwrap_or(Value::Null);
    let rec = json!({
        "ok": true,
        "transport": "zterm_hub_cli",
        "deviceId": hub.device_id,
        "nodeId": safe_node,
        "fileName": fname,
        "itemId": parsed.get("itemId").or_else(|| parsed.get("id")).cloned().unwrap_or(Value::Null),
        "hubRelPath": parsed.get("hubRelPath").cloned().unwrap_or(Value::Null),
        "tsMs": ts_ms,
    });
    append_jsonl(&hub_index_path(data_root), &rec)?;
    Ok(rec)
}

pub async fn pull_from_hub(
    data_root: &Path,
    cfg: &TelemetryStorageConfig,
    node_id_filter: Option<&str>,
    limit: usize,
    hermetic: bool,
) -> Result<Value, RpcServiceError> {
    let cap = limit.clamp(1, 50);
    let out_dir = telemetry_root(data_root).join("pulled");
    fs::create_dir_all(&out_dir).map_err(|e| {
        RpcServiceError::internal(format!("mkdir {} failed: {e}", out_dir.display()))
    })?;
    if hermetic {
        return Ok(json!({
            "ok": true,
            "transport": "hermetic",
            "outDir": out_dir.display().to_string(),
            "items": [],
        }));
    }

    let safe_prefix = validate_safe_segment(&cfg.hub_prefix, "hubPrefix")?;
    let hub = discover_zterm_hub_config(10_000, false).await;
    if hub.mount_writable {
        if let Some(mount_root) = hub.local_mount_root.as_deref() {
            let base = PathBuf::from(mount_root).join(&hub.share_dir).join(&safe_prefix);
            let mut found = Vec::new();
            if let Ok(rd) = fs::read_dir(&base) {
                for entry in rd.flatten() {
                    let sub = entry.path();
                    let name = entry.file_name().to_string_lossy().to_string();
                    if node_id_filter.is_some_and(|f| f != name) || !sub.is_dir() {
                        continue;
                    }
                    if let Ok(files) = fs::read_dir(&sub) {
                        for fe in files.flatten() {
                            let fp = fe.path();
                            let fnm = fe.file_name().to_string_lossy().to_string();
                            if fnm.starts_with("telemetry-") && fnm.ends_with(".json") {
                                found.push((fnm, fp));
                            }
                        }
                    }
                }
            }
            found.sort_by(|a, b| b.0.cmp(&a.0));
            found.truncate(cap);
            let mut items = Vec::new();
            for (fnm, fp) in found {
                let dst = out_dir.join(&fnm);
                if let Err(err) = fs::copy(&fp, &dst) {
                    return Err(RpcServiceError::internal(format!(
                        "copy {} failed: {err}",
                        fp.display()
                    )));
                }
                let parsed: Value = read_json_file_or_default(&dst).unwrap_or(Value::Null);
                items.push(json!({
                    "fileName": fnm,
                    "path": dst.display().to_string(),
                    "nodeId": parsed.get("nodeId").cloned().unwrap_or(Value::Null),
                    "summary": parsed.get("summary").cloned().unwrap_or(Value::Null),
                }));
            }
            return Ok(json!({
                "ok": true,
                "transport": "local_mount",
                "outDir": out_dir.display().to_string(),
                "count": items.len(),
                "items": items,
            }));
        }
    }

    let bin = locate_zterm_binary()
        .ok_or_else(|| RpcServiceError::internal("zterm CLI not found for hub pull"))?;
    let (ok, code, stdout, stderr) =
        run_cli_capture(&bin, &["hub", "list", "--json"], 20_000).await?;
    if !ok {
        return Err(RpcServiceError::internal(format!(
            "zterm hub list exited {code}: {stderr} {stdout}"
        )));
    }
    let list_val = serde_json::from_str::<Value>(&stdout).unwrap_or(Value::Null);
    let arr = list_val
        .get("items")
        .and_then(Value::as_array)
        .or_else(|| list_val.as_array())
        .cloned()
        .unwrap_or_default();
    let needle = node_id_filter.map(|n| format!("telemetry-{n}-"));
    let mut matched: Vec<Value> = arr
        .into_iter()
        .filter(|item| {
            let fname = item
                .get("fileName")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            fname.starts_with("telemetry-")
                && needle.as_deref().is_none_or(|p| fname.starts_with(p))
        })
        .collect();
    matched.reverse();
    matched.truncate(cap);
    let out_str = out_dir.display().to_string();
    let mut pulled = Vec::new();
    for item in matched {
        let Some(key) = item
            .get("itemId")
            .or_else(|| item.get("id"))
            .or_else(|| item.get("fileName"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let args = ["hub", "get", key, "--out", out_str.as_str(), "--json"];
        match run_cli_capture(&bin, &args, 30_000).await {
            Ok((true, _, get_out, _)) => {
                let gv = serde_json::from_str::<Value>(&get_out).unwrap_or(Value::Null);
                pulled.push(json!({ "ok": true, "item": key, "result": gv }));
            }
            Ok((false, c, so, se)) => {
                pulled.push(json!({ "ok": false, "item": key, "error": format!("exit {c}: {se} {so}") }));
            }
            Err(err) => {
                pulled.push(json!({ "ok": false, "item": key, "error": err.message }));
            }
        }
    }
    Ok(json!({
        "ok": true,
        "transport": "zterm_hub_cli",
        "outDir": out_str,
        "count": pulled.len(),
        "items": pulled,
    }))
}

pub fn discover_relay_targets(data_root: &Path) -> Vec<(String, String)> {
    let cluster: Value =
        read_json_file_or_default(&data_root.join("cluster-state.json")).unwrap_or(Value::Null);
    let mut out = Vec::new();
    if let Some(peers) = cluster.get("peers").and_then(Value::as_array) {
        for peer in peers {
            let online = peer.get("online").and_then(Value::as_bool).unwrap_or(false);
            let node_id = peer.get("nodeId").and_then(Value::as_str).unwrap_or("");
            let ep = peer
                .get("activeEndpoint")
                .or_else(|| peer.get("endpointUrl"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if online && !node_id.is_empty() && !ep.is_empty() {
                out.push((node_id.to_string(), ep.trim_end_matches('/').to_string()));
            }
        }
    }
    out
}

pub async fn relay_pull_nodes(
    data_root: &Path,
    cfg: &TelemetryStorageConfig,
    explicit_targets: &[(String, String)],
    sync_hub: bool,
    hermetic: bool,
) -> Result<Value, RpcServiceError> {
    let targets = if explicit_targets.is_empty() {
        discover_relay_targets(data_root)
    } else {
        explicit_targets.to_vec()
    };
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|e| RpcServiceError::internal(format!("build http client failed: {e}")))?;
    let mut results = Vec::new();
    for (node_id, base_url) in targets {
        let base = base_url.trim_end_matches('/');
        let primary_url = format!("{base}/api/telemetry/snapshot");
        let pulled = match client.get(&primary_url).send().await {
            Ok(resp) if resp.status().is_success() => {
                let body = resp.json::<Value>().await.unwrap_or(Value::Null);
                let snap = body.get("result").cloned().unwrap_or(body);
                json!({ "ok": true, "source": "telemetry_snapshot", "nodeId": node_id, "endpoint": base, "snapshot": snap })
            }
            Ok(resp) => {
                let code = resp.status().as_u16();
                let health = client
                    .get(format!("{base}/api/health"))
                    .send()
                    .await
                    .ok()
                    .map(|r| r.json::<Value>());
                let health_val = match health {
                    Some(fut) => fut.await.unwrap_or(Value::Null),
                    None => Value::Null,
                };
                json!({
                    "ok": !health_val.is_null(),
                    "source": "fallback_health",
                    "nodeId": node_id,
                    "endpoint": base,
                    "telemetryHttpStatus": code,
                    "health": health_val,
                })
            }
            Err(err) => {
                json!({ "ok": false, "nodeId": node_id, "endpoint": base, "error": err.to_string() })
            }
        };
        let node_snap = json!({
            "schema": "humanagent.telemetry.v1",
            "nodeId": node_id,
            "collectedAt": Utc::now().to_rfc3339(),
            "tsMs": now_ms(),
            "relayPulled": true,
            "payload": pulled,
            "summary": { "relayOk": pulled.get("ok").and_then(Value::as_bool).unwrap_or(false) },
        });
        let local_path = persist_snapshot_local(data_root, &node_id, &node_snap)?;
        let hub_res = if sync_hub && cfg.mode != StorageMode::Local {
            match push_snapshot_to_hub(data_root, cfg, &node_id, &node_snap, hermetic).await {
                Ok(v) => v,
                Err(e) => json!({ "ok": false, "error": e.message }),
            }
        } else {
            json!({ "skipped": true })
        };
        results.push(json!({
            "nodeId": node_id,
            "endpoint": base,
            "ok": pulled.get("ok").and_then(Value::as_bool).unwrap_or(false),
            "source": pulled.get("source").cloned().unwrap_or(Value::Null),
            "localPath": local_path.display().to_string(),
            "hubSync": hub_res,
        }));
    }
    Ok(json!({
        "ok": true,
        "count": results.len(),
        "results": results,
    }))
}
