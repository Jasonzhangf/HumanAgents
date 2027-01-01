//! State-file persistence compatible with `~/.humanagent/qqbot/state/`.
//!
//! Files managed: `credentials.json`, `active-bot.json`, `bot-profiles.json`, `target.json`,
//! `pairing.json`, `gateway-status.json`, `qr-session.json`, `ref-index.json`,
//! `send-receipts.jsonl`, `inbox.jsonl`, and `attachments/`.

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::watch;

pub const DEFAULT_HA_GATEWAY_URL: &str = "http://127.0.0.1:10086/api/chat";
pub const REF_INDEX_LIMIT: usize = 2000;

static MONO_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct QqCredentials {
    pub app_id: String,
    pub app_secret: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct QqTarget {
    pub scope: String,
    pub target_id: String,
    #[serde(default)]
    pub sender_id: Option<String>,
    #[serde(default)]
    pub bound_at: Option<String>,
    #[serde(default)]
    pub bound_via: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct QqBotProfile {
    pub app_id: String,
    #[serde(default)]
    pub bot_id: Option<String>,
    #[serde(default)]
    pub bot_name: Option<String>,
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default)]
    pub share_url: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QqOutboundSenderMeta {
    #[serde(default)]
    pub address: Option<String>,
    #[serde(default)]
    pub agent_key: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub task_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CachedToken {
    pub token: String,
    pub expires_at: Instant,
}

pub struct GatewayHandle {
    pub stop_tx: watch::Sender<bool>,
    pub task: tokio::task::JoinHandle<()>,
    pub connected: Arc<AtomicBool>,
    pub event: Arc<Mutex<String>>,
}

#[derive(Clone)]
pub struct RuntimeConfig {
    pub state_dir: PathBuf,
    pub token_url: String,
    pub api_base: String,
    pub gateway_callback_url: String,
    pub min_heartbeat_ms: u64,
    pub allow_insecure_ws: bool,
}

impl RuntimeConfig {
    pub fn from_env(data_root: &Path) -> Self {
        let state_dir = std::env::var("HA_QQBOT_STATE_DIR")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| data_root.join("qqbot").join("state"));
        let token_url = std::env::var("HA_QQBOT_TOKEN_URL")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| crate::api::DEFAULT_TOKEN_URL.to_string());
        let api_base = std::env::var("HA_QQBOT_API_BASE")
            .ok()
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| crate::api::DEFAULT_API_BASE.to_string());
        let gateway_callback_url = std::env::var("HA_GATEWAY_URL")
            .ok()
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
            .map(|u| {
                if u.ends_with("/api/chat") {
                    u
                } else {
                    format!("{u}/api/chat")
                }
            })
            .unwrap_or_else(|| DEFAULT_HA_GATEWAY_URL.to_string());
        Self {
            state_dir,
            token_url,
            api_base,
            gateway_callback_url,
            min_heartbeat_ms: 5_000,
            allow_insecure_ws: false,
        }
    }
}

pub struct SharedQqState {
    pub config: RuntimeConfig,
    pub tokens: HashMap<String, CachedToken>,
    pub gateway: Option<GatewayHandle>,
    pub client: reqwest::Client,
}

impl SharedQqState {
    pub fn new(config: RuntimeConfig) -> Self {
        let client = reqwest::Client::builder()
            .user_agent(crate::api::USER_AGENT)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            config,
            tokens: HashMap::new(),
            gateway: None,
            client,
        }
    }
}

pub fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn now_secs_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

pub fn next_seq() -> u64 {
    MONO_SEQ.fetch_add(1, Ordering::Relaxed)
}

pub fn next_msg_seq() -> u64 {
    let ms = Utc::now().timestamp_millis().max(0) as u64;
    ((ms % 100_000_000) ^ (next_seq() & 0xffff)) % 65_536
}

pub fn generate_pair_code_value() -> String {
    let nanos = Utc::now().timestamp_nanos_opt().unwrap_or(0) as u64;
    let mixed = nanos ^ (std::process::id() as u64).rotate_left(17) ^ next_seq().rotate_left(31);
    format!("HA{:06X}", mixed & 0xFF_FFFF)
}

pub fn mask_id(v: &str) -> String {
    let chars: Vec<char> = v.chars().collect();
    if chars.is_empty() {
        return String::new();
    }
    if chars.len() <= 8 {
        return format!("{}***", chars[0]);
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}...{tail}")
}

pub fn read_json_safe(path: &Path) -> Option<Value> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn write_json_0600(path: &Path, val: &Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("create dir {} failed: {e}", parent.display()))?;
    }
    let body = serde_json::to_string_pretty(val)
        .map_err(|e| format!("serialize json failed: {e}"))?
        + "\n";
    let tmp = path.with_extension(format!("tmp.{}.{}", std::process::id(), next_seq()));
    let mut file = open_file_0600(&tmp, true, false)?;
    file.write_all(body.as_bytes())
        .map_err(|e| format!("write {} failed: {e}", tmp.display()))?;
    file.sync_all()
        .map_err(|e| format!("fsync {} failed: {e}", tmp.display()))?;
    drop(file);
    std::fs::rename(&tmp, path)
        .map_err(|e| format!("rename {} -> {} failed: {e}", tmp.display(), path.display()))
}

pub fn append_jsonl_0600(path: &Path, val: &Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("create dir {} failed: {e}", parent.display()))?;
    }
    let mut line = serde_json::to_string(val)
        .map_err(|e| format!("serialize jsonl failed: {e}"))?;
    line.push('\n');
    let mut file = open_file_0600(path, false, true)?;
    file.write_all(line.as_bytes())
        .map_err(|e| format!("append {} failed: {e}", path.display()))
}

fn open_file_0600(path: &Path, truncate: bool, append: bool) -> Result<std::fs::File, String> {
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).write(true).truncate(truncate).append(append);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
        .map_err(|e| format!("open {} failed: {e}", path.display()))
}

pub fn remove_file_if_exists(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("remove {} failed: {e}", path.display())),
    }
}

pub fn load_all_credentials(state_dir: &Path) -> Vec<QqCredentials> {
    let Some(parsed) = read_json_safe(&state_dir.join("credentials.json")) else {
        return Vec::new();
    };
    let mut queue: VecDeque<Value> = match parsed {
        Value::Array(arr) => arr.into_iter().collect(),
        other => VecDeque::from([other]),
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    while let Some(entry) = queue.pop_front() {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        if !obj.contains_key("appSecret") {
            if let Some(inner) = obj.get("credentials") {
                match inner {
                    Value::Array(arr) => queue.extend(arr.iter().cloned()),
                    other => queue.push_back(other.clone()),
                }
                continue;
            }
        }
        let app_id = obj
            .get("appId")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let app_secret = obj
            .get("appSecret")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !app_id.is_empty() && !app_secret.is_empty() && seen.insert(app_id.to_string()) {
            out.push(QqCredentials {
                app_id: app_id.to_string(),
                app_secret: app_secret.to_string(),
            });
        }
    }
    out
}

pub fn save_all_credentials(state_dir: &Path, creds: &[QqCredentials]) -> Result<(), String> {
    let val = serde_json::to_value(creds)
        .map_err(|e| format!("serialize credentials failed: {e}"))?;
    write_json_0600(&state_dir.join("credentials.json"), &val)
}

pub fn read_active_app_id(state_dir: &Path) -> Option<String> {
    read_json_safe(&state_dir.join("active-bot.json"))
        .and_then(|v| v.get("appId").and_then(Value::as_str).map(str::trim).map(ToString::to_string))
        .filter(|s| !s.is_empty())
}

pub fn write_active_app_id(state_dir: &Path, app_id: Option<&str>) -> Result<(), String> {
    let path = state_dir.join("active-bot.json");
    match app_id.map(str::trim).filter(|s| !s.is_empty()) {
        None => remove_file_if_exists(&path),
        Some(id) => write_json_0600(&path, &json!({ "appId": id, "updatedAt": now_iso() })),
    }
}

pub fn load_active_credentials(state_dir: &Path) -> Result<QqCredentials, String> {
    let all = load_all_credentials(state_dir);
    if all.is_empty() {
        return Err("credentials missing".to_string());
    }
    if let Some(active) = read_active_app_id(state_dir) {
        if let Some(found) = all.iter().find(|c| c.app_id == active) {
            return Ok(found.clone());
        }
    }
    Ok(all[0].clone())
}

pub fn read_target(state_dir: &Path) -> Option<QqTarget> {
    let v = read_json_safe(&state_dir.join("target.json"))?;
    let target_id = v.get("targetId")?.as_str()?.trim().to_string();
    if target_id.is_empty() {
        return None;
    }
    let scope = crate::routing::normalize_target_scope(v.get("scope").and_then(Value::as_str))
        .to_string();
    Some(QqTarget {
        scope,
        sender_id: v
            .get("senderId")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .or_else(|| Some(target_id.clone())),
        target_id,
        bound_at: v.get("boundAt").and_then(Value::as_str).map(ToString::to_string),
        bound_via: v.get("boundVia").and_then(Value::as_str).map(ToString::to_string),
    })
}

pub fn write_target(state_dir: &Path, sender_id: &str, bound_via: &str) -> Result<QqTarget, String> {
    let target = QqTarget {
        scope: "c2c".to_string(),
        target_id: sender_id.to_string(),
        sender_id: Some(sender_id.to_string()),
        bound_at: Some(now_iso()),
        bound_via: Some(bound_via.to_string()),
    };
    let val = serde_json::to_value(&target).map_err(|e| format!("serialize target failed: {e}"))?;
    write_json_0600(&state_dir.join("target.json"), &val)?;
    Ok(target)
}

pub fn generate_pairing_file(state_dir: &Path) -> Result<Value, String> {
    std::fs::create_dir_all(state_dir)
        .map_err(|e| format!("failed to create qqbot state dir: {e}"))?;
    let code = generate_pair_code_value();
    let created_at = now_secs_iso();
    let expires_at = (Utc::now() + ChronoDuration::minutes(10))
        .to_rfc3339_opts(SecondsFormat::Secs, true);
    let payload = json!({
        "code": code,
        "createdAt": created_at,
        "expiresAt": expires_at,
    });
    write_json_0600(&state_dir.join("pairing.json"), &payload)?;
    Ok(json!({
        "ok": true,
        "code": code,
        "createdAt": created_at,
        "expiresAt": expires_at,
    }))
}

pub fn read_active_pair_code(state_dir: &Path) -> Option<String> {
    let pairing = read_json_safe(&state_dir.join("pairing.json"))?;
    let code = pairing.get("code")?.as_str()?.trim();
    if code.is_empty() {
        return None;
    }
    let valid = pairing
        .get("expiresAt")
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.timestamp_millis() > Utc::now().timestamp_millis())
        .unwrap_or(true);
    if valid {
        Some(code.to_string())
    } else {
        None
    }
}

pub fn write_gateway_status(
    state_dir: &Path,
    event: &str,
    connected: bool,
    gateway_callback_url: Option<&str>,
) -> Result<(), String> {
    let mut obj = json!({
        "pid": std::process::id(),
        "engine": "rust-native",
        "event": event,
        "connected": connected,
        "updatedAt": now_iso(),
    });
    if let Some(url) = gateway_callback_url {
        obj["gatewayUrl"] = Value::String(url.to_string());
    }
    write_json_0600(&state_dir.join("gateway-status.json"), &obj)
}

pub fn record_ref_index(
    state_dir: &Path,
    ref_idx: Option<&str>,
    message_id: Option<&str>,
    text: &str,
    sender_meta: Option<&QqOutboundSenderMeta>,
) -> Result<(), String> {
    let keys: Vec<String> = [ref_idx, message_id]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect();
    if keys.is_empty() {
        return Ok(());
    }
    let (header_addr, _) = crate::routing::parse_leading_bracket_header(text);
    let address = sender_meta
        .and_then(|m| m.address.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty() && !crate::routing::is_non_address_badge(s))
        .map(ToString::to_string)
        .or_else(|| header_addr.filter(|a| !crate::routing::is_non_address_badge(a)));
    let header = address.as_deref().map(|a| format!("[{a}]"));
    let file = state_dir.join("ref-index.json");
    let mut map = read_json_safe(&file)
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let preview: String = text.chars().take(240).collect();
    let entry = json!({
        "address": address,
        "header": header,
        "agentKey": sender_meta.and_then(|m| m.agent_key.clone()),
        "projectId": sender_meta.and_then(|m| m.project_id.clone()),
        "taskId": sender_meta.and_then(|m| m.task_id.clone()),
        "preview": preview,
        "sentAt": now_iso(),
    });
    for k in keys {
        map.insert(k, entry.clone());
    }
    if map.len() > REF_INDEX_LIMIT {
        let mut by_age: Vec<(String, String)> = map
            .iter()
            .map(|(k, v)| {
                let ts = v.get("sentAt").and_then(Value::as_str).unwrap_or("").to_string();
                (k.clone(), ts)
            })
            .collect();
        by_age.sort_by(|a, b| a.1.cmp(&b.1));
        let drop_n = map.len() - REF_INDEX_LIMIT;
        for (k, _) in by_age.into_iter().take(drop_n) {
            map.remove(&k);
        }
    }
    write_json_0600(&file, &Value::Object(map))
}
