//! Native integrated QQ Bot channel manager for HumanAgent CEO (Zero-Collab).
//!
//! Driven by `ha_operators::qqbot_op` tables and `S9_EDGE_CHANNELS` (`S9_QQBOT_INBOUND` / `S9_CLUSTER_ROUTE`).
//! In-process Tokio HTTP REST API + RFC 6455 TLS WebSocket Gateway preserving 100% state-file
//! compatibility with `~/.humanagent/qqbot/state/` (`credentials.json`, `active-bot.json`,
//! `bot-profiles.json`, `target.json`, `pairing.json`, `gateway-status.json`, `ref-index.json`,
//! `send-receipts.jsonl`, `inbox.jsonl`, `attachments/`).

use ha_runtime::KernelRuntime;
pub use ha_runtime::plugins::{QqbotInboundAttachment, QqbotInboundPayload};
use chrono::Utc;
use ha_operators::qqbot_op::{
    build_qq_scope_endpoint, classify_qq_dispatch_event, classify_qq_gateway_opcode,
    classify_ws_frame_opcode, decide_qq_outbound_delivery_plan, decide_ws_close_recovery,
    evaluate_qq_batch_coalesce_decision, evaluate_qq_pairing_bind_decision,
    extract_qq_legacy_project_from_preview, extract_qq_task_id_from_text, format_qq_targets_reply,
    is_qq_non_address_badge, lookup_qq_media_upload_kind, parse_qq_leading_bracket_header,
    format_qq_quoted_preview, parse_qq_slash_command, qq_batch_target_key_from_route,
    qq_message_specifies_target, qq_reconnect_delay_ms, qqbot_slash_command_for_kind,
    resolve_qq_attachment_ext, resolve_qqbot_route_with_quote_outcome, sanitize_qq_path_segment,
    QqBatchCoalesceAction, QqBatchTargetKey,
    QqDispatchEventKind, QqGatewayOpcodeKind, QqOutboundDeliveryPlan, QqPairingBindAction,
    QqQuoteRouteInput, QqResolvedRoute, QqWorkspaceRouteView, QqWsFrameKind, QQ_FULL_INTENTS,
    QQ_HELP_TEXT, QQ_OP_HEARTBEAT, QQ_OP_IDENTIFY, QQ_OP_RESUME,
};
use ha_types::{
    ClusterTransportPlan, QqbotDispatchRoute, QqbotOutboundSenderMeta, QqbotSlashCommand,
    DEFAULT_CEO_AGENT_KEY, KernelError, base64_encode as encode_base64,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;
use pipeline_runtime::operators::parse_gate;

const TOKEN_URL: &str = "https://bots.qq.com/app/getAppAccessToken";
const API_BASE: &str = "https://api.sgroup.qq.com";
const USER_AGENT: &str = "humanagent-rs-qqbot/0.1";
const MAX_INBOUND_ATTACHMENT_BYTES: usize = 110 * 1024 * 1024;
const MAX_UPLOAD_BYTES: u64 = 20 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QqbotRouteTarget {
    LocalAgent {
        agent_key: String,
        sender_header: String,
        body: String,
    },
    RemoteProject {
        machine_id: String,
        project_address: String,
        sender_header: String,
        body: String,
    },
    NotFound {
        requested: String,
    },
}

impl From<QqResolvedRoute> for QqbotRouteTarget {
    fn from(r: QqResolvedRoute) -> Self {
        match r {
            QqResolvedRoute::LocalAgent {
                agent_key,
                sender_header,
                body,
            } => Self::LocalAgent {
                agent_key,
                sender_header,
                body,
            },
            QqResolvedRoute::RemoteProject {
                machine_id,
                project_address,
                sender_header,
                body,
            } => Self::RemoteProject {
                machine_id,
                project_address,
                sender_header,
                body,
            },
            QqResolvedRoute::NotFound { requested } => Self::NotFound { requested },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct QqCredentials {
    app_id: String,
    app_secret: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct QqTarget {
    scope: String,
    target_id: String,
    #[serde(default)]
    sender_id: Option<String>,
    #[serde(default)]
    bound_at: Option<String>,
    #[serde(default)]
    bound_via: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct QqBotProfile {
    app_id: String,
    #[serde(default)]
    bot_id: Option<String>,
    #[serde(default)]
    bot_name: Option<String>,
    #[serde(default)]
    avatar: Option<String>,
    #[serde(default)]
    share_url: Option<String>,
    #[serde(default)]
    updated_at: Option<String>,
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

fn mask_id(v: &str) -> String {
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
    let body = serde_json::to_string_pretty(val)
        .map_err(|e| format!("serialize json failed: {e}"))?
        + "\n";
    ha_types::atomic_write_bytes_with_mode(path, body.as_bytes(), Some(0o600))
        .map_err(|e| e.to_string())
}

fn append_jsonl_0600(path: &Path, val: &Value) {
    if let Err(e) = ha_types::append_jsonl_line_with_mode(path, val, Some(0o600)) {
        eprintln!("[qqbot-rust] append_jsonl_0600 error: {e}");
    }
}

fn remove_file_if_exists(path: &Path) {
    if let Err(e) = std::fs::remove_file(path) {
        if e.kind() != std::io::ErrorKind::NotFound {
            eprintln!("[qqbot-rust] remove_file {} error: {e}", path.display());
        }
    }
}

fn load_all_credentials(state_dir: &Path) -> Vec<QqCredentials> {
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

fn read_active_app_id(state_dir: &Path) -> Option<String> {
    read_json_safe(&state_dir.join("active-bot.json"))
        .and_then(|v| {
            v.get("appId")
                .and_then(|x| x.as_str())
                .map(str::trim)
                .map(ToString::to_string)
        })
        .filter(|s| !s.is_empty())
}

fn write_active_app_id(state_dir: &Path, app_id: Option<&str>) -> Result<(), String> {
    let path = state_dir.join("active-bot.json");
    match parse_gate::first_non_empty(&[app_id.as_deref()]) {
        None => {
            remove_file_if_exists(&path);
            Ok(())
        }
        Some(id) => write_json_0600(&path, &json!({ "appId": id, "updatedAt": now_iso() })),
    }
}

fn load_active_credentials(state_dir: &Path) -> Result<QqCredentials, String> {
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

fn read_target(state_dir: &Path) -> Option<QqTarget> {
    let v = read_json_safe(&state_dir.join("target.json"))?;
    let target_id = v.get("targetId")?.as_str()?.trim().to_string();
    if target_id.is_empty() {
        return None;
    }
    let scope = ha_operators::qqbot_op::normalize_qq_target_scope(
        v.get("scope").and_then(|s| s.as_str()),
    )
    .to_string();
    Some(QqTarget {
        scope,
        sender_id: v
            .get("senderId")
            .and_then(|s| s.as_str())
            .map(ToString::to_string)
            .or_else(|| Some(target_id.clone())),
        target_id,
        bound_at: v
            .get("boundAt")
            .and_then(|s| s.as_str())
            .map(ToString::to_string),
        bound_via: v
            .get("boundVia")
            .and_then(|s| s.as_str())
            .map(ToString::to_string),
    })
}

fn parse_leading_header(text: &str) -> Option<(String, String)> {
    let (addr, _) = parse_qq_leading_bracket_header(text);
    addr.map(|a| {
        let h = format!("[{a}]");
        (a, h)
    })
}

fn record_ref_index(
    state_dir: &Path,
    ref_idx: Option<&str>,
    message_id: Option<&str>,
    text: &str,
    sender_meta: Option<&QqbotOutboundSenderMeta>,
) {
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
    let meta_addr = sender_meta
        .and_then(|m| m.address.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty() && !is_qq_non_address_badge(s))
        .map(ToString::to_string);
    let header_addr = parse_leading_header(text)
        .map(|(a, _)| a)
        .filter(|a| !is_qq_non_address_badge(a));
    let legacy_pid = extract_qq_legacy_project_from_preview(text);
    let address = meta_addr.or(header_addr).or(legacy_pid);
    let header = address.as_deref().map(|a| format!("[{a}]"));
    let task_id = sender_meta
        .and_then(|m| m.task_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| extract_qq_task_id_from_text(text));
    let agent_key = sender_meta
        .and_then(|m| m.agent_key.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let project_id = sender_meta
        .and_then(|m| m.project_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let file = state_dir.join("ref-index.json");
    let mut map = read_json_safe(&file)
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let preview: String = text.chars().take(240).collect();
    let entry = json!({
        "address": address,
        "header": header,
        "agentKey": agent_key,
        "projectId": project_id,
        "taskId": task_id,
        "preview": preview,
        "sentAt": now_iso(),
    });
    for k in keys {
        map.insert(k, entry.clone());
    }
    if map.len() > 2000 {
        let mut by_age: Vec<(String, String)> = map
            .iter()
            .map(|(k, v)| {
                let ts = v
                    .get("sentAt")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                (k.clone(), ts)
            })
            .collect();
        by_age.sort_by(|a, b| a.1.cmp(&b.1));
        let drop_n = map.len() - 2000;
        for (k, _) in by_age.into_iter().take(drop_n) {
            map.remove(&k);
        }
    }
    if let Err(e) = write_json_0600(&file, &Value::Object(map)) {
        eprintln!("[qqbot-rust] write ref-index.json failed: {e}");
    }
}

async fn get_access_token(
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
        return Err(format!(
            "qqbot token HTTP {status}: {}",
            parse_gate::truncate_chars(&body, 200, "").0
        ));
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
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
        })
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
            parse_gate::truncate_chars(&text, 300, "").0
        ));
    }
    if text.trim().is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_str(&text).map_err(|e| format!("qqbot API {path} invalid JSON: {e}"))
}

async fn resolve_bot_profile(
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
                bot_id: me
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string),
                bot_name: me
                    .get("username")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string),
                avatar: me
                    .get("avatar")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string),
                share_url: me
                    .get("share_url")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string),
                updated_at: Some(now_iso()),
            };
            if let Ok(val) = serde_json::to_value(&prof) {
                map.insert(creds.app_id.clone(), val);
                if let Err(e) = write_json_0600(&profiles_file, &Value::Object(map)) {
                    eprintln!("[qqbot-rust] write bot-profiles.json failed: {e}");
                }
            }
            return Some(prof);
        }
    }
    cached
}

fn qq_scope_endpoint(scope: &str, target_id: &str, resource: &str) -> String {
    build_qq_scope_endpoint(scope, target_id, resource)
}

fn message_path(scope: &str, target_id: &str) -> String {
    qq_scope_endpoint(scope, target_id, "messages")
}

fn media_upload_path(scope: &str, target_id: &str) -> String {
    qq_scope_endpoint(scope, target_id, "files")
}

fn next_msg_seq() -> u64 {
    let ms = Utc::now().timestamp_millis() as u64;
    ((ms % 100_000_000) ^ (uuid::Uuid::new_v4().as_u128() as u64 & 0xffff)) % 65536
}

struct QqTextSendMeta<'a> {
    reply_msg_id: Option<&'a str>,
    sender_meta: Option<&'a QqbotOutboundSenderMeta>,
}

async fn native_send_text(
    client: &reqwest::Client,
    creds: &QqCredentials,
    state_dir: &Path,
    scope: &str,
    target_id: &str,
    text: &str,
    meta: QqTextSendMeta<'_>,
) -> Result<Value, String> {
    if text.trim().is_empty() {
        return Err("text content is empty".to_string());
    }
    let mut body = json!({
        "content": text,
        "msg_type": 0,
        "msg_seq": if meta.reply_msg_id.is_some() { next_msg_seq() } else { 1 },
    });
    if let Some(mid) = meta.reply_msg_id {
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
    let message_id = receipt
        .get("id")
        .and_then(|v| v.as_str())
        .map(ToString::to_string);
    let timestamp = receipt
        .get("timestamp")
        .and_then(|v| v.as_str())
        .map(ToString::to_string);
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
    record_ref_index(state_dir, ref_idx.as_deref(), message_id.as_deref(), text, meta.sender_meta);
    Ok(out)
}

struct QqMediaPayload<'a> {
    scope: &'a str,
    target_id: &'a str,
    kind: &'a str,
    file_path: &'a str,
    file_name: Option<&'a str>,
    caption: Option<&'a str>,
    sender_meta: Option<&'a QqbotOutboundSenderMeta>,
}

async fn native_send_media(
    client: &reqwest::Client,
    creds: &QqCredentials,
    state_dir: &Path,
    payload: QqMediaPayload<'_>,
) -> Result<Value, String> {
    let QqMediaPayload {
        scope,
        target_id,
        kind,
        file_path,
        file_name,
        caption,
        sender_meta,
    } = payload;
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
    let media_spec = lookup_qq_media_upload_kind(kind);
    let fname = file_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| p.file_name().and_then(|n| n.to_str()).map(ToString::to_string))
        .unwrap_or_else(|| "attachment.bin".to_string());

    let mut upload_body = json!({
        "file_type": media_spec.file_type_code,
        "srv_send_msg": false,
        "file_data": b64,
    });
    if media_spec.include_file_name {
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
    let file_uuid = upload
        .get("file_uuid")
        .and_then(|v| v.as_str())
        .map(ToString::to_string);

    let mut msg_body = json!({
        "msg_type": 7,
        "media": { "file_info": file_info },
        "msg_seq": 1,
    });
    if let Some(cap) = parse_gate::first_non_empty(&[caption.as_deref()]) {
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
    let message_id = msg
        .get("id")
        .and_then(|v| v.as_str())
        .map(ToString::to_string);
    let timestamp = msg
        .get("timestamp")
        .and_then(|v| v.as_str())
        .map(ToString::to_string);
    let ref_idx = msg
        .get("ext_info")
        .and_then(|e| e.get("ref_idx"))
        .and_then(|v| v.as_str())
        .map(ToString::to_string);
    let out = json!({
        "ok": true,
        "kind": kind,
        "filePath": file_path,
        "fileName": fname,
        "messageId": message_id,
        "timestamp": timestamp,
        "fileUuid": file_uuid,
        "refIdx": ref_idx,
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
            "refIdx": ref_idx,
            "bytes": meta.len(),
        }),
    );
    record_ref_index(
        state_dir,
        ref_idx.as_deref(),
        message_id.as_deref(),
        caption.filter(|s| !s.trim().is_empty()).unwrap_or(&fname),
        sender_meta,
    );
    Ok(out)
}

fn stop_gateway_inner(state_dir: &Path) {
    let mut guard = native_qq_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(old) = guard.gateway.take() {
        if let Err(e) = old.stop_tx.send(true) {
            eprintln!("[qqbot-rust] gateway stop signal skipped (receiver closed): {e}");
        }
        old.task.abort();
    }
    let status_file = state_dir.join("gateway-status.json");
    if let Some(mut v) = read_json_safe(&status_file) {
        v["connected"] = Value::Bool(false);
        v["event"] = Value::String("stopped".into());
        v["updatedAt"] = Value::String(now_iso());
        if let Err(e) = write_json_0600(&status_file, &v) {
            eprintln!("[qqbot-rust] write gateway-status.json failed: {e}");
        }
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
        if let Err(e) = tcp.set_nodelay(true) {
            eprintln!("[qqbot-rust] tcp.set_nodelay(true) failed: {e}");
        }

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
            match classify_ws_frame_opcode(opcode) {
                Some(QqWsFrameKind::Close) => {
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
                Some(QqWsFrameKind::Ping) => return Ok(WsFrame::Ping(data)),
                Some(QqWsFrameKind::Pong) => return Ok(WsFrame::Pong),
                Some(kind @ (QqWsFrameKind::Continuation | QqWsFrameKind::TextOrBinary)) => {
                    if first_opcode.is_none() && kind != QqWsFrameKind::Continuation {
                        first_opcode = Some(opcode);
                    }
                    acc.extend_from_slice(&data);
                    if fin {
                        let text = String::from_utf8_lossy(&acc).to_string();
                        return Ok(WsFrame::Text(text));
                    }
                }
                None => {}
            }
        }
    }
}

// ============================================================================
// Native Gateway Loop (heartbeat, resume, slash commands, 30s batch coalescing)
// ============================================================================

pub struct QqbotBatchInboundMessage {
    pub sender_id: String,
    pub message_id: String,
    pub content: String,
    pub attachments: Vec<QqbotInboundAttachment>,
    pub failed_attachments: Vec<Value>,
    pub newly_bound: bool,
    pub is_quote_reply: bool,
    pub quoted_address: Option<String>,
    pub quoted_agent_key: Option<String>,
    pub quoted_project_id: Option<String>,
    pub quoted_task_id: Option<String>,
    pub quoted_text: Option<String>,
}

struct PendingBatch {
    batch_id: String,
    sender_id: String,
    target_key: QqBatchTargetKey,
    newly_bound: bool,
    texts: Vec<String>,
    attachments: Vec<QqbotInboundAttachment>,
    failed_attachments: Vec<Value>,
    message_ids: Vec<String>,
    is_quote_reply: bool,
    quoted_address: Option<String>,
    quoted_agent_key: Option<String>,
    quoted_project_id: Option<String>,
    quoted_task_id: Option<String>,
    quoted_text: Option<String>,
    quiet_deadline: Instant,
    max_deadline: Instant,
}

impl PendingBatch {
    fn into_inbound_payload(self) -> QqbotInboundPayload {
        let merged_text = self
            .texts
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        QqbotInboundPayload {
            batch_id: Some(self.batch_id),
            sender_id: self.sender_id.clone(),
            target_scope: "c2c".to_string(),
            target_id: self.sender_id,
            text: merged_text,
            attachments: self.attachments,
            failed_attachments: self.failed_attachments,
            message_ids: self.message_ids,
            newly_bound: self.newly_bound,
            is_quote_reply: self.is_quote_reply,
            quoted_address: self.quoted_address,
            quoted_agent_key: self.quoted_agent_key,
            quoted_project_id: self.quoted_project_id,
            quoted_task_id: self.quoted_task_id,
            quoted_text: self.quoted_text,
        }
    }
}

pub struct QqbotBatchCoalescer {
    window: Duration,
    max_wait: Duration,
    batches: HashMap<String, PendingBatch>,
}

impl QqbotBatchCoalescer {
    pub fn new(window: Duration, max_wait: Duration) -> Self {
        Self {
            window,
            max_wait,
            batches: HashMap::new(),
        }
    }

    pub fn ingest(
        &mut self,
        msg: QqbotBatchInboundMessage,
        local_node_id: &str,
        workspaces: &[QqWorkspaceRouteView],
        peer_ids: &[String],
        now: Instant,
    ) -> Vec<QqbotInboundPayload> {
        let incoming_specifies_target =
            qq_message_specifies_target(&msg.content, msg.is_quote_reply);
        let quote_input = QqQuoteRouteInput {
            is_quote_reply: msg.is_quote_reply,
            quoted_address: msg.quoted_address.as_deref(),
            quoted_agent_key: msg.quoted_agent_key.as_deref(),
            quoted_project_id: msg.quoted_project_id.as_deref(),
            quoted_text: msg.quoted_text.as_deref(),
        };
        let route_outcome = resolve_qqbot_route_with_quote_outcome(
            &msg.content,
            &quote_input,
            local_node_id,
            workspaces,
            peer_ids,
        );
        let route = route_outcome.route;
        let resolved_target_key = qq_batch_target_key_from_route(&route);
        let has_pending = self.batches.contains_key(&msg.sender_id);
        let matches_pending = self
            .batches
            .get(&msg.sender_id)
            .zip(resolved_target_key.as_ref())
            .is_some_and(|(pending, key)| &pending.target_key == key);
        let action = evaluate_qq_batch_coalesce_decision(
            has_pending,
            incoming_specifies_target,
            resolved_target_key.is_some(),
            matches_pending,
        );

        let build_pending = |msg: QqbotBatchInboundMessage, target_key: QqBatchTargetKey| {
            let trimmed = msg.content.trim().to_string();
            let texts = if trimmed.is_empty() {
                Vec::new()
            } else {
                vec![trimmed]
            };
            PendingBatch {
                batch_id: format!("ha-qq-batch-{}", Utc::now().timestamp_millis()),
                sender_id: msg.sender_id,
                target_key,
                newly_bound: msg.newly_bound,
                texts,
                attachments: msg.attachments,
                failed_attachments: msg.failed_attachments,
                message_ids: vec![msg.message_id],
                is_quote_reply: msg.is_quote_reply,
                quoted_address: msg.quoted_address,
                quoted_agent_key: msg.quoted_agent_key,
                quoted_project_id: msg.quoted_project_id,
                quoted_task_id: msg.quoted_task_id,
                quoted_text: msg.quoted_text,
                quiet_deadline: now + self.window,
                max_deadline: now + self.max_wait,
            }
        };

        let mut immediate = Vec::new();
        match action {
            QqBatchCoalesceAction::FlushPendingAndDispatchInvalidNow => {
                if let Some(prev) = self.batches.remove(&msg.sender_id) {
                    immediate.push(prev.into_inbound_payload());
                }
                immediate.push(QqbotInboundPayload {
                    batch_id: Some(format!("ha-qq-invalid-{}", Utc::now().timestamp_millis())),
                    sender_id: msg.sender_id.clone(),
                    target_scope: "c2c".to_string(),
                    target_id: msg.sender_id,
                    text: msg.content,
                    attachments: msg.attachments,
                    failed_attachments: msg.failed_attachments,
                    message_ids: vec![msg.message_id],
                    newly_bound: msg.newly_bound,
                    is_quote_reply: msg.is_quote_reply,
                    quoted_address: msg.quoted_address,
                    quoted_agent_key: msg.quoted_agent_key,
                    quoted_project_id: msg.quoted_project_id,
                    quoted_task_id: msg.quoted_task_id,
                    quoted_text: msg.quoted_text,
                });
            }
            QqBatchCoalesceAction::StartNewBatch => {
                let target_key = resolved_target_key
                    .expect("StartNewBatch guarantees resolved target key");
                let sender = msg.sender_id.clone();
                self.batches.insert(sender, build_pending(msg, target_key));
            }
            QqBatchCoalesceAction::AppendToExistingBatch => {
                let pending = self
                    .batches
                    .get_mut(&msg.sender_id)
                    .expect("AppendToExistingBatch guarantees existing batch");
                use ha_operators::subjects::s9_edge_channels::DEFAULT_S9_QQBOT_INBOUND_POLICY_TABLE;

                let (QqResolvedRoute::LocalAgent { body, .. }
                | QqResolvedRoute::RemoteProject { body, .. }) = route
                else {
                    unreachable!("invalid targets are dispatched separately");
                };
                // S9 renders the opening quote. Keep each later fallback preview with its body.
                let preview = quote_input
                    .quoted_text
                    .filter(|_| route_outcome.quote_unresolved_fallback)
                    .map(str::trim)
                    .filter(|text| !text.is_empty());
                let append_text = if let Some(text) = preview {
                    let line = format_qq_quoted_preview(
                        text,
                        DEFAULT_S9_QQBOT_INBOUND_POLICY_TABLE.quoted_preview_max_chars,
                    );
                    format!("{line}\n{body}")
                } else {
                    body
                };
                if !append_text.is_empty() {
                    pending.texts.push(append_text);
                }
                if msg.is_quote_reply && !pending.is_quote_reply {
                    if pending.quoted_task_id.is_none() {
                        pending.quoted_task_id = msg.quoted_task_id;
                    }
                    if pending.quoted_text.is_none() {
                        pending.quoted_text = msg.quoted_text;
                    }
                }
                pending.attachments.extend(msg.attachments);
                pending.failed_attachments.extend(msg.failed_attachments);
                pending.message_ids.push(msg.message_id);
                pending.newly_bound |= msg.newly_bound;
                pending.quiet_deadline = now + self.window;
            }
            QqBatchCoalesceAction::FlushExistingAndStartNewBatch => {
                if let Some(prev) = self.batches.remove(&msg.sender_id) {
                    immediate.push(prev.into_inbound_payload());
                }
                let target_key = resolved_target_key
                    .expect("FlushExistingAndStartNewBatch guarantees resolved target key");
                let sender = msg.sender_id.clone();
                self.batches.insert(sender, build_pending(msg, target_key));
            }
        }
        immediate
    }

    pub fn drain_due(&mut self, now: Instant) -> Vec<QqbotInboundPayload> {
        let due_keys: Vec<String> = self
            .batches
            .iter()
            .filter(|(_, b)| now >= b.quiet_deadline || now >= b.max_deadline)
            .map(|(k, _)| k.clone())
            .collect();
        due_keys
            .into_iter()
            .filter_map(|k| self.batches.remove(&k))
            .map(PendingBatch::into_inbound_payload)
            .collect()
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
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("attachment");
    let content_type = att
        .get("content_type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let fail = |err: String| {
        json!({ "ok": false, "filename": filename, "contentType": content_type, "error": err })
    };
    let Some(url) = att
        .get("url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Err(fail("ATTACHMENT_URL_MISSING".into()));
    };
    let dir = state_dir
        .join("attachments")
        .join(sanitize_qq_path_segment(conv_id, "conv"))
        .join(sanitize_qq_path_segment(msg_id, "msg"));
    std::fs::create_dir_all(&dir).map_err(|e| fail(e.to_string()))?;
    let ext = resolve_qq_attachment_ext(&content_type, filename);
    let safe_name = sanitize_qq_path_segment(filename, &format!("att-{index}"));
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
        .map_err(|e| fail(e.to_string()))?;
    if !resp.status().is_success() {
        return Err(fail(format!("HTTP_{}", resp.status())));
    }
    let bytes = resp.bytes().await.map_err(|e| fail(e.to_string()))?;
    if bytes.len() > MAX_INBOUND_ATTACHMENT_BYTES {
        return Err(fail("ATTACHMENT_TOO_LARGE".into()));
    }
    std::fs::write(&dest, &bytes).map_err(|e| fail(e.to_string()))?;
    Ok(QqbotInboundAttachment {
        path: dest.display().to_string(),
        filename: final_name,
        content_type,
        size: bytes.len() as u64,
    })
}

struct ExtractedQuoteInfo {
    is_quote: bool,
    address: Option<String>,
    agent_key: Option<String>,
    project_id: Option<String>,
    task_id: Option<String>,
    preview: String,
}

fn extract_quote_info(state_dir: &Path, msg: &Value) -> ExtractedQuoteInfo {
    let mut ref_idx = msg
        .get("ref_msg_idx")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    if ref_idx.is_empty() {
        if let Some(ext) = msg
            .get("message_scene")
            .and_then(|s| s.get("ext"))
            .and_then(Value::as_array)
        {
            if let Some(rest) = ext
                .iter()
                .filter_map(Value::as_str)
                .find_map(|kv| kv.strip_prefix("ref_msg_idx="))
            {
                ref_idx = rest.trim().to_string();
            }
        }
    }
    let ref_id = msg
        .get("message_reference")
        .and_then(|r| r.get("message_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    if ref_idx.is_empty() && ref_id.is_empty() {
        return ExtractedQuoteInfo {
            is_quote: false,
            address: None,
            agent_key: None,
            project_id: None,
            task_id: None,
            preview: String::new(),
        };
    }
    let map = read_json_safe(&state_dir.join("ref-index.json"))
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let hit = (!ref_idx.is_empty())
        .then(|| map.get(&ref_idx))
        .flatten()
        .or_else(|| (!ref_id.is_empty()).then(|| map.get(&ref_id)).flatten());
    let opt_str = |field: &str| {
        hit.and_then(|h| h.get(field))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    };
    let preview = opt_str("preview").unwrap_or_default();
    let address = opt_str("address");
    let agent_key = opt_str("agentKey");
    let project_id = opt_str("projectId")
        .or_else(|| extract_qq_legacy_project_from_preview(&preview));
    let task_id = opt_str("taskId").or_else(|| extract_qq_task_id_from_text(&preview));
    ExtractedQuoteInfo {
        is_quote: true,
        address,
        agent_key,
        project_id,
        task_id,
        preview,
    }
}

async fn handle_slash_command(
    rt: &Arc<KernelRuntime>,
    creds: &QqCredentials,
    state_dir: &Path,
    sender_id: &str,
    msg_id: &str,
    content: &str,
) -> bool {
    let Some(kind) = parse_qq_slash_command(content) else {
        return false;
    };
    let cmd = qqbot_slash_command_for_kind(kind);
    let reply = rt.format_qqbot_slash_reply(cmd).await;
    if let Err(e) = native_send_text(
        rt.http_client(),
        creds,
        state_dir,
        "c2c",
        sender_id,
        &reply,
        QqTextSendMeta {
            reply_msg_id: Some(msg_id),
            sender_meta: None,
        },
    )
    .await
    {
        eprintln!("[qqbot-rust] slash reply send failed: {e}");
    }
    true
}

pub(crate) trait QqbotHostExt {
    fn qqbot_dir(&self) -> PathBuf;
    fn qqbot_state_dir(&self) -> PathBuf;
    async fn plugin_qqbot_status(&self) -> Value;
    async fn plugin_qqbot_start_qr_pair(&self) -> Result<Value, String>;
    fn plugin_qqbot_cancel_qr_pair(&self) -> Value;
    fn plugin_qqbot_generate_pair_code(&self) -> Result<Value, String>;
    async fn plugin_qqbot_start_gateway(self: &Arc<Self>, daemon_port: u16) -> Result<Value, String>;
    fn plugin_qqbot_stop_gateway(&self) -> Value;
    async fn plugin_qqbot_select_bot(self: &Arc<Self>, app_id: &str, daemon_port: u16) -> Result<Value, String>;
    async fn plugin_qqbot_remove_bot(self: &Arc<Self>, app_id: &str, daemon_port: u16) -> Result<Value, String>;
    async fn plugin_qqbot_send(
        &self,
        text: Option<&str>,
        image_path: Option<&str>,
        file_path: Option<&str>,
        file_name: Option<&str>,
        sender_meta: Option<&QqbotOutboundSenderMeta>,
    ) -> Result<Value, String>;
    fn qqbot_list_targets(&self) -> Value;
    fn qqbot_route_views(&self) -> (String, Vec<QqWorkspaceRouteView>, Vec<String>);
    async fn format_qqbot_slash_reply(&self, command: QqbotSlashCommand) -> String;
    async fn plugin_qqbot_receive_inbound(
        self: &Arc<Self>,
        payload: QqbotInboundPayload,
    ) -> Result<Value, KernelError>;
    fn admit_qqbot_inbound(
        &self,
        payload: &QqbotInboundPayload,
    ) -> Result<ha_types::AdmittedQqbotInbound, KernelError>;
}

impl QqbotHostExt for KernelRuntime {
    fn qqbot_dir(&self) -> PathBuf {
        self.data_root().join("qqbot")
    }

    fn qqbot_state_dir(&self) -> PathBuf {
        self.qqbot_dir().join("state")
    }

    async fn plugin_qqbot_status(&self) -> Value {
        let state_dir = self.qqbot_state_dir();
        let all_creds = load_all_credentials(&state_dir);
        let active_creds = load_active_credentials(&state_dir).ok();
        let mut bots = Vec::with_capacity(all_creds.len());
        for c in &all_creds {
            let prof = resolve_bot_profile(self.http_client(), c, &state_dir, false).await;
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
        let target = read_target(&state_dir);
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
            let app_masked = q.get("appId").and_then(|v| v.as_str()).map(mask_id);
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

    async fn plugin_qqbot_start_qr_pair(&self) -> Result<Value, String> {
        let pair = self.plugin_qqbot_generate_pair_code()?;
        Ok(json!({
            "ok": true,
            "engine": "rust-native",
            "qrSession": {
                "status": "pair_code_ready",
                "code": pair.get("code").cloned().unwrap_or(Value::Null),
                "expiresAt": pair.get("expiresAt").cloned().unwrap_or(Value::Null),
            }
        }))
    }

    fn plugin_qqbot_cancel_qr_pair(&self) -> Value {
        let state_dir = self.qqbot_state_dir();
        remove_file_if_exists(&state_dir.join("qr-session.json"));
        remove_file_if_exists(&state_dir.join("pairing.json"));
        json!({ "ok": true, "cancelled": true })
    }

    fn plugin_qqbot_generate_pair_code(&self) -> Result<Value, String> {
        let state_dir = self.qqbot_state_dir();
        std::fs::create_dir_all(&state_dir)
            .map_err(|e| format!("failed to create qqbot state dir: {e}"))?;
        let code = format!(
            "HA{}",
            uuid::Uuid::new_v4().simple().to_string()[..6].to_uppercase()
        );
        let expires_at = (Utc::now() + chrono::Duration::minutes(10))
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let payload = json!({
            "code": code,
            "createdAt": Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            "expiresAt": expires_at,
        });
        std::fs::write(
            state_dir.join("pairing.json"),
            serde_json::to_string_pretty(&payload).unwrap_or_default(),
        )
        .map_err(|e| format!("failed to write pairing.json: {e}"))?;
        Ok(json!({
            "ok": true,
            "code": code,
            "expiresAt": expires_at,
        }))
    }

    async fn plugin_qqbot_start_gateway(self: &Arc<Self>, daemon_port: u16) -> Result<Value, String> {
        let state_dir = self.qqbot_state_dir();
        let creds = load_active_credentials(&state_dir)?;
        stop_gateway_inner(&state_dir);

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
        let rt_clone = Arc::clone(self);
        let state_dir_clone = state_dir.clone();
        let daemon_url = format!("http://127.0.0.1:{daemon_port}");

        if let Err(e) = write_json_0600(
            &state_dir.join("gateway-status.json"),
            &json!({
                "pid": std::process::id(),
                "engine": "rust-native",
                "event": gw_state.as_str(),
                "connected": gw_state.is_connected(),
                "daemonUrl": daemon_url,
                "updatedAt": now_iso(),
            }),
        ) {
            eprintln!("[qqbot-rust] write initial gateway-status.json failed: {e}");
        }

        let task = tokio::spawn(async move {
            let mut gw_lifecycle = gw_state;
            let apply_gw_op = |cur: &mut ha_operators::fsm::GatewayLifecycleState,
                               op: ha_operators::fsm::GatewayLifecycleOp,
                               conn: &std::sync::atomic::AtomicBool,
                               label: &Mutex<String>| {
                if let Ok(next) = ha_operators::fsm::evaluate_gateway_lifecycle_transition(*cur, op)
                {
                    *cur = next;
                    conn.store(next.is_connected(), std::sync::atomic::Ordering::Relaxed);
                    *label.lock().unwrap_or_else(|e| e.into_inner()) = next.as_str().to_string();
                }
            };
            let mut session_id: Option<String> = None;
            let mut last_seq: Option<u64> = None;
            let mut force_refresh_token = false;
            let mut reconnect_attempt: usize = 0;
            let mut gateway_err_streak: u32 = 0;
            let mut gateway_last_emit_ms: u64 = 0;
            let mut ws_closed_streak: u32 = 0;
            let mut ws_last_emit_ms: u64 = 0;
            let mut seen_ids: VecDeque<String> = VecDeque::with_capacity(512);
            let mut seen_set: HashSet<String> = HashSet::with_capacity(512);
            let window_ms = ha_config::env_tuning_table::env_tuning_u64_or_default(
                "HA_QQBOT_BATCH_WINDOW_MS",
            );
            let max_wait_ms = ha_config::env_tuning_table::env_tuning_u64_or_default(
                "HA_QQBOT_BATCH_MAX_WAIT_MS",
            );
            let coalescer: Arc<Mutex<QqbotBatchCoalescer>> = Arc::new(Mutex::new(
                QqbotBatchCoalescer::new(
                    Duration::from_millis(window_ms),
                    Duration::from_millis(max_wait_ms),
                ),
            ));

            // Background 1s batch-flush ticker for 30s trailing / 60s max-wait target-sticky coalescing.
            let coalescer_flusher = Arc::clone(&coalescer);
            let rt_flusher = Arc::clone(&rt_clone);
            let mut stop_flusher = stop_rx.clone();
            let flusher_handle = tokio::spawn(async move {
                let mut tick = tokio::time::interval(Duration::from_secs(1));
                loop {
                    tokio::select! {
                        _ = stop_flusher.changed() => break,
                        _ = tick.tick() => {
                            let ready = coalescer_flusher
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .drain_due(Instant::now());
                            for payload in ready {
                                if let Err(e) = rt_flusher.qqbot_receive_inbound(payload).await {
                                    eprintln!("[qqbot-rust] batch flush inbound failed: {e}");
                                }
                            }
                        }
                    }
                }
            });

            loop {
                if *stop_rx.borrow() {
                    break;
                }
                let token = match get_access_token(rt_clone.http_client(), &creds, force_refresh_token)
                    .await
                {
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
                        let d = qq_reconnect_delay_ms(reconnect_attempt);
                        reconnect_attempt += 1;
                        tokio::select! {
                            _ = stop_rx.changed() => break,
                            _ = tokio::time::sleep(Duration::from_millis(d)) => continue,
                        }
                    }
                };
                let gw_url = match api_request(
                    rt_clone.http_client(),
                    &creds,
                    reqwest::Method::GET,
                    "/gateway",
                    None,
                    10,
                )
                .await
                {
                    Ok(v) => match v
                        .get("url")
                        .and_then(|u| u.as_str())
                        .filter(|s| !s.is_empty())
                    {
                        Some(u) => u.to_string(),
                        None => {
                            let d = qq_reconnect_delay_ms(reconnect_attempt);
                            reconnect_attempt += 1;
                            tokio::select! {
                                _ = stop_rx.changed() => break,
                                _ = tokio::time::sleep(Duration::from_millis(d)) => continue,
                            }
                        }
                    },
                    Err(e) => {
                        gateway_err_streak = gateway_err_streak.saturating_add(1);
                        let now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
                        let elapsed_ms = now_ms.saturating_sub(gateway_last_emit_ms);
                        if ha_operators::fsm::evaluate_error_storm_log_throttle(
                            gateway_err_streak,
                            elapsed_ms,
                        ) == ha_operators::fsm::ErrorStormLogDisposition::Emit
                        {
                            gateway_last_emit_ms = now_ms;
                            eprintln!(
                                "[qqbot-rust] /gateway error (streak={gateway_err_streak}): {e}"
                            );
                        }
                        let d = ha_operators::qqbot_op::qq_gateway_error_delay_ms(
                            reconnect_attempt,
                            &e,
                        );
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
                        gateway_err_streak = 0;
                        w
                    }
                    Err(e) => {
                        eprintln!("[qqbot-rust] wss connect error: {e}");
                        conn_flag.store(false, std::sync::atomic::Ordering::Relaxed);
                        let d = qq_reconnect_delay_ms(reconnect_attempt);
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
                            let hb = json!({ "op": QQ_OP_HEARTBEAT, "d": last_seq });
                            if ws.send_text(&hb.to_string()).await.is_err() {
                                break;
                            }
                        }
                        frame_res = ws.read_frame() => {
                            let frame = match frame_res {
                                Ok(f) => f,
                                Err(e) => {
                                    ws_closed_streak = ws_closed_streak.saturating_add(1);
                                    let now_ms =
                                        chrono::Utc::now().timestamp_millis().max(0) as u64;
                                    let elapsed_ms = now_ms.saturating_sub(ws_last_emit_ms);
                                    if ha_operators::fsm::evaluate_error_storm_log_throttle(
                                        ws_closed_streak,
                                        elapsed_ms,
                                    ) == ha_operators::fsm::ErrorStormLogDisposition::Emit
                                    {
                                        ws_last_emit_ms = now_ms;
                                        eprintln!(
                                            "[qqbot-rust] ws read closed (streak={ws_closed_streak}): {e}"
                                        );
                                    }
                                    break;
                                }
                            };
                            match frame {
                                WsFrame::Ping(p) => {
                                    if let Err(e) = ws.send_pong(&p).await {
                                        eprintln!("[qqbot-rust] ws send_pong failed: {e}");
                                        break;
                                    }
                                }
                                WsFrame::Pong => {}
                                WsFrame::Close(code, reason) => {
                                    eprintln!("[qqbot-rust] ws close {code}: {reason}");
                                    let (clear_sess, refresh_tok) = decide_ws_close_recovery(code);
                                    if clear_sess {
                                        session_id = None;
                                        last_seq = None;
                                    }
                                    if refresh_tok {
                                        force_refresh_token = true;
                                    }
                                    break;
                                }
                                WsFrame::Text(raw) => {
                                    ws_closed_streak = 0;
                                    let Ok(payload) = serde_json::from_str::<Value>(&raw) else {
                                        continue;
                                    };
                                    if let Some(s) = payload.get("s").and_then(|v| v.as_u64()) {
                                        last_seq = Some(s);
                                    }
                                    let op = payload.get("op").and_then(|v| v.as_u64()).unwrap_or(999);
                                    match classify_qq_gateway_opcode(op) {
                                        Some(QqGatewayOpcodeKind::Hello) => {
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
                                                    "op": QQ_OP_RESUME,
                                                    "d": {
                                                        "token": format!("QQBot {token}"),
                                                        "session_id": sid,
                                                        "seq": seq,
                                                    }
                                                })
                                            } else {
                                                json!({
                                                    "op": QQ_OP_IDENTIFY,
                                                    "d": {
                                                        "token": format!("QQBot {token}"),
                                                        "intents": QQ_FULL_INTENTS,
                                                        "shard": [0, 1],
                                                    }
                                                })
                                            };
                                            if ws.send_text(&auth_msg.to_string()).await.is_err() {
                                                break;
                                            }
                                        }
                                        Some(QqGatewayOpcodeKind::HeartbeatAck) => {}
                                        Some(QqGatewayOpcodeKind::Reconnect) => break,
                                        Some(QqGatewayOpcodeKind::InvalidSession) => {
                                            let can_resume = payload.get("d").and_then(|v| v.as_bool()).unwrap_or(false);
                                            if !can_resume {
                                                session_id = None;
                                                last_seq = None;
                                                force_refresh_token = true;
                                            }
                                            break;
                                        }
                                        Some(QqGatewayOpcodeKind::Dispatch) => {
                                            let t = payload.get("t").and_then(|v| v.as_str()).unwrap_or("");
                                            let d = payload.get("d").cloned().unwrap_or(Value::Null);
                                            match classify_qq_dispatch_event(t) {
                                                Some(QqDispatchEventKind::Ready) => {
                                                    if let Some(sid) = d.get("session_id").and_then(|v| v.as_str()) {
                                                        session_id = Some(sid.to_string());
                                                    }
                                                    apply_gw_op(
                                                        &mut gw_lifecycle,
                                                        ha_operators::fsm::GatewayLifecycleOp::MarkReady,
                                                        &conn_flag,
                                                        &ev_label,
                                                    );
                                                    if let Err(e) = write_json_0600(
                                                        &state_dir_clone.join("gateway-status.json"),
                                                        &json!({
                                                            "pid": std::process::id(),
                                                            "engine": "rust-native",
                                                            "event": gw_lifecycle.as_str(),
                                                            "connected": gw_lifecycle.is_connected(),
                                                            "updatedAt": now_iso(),
                                                        }),
                                                    ) {
                                                        eprintln!("[qqbot-rust] write gateway-status.json failed: {e}");
                                                    }
                                                }
                                                Some(QqDispatchEventKind::Resumed) => {
                                                    apply_gw_op(
                                                        &mut gw_lifecycle,
                                                        ha_operators::fsm::GatewayLifecycleOp::MarkReady,
                                                        &conn_flag,
                                                        &ev_label,
                                                    );
                                                }
                                                Some(QqDispatchEventKind::C2cMessageCreate) => {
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

                                                    // Target binding & pairing code check via QQ_PAIRING_BIND_DECISION_TABLE
                                                    let target = read_target(&state_dir_clone);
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
                                                    let sender_matches_bound = target
                                                        .as_ref()
                                                        .is_some_and(|t| sender_id == t.sender_id.as_deref().unwrap_or(&t.target_id));
                                                    let newly_bound = match evaluate_qq_pairing_bind_decision(
                                                        target.is_some(),
                                                        active_code.as_deref(),
                                                        &content,
                                                        sender_matches_bound,
                                                    ) {
                                                        QqPairingBindAction::DropUnauthorizedOrUnpaired => continue,
                                                        QqPairingBindAction::BindWithPairCodeAndAck { bound_via, ack_text }
                                                        | QqPairingBindAction::RebindWithPairCodeAndAck { bound_via, ack_text } => {
                                                            let new_t = json!({
                                                                "scope": "c2c",
                                                                "targetId": sender_id,
                                                                "senderId": sender_id,
                                                                "boundAt": now_iso(),
                                                                "boundVia": bound_via,
                                                            });
                                                            if let Err(e) = write_json_0600(&state_dir_clone.join("target.json"), &new_t) {
                                                                eprintln!("[qqbot-rust] write target.json failed: {e}");
                                                            }
                                                            remove_file_if_exists(&state_dir_clone.join("pairing.json"));
                                                            if let Err(e) = native_send_text(rt_clone.http_client(), &creds, &state_dir_clone, "c2c", &sender_id, ack_text, QqTextSendMeta { reply_msg_id: Some(&msg_id), sender_meta: None }).await {
                                                                eprintln!("[qqbot-rust] send pairing ack failed: {e}");
                                                            }
                                                            continue;
                                                        }
                                                        QqPairingBindAction::AutoBindFirstC2cAndProceed { bound_via } => {
                                                            let new_t = json!({
                                                                "scope": "c2c",
                                                                "targetId": sender_id,
                                                                "senderId": sender_id,
                                                                "boundAt": now_iso(),
                                                                "boundVia": bound_via,
                                                            });
                                                            if let Err(e) = write_json_0600(&state_dir_clone.join("target.json"), &new_t) {
                                                                eprintln!("[qqbot-rust] write target.json failed: {e}");
                                                            }
                                                            true
                                                        }
                                                        QqPairingBindAction::AllowBoundSender => false,
                                                    };

                                                    if handle_slash_command(&rt_clone, &creds, &state_dir_clone, &sender_id, &msg_id, &content).await {
                                                        continue;
                                                    }

                                                    // Download inbound attachments
                                                    let mut saved_atts = Vec::new();
                                                    let mut failed_atts = Vec::new();
                                                    if let Some(raw_atts) = d.get("attachments").and_then(|v| v.as_array()) {
                                                        for (i, att) in raw_atts.iter().enumerate() {
                                                            match download_inbound_attachment(rt_clone.http_client(), att, &state_dir_clone, &sender_id, &msg_id, i + 1).await {
                                                                Ok(ok) => saved_atts.push(ok),
                                                                Err(err) => failed_atts.push(err),
                                                            }
                                                        }
                                                    }
                                                    let quote = extract_quote_info(&state_dir_clone, &d);
                                                    append_jsonl_0600(&state_dir_clone.join("inbox.jsonl"), &json!({
                                                        "receivedAt": now_iso(),
                                                        "messageId": msg_id,
                                                        "senderId": sender_id,
                                                        "content": content,
                                                        "attachments": saved_atts,
                                                        "failedAttachments": failed_atts,
                                                        "isQuoteReply": quote.is_quote,
                                                        "quotedAddress": quote.address,
                                                        "quotedAgentKey": quote.agent_key,
                                                        "quotedProjectId": quote.project_id,
                                                        "quotedTaskId": quote.task_id,
                                                    }));

                                                    let (local_node, ws_views, peer_ids) =
                                                        rt_clone.qqbot_route_views();
                                                    let batch_msg = QqbotBatchInboundMessage {
                                                        sender_id,
                                                        message_id: msg_id,
                                                        content,
                                                        attachments: saved_atts,
                                                        failed_attachments: failed_atts,
                                                        newly_bound,
                                                        is_quote_reply: quote.is_quote,
                                                        quoted_address: quote.address,
                                                        quoted_agent_key: quote.agent_key,
                                                        quoted_project_id: quote.project_id,
                                                        quoted_task_id: quote.task_id,
                                                        quoted_text: if quote.preview.is_empty() {
                                                            None
                                                        } else {
                                                            Some(quote.preview)
                                                        },
                                                    };
                                                    let immediate = coalescer
                                                        .lock()
                                                        .unwrap_or_else(|e| e.into_inner())
                                                        .ingest(
                                                            batch_msg,
                                                            &local_node,
                                                            &ws_views,
                                                            &peer_ids,
                                                            Instant::now(),
                                                        );
                                                    if !immediate.is_empty() {
                                                        let rt_in = Arc::clone(&rt_clone);
                                                        tokio::spawn(async move {
                                                            for payload in immediate {
                                                                if let Err(e) = rt_in.qqbot_receive_inbound(payload).await {
                                                                    eprintln!("[qqbot-rust] immediate inbound dispatch failed: {e}");
                                                                }
                                                            }
                                                        });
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
                let d = qq_reconnect_delay_ms(reconnect_attempt);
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
        let status = self.plugin_qqbot_status().await;
        Ok(json!({
            "ok": true,
            "engine": "rust-native",
            "pid": std::process::id(),
            "status": status,
        }))
    }

    fn plugin_qqbot_stop_gateway(&self) -> Value {
        stop_gateway_inner(&self.qqbot_state_dir());
        json!({ "ok": true, "stopped": true, "engine": "rust-native" })
    }

    async fn plugin_qqbot_select_bot(
        self: &Arc<Self>,
        app_id: &str,
        daemon_port: u16,
    ) -> Result<Value, String> {
        let app_id = app_id.trim();
        if app_id.is_empty() {
            return Err("appId is required".to_string());
        }
        let state_dir = self.qqbot_state_dir();
        let all = load_all_credentials(&state_dir);
        let found = all
            .into_iter()
            .find(|c| c.app_id == app_id)
            .ok_or_else(|| format!("bot appId not found: {}", mask_id(app_id)))?;
        write_active_app_id(&state_dir, Some(&found.app_id))?;
        let prof = resolve_bot_profile(self.http_client(), &found, &state_dir, true).await;
        let selected = json!({
            "ok": true,
            "activeAppId": found.app_id,
            "appIdMasked": mask_id(&found.app_id),
            "botName": prof.and_then(|p| p.bot_name),
        });
        if let Err(e) = self.plugin_qqbot_start_gateway(daemon_port).await {
            eprintln!("[qqbot-rust] start gateway after select_bot failed: {e}");
        }
        let status = self.plugin_qqbot_status().await;
        Ok(json!({ "ok": true, "selected": selected, "status": status }))
    }

    async fn plugin_qqbot_remove_bot(
        self: &Arc<Self>,
        app_id: &str,
        daemon_port: u16,
    ) -> Result<Value, String> {
        let app_id = app_id.trim();
        if app_id.is_empty() {
            return Err("appId is required".to_string());
        }
        let state_dir = self.qqbot_state_dir();
        let all = load_all_credentials(&state_dir);
        let remaining: Vec<_> = all.into_iter().filter(|c| c.app_id != app_id).collect();
        let creds_json = serde_json::to_string_pretty(&remaining)
            .map_err(|e| format!("serialize credentials failed: {e}"))?
            + "\n";
        ha_store::write_file_atomic(&state_dir.join("credentials.json"), &creds_json)
            .map_err(|e| e.to_string())?;
        let active_id = read_active_app_id(&state_dir);
        let next_active = remaining.first().map(|c| c.app_id.as_str());
        if active_id.as_deref() == Some(app_id) {
            write_active_app_id(&state_dir, next_active)?;
        }
        let removed = json!({
            "ok": true,
            "removedAppId": mask_id(app_id),
            "remainingCount": remaining.len(),
            "activeAppId": next_active,
        });
        if !remaining.is_empty() {
            if let Err(e) = self.plugin_qqbot_start_gateway(daemon_port).await {
                eprintln!("[qqbot-rust] start gateway after remove_bot failed: {e}");
            }
        } else {
            self.plugin_qqbot_stop_gateway();
        }
        let status = self.plugin_qqbot_status().await;
        Ok(json!({ "ok": true, "removed": removed, "status": status }))
    }

    /// Outbound QQ delivery routed via `QQ_OUTBOUND_DELIVERY_DECISION_TABLE`.
    async fn plugin_qqbot_send(
        &self,
        text: Option<&str>,
        image_path: Option<&str>,
        file_path: Option<&str>,
        file_name: Option<&str>,
        sender_meta: Option<&QqbotOutboundSenderMeta>,
    ) -> Result<Value, String> {
        let state_dir = self.qqbot_state_dir();
        let has_local_creds = state_dir.join("credentials.json").is_file();
        let clean_img = parse_gate::first_non_empty(&[image_path.as_deref()]);
        let clean_fp = parse_gate::first_non_empty(&[file_path.as_deref()]);

        let plan = decide_qq_outbound_delivery_plan(
            has_local_creds,
            self.is_active_ceo_node(),
            clean_img.is_some(),
            clean_fp.is_some(),
        );

        if plan == QqOutboundDeliveryPlan::RelayToActiveCeo {
            let (ceo_id, ceo_http) = {
                let cluster = self.read_cluster();
                let cid = cluster.active_ceo_node_id.clone();
                let url = self
                    .configured_ceo_url()
                    .or_else(|| {
                        cid.as_deref().and_then(|id| {
                            cluster.peers.get(id).and_then(|p| p.endpoint_url.clone())
                        })
                    })
                    .map(|u| u.trim().trim_end_matches('/').to_string())
                    .filter(|u| !u.is_empty());
                (cid, url)
            };
            let relay_payload = json!({
                "text": text,
                "imagePath": image_path,
                "filePath": file_path,
                "fileName": file_name,
                "senderMeta": sender_meta,
            });
            if let Some(base_url) = ceo_http {
                let url = format!("{base_url}/api/op/qqbot/global");
                let http_payload = json!({
                    "op": "send",
                    "text": text,
                    "imagePath": image_path,
                    "filePath": file_path,
                    "fileName": file_name,
                    "senderMeta": sender_meta,
                });
                if let Ok(resp) = self
                    .http_client()
                    .post(&url)
                    .timeout(std::time::Duration::from_secs(15))
                    .json(&http_payload)
                    .send()
                    .await
                {
                    if resp.status().is_success() {
                        if let Ok(v) = resp.json::<Value>().await {
                            return Ok(v);
                        }
                    }
                }
            }
            if let Some(cid) = ceo_id {
                let res = self
                    .send_remote_envelope(&cid, "qqbot.send", relay_payload, "durable_queue")
                    .await
                    .map_err(|e| format!("qqbot.send relay to CEO failed: {e}"))?;
                return Ok(json!({ "ok": res.ok, "relayedToCeo": cid, "delivery": res }));
            }
            return Err("no local QQBot credentials and Active CEO is unreachable".to_string());
        }

        let creds = load_active_credentials(&state_dir)?;
        let target = read_target(&state_dir).ok_or_else(|| {
            "no bound QQ target yet (send a C2C message or scan QR first)".to_string()
        })?;

        match plan {
            QqOutboundDeliveryPlan::LocalSendImage => {
                native_send_media(
                    self.http_client(),
                    &creds,
                    &state_dir,
                    QqMediaPayload {
                        scope: &target.scope,
                        target_id: &target.target_id,
                        kind: "image",
                        file_path: clean_img.unwrap_or(""),
                        file_name,
                        caption: text,
                        sender_meta,
                    },
                )
                .await
            }
            QqOutboundDeliveryPlan::LocalSendFile => {
                native_send_media(
                    self.http_client(),
                    &creds,
                    &state_dir,
                    QqMediaPayload {
                        scope: &target.scope,
                        target_id: &target.target_id,
                        kind: "file",
                        file_path: clean_fp.unwrap_or(""),
                        file_name,
                        caption: text,
                        sender_meta,
                    },
                )
                .await
            }
            QqOutboundDeliveryPlan::LocalSendText | QqOutboundDeliveryPlan::RelayToActiveCeo => {
                let content = text.map(str::trim).unwrap_or("");
                native_send_text(
                    self.http_client(),
                    &creds,
                    &state_dir,
                    &target.scope,
                    &target.target_id,
                    content,
                    QqTextSendMeta {
                        reply_msg_id: None,
                        sender_meta,
                    },
                )
                .await
            }
        }
    }

    fn qqbot_list_targets(&self) -> Value {
        let local_node = self.local_node_id();
        let reg = self.list_workspaces();
        let (active_tasks, peers) = {
            let (tasks, cluster) = self.task_and_cluster_snapshot();
            let tasks: Vec<ha_types::TaskSnapshot> = tasks
                .into_iter()
                .filter(|t| !t.archived && t.stage != Some(ha_types::TaskStage::Closed))
                .collect();
            let peers = cluster.peers;
            (tasks, peers)
        };

        let mut targets = Vec::new();
        let ceo_live = active_tasks
            .iter()
            .filter(|t| t.agent_key.as_deref() == Some(DEFAULT_CEO_AGENT_KEY))
            .count();
        targets.push(json!({
            "address": "ceo",
            "label": "全局 CEO 总控",
            "remote": false,
            "machineId": local_node,
            "online": true,
            "busy": ceo_live > 0,
            "liveCount": ceo_live,
        }));

        for w in &reg.workspaces {
            let is_remote = w.machine_id.is_some();
            let machine_id = w.machine_id.clone().unwrap_or_else(|| local_node.clone());
            let addr = if is_remote {
                format!("{}.{}", machine_id, w.name)
            } else {
                w.name.clone()
            };
            let proj_ids: Vec<&str> = w.projects.iter().map(|p| p.id.as_str()).collect();
            let live_cnt = active_tasks
                .iter()
                .filter(|t| {
                    t.project_id
                        .as_deref()
                        .map(|pid| proj_ids.contains(&pid))
                        .unwrap_or(false)
                })
                .count();
            let online = if is_remote {
                peers.get(&machine_id).map(|p| p.online).unwrap_or(true)
            } else {
                true
            };
            let label = w
                .projects
                .first()
                .map(|p| format!("{} / {}", w.name, p.name))
                .unwrap_or_else(|| w.name.clone());
            targets.push(json!({
                "address": addr,
                "label": label,
                "remote": is_remote,
                "machineId": machine_id,
                "online": online,
                "busy": live_cnt > 0,
                "liveCount": live_cnt,
            }));
        }

        json!({
            "ok": true,
            "localNodeId": local_node,
            "targets": targets,
        })
    }

    fn qqbot_route_views(&self) -> (String, Vec<QqWorkspaceRouteView>, Vec<String>) {
        let local_node = self.local_node_id();
        let reg = self.list_workspaces();
        let ws_views: Vec<QqWorkspaceRouteView> = reg
            .workspaces
            .iter()
            .map(|w| QqWorkspaceRouteView {
                workspace_name: w.name.clone(),
                machine_id: w.machine_id.clone(),
                projects: w
                    .projects
                    .iter()
                    .map(|p| (p.id.clone(), p.name.clone()))
                    .collect(),
            })
            .collect();
        let peer_ids: Vec<String> = self.read_cluster().peers.keys().cloned().collect();
        (local_node, ws_views, peer_ids)
    }

    async fn format_qqbot_slash_reply(&self, command: QqbotSlashCommand) -> String {
        match command {
            QqbotSlashCommand::ListTargets => format_qq_targets_reply(&self.qqbot_list_targets()),
            QqbotSlashCommand::Status => {
                let q = self.plugin_qqbot_status().await;
                format!(
                    "[CEO] HumanAgent 状态\n- 节点：{} (rust-native)\n- 当前机器人：{}\n- 网关状态：在线 (PID {})\n- 活跃任务数：{}",
                    self.local_node_id(),
                    q.get("botName").and_then(Value::as_str).unwrap_or("已绑定"),
                    std::process::id(),
                    self.active_task_count()
                )
            }
            QqbotSlashCommand::Help => QQ_HELP_TEXT.to_string(),
        }
    }

    /// Receives a coalesced inbound QQ Bot batch via `S9_QQBOT_INBOUND` and `S9_CLUSTER_ROUTE`.
    async fn plugin_qqbot_receive_inbound(
        self: &Arc<Self>,
        payload: QqbotInboundPayload,
    ) -> Result<Value, KernelError> {
        let admitted = self.admit_qqbot_inbound(&payload)?;
        match admitted.route {
            QqbotDispatchRoute::SlashCommand { command, .. } => {
                let reply = self.format_qqbot_slash_reply(command).await;
                if let Err(e) = self.plugin_qqbot_send(Some(&reply), None, None, None, None).await {
                    eprintln!("[qqbot-rust] slash reply qqbot_send failed: {e}");
                }
                self.broadcast_update(
                    "qqbot.inbound",
                    json!({
                        "batchId": payload.batch_id,
                        "slashCommand": command.as_str(),
                        "messageCount": payload.message_ids.len(),
                    }),
                );
                Ok(json!({
                    "ok": true,
                    "slashCommand": command.as_str(),
                    "reply": reply,
                }))
            }
            QqbotDispatchRoute::RejectInvalid {
                requested,
                reply_text,
            } => {
                if let Err(e) = self
                    .plugin_qqbot_send(Some(&reply_text), None, None, None, None)
                    .await
                {
                    eprintln!("[qqbot-rust] reject reply qqbot_send failed: {e}");
                }
                Ok(json!({
                    "ok": false,
                    "error": "target_not_found",
                    "requested": requested,
                }))
            }
            QqbotDispatchRoute::RemoteNodeForward {
                machine_id,
                project_address,
                sender_header,
                forwarded_text,
                ..
            } => {
                let cluster_route =
                    self.admit_cluster_route(&machine_id, "qqbot.inbound", false)?;
                let mut fwd = payload.clone();
                fwd.text = forwarded_text;
                if fwd.is_quote_reply {
                    fwd.quoted_address = Some(project_address);
                }

                let mut relayed_http = false;
                let zterm_mode = match &cluster_route.transport {
                    ClusterTransportPlan::DirectHttpWithZtermFallback {
                        http_url,
                        zterm_delivery_mode,
                    } => {
                        if let Ok(resp) = self
                            .http_client()
                            .post(http_url)
                            .timeout(std::time::Duration::from_secs(10))
                            .json(&fwd)
                            .send()
                            .await
                        {
                            if resp.status().is_success() {
                                relayed_http = true;
                            }
                        }
                        *zterm_delivery_mode
                    }
                    ClusterTransportPlan::ZtermRelay { delivery_mode } => *delivery_mode,
                    ClusterTransportPlan::DurableOutboxQueue => "durable_queue",
                };

                if relayed_http {
                    Ok(json!({
                        "ok": true,
                        "remote": true,
                        "machineId": machine_id,
                        "target": sender_header,
                        "transport": "http",
                    }))
                } else {
                    let res = self
                        .send_remote_envelope(&machine_id, "qqbot.inbound", json!(fwd), zterm_mode)
                        .await
                        .map_err(|e| {
                            KernelError::Invalid(format!("远端投递失败 ({machine_id}): {e}"))
                        })?;
                    Ok(json!({
                        "ok": res.ok,
                        "remote": true,
                        "machineId": machine_id,
                        "target": sender_header,
                        "transport": "zterm",
                    }))
                }
            }
            QqbotDispatchRoute::LocalChatDeliver {
                agent_key,
                sender_header,
                assembled_prompt,
                ..
            } => {
                let local_images = ha_runtime::plugins::load_qqbot_image_attachments(&payload.attachments);
                let res = self
                    .receive_chat(&assembled_prompt, Some(&agent_key), None, local_images)
                    .await?;
                self.broadcast_update(
                    "qqbot.inbound",
                    json!({
                        "batchId": payload.batch_id,
                        "targetAgent": agent_key,
                        "senderHeader": sender_header,
                        "isQuoteReply": payload.is_quote_reply,
                        "messageCount": payload.message_ids.len(),
                        "attachmentCount": payload.attachments.len(),
                    }),
                );
                Ok(json!({
                    "ok": true,
                    "targetAgent": agent_key,
                    "senderHeader": sender_header,
                    "chat": res,
                }))
            }
        }
    }

    /// Adjudicates one inbound QQ Bot payload through `S9_QQBOT_INBOUND`.
    fn admit_qqbot_inbound(
        &self,
        payload: &QqbotInboundPayload,
    ) -> Result<ha_types::AdmittedQqbotInbound, KernelError> {
        use ha_operators::subjects::s9_edge_channels::{
            s9_qqbot_inbound, QqbotInboundAttachmentMeta, QqbotInboundRequest,
            S9QqbotInboundContext, DEFAULT_S9_QQBOT_INBOUND_POLICY_TABLE,
        };
        use pipeline_runtime::ontology::CompositeChip;

        let (local_node_id, workspaces, peer_ids) = self.qqbot_route_views();
        let failed_attachments = payload
            .failed_attachments
            .iter()
            .map(|v| {
                serde_json::from_value::<ha_types::QqbotFailedAttachment>(v.clone()).map_err(|e| {
                    KernelError::Invalid(format!("invalid failedAttachments entry: {e}"))
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let attachments: Vec<QqbotInboundAttachmentMeta> = payload
            .attachments
            .iter()
            .map(|att| QqbotInboundAttachmentMeta {
                path: att.path.clone(),
                filename: att.filename.clone(),
                content_type: att.content_type.clone(),
                size: att.size,
            })
            .collect();
        let ctx = S9QqbotInboundContext {
            policy: &DEFAULT_S9_QQBOT_INBOUND_POLICY_TABLE,
            local_node_id: &local_node_id,
            workspaces: &workspaces,
            peer_ids: &peer_ids,
            attachments: &attachments,
            failed_attachments: &failed_attachments,
            is_quote_reply: payload.is_quote_reply,
            quoted_address: payload.quoted_address.as_deref(),
            quoted_agent_key: payload.quoted_agent_key.as_deref(),
            quoted_project_id: payload.quoted_project_id.as_deref(),
            quoted_text: payload.quoted_text.as_deref(),
        };
        let res = s9_qqbot_inbound()
            .run(
                &ctx,
                QqbotInboundRequest {
                    channel: "qqbot",
                    batch_id: payload.batch_id.as_deref(),
                    sender_id: &payload.sender_id,
                    text: &payload.text,
                },
            )
            .map_err(KernelError::Invalid);
        res
    }
}


pub struct QqbotEdgeGatewayPlugin;

impl ha_runtime::plugins::EdgeGatewayPlugin for QqbotEdgeGatewayPlugin {
    fn id(&self) -> &'static str {
        "qqbot"
    }

    fn status<'a>(&'a self, rt: &'a KernelRuntime) -> ha_runtime::plugins::PluginFuture<'a, Value> {
        Box::pin(rt.plugin_qqbot_status())
    }

    fn start_qr_pair<'a>(
        &'a self,
        rt: &'a KernelRuntime,
    ) -> ha_runtime::plugins::PluginFuture<'a, Result<Value, String>> {
        Box::pin(rt.plugin_qqbot_start_qr_pair())
    }

    fn cancel_qr_pair(&self, rt: &KernelRuntime) -> Value {
        rt.plugin_qqbot_cancel_qr_pair()
    }

    fn generate_pair_code(&self, rt: &KernelRuntime) -> Result<Value, String> {
        rt.plugin_qqbot_generate_pair_code()
    }

    fn start_gateway<'a>(
        &'a self,
        rt: &'a Arc<KernelRuntime>,
        daemon_port: u16,
    ) -> ha_runtime::plugins::PluginFuture<'a, Result<Value, String>> {
        Box::pin(rt.plugin_qqbot_start_gateway(daemon_port))
    }

    fn stop_gateway(&self, rt: &KernelRuntime) -> Value {
        rt.plugin_qqbot_stop_gateway()
    }

    fn select_bot<'a>(
        &'a self,
        rt: &'a Arc<KernelRuntime>,
        app_id: &'a str,
        daemon_port: u16,
    ) -> ha_runtime::plugins::PluginFuture<'a, Result<Value, String>> {
        Box::pin(rt.plugin_qqbot_select_bot(app_id, daemon_port))
    }

    fn remove_bot<'a>(
        &'a self,
        rt: &'a Arc<KernelRuntime>,
        app_id: &'a str,
        daemon_port: u16,
    ) -> ha_runtime::plugins::PluginFuture<'a, Result<Value, String>> {
        Box::pin(rt.plugin_qqbot_remove_bot(app_id, daemon_port))
    }

    fn send<'a>(
        &'a self,
        rt: &'a KernelRuntime,
        text: Option<&'a str>,
        image_path: Option<&'a str>,
        file_path: Option<&'a str>,
        file_name: Option<&'a str>,
    ) -> ha_runtime::plugins::PluginFuture<'a, Result<Value, String>> {
        Box::pin(rt.plugin_qqbot_send(text, image_path, file_path, file_name, None))
    }

    fn send_with_meta<'a>(
        &'a self,
        rt: &'a KernelRuntime,
        text: Option<&'a str>,
        image_path: Option<&'a str>,
        file_path: Option<&'a str>,
        file_name: Option<&'a str>,
        sender_meta: Option<&'a QqbotOutboundSenderMeta>,
    ) -> ha_runtime::plugins::PluginFuture<'a, Result<Value, String>> {
        Box::pin(rt.plugin_qqbot_send(text, image_path, file_path, file_name, sender_meta))
    }

    fn receive_inbound<'a>(
        &'a self,
        rt: &'a Arc<KernelRuntime>,
        payload: QqbotInboundPayload,
    ) -> ha_runtime::plugins::PluginFuture<'a, Result<Value, KernelError>> {
        Box::pin(rt.plugin_qqbot_receive_inbound(payload))
    }
}

#[cfg(test)]
mod batch_quote_preview_tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn ingest_batch(messages: Vec<QqbotBatchInboundMessage>, now: Instant) -> QqbotInboundPayload {
        let mut coalescer = QqbotBatchCoalescer::new(Duration::from_secs(30), Duration::from_secs(60));
        let mut immediate = Vec::new();
        for msg in messages {
            immediate.extend(coalescer.ingest(msg, "local", &[], &[], now));
        }
        assert!(immediate.is_empty(), "CEO batch must not flush before deadline");
        let mut due = coalescer.drain_due(now + Duration::from_secs(30));
        assert_eq!(due.len(), 1, "must deliver one CEO batch");
        due.remove(0)
    }

    fn admitted_prompt(payload: &QqbotInboundPayload) -> String {
        use ha_operators::subjects::s9_edge_channels::{
            s9_qqbot_inbound, QqbotInboundRequest, S9QqbotInboundContext,
            DEFAULT_S9_QQBOT_INBOUND_POLICY_TABLE,
        };
        use pipeline_runtime::ontology::CompositeChip;
        let ctx = S9QqbotInboundContext {
            policy: &DEFAULT_S9_QQBOT_INBOUND_POLICY_TABLE,
            local_node_id: "local",
            workspaces: &[],
            peer_ids: &[],
            attachments: &[],
            failed_attachments: &[],
            is_quote_reply: payload.is_quote_reply,
            quoted_address: payload.quoted_address.as_deref(),
            quoted_agent_key: payload.quoted_agent_key.as_deref(),
            quoted_project_id: payload.quoted_project_id.as_deref(),
            quoted_text: payload.quoted_text.as_deref(),
        };
        let admitted = s9_qqbot_inbound()
            .run(&ctx, QqbotInboundRequest {
                channel: "qqbot",
                batch_id: payload.batch_id.as_deref(),
                sender_id: &payload.sender_id,
                text: &payload.text,
            })
            .unwrap();
        match admitted.route {
            QqbotDispatchRoute::LocalChatDeliver { agent_key, assembled_prompt, .. } => {
                assert_eq!(agent_key, DEFAULT_CEO_AGENT_KEY);
                assembled_prompt
            }
            other => panic!("expected local CEO delivery, got {other:?}"),
        }
    }

    fn msg(id: &str, content: &str, quote: Option<(&str, &str)>) -> QqbotBatchInboundMessage {
        QqbotBatchInboundMessage {
            sender_id: "qq-u1".into(),
            message_id: id.into(),
            content: content.into(),
            attachments: vec![],
            failed_attachments: vec![],
            newly_bound: false,
            is_quote_reply: quote.is_some(),
            quoted_address: quote.map(|(a, _)| a.into()),
            quoted_agent_key: None,
            quoted_project_id: None,
            quoted_task_id: None,
            quoted_text: quote.map(|(_, t)| t.into()),
        }
    }

    #[test]
    fn plain_ceo_then_unresolved_quote_keeps_all_text_and_preview() {
        let mut reply = msg("m2", "第二段正文", Some(("ghost-proj", "缺失引用的预览")));
        reply.quoted_task_id = Some("task-followup".into());
        let payload = ingest_batch(vec![msg("m1", "第一段正文", None), reply], Instant::now());
        assert_eq!(payload.message_ids, ["m1", "m2"]);
        // An appended quote must not turn the opening text into an approval reply.
        assert!(!payload.is_quote_reply);
        assert_eq!(payload.quoted_task_id.as_deref(), Some("task-followup"));
        let prompt = admitted_prompt(&payload);
        assert_eq!(
            prompt.split_once('\n').unwrap().1,
            "第一段正文\n\n（引用消息：缺失引用的预览）\n第二段正文"
        );
    }

    #[test]
    fn explicit_ceo_quote_append_keeps_resolved_semantics_without_extra_preview() {
        let payload = ingest_batch(
            vec![
                msg("m1", "[CEO] 第一段正文", None),
                msg("m2", "  第二段正文  ", Some(("ceo", "已解析CEO预览"))),
            ],
            Instant::now(),
        );
        assert_eq!(payload.message_ids, ["m1", "m2"]);
        assert!(!payload.is_quote_reply);
        let prompt = admitted_prompt(&payload);
        let body = prompt.split_once('\n').unwrap().1;
        assert_eq!(body, "第一段正文\n\n第二段正文");
    }

    #[test]
    fn consecutive_unresolved_quotes_keep_each_preview_without_rerouting() {
        let mut missing = msg("m2", "第二段正文", Some(("ghost-b", "")));
        missing.quoted_text = None;
        let payload = ingest_batch(
            vec![
                msg("m1", "第一段正文", Some(("ghost-a", "第一条缺失引用"))),
                missing,
                msg("m3", "第三段正文", Some(("ghost-c", "第三条缺失引用"))),
                msg("m4", "第四段正文", Some(("ghost-d", "第四条缺失引用"))),
            ],
            Instant::now(),
        );
        assert_eq!(payload.message_ids, ["m1", "m2", "m3", "m4"]);
        assert!(payload.is_quote_reply);
        assert_eq!(payload.quoted_address.as_deref(), Some("ghost-a"));
        assert_eq!(payload.quoted_text.as_deref(), Some("第一条缺失引用"));
        let prompt = admitted_prompt(&payload);
        assert_eq!(
            prompt.split_once('\n').unwrap().1,
            concat!(
                "（引用消息：第一条缺失引用）\n第一段正文\n\n第二段正文\n\n",
                "（引用消息：第三条缺失引用）\n第三段正文\n\n",
                "（引用消息：第四条缺失引用）\n第四段正文"
            )
        );
    }
}
