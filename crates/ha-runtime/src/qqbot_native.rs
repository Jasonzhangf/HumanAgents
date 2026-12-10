//! Native Rust QQ Bot protocol engine (HTTP REST API + RFC 6455 TLS WebSocket Gateway).
//!
//! Replaces the persistent Node.js `qqbot-bridge.mjs` child process (~78 MB RSS) with an
//! in-process Tokio task (< 2 MB incremental RAM) while preserving 100% state-file compatibility
//! with `~/.humanagent/qqbot/state/` (`credentials.json`, `active-bot.json`, `bot-profiles.json`,
//! `target.json`, `pairing.json`, `gateway-status.json`, `ref-index.json`, `send-receipts.jsonl`,
//! `inbox.jsonl`, `attachments/`).

use crate::qqbot::{encode_base64, QqbotInboundAttachment, QqbotInboundPayload};
use crate::KernelRuntime;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;

const TOKEN_URL: &str = "https://bots.qq.com/app/getAppAccessToken";
const API_BASE: &str = "https://api.sgroup.qq.com";
const USER_AGENT: &str = "humanagent-rs-qqbot/0.1";

const FULL_INTENTS: u64 = (1 << 0) | (1 << 1) | (1 << 12) | (1 << 25) | (1 << 26) | (1 << 30);

const OP_DISPATCH: u64 = 0;
const OP_HEARTBEAT: u64 = 1;
const OP_IDENTIFY: u64 = 2;
const OP_RESUME: u64 = 6;
const OP_RECONNECT: u64 = 7;
const OP_INVALID_SESSION: u64 = 9;
const OP_HELLO: u64 = 10;
const OP_HEARTBEAT_ACK: u64 = 11;

const MAX_INBOUND_ATTACHMENT_BYTES: usize = 110 * 1024 * 1024;
const MAX_UPLOAD_BYTES: u64 = 20 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct QqCredentials {
    pub app_id: String,
    pub app_secret: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct QqTarget {
    pub scope: String,
    pub target_id: String,
    #[serde(default)]
    pub sender_id: Option<String>,
    #[serde(default)]
    pub bound_at: Option<String>,
    #[serde(default)]
    pub bound_via: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct QqBotProfile {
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

#[derive(Debug, Clone)]
struct CachedToken {
    token: String,
    expires_at: Instant,
}

struct NativeGatewayHandle {
    stop_tx: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
    connected: Arc<std::sync::atomic::AtomicBool>,
    event: Arc<Mutex<String>>,
}

struct NativeQqState {
    tokens: HashMap<String, CachedToken>,
    gateway: Option<NativeGatewayHandle>,
}

fn native_qq_state() -> &'static Mutex<NativeQqState> {
    static CELL: OnceLock<Mutex<NativeQqState>> = OnceLock::new();
    CELL.get_or_init(|| {
        Mutex::new(NativeQqState {
            tokens: HashMap::new(),
            gateway: None,
        })
    })
}

pub(crate) fn mask_id(v: &str) -> String {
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

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn read_json_safe(path: &Path) -> Option<Value> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn write_json_0600(path: &Path, val: &Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let body = serde_json::to_string_pretty(val)
        .map_err(|e| format!("serialize json failed: {e}"))?
        + "\n";
    ha_store::write_file_atomic(path, &body).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn append_jsonl_0600(path: &Path, val: &Value) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(line) = serde_json::to_string(val) {
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(f, "{line}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
    }
}

pub(crate) fn maybe_migrate_legacy_state(state_dir: &Path) {
    let _ = std::fs::create_dir_all(state_dir);
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let legacy = PathBuf::from(home)
        .join(".local")
        .join("share")
        .join("qqbot-channel")
        .join("state");
    for name in ["credentials.json", "target.json"] {
        let dst = state_dir.join(name);
        let src = legacy.join(name);
        if !dst.exists() && src.is_file() {
            if let Ok(raw) = std::fs::read_to_string(&src) {
                let _ = ha_store::write_file_atomic(&dst, &raw);
            }
        }
    }
}

pub(crate) fn load_all_credentials(state_dir: &Path) -> Vec<QqCredentials> {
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
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        let app_secret = obj
            .get("appSecret")
            .and_then(|v| v.as_str())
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

pub(crate) fn read_active_app_id(state_dir: &Path) -> Option<String> {
    read_json_safe(&state_dir.join("active-bot.json"))
        .and_then(|v| v.get("appId").and_then(|x| x.as_str()).map(str::trim).map(ToString::to_string))
        .filter(|s| !s.is_empty())
}

pub(crate) fn write_active_app_id(state_dir: &Path, app_id: Option<&str>) -> Result<(), String> {
    let path = state_dir.join("active-bot.json");
    match app_id.map(str::trim).filter(|s| !s.is_empty()) {
        None => {
            let _ = std::fs::remove_file(&path);
            Ok(())
        }
        Some(id) => write_json_0600(&path, &json!({ "appId": id, "updatedAt": now_iso() })),
    }
}

pub(crate) fn load_active_credentials(state_dir: &Path) -> Result<QqCredentials, String> {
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

pub(crate) fn read_target(state_dir: &Path) -> Option<QqTarget> {
    let v = read_json_safe(&state_dir.join("target.json"))?;
    let target_id = v.get("targetId")?.as_str()?.trim().to_string();
    if target_id.is_empty() {
        return None;
    }
    let scope = match v.get("scope").and_then(|s| s.as_str()) {
        Some("group") => "group".to_string(),
        _ => "c2c".to_string(),
    };
    Some(QqTarget {
        scope,
        sender_id: v
            .get("senderId")
            .and_then(|s| s.as_str())
            .map(ToString::to_string)
            .or_else(|| Some(target_id.clone())),
        target_id,
        bound_at: v.get("boundAt").and_then(|s| s.as_str()).map(ToString::to_string),
        bound_via: v.get("boundVia").and_then(|s| s.as_str()).map(ToString::to_string),
    })
}

fn parse_leading_header(text: &str) -> Option<(String, String)> {
    let trimmed = text.trim_start();
    if !trimmed.starts_with('[') {
        return None;
    }
    let close = trimmed.find(']')?;
    if close <= 1 {
        return None;
    }
    let addr = trimmed[1..close].trim();
    if addr.is_empty() {
        return None;
    }
    Some((addr.to_string(), format!("[{addr}]")))
}

fn record_ref_index(state_dir: &Path, ref_idx: Option<&str>, message_id: Option<&str>, text: &str) {
    let keys: Vec<String> = [ref_idx, message_id]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect();
    if keys.is_empty() {
        return;
    }
    let (address, header) = parse_leading_header(text)
        .unwrap_or_else(|| ("ceo".to_string(), "[CEO]".to_string()));
    let file = state_dir.join("ref-index.json");
    let mut map = read_json_safe(&file)
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let preview: String = text.chars().take(240).collect();
    let entry = json!({
        "address": address,
        "header": header,
        "preview": preview,
        "sentAt": now_iso(),
    });
    for k in keys {
        map.insert(k, entry.clone());
    }
    if map.len() > 500 {
        let drop_n = map.len() - 500;
        let old_keys: Vec<String> = map.keys().take(drop_n).cloned().collect();
        for k in old_keys {
            map.remove(&k);
        }
    }
    let _ = write_json_0600(&file, &Value::Object(map));
}

pub(crate) async fn get_access_token(
    client: &reqwest::Client,
    creds: &QqCredentials,
    force_refresh: bool,
) -> Result<String, String> {
    if !force_refresh {
        let guard = native_qq_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = guard.tokens.get(&creds.app_id) {
            if Instant::now() + Duration::from_secs(300) < cached.expires_at {
                return Ok(cached.token.clone());
            }
        }
    }
    let resp = client
        .post(TOKEN_URL)
        .header("User-Agent", USER_AGENT)
        .timeout(Duration::from_secs(10))
        .json(&json!({
            "appId": creds.app_id,
            "clientSecret": creds.app_secret,
        }))
        .send()
        .await
        .map_err(|e| format!("qqbot token request failed: {e}"))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("qqbot token HTTP {status}: {}", body.chars().take(200).collect::<String>()));
    }
    let data: Value = resp
        .json()
        .await
        .map_err(|e| format!("qqbot token JSON parse failed: {e}"))?;
    let token = data
        .get("access_token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "qqbot token response missing access_token".to_string())?
        .to_string();
    let expires_in = data
        .get("expires_in")
        .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok())))
        .unwrap_or(7200);
    let mut guard = native_qq_state().lock().unwrap_or_else(|e| e.into_inner());
    guard.tokens.insert(
        creds.app_id.clone(),
        CachedToken {
            token: token.clone(),
            expires_at: Instant::now() + Duration::from_secs(expires_in),
        },
    );
    Ok(token)
}

async fn api_request(
    client: &reqwest::Client,
    creds: &QqCredentials,
    method: reqwest::Method,
    path: &str,
    body: Option<Value>,
    timeout_secs: u64,
) -> Result<Value, String> {
    let token = get_access_token(client, creds, false).await?;
    let url = format!("{API_BASE}{path}");
    let mut req = client
        .request(method, &url)
        .header("Authorization", format!("QQBot {token}"))
        .header("User-Agent", USER_AGENT)
        .timeout(Duration::from_secs(timeout_secs));
    if let Some(b) = body {
        req = req.json(&b);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("qqbot API {path} network error: {e}"))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!(
            "qqbot API {path} HTTP {status}: {}",
            text.chars().take(300).collect::<String>()
        ));
    }
    if text.trim().is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_str(&text)
        .map_err(|e| format!("qqbot API {path} invalid JSON: {e}"))
}

pub(crate) async fn resolve_bot_profile(
    client: &reqwest::Client,
    creds: &QqCredentials,
    state_dir: &Path,
    force_refresh: bool,
) -> Option<QqBotProfile> {
    let profiles_file = state_dir.join("bot-profiles.json");
    let mut map = read_json_safe(&profiles_file)
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let cached = map
        .get(&creds.app_id)
        .and_then(|v| serde_json::from_value::<QqBotProfile>(v.clone()).ok());
    if !force_refresh && cached.as_ref().and_then(|p| p.bot_name.as_ref()).is_some() {
        return cached;
    }
    if let Ok(me) = api_request(client, creds, reqwest::Method::GET, "/users/@me", None, 5).await {
        if me.get("username").is_some() || me.get("id").is_some() {
            let prof = QqBotProfile {
                app_id: creds.app_id.clone(),
                bot_id: me.get("id").and_then(|v| v.as_str()).map(ToString::to_string),
                bot_name: me.get("username").and_then(|v| v.as_str()).map(ToString::to_string),
                avatar: me.get("avatar").and_then(|v| v.as_str()).map(ToString::to_string),
                share_url: me.get("share_url").and_then(|v| v.as_str()).map(ToString::to_string),
                updated_at: Some(now_iso()),
            };
            if let Ok(val) = serde_json::to_value(&prof) {
                map.insert(creds.app_id.clone(), val);
                let _ = write_json_0600(&profiles_file, &Value::Object(map));
            }
            return Some(prof);
        }
    }
    cached
}

fn message_path(scope: &str, target_id: &str) -> String {
    if scope == "group" {
        format!("/v2/groups/{target_id}/messages")
    } else {
        format!("/v2/users/{target_id}/messages")
    }
}

fn media_upload_path(scope: &str, target_id: &str) -> String {
    if scope == "group" {
        format!("/v2/groups/{target_id}/files")
    } else {
        format!("/v2/users/{target_id}/files")
    }
}

fn next_msg_seq() -> u64 {
    let ms = Utc::now().timestamp_millis() as u64;
    ((ms % 100_000_000) ^ (uuid::Uuid::new_v4().as_u128() as u64 & 0xffff)) % 65536
}

pub(crate) async fn native_send_text(
    client: &reqwest::Client,
    creds: &QqCredentials,
    state_dir: &Path,
    scope: &str,
    target_id: &str,
    text: &str,
    reply_msg_id: Option<&str>,
) -> Result<Value, String> {
    if text.trim().is_empty() {
        return Err("text content is empty".to_string());
    }
    let mut body = json!({
        "content": text,
        "msg_type": 0,
        "msg_seq": if reply_msg_id.is_some() { next_msg_seq() } else { 1 },
    });
    if let Some(mid) = reply_msg_id {
        body["msg_id"] = Value::String(mid.to_string());
    }
    let receipt = api_request(
        client,
        creds,
        reqwest::Method::POST,
        &message_path(scope, target_id),
        Some(body),
        20,
    )
    .await?;
    let message_id = receipt.get("id").and_then(|v| v.as_str()).map(ToString::to_string);
    let timestamp = receipt.get("timestamp").and_then(|v| v.as_str()).map(ToString::to_string);
    let ref_idx = receipt
        .get("ext_info")
        .and_then(|e| e.get("ref_idx"))
        .and_then(|v| v.as_str())
        .map(ToString::to_string);
    let out = json!({
        "ok": true,
        "kind": "text",
        "messageId": message_id,
        "timestamp": timestamp,
        "refIdx": ref_idx,
    });
    append_jsonl_0600(
        &state_dir.join("send-receipts.jsonl"),
        &json!({
            "sentAt": now_iso(),
            "toScope": scope,
            "toUser": target_id,
            "ok": true,
            "kind": "text",
            "messageId": message_id,
            "timestamp": timestamp,
            "refIdx": ref_idx,
            "bytes": text.len(),
        }),
    );
    record_ref_index(state_dir, ref_idx.as_deref(), message_id.as_deref(), text);
    Ok(out)
}

pub(crate) async fn native_send_media(
    client: &reqwest::Client,
    creds: &QqCredentials,
    state_dir: &Path,
    scope: &str,
    target_id: &str,
    kind: &str,
    file_path: &str,
    file_name: Option<&str>,
    caption: Option<&str>,
) -> Result<Value, String> {
    let p = Path::new(file_path);
    if !p.is_absolute() {
        return Err("--file must be an absolute path".to_string());
    }
    let meta = std::fs::metadata(p).map_err(|e| format!("failed to stat {file_path}: {e}"))?;
    if meta.len() > MAX_UPLOAD_BYTES {
        return Err(format!(
            "file exceeds {kind} limit ({} > {MAX_UPLOAD_BYTES})",
            meta.len()
        ));
    }
    let bytes = std::fs::read(p).map_err(|e| format!("failed to read {file_path}: {e}"))?;
    let b64 = encode_base64(&bytes);
    let file_type: u64 = if kind == "file" { 4 } else { 1 };
    let fname = file_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| p.file_name().and_then(|n| n.to_str()).map(ToString::to_string))
        .unwrap_or_else(|| "attachment.bin".to_string());

    let mut upload_body = json!({
        "file_type": file_type,
        "srv_send_msg": false,
        "file_data": b64,
    });
    if file_type == 4 {
        upload_body["file_name"] = Value::String(fname.clone());
    }
    let upload = api_request(
        client,
        creds,
        reqwest::Method::POST,
        &media_upload_path(scope, target_id),
        Some(upload_body),
        30,
    )
    .await?;
    let file_info = upload
        .get("file_info")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "qqbot media upload missing file_info".to_string())?;
    let file_uuid = upload.get("file_uuid").and_then(|v| v.as_str()).map(ToString::to_string);

    let mut msg_body = json!({
        "msg_type": 7,
        "media": { "file_info": file_info },
        "msg_seq": 1,
    });
    if let Some(cap) = caption.map(str::trim).filter(|s| !s.is_empty()) {
        msg_body["content"] = Value::String(cap.to_string());
    }
    let msg = api_request(
        client,
        creds,
        reqwest::Method::POST,
        &message_path(scope, target_id),
        Some(msg_body),
        20,
    )
    .await?;
    let message_id = msg.get("id").and_then(|v| v.as_str()).map(ToString::to_string);
    let timestamp = msg.get("timestamp").and_then(|v| v.as_str()).map(ToString::to_string);
    let out = json!({
        "ok": true,
        "kind": kind,
        "filePath": file_path,
        "fileName": fname,
        "messageId": message_id,
        "timestamp": timestamp,
        "fileUuid": file_uuid,
    });
    append_jsonl_0600(
        &state_dir.join("send-receipts.jsonl"),
        &json!({
            "sentAt": now_iso(),
            "toScope": scope,
            "toUser": target_id,
            "ok": true,
            "kind": kind,
            "filePath": file_path,
            "fileName": fname,
            "messageId": message_id,
            "timestamp": timestamp,
            "fileUuid": file_uuid,
            "bytes": meta.len(),
        }),
    );
    record_ref_index(
        state_dir,
        None,
        message_id.as_deref(),
        caption.filter(|s| !s.trim().is_empty()).unwrap_or(&fname),
    );
    Ok(out)
}

pub(crate) async fn native_qqbot_status(client: &reqwest::Client, state_dir: &Path) -> Value {
    maybe_migrate_legacy_state(state_dir);
    let all_creds = load_all_credentials(state_dir);
    let active_creds = load_active_credentials(state_dir).ok();
    let mut bots = Vec::with_capacity(all_creds.len());
    for c in &all_creds {
        let prof = resolve_bot_profile(client, c, state_dir, false).await;
        let masked = mask_id(&c.app_id);
        let is_active = active_creds
            .as_ref()
            .map(|a| a.app_id == c.app_id)
            .unwrap_or(false);
        bots.push(json!({
            "appId": c.app_id,
            "appIdMasked": masked,
            "botName": prof.as_ref().and_then(|p| p.bot_name.clone()).unwrap_or_else(|| format!("QQ Bot ({masked})")),
            "avatar": prof.as_ref().and_then(|p| p.avatar.clone()),
            "shareUrl": prof.as_ref().and_then(|p| p.share_url.clone()),
            "isActive": is_active,
        }));
    }
    let active_bot = bots
        .iter()
        .find(|b| b.get("isActive").and_then(|v| v.as_bool()).unwrap_or(false))
        .or_else(|| bots.first());
    let target = read_target(state_dir);
    let gw_file = read_json_safe(&state_dir.join("gateway-status.json"));
    let qr = read_json_safe(&state_dir.join("qr-session.json"));
    let pairing = read_json_safe(&state_dir.join("pairing.json"));

    let (gw_running, gw_connected, gw_event) = {
        let guard = native_qq_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref h) = guard.gateway {
            let alive = !h.task.is_finished();
            let conn = alive && h.connected.load(std::sync::atomic::Ordering::Relaxed);
            let ev = h.event.lock().unwrap_or_else(|e| e.into_inner()).clone();
            (alive, conn, if alive { ev } else { "stopped".to_string() })
        } else {
            (false, false, "stopped".to_string())
        }
    };

    let pairing_code = pairing
        .as_ref()
        .and_then(|p| p.get("code").and_then(|v| v.as_str()))
        .map(ToString::to_string);
    let pairing_active = pairing_code.is_some()
        && pairing
            .as_ref()
            .and_then(|p| p.get("expiresAt").and_then(|v| v.as_str()))
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.timestamp_millis() > Utc::now().timestamp_millis())
            .unwrap_or(true);

    let qr_session = qr.map(|q| {
        let app_masked = q
            .get("appId")
            .and_then(|v| v.as_str())
            .map(mask_id);
        json!({
            "status": q.get("status").cloned().unwrap_or(Value::Null),
            "qrUrl": q.get("qrUrl").cloned().unwrap_or(Value::Null),
            "qrDataUrl": q.get("qrDataUrl").cloned().unwrap_or(Value::Null),
            "appIdMasked": app_masked,
            "error": q.get("error").cloned().unwrap_or(Value::Null),
            "updatedAt": q.get("updatedAt").cloned().unwrap_or(Value::Null),
        })
    });

    json!({
        "ok": true,
        "engine": "rust-native",
        "sdkInstalled": true,
        "sdkRoot": "native-rust",
        "stateDir": state_dir.display().to_string(),
        "hasCredentials": active_creds.is_some(),
        "activeAppId": active_bot.and_then(|b| b.get("appId")).cloned().unwrap_or(Value::Null),
        "appIdMasked": active_bot.and_then(|b| b.get("appIdMasked")).cloned().unwrap_or(Value::Null),
        "botName": active_bot.and_then(|b| b.get("botName")).cloned().unwrap_or(Value::Null),
        "botAvatar": active_bot.and_then(|b| b.get("avatar")).cloned().unwrap_or(Value::Null),
        "botShareUrl": active_bot.and_then(|b| b.get("shareUrl")).cloned().unwrap_or(Value::Null),
        "bots": bots,
        "targetBound": target.is_some(),
        "targetScope": target.as_ref().map(|t| t.scope.as_str()),
        "targetMasked": target.as_ref().map(|t| mask_id(&t.target_id)),
        "targetBoundAt": target.as_ref().and_then(|t| t.bound_at.as_deref()),
        "gatewayConnected": gw_connected,
        "gatewayEvent": gw_event,
        "gatewayPid": if gw_running { Some(std::process::id()) } else { None },
        "gatewayUpdatedAt": gw_file.and_then(|g| g.get("updatedAt").cloned()).unwrap_or(Value::Null),
        "pairingCode": pairing_code,
        "pairingActive": pairing_active,
        "qrSession": qr_session,
    })
}

pub(crate) fn native_stop_gateway(state_dir: &Path) {
    let mut guard = native_qq_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(old) = guard.gateway.take() {
        let _ = old.stop_tx.send(true);
        old.task.abort();
    }
    let status_file = state_dir.join("gateway-status.json");
    if let Some(mut v) = read_json_safe(&status_file) {
        v["connected"] = Value::Bool(false);
        v["event"] = Value::String("stopped".into());
        v["updatedAt"] = Value::String(now_iso());
        let _ = write_json_0600(&status_file, &v);
    }
}

// ============================================================================
// Pure-Rust RFC 6455 TLS WebSocket Client (zero extra crate downloads)
// ============================================================================

type TlsStream = tokio_rustls::client::TlsStream<TcpStream>;

enum WsFrame {
    Text(String),
    Ping(Vec<u8>),
    Pong,
    Close(u16, String),
}

struct WssClient {
    stream: TlsStream,
}

impl WssClient {
    async fn connect(wss_url: &str) -> Result<Self, String> {
        let parsed = url::Url::parse(wss_url).map_err(|e| format!("invalid wss url: {e}"))?;
        let host = parsed
            .host_str()
            .ok_or_else(|| "wss url missing host".to_string())?
            .to_string();
        let port = parsed.port_or_known_default().unwrap_or(443);
        let mut path = parsed.path().to_string();
        if path.is_empty() {
            path.push('/');
        }
        if let Some(q) = parsed.query() {
            path.push('?');
            path.push_str(q);
        }

        let tcp = tokio::time::timeout(
            Duration::from_secs(15),
            TcpStream::connect((host.as_str(), port)),
        )
        .await
        .map_err(|_| format!("wss TCP connect timed out: {host}:{port}"))?
        .map_err(|e| format!("wss TCP connect failed: {e}"))?;
        let _ = tcp.set_nodelay(true);

        let mut root_store = rustls::RootCertStore::empty();
        root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let tls_cfg = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("rustls protocol versions failed: {e}"))?
        .with_root_certificates(root_store)
        .with_no_client_auth();
        let connector = tokio_rustls::TlsConnector::from(Arc::new(tls_cfg));
        let server_name = rustls::pki_types::ServerName::try_from(host.clone())
            .map_err(|_| format!("invalid TLS server name: {host}"))?;
        let mut stream = tokio::time::timeout(
            Duration::from_secs(15),
            connector.connect(server_name, tcp),
        )
        .await
        .map_err(|_| "wss TLS handshake timed out".to_string())?
        .map_err(|e| format!("wss TLS handshake failed: {e}"))?;

        let key_bytes = uuid::Uuid::new_v4().into_bytes();
        let ws_key = encode_base64(&key_bytes);
        let host_hdr = if port == 443 {
            host.clone()
        } else {
            format!("{host}:{port}")
        };
        let req = format!(
            "GET {path} HTTP/1.1\r\n\
             Host: {host_hdr}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {ws_key}\r\n\
             Sec-WebSocket-Version: 13\r\n\
             User-Agent: {USER_AGENT}\r\n\r\n"
        );
        stream
            .write_all(req.as_bytes())
            .await
            .map_err(|e| format!("wss upgrade write failed: {e}"))?;
        stream
            .flush()
            .await
            .map_err(|e| format!("wss upgrade flush failed: {e}"))?;

        let mut resp_buf = Vec::with_capacity(1024);
        let mut byte = [0u8; 1];
        loop {
            let n = tokio::time::timeout(Duration::from_secs(15), stream.read(&mut byte))
                .await
                .map_err(|_| "wss upgrade read timed out".to_string())?
                .map_err(|e| format!("wss upgrade read failed: {e}"))?;
            if n == 0 {
                return Err("wss closed during handshake".to_string());
            }
            resp_buf.push(byte[0]);
            if resp_buf.ends_with(b"\r\n\r\n") {
                break;
            }
            if resp_buf.len() > 16384 {
                return Err("wss handshake response too large".to_string());
            }
        }
        let header_str = String::from_utf8_lossy(&resp_buf);
        let first_line = header_str.lines().next().unwrap_or("");
        if !first_line.contains("101") {
            return Err(format!("wss upgrade rejected: {first_line}"));
        }
        Ok(Self { stream })
    }

    async fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), String> {
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(0x80 | (opcode & 0x0f));
        let len = payload.len();
        if len < 126 {
            frame.push(0x80 | (len as u8));
        } else if len <= 65535 {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
        let mask = &uuid::Uuid::new_v4().into_bytes()[..4];
        frame.extend_from_slice(mask);
        for (i, b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i & 3]);
        }
        self.stream
            .write_all(&frame)
            .await
            .map_err(|e| format!("wss write failed: {e}"))?;
        self.stream
            .flush()
            .await
            .map_err(|e| format!("wss flush failed: {e}"))
    }

    async fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.send_frame(0x1, text.as_bytes()).await
    }

    async fn send_pong(&mut self, payload: &[u8]) -> Result<(), String> {
        self.send_frame(0xA, payload).await
    }

    async fn read_frame(&mut self) -> Result<WsFrame, String> {
        let mut acc = Vec::new();
        let mut first_opcode: Option<u8> = None;
        loop {
            let mut hdr = [0u8; 2];
            self.stream
                .read_exact(&mut hdr)
                .await
                .map_err(|e| format!("wss read header failed: {e}"))?;
            let fin = (hdr[0] & 0x80) != 0;
            let opcode = hdr[0] & 0x0f;
            let masked = (hdr[1] & 0x80) != 0;
            let len7 = (hdr[1] & 0x7f) as u64;
            let payload_len = if len7 == 126 {
                let mut b = [0u8; 2];
                self.stream
                    .read_exact(&mut b)
                    .await
                    .map_err(|e| format!("wss read len16 failed: {e}"))?;
                u16::from_be_bytes(b) as usize
            } else if len7 == 127 {
                let mut b = [0u8; 8];
                self.stream
                    .read_exact(&mut b)
                    .await
                    .map_err(|e| format!("wss read len64 failed: {e}"))?;
                u64::from_be_bytes(b) as usize
            } else {
                len7 as usize
            };
            if payload_len > 16 * 1024 * 1024 {
                return Err("wss frame exceeds 16 MiB".to_string());
            }
            let mask_key = if masked {
                let mut m = [0u8; 4];
                self.stream
                    .read_exact(&mut m)
                    .await
                    .map_err(|e| format!("wss read mask failed: {e}"))?;
                Some(m)
            } else {
                None
            };
            let mut data = vec![0u8; payload_len];
            if payload_len > 0 {
                self.stream
                    .read_exact(&mut data)
                    .await
                    .map_err(|e| format!("wss read payload failed: {e}"))?;
            }
            if let Some(m) = mask_key {
                for (i, b) in data.iter_mut().enumerate() {
                    *b ^= m[i & 3];
                }
            }
            match opcode {
                0x8 => {
                    let code = if data.len() >= 2 {
                        u16::from_be_bytes([data[0], data[1]])
                    } else {
                        1000
                    };
                    let reason = if data.len() > 2 {
                        String::from_utf8_lossy(&data[2..]).to_string()
                    } else {
                        String::new()
                    };
                    return Ok(WsFrame::Close(code, reason));
                }
                0x9 => return Ok(WsFrame::Ping(data)),
                0xA => return Ok(WsFrame::Pong),
                0x1 | 0x2 | 0x0 => {
                    if first_opcode.is_none() && opcode != 0x0 {
                        first_opcode = Some(opcode);
                    }
                    acc.extend_from_slice(&data);
                    if fin {
                        let text = String::from_utf8_lossy(&acc).to_string();
                        return Ok(WsFrame::Text(text));
                    }
                }
                _ => {}
            }
        }
    }
}

// ============================================================================
// Native Gateway Loop (heartbeat, resume, slash commands, 30s batch coalescing)
// ============================================================================

struct PendingBatch {
    batch_id: String,
    sender_id: String,
    newly_bound: bool,
    texts: Vec<String>,
    attachments: Vec<QqbotInboundAttachment>,
    failed_attachments: Vec<Value>,
    message_ids: Vec<String>,
    quiet_deadline: Instant,
    max_deadline: Instant,
}

fn sanitize_seg(v: &str, fallback: &str) -> String {
    let s: String = v
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .take(120)
        .collect();
    if s.is_empty() {
        fallback.to_string()
    } else {
        s
    }
}

async fn download_inbound_attachment(
    client: &reqwest::Client,
    att: &Value,
    state_dir: &Path,
    conv_id: &str,
    msg_id: &str,
    index: usize,
) -> Result<QqbotInboundAttachment, Value> {
    let filename = att
        .get("filename")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("attachment");
    let content_type = att
        .get("content_type")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let Some(url) = att.get("url").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) else {
        return Err(json!({ "ok": false, "filename": filename, "contentType": content_type, "error": "ATTACHMENT_URL_MISSING" }));
    };
    let dir = state_dir
        .join("attachments")
        .join(sanitize_seg(conv_id, "conv"))
        .join(sanitize_seg(msg_id, "msg"));
    let _ = std::fs::create_dir_all(&dir);
    let ext = match content_type.to_ascii_lowercase().split(';').next().unwrap_or("").trim() {
        "image/png" => ".png",
        "image/jpeg" => ".jpg",
        "image/gif" => ".gif",
        "image/webp" => ".webp",
        "image/bmp" => ".bmp",
        "application/pdf" => ".pdf",
        "text/plain" => ".txt",
        ct if ct.starts_with("image/") => ".jpg",
        _ => Path::new(filename)
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| !e.is_empty() && e.len() <= 16)
            .map(|_| "")
            .unwrap_or(".bin"),
    };
    let safe_name = sanitize_seg(filename, &format!("att-{index}"));
    let final_name = if ext.is_empty() || safe_name.ends_with(ext) {
        format!("{index:02}-{safe_name}")
    } else {
        format!("{index:02}-{safe_name}{ext}")
    };
    let dest = dir.join(&final_name);
    let resp = client
        .get(url)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| json!({ "ok": false, "filename": filename, "contentType": content_type, "error": e.to_string() }))?;
    if !resp.status().is_success() {
        return Err(json!({ "ok": false, "filename": filename, "contentType": content_type, "error": format!("HTTP_{}", resp.status()) }));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| json!({ "ok": false, "filename": filename, "contentType": content_type, "error": e.to_string() }))?;
    if bytes.len() > MAX_INBOUND_ATTACHMENT_BYTES {
        return Err(json!({ "ok": false, "filename": filename, "contentType": content_type, "error": "ATTACHMENT_TOO_LARGE" }));
    }
    std::fs::write(&dest, &bytes)
        .map_err(|e| json!({ "ok": false, "filename": filename, "contentType": content_type, "error": e.to_string() }))?;
    Ok(QqbotInboundAttachment {
        path: dest.display().to_string(),
        filename: final_name,
        content_type,
        size: bytes.len() as u64,
    })
}

fn extract_quote_info(state_dir: &Path, msg: &Value) -> (bool, Option<String>, String) {
    let mut ref_idx = msg
        .get("ref_msg_idx")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    if ref_idx.is_empty() {
        if let Some(ext) = msg
            .get("message_scene")
            .and_then(|s| s.get("ext"))
            .and_then(|v| v.as_array())
        {
            for kv in ext.iter().filter_map(|v| v.as_str()) {
                if let Some(rest) = kv.strip_prefix("ref_msg_idx=") {
                    ref_idx = rest.trim().to_string();
                    break;
                }
            }
        }
    }
    let ref_id = msg
        .get("message_reference")
        .and_then(|r| r.get("message_id"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let is_quote = !ref_idx.is_empty() || !ref_id.is_empty();
    if !is_quote {
        return (false, None, String::new());
    }
    let map = read_json_safe(&state_dir.join("ref-index.json"))
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let hit = (!ref_idx.is_empty()).then(|| map.get(&ref_idx)).flatten()
        .or_else(|| (!ref_id.is_empty()).then(|| map.get(&ref_id)).flatten());
    let addr = hit
        .and_then(|h| h.get("address"))
        .and_then(|v| v.as_str())
        .map(ToString::to_string);
    let preview = hit
        .and_then(|h| h.get("preview"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    (true, addr, preview)
}

async fn handle_slash_command(
    rt: &Arc<KernelRuntime>,
    creds: &QqCredentials,
    state_dir: &Path,
    sender_id: &str,
    msg_id: &str,
    content: &str,
) -> bool {
    let trimmed = content.trim();
    if !trimmed.starts_with('/') {
        return false;
    }
    let cmd = trimmed.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    match cmd.as_str() {
        "/list" | "/ls" | "/targets" => {
            let data = rt.qqbot_list_targets();
            let mut lines = vec!["[CEO] 可用投递目标列表：".to_string()];
            if let Some(arr) = data.get("targets").and_then(|v| v.as_array()) {
                for t in arr {
                    let busy = t.get("busy").and_then(|v| v.as_bool()).unwrap_or(false);
                    let live = t.get("liveCount").and_then(|v| v.as_u64()).unwrap_or(1);
                    let online = t.get("online").and_then(|v| v.as_bool()).unwrap_or(true);
                    let badge = if busy {
                        format!("忙碌({live})")
                    } else if !online {
                        "离线".to_string()
                    } else {
                        "空闲".to_string()
                    };
                    let remote = t.get("remote").and_then(|v| v.as_bool()).unwrap_or(false);
                    let mid = t.get("machineId").and_then(|v| v.as_str()).unwrap_or("local");
                    let scope = if remote { format!("远端 {mid}") } else { "本机".to_string() };
                    let addr = t.get("address").and_then(|v| v.as_str()).unwrap_or("ceo");
                    let label = t.get("label").and_then(|v| v.as_str()).unwrap_or(addr);
                    lines.push(format!("- [{addr}] {label} ({scope} · {badge})"));
                }
            }
            lines.push(String::new());
            lines.push("用法：直接发消息默认给 CEO；加前缀 [project] 或 [machine.project] 指定项目；引用机器人消息回复自动路由给原发件方。".to_string());
            let _ = native_send_text(&rt.client, creds, state_dir, "c2c", sender_id, &lines.join("\n"), Some(msg_id)).await;
            true
        }
        "/status" => {
            let q = native_qqbot_status(&rt.client, state_dir).await;
            let active_cnt = rt.read_state().active.len();
            let msg = format!(
                "[CEO] HumanAgent 状态\n- 节点：{} (rust-native)\n- 当前机器人：{}\n- 网关状态：在线 (PID {})\n- 活跃任务数：{}",
                rt.local_node_id(),
                q.get("botName").and_then(|v| v.as_str()).unwrap_or("已绑定"),
                std::process::id(),
                active_cnt
            );
            let _ = native_send_text(&rt.client, creds, state_dir, "c2c", sender_id, &msg, Some(msg_id)).await;
            true
        }
        "/help" => {
            let help = "[CEO] QQ Bot 使用说明（哪里入哪里出）\n\
                - 直接发消息：默认发给全局 CEO\n\
                - [project] 内容：发给本机对应项目显式 Agent\n\
                - [machine.project] 内容：发给指定机器的项目显式 Agent\n\
                - 引用回复：自动解析被引用消息首行 [xxx] 发回对应 Agent\n\
                - 30 秒合并：上一条发出后 30 秒内的连续文字/图片自动合并投递\n\
                - /list：列出所有可投递对象\n\
                - /status：查看节点与网关状态";
            let _ = native_send_text(&rt.client, creds, state_dir, "c2c", sender_id, help, Some(msg_id)).await;
            true
        }
        _ => false,
    }
}

pub(crate) async fn native_start_gateway(
    rt: &Arc<KernelRuntime>,
    daemon_port: u16,
) -> Result<Value, String> {
    let state_dir = rt.qqbot_state_dir();
    maybe_migrate_legacy_state(&state_dir);
    let creds = load_active_credentials(&state_dir)?;
    native_stop_gateway(&state_dir);

    let gw_state = ha_operators::fsm::evaluate_gateway_lifecycle_transition(
        ha_operators::fsm::GatewayLifecycleState::Stopped,
        ha_operators::fsm::GatewayLifecycleOp::Start,
    )
    .unwrap_or(ha_operators::fsm::GatewayLifecycleState::Starting);
    let (stop_tx, mut stop_rx) = watch::channel(false);
    let connected = Arc::new(std::sync::atomic::AtomicBool::new(gw_state.is_connected()));
    let event = Arc::new(Mutex::new(gw_state.as_str().to_string()));
    let conn_flag = Arc::clone(&connected);
    let ev_label = Arc::clone(&event);
    let rt_clone = Arc::clone(rt);
    let state_dir_clone = state_dir.clone();
    let daemon_url = format!("http://127.0.0.1:{daemon_port}");

    let write_status = |sd: &Path, st: ha_operators::fsm::GatewayLifecycleState, err: Option<&str>| {
        let mut obj = json!({
            "pid": std::process::id(),
            "engine": "rust-native",
            "event": st.as_str(),
            "connected": st.is_connected(),
            "daemonUrl": daemon_url,
            "updatedAt": now_iso(),
        });
        if let Some(e) = err {
            obj["error"] = Value::String(e.to_string());
        }
        let _ = write_json_0600(&sd.join("gateway-status.json"), &obj);
    };
    write_status(&state_dir, gw_state, None);

    let task = tokio::spawn(async move {
        let mut gw_lifecycle = gw_state;
        let apply_gw_op = |cur: &mut ha_operators::fsm::GatewayLifecycleState,
                           op: ha_operators::fsm::GatewayLifecycleOp,
                           conn: &std::sync::atomic::AtomicBool,
                           label: &Mutex<String>| {
            if let Ok(next) = ha_operators::fsm::evaluate_gateway_lifecycle_transition(*cur, op) {
                *cur = next;
                conn.store(next.is_connected(), std::sync::atomic::Ordering::Relaxed);
                *label.lock().unwrap_or_else(|e| e.into_inner()) = next.as_str().to_string();
            }
        };
        let mut session_id: Option<String> = None;
        let mut last_seq: Option<u64> = None;
        let mut force_refresh_token = false;
        let mut reconnect_attempt: usize = 0;
        let delays_ms = [1000u64, 2000, 5000, 10000, 30000, 60000];
        let mut seen_ids: VecDeque<String> = VecDeque::with_capacity(512);
        let mut seen_set: HashSet<String> = HashSet::with_capacity(512);
        let batches: Arc<Mutex<HashMap<String, PendingBatch>>> = Arc::new(Mutex::new(HashMap::new()));
        let window_ms = std::env::var("HA_QQBOT_BATCH_WINDOW_MS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(30_000);
        let max_wait_ms = std::env::var("HA_QQBOT_BATCH_MAX_WAIT_MS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(60_000);

        // Background 1s batch-flush ticker for 30s trailing / 60s max-wait coalescing.
        let batches_flusher = Arc::clone(&batches);
        let rt_flusher = Arc::clone(&rt_clone);
        let mut stop_flusher = stop_rx.clone();
        let flusher_handle = tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            loop {
                tokio::select! {
                    _ = stop_flusher.changed() => break,
                    _ = tick.tick() => {
                        let now = Instant::now();
                        let ready: Vec<PendingBatch> = {
                            let mut map = batches_flusher.lock().unwrap_or_else(|e| e.into_inner());
                            let due_keys: Vec<String> = map
                                .iter()
                                .filter(|(_, b)| now >= b.quiet_deadline || now >= b.max_deadline)
                                .map(|(k, _)| k.clone())
                                .collect();
                            due_keys.into_iter().filter_map(|k| map.remove(&k)).collect()
                        };
                        for b in ready {
                            let merged_text = b
                                .texts
                                .into_iter()
                                .map(|s| s.trim().to_string())
                                .filter(|s| !s.is_empty())
                                .collect::<Vec<_>>()
                                .join("\n\n");
                            let payload = QqbotInboundPayload {
                                batch_id: Some(b.batch_id),
                                sender_id: b.sender_id.clone(),
                                target_scope: "c2c".to_string(),
                                target_id: b.sender_id,
                                text: merged_text,
                                attachments: b.attachments,
                                failed_attachments: b.failed_attachments,
                                message_ids: b.message_ids,
                                newly_bound: b.newly_bound,
                                is_quote_reply: false,
                                quoted_address: None,
                                quoted_text: None,
                            };
                            let _ = rt_flusher.qqbot_receive_inbound(payload).await;
                        }
                    }
                }
            }
        });

        loop {
            if *stop_rx.borrow() {
                break;
            }
            let token = match get_access_token(&rt_clone.client, &creds, force_refresh_token).await {
                Ok(t) => {
                    force_refresh_token = false;
                    t
                }
                Err(e) => {
                    eprintln!("[qqbot-rust] token error: {e}");
                    apply_gw_op(
                        &mut gw_lifecycle,
                        ha_operators::fsm::GatewayLifecycleOp::MarkError,
                        &conn_flag,
                        &ev_label,
                    );
                    let d = delays_ms[reconnect_attempt.min(delays_ms.len() - 1)];
                    reconnect_attempt += 1;
                    tokio::select! {
                        _ = stop_rx.changed() => break,
                        _ = tokio::time::sleep(Duration::from_millis(d)) => continue,
                    }
                }
            };
            let gw_url = match api_request(&rt_clone.client, &creds, reqwest::Method::GET, "/gateway", None, 10).await {
                Ok(v) => match v.get("url").and_then(|u| u.as_str()).filter(|s| !s.is_empty()) {
                    Some(u) => u.to_string(),
                    None => {
                        let d = delays_ms[reconnect_attempt.min(delays_ms.len() - 1)];
                        reconnect_attempt += 1;
                        tokio::select! {
                            _ = stop_rx.changed() => break,
                            _ = tokio::time::sleep(Duration::from_millis(d)) => continue,
                        }
                    }
                },
                Err(e) => {
                    eprintln!("[qqbot-rust] /gateway error: {e}");
                    let d = delays_ms[reconnect_attempt.min(delays_ms.len() - 1)];
                    reconnect_attempt += 1;
                    tokio::select! {
                        _ = stop_rx.changed() => break,
                        _ = tokio::time::sleep(Duration::from_millis(d)) => continue,
                    }
                }
            };

            let mut ws = match WssClient::connect(&gw_url).await {
                Ok(w) => {
                    reconnect_attempt = 0;
                    w
                }
                Err(e) => {
                    eprintln!("[qqbot-rust] wss connect error: {e}");
                    conn_flag.store(false, std::sync::atomic::Ordering::Relaxed);
                    let d = delays_ms[reconnect_attempt.min(delays_ms.len() - 1)];
                    reconnect_attempt += 1;
                    tokio::select! {
                        _ = stop_rx.changed() => break,
                        _ = tokio::time::sleep(Duration::from_millis(d)) => continue,
                    }
                }
            };

            let mut hb_interval = tokio::time::interval(Duration::from_secs(30));
            hb_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut hb_active = false;

            loop {
                tokio::select! {
                    _ = stop_rx.changed() => {
                        break;
                    }
                    _ = hb_interval.tick(), if hb_active => {
                        let hb = json!({ "op": OP_HEARTBEAT, "d": last_seq });
                        if ws.send_text(&hb.to_string()).await.is_err() {
                            break;
                        }
                    }
                    frame_res = ws.read_frame() => {
                        let frame = match frame_res {
                            Ok(f) => f,
                            Err(e) => {
                                eprintln!("[qqbot-rust] ws read closed: {e}");
                                break;
                            }
                        };
                        match frame {
                            WsFrame::Ping(p) => {
                                let _ = ws.send_pong(&p).await;
                            }
                            WsFrame::Pong => {}
                            WsFrame::Close(code, reason) => {
                                eprintln!("[qqbot-rust] ws close {code}: {reason}");
                                if matches!(code, 4004 | 4006 | 4007 | 4009) {
                                    session_id = None;
                                    last_seq = None;
                                    if code == 4004 {
                                        force_refresh_token = true;
                                    }
                                }
                                break;
                            }
                            WsFrame::Text(raw) => {
                                let Ok(payload) = serde_json::from_str::<Value>(&raw) else {
                                    continue;
                                };
                                if let Some(s) = payload.get("s").and_then(|v| v.as_u64()) {
                                    last_seq = Some(s);
                                }
                                let op = payload.get("op").and_then(|v| v.as_u64()).unwrap_or(999);
                                match op {
                                    OP_HELLO => {
                                        let hb_ms = payload
                                            .get("d")
                                            .and_then(|d| d.get("heartbeat_interval"))
                                            .and_then(|v| v.as_u64())
                                            .unwrap_or(30_000)
                                            .clamp(5_000, 120_000);
                                        hb_interval = tokio::time::interval(Duration::from_millis(hb_ms));
                                        hb_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                                        hb_interval.reset();
                                        hb_active = true;
                                        let auth_msg = if let (Some(ref sid), Some(seq)) = (&session_id, last_seq) {
                                            json!({
                                                "op": OP_RESUME,
                                                "d": {
                                                    "token": format!("QQBot {token}"),
                                                    "session_id": sid,
                                                    "seq": seq,
                                                }
                                            })
                                        } else {
                                            json!({
                                                "op": OP_IDENTIFY,
                                                "d": {
                                                    "token": format!("QQBot {token}"),
                                                    "intents": FULL_INTENTS,
                                                    "shard": [0, 1],
                                                }
                                            })
                                        };
                                        if ws.send_text(&auth_msg.to_string()).await.is_err() {
                                            break;
                                        }
                                    }
                                    OP_HEARTBEAT_ACK => {}
                                    OP_RECONNECT => break,
                                    OP_INVALID_SESSION => {
                                        let can_resume = payload.get("d").and_then(|v| v.as_bool()).unwrap_or(false);
                                        if !can_resume {
                                            session_id = None;
                                            last_seq = None;
                                            force_refresh_token = true;
                                        }
                                        break;
                                    }
                                    OP_DISPATCH => {
                                        let t = payload.get("t").and_then(|v| v.as_str()).unwrap_or("");
                                        let d = payload.get("d").cloned().unwrap_or(Value::Null);
                                        match t {
                                            "READY" => {
                                                if let Some(sid) = d.get("session_id").and_then(|v| v.as_str()) {
                                                    session_id = Some(sid.to_string());
                                                }
                                                apply_gw_op(
                                                    &mut gw_lifecycle,
                                                    ha_operators::fsm::GatewayLifecycleOp::MarkReady,
                                                    &conn_flag,
                                                    &ev_label,
                                                );
                                                let _ = write_json_0600(&state_dir_clone.join("gateway-status.json"), &json!({
                                                    "pid": std::process::id(),
                                                    "engine": "rust-native",
                                                    "event": gw_lifecycle.as_str(),
                                                    "connected": gw_lifecycle.is_connected(),
                                                    "updatedAt": now_iso(),
                                                }));
                                            }
                                            "RESUMED" => {
                                                apply_gw_op(
                                                    &mut gw_lifecycle,
                                                    ha_operators::fsm::GatewayLifecycleOp::MarkReady,
                                                    &conn_flag,
                                                    &ev_label,
                                                );
                                            }
                                            "C2C_MESSAGE_CREATE" => {
                                                let msg_id = d
                                                    .get("id")
                                                    .and_then(|v| v.as_str())
                                                    .map(ToString::to_string)
                                                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                                                if !seen_set.insert(msg_id.clone()) {
                                                    continue;
                                                }
                                                seen_ids.push_back(msg_id.clone());
                                                if seen_ids.len() > 500 {
                                                    if let Some(old) = seen_ids.pop_front() {
                                                        seen_set.remove(&old);
                                                    }
                                                }
                                                let sender_id = d
                                                    .get("author")
                                                    .and_then(|a| a.get("user_openid").or_else(|| a.get("id")))
                                                    .and_then(|v| v.as_str())
                                                    .map(str::trim)
                                                    .unwrap_or("")
                                                    .to_string();
                                                if sender_id.is_empty() {
                                                    continue;
                                                }
                                                let content = d
                                                    .get("content")
                                                    .and_then(|v| v.as_str())
                                                    .unwrap_or("")
                                                    .trim()
                                                    .to_string();

                                                // Target binding & pairing code check
                                                let mut target = read_target(&state_dir_clone);
                                                let pairing = read_json_safe(&state_dir_clone.join("pairing.json"));
                                                let active_code = pairing.as_ref().and_then(|p| {
                                                    let code = p.get("code")?.as_str()?.trim();
                                                    if code.is_empty() {
                                                        return None;
                                                    }
                                                    let ok = p
                                                        .get("expiresAt")
                                                        .and_then(|v| v.as_str())
                                                        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                                                        .map(|dt| dt.timestamp_millis() > Utc::now().timestamp_millis())
                                                        .unwrap_or(true);
                                                    if ok { Some(code.to_string()) } else { None }
                                                });
                                                let mut newly_bound = false;
                                                if target.is_none() {
                                                    if let Some(ref code) = active_code {
                                                        if content != *code {
                                                            continue;
                                                        }
                                                    }
                                                    let new_t = json!({
                                                        "scope": "c2c",
                                                        "targetId": sender_id,
                                                        "senderId": sender_id,
                                                        "boundAt": now_iso(),
                                                        "boundVia": if active_code.is_some() { "bind_code" } else { "first_c2c" },
                                                    });
                                                    let _ = write_json_0600(&state_dir_clone.join("target.json"), &new_t);
                                                    if active_code.is_some() {
                                                        let _ = std::fs::remove_file(state_dir_clone.join("pairing.json"));
                                                        let _ = native_send_text(&rt_clone.client, &creds, &state_dir_clone, "c2c", &sender_id, "[CEO] 配对成功！已绑定 HumanAgent CEO 通信通道。", Some(&msg_id)).await;
                                                        continue;
                                                    }
                                                    newly_bound = true;
                                                    target = read_target(&state_dir_clone);
                                                } else if active_code.as_deref() == Some(content.as_str()) {
                                                    let new_t = json!({
                                                        "scope": "c2c",
                                                        "targetId": sender_id,
                                                        "senderId": sender_id,
                                                        "boundAt": now_iso(),
                                                        "boundVia": "bind_code_rebind",
                                                    });
                                                    let _ = write_json_0600(&state_dir_clone.join("target.json"), &new_t);
                                                    let _ = std::fs::remove_file(state_dir_clone.join("pairing.json"));
                                                    let _ = native_send_text(&rt_clone.client, &creds, &state_dir_clone, "c2c", &sender_id, "[CEO] 重新配对成功！已绑定到当前 QQ 账号。", Some(&msg_id)).await;
                                                    continue;
                                                } else if let Some(ref t) = target {
                                                    let bound_sender = t.sender_id.as_deref().unwrap_or(&t.target_id);
                                                    if sender_id != bound_sender {
                                                        continue;
                                                    }
                                                }

                                                if handle_slash_command(&rt_clone, &creds, &state_dir_clone, &sender_id, &msg_id, &content).await {
                                                    continue;
                                                }

                                                // Download inbound attachments
                                                let mut saved_atts = Vec::new();
                                                let mut failed_atts = Vec::new();
                                                if let Some(raw_atts) = d.get("attachments").and_then(|v| v.as_array()) {
                                                    for (i, att) in raw_atts.iter().enumerate() {
                                                        match download_inbound_attachment(&rt_clone.client, att, &state_dir_clone, &sender_id, &msg_id, i + 1).await {
                                                            Ok(ok) => saved_atts.push(ok),
                                                            Err(err) => failed_atts.push(err),
                                                        }
                                                    }
                                                }
                                                let (is_quote, quoted_addr, quoted_text) = extract_quote_info(&state_dir_clone, &d);
                                                append_jsonl_0600(&state_dir_clone.join("inbox.jsonl"), &json!({
                                                    "receivedAt": now_iso(),
                                                    "messageId": msg_id,
                                                    "senderId": sender_id,
                                                    "content": content,
                                                    "attachments": saved_atts,
                                                    "failedAttachments": failed_atts,
                                                    "isQuoteReply": is_quote,
                                                    "quotedAddress": quoted_addr,
                                                }));

                                                if is_quote {
                                                    let payload = QqbotInboundPayload {
                                                        batch_id: Some(format!("ha-qq-quote-{}", Utc::now().timestamp_millis())),
                                                        sender_id: sender_id.clone(),
                                                        target_scope: "c2c".to_string(),
                                                        target_id: sender_id,
                                                        text: content,
                                                        attachments: saved_atts,
                                                        failed_attachments: failed_atts,
                                                        message_ids: vec![msg_id],
                                                        newly_bound,
                                                        is_quote_reply: true,
                                                        quoted_address: quoted_addr,
                                                        quoted_text: if quoted_text.is_empty() { None } else { Some(quoted_text) },
                                                    };
                                                    let rt_in = Arc::clone(&rt_clone);
                                                    tokio::spawn(async move {
                                                        let _ = rt_in.qqbot_receive_inbound(payload).await;
                                                    });
                                                } else {
                                                    let now = Instant::now();
                                                    let mut map = batches.lock().unwrap_or_else(|e| e.into_inner());
                                                    let b = map.entry(sender_id.clone()).or_insert_with(|| PendingBatch {
                                                        batch_id: format!("ha-qq-batch-{}", Utc::now().timestamp_millis()),
                                                        sender_id: sender_id.clone(),
                                                        newly_bound,
                                                        texts: Vec::new(),
                                                        attachments: Vec::new(),
                                                        failed_attachments: Vec::new(),
                                                        message_ids: Vec::new(),
                                                        quiet_deadline: now + Duration::from_millis(window_ms),
                                                        max_deadline: now + Duration::from_millis(max_wait_ms),
                                                    });
                                                    b.texts.push(content);
                                                    b.attachments.extend(saved_atts);
                                                    b.failed_attachments.extend(failed_atts);
                                                    b.message_ids.push(msg_id);
                                                    b.newly_bound |= newly_bound;
                                                    b.quiet_deadline = now + Duration::from_millis(window_ms);
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
            }
            apply_gw_op(
                &mut gw_lifecycle,
                ha_operators::fsm::GatewayLifecycleOp::MarkReconnecting,
                &conn_flag,
                &ev_label,
            );
            if *stop_rx.borrow() {
                break;
            }
            let d = delays_ms[reconnect_attempt.min(delays_ms.len() - 1)];
            reconnect_attempt += 1;
            tokio::select! {
                _ = stop_rx.changed() => break,
                _ = tokio::time::sleep(Duration::from_millis(d)) => {}
            }
        }
        flusher_handle.abort();
        apply_gw_op(
            &mut gw_lifecycle,
            ha_operators::fsm::GatewayLifecycleOp::Stop,
            &conn_flag,
            &ev_label,
        );
    });

    {
        let mut guard = native_qq_state().lock().unwrap_or_else(|e| e.into_inner());
        guard.gateway = Some(NativeGatewayHandle {
            stop_tx,
            task,
            connected,
            event,
        });
    }

    // Brief settle wait so `gateway-status.json` reflects `ready` if fast.
    for _ in 0..12 {
        tokio::time::sleep(Duration::from_millis(150)).await;
        let is_conn = {
            let guard = native_qq_state().lock().unwrap_or_else(|e| e.into_inner());
            guard
                .gateway
                .as_ref()
                .map(|h| h.connected.load(std::sync::atomic::Ordering::Relaxed))
                .unwrap_or(false)
        };
        if is_conn {
            break;
        }
    }
    let status = native_qqbot_status(&rt.client, &state_dir).await;
    Ok(json!({
        "ok": true,
        "engine": "rust-native",
        "pid": std::process::id(),
        "status": status,
    }))
}
