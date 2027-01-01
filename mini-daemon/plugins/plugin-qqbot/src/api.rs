//! Pure-Rust QQ Bot HTTP REST client: AppAccessToken fetch/cache, profile lookup,
//! text & media send with `send-receipts.jsonl` / `ref-index.json`, and attachment download.

use crate::routing::{build_scope_endpoint, lookup_media_upload_kind, resolve_attachment_ext, sanitize_path_segment};
use crate::state::{
    append_jsonl_0600, next_msg_seq, now_iso, read_json_safe, record_ref_index, write_json_0600,
    CachedToken, QqBotProfile, QqCredentials, QqOutboundSenderMeta, SharedQqState,
};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const DEFAULT_TOKEN_URL: &str = "https://bots.qq.com/app/getAppAccessToken";
pub const DEFAULT_API_BASE: &str = "https://api.sgroup.qq.com";
pub const USER_AGENT: &str = "humanagent-mini-qqbot/0.2";
pub const MAX_UPLOAD_BYTES: u64 = 20 * 1024 * 1024;
pub const MAX_INBOUND_ATTACHMENT_BYTES: usize = 110 * 1024 * 1024;

pub struct TextSendArgs<'a> {
    pub scope: &'a str,
    pub target_id: &'a str,
    pub text: &'a str,
    pub reply_msg_id: Option<&'a str>,
    pub sender_meta: Option<&'a QqOutboundSenderMeta>,
}

pub struct MediaSendArgs<'a> {
    pub scope: &'a str,
    pub target_id: &'a str,
    pub kind: &'a str,
    pub file_path: &'a str,
    pub file_name: Option<&'a str>,
    pub caption: Option<&'a str>,
    pub sender_meta: Option<&'a QqOutboundSenderMeta>,
}

pub async fn get_access_token(
    state: &Arc<Mutex<SharedQqState>>,
    creds: &QqCredentials,
    force_refresh: bool,
) -> Result<String, String> {
    let (client, token_url) = {
        let guard = state.lock().map_err(|e| format!("state lock poisoned: {e}"))?;
        if !force_refresh {
            if let Some(cached) = guard.tokens.get(&creds.app_id) {
                if Instant::now() + Duration::from_secs(300) < cached.expires_at {
                    return Ok(cached.token.clone());
                }
            }
        }
        (guard.client.clone(), guard.config.token_url.clone())
    };

    let resp = client
        .post(&token_url)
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
        return Err(format!("qqbot token HTTP {status}: {}", truncate_chars(&body, 200)));
    }
    let data: Value = resp
        .json()
        .await
        .map_err(|e| format!("qqbot token JSON parse failed: {e}"))?;
    let token = data
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "qqbot token response missing access_token".to_string())?
        .to_string();
    let expires_in = data
        .get("expires_in")
        .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok())))
        .unwrap_or(7200);

    let mut guard = state.lock().map_err(|e| format!("state lock poisoned: {e}"))?;
    guard.tokens.insert(
        creds.app_id.clone(),
        CachedToken {
            token: token.clone(),
            expires_at: Instant::now() + Duration::from_secs(expires_in),
        },
    );
    Ok(token)
}

pub async fn api_request(
    state: &Arc<Mutex<SharedQqState>>,
    creds: &QqCredentials,
    method: reqwest::Method,
    path: &str,
    body: Option<Value>,
    timeout_secs: u64,
) -> Result<Value, String> {
    let token = get_access_token(state, creds, false).await?;
    let (client, api_base) = {
        let guard = state.lock().map_err(|e| format!("state lock poisoned: {e}"))?;
        (guard.client.clone(), guard.config.api_base.clone())
    };
    let url = format!("{api_base}{path}");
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
        return Err(format!("qqbot API {path} HTTP {status}: {}", truncate_chars(&text, 300)));
    }
    if text.trim().is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_str(&text).map_err(|e| format!("qqbot API {path} invalid JSON: {e}"))
}

pub async fn fetch_gateway_url(
    state: &Arc<Mutex<SharedQqState>>,
    creds: &QqCredentials,
) -> Result<String, String> {
    let data = api_request(state, creds, reqwest::Method::GET, "/gateway", None, 10).await?;
    data.get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .ok_or_else(|| "qqbot /gateway response missing url".to_string())
}

pub async fn resolve_bot_profile(
    state: &Arc<Mutex<SharedQqState>>,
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
    if let Ok(me) = api_request(state, creds, reqwest::Method::GET, "/users/@me", None, 5).await {
        if me.get("username").is_some() || me.get("id").is_some() {
            let prof = QqBotProfile {
                app_id: creds.app_id.clone(),
                bot_id: me.get("id").and_then(Value::as_str).map(ToString::to_string),
                bot_name: me.get("username").and_then(Value::as_str).map(ToString::to_string),
                avatar: me.get("avatar").and_then(Value::as_str).map(ToString::to_string),
                share_url: me.get("share_url").and_then(Value::as_str).map(ToString::to_string),
                updated_at: Some(now_iso()),
            };
            if let Ok(val) = serde_json::to_value(&prof) {
                map.insert(creds.app_id.clone(), val);
                if let Err(e) = write_json_0600(&profiles_file, &Value::Object(map)) {
                    eprintln!("[plugin-qqbot] write bot-profiles.json failed: {e}");
                }
            }
            return Some(prof);
        }
    }
    cached
}

pub async fn send_text(
    state: &Arc<Mutex<SharedQqState>>,
    creds: &QqCredentials,
    state_dir: &Path,
    args: TextSendArgs<'_>,
) -> Result<Value, String> {
    if args.text.trim().is_empty() {
        return Err("text content is empty".to_string());
    }
    let mut body = json!({
        "content": args.text,
        "msg_type": 0,
        "msg_seq": if args.reply_msg_id.is_some() { next_msg_seq() } else { 1 },
    });
    if let Some(mid) = args.reply_msg_id {
        body["msg_id"] = Value::String(mid.to_string());
    }
    let endpoint = build_scope_endpoint(args.scope, args.target_id, "messages");
    let receipt = api_request(state, creds, reqwest::Method::POST, &endpoint, Some(body), 20).await?;
    let message_id = receipt.get("id").and_then(Value::as_str).map(ToString::to_string);
    let timestamp = receipt.get("timestamp").and_then(Value::as_str).map(ToString::to_string);
    let ref_idx = receipt
        .get("ext_info")
        .and_then(|e| e.get("ref_idx"))
        .and_then(Value::as_str)
        .map(ToString::to_string);
    append_jsonl_0600(
        &state_dir.join("send-receipts.jsonl"),
        &json!({
            "sentAt": now_iso(),
            "toScope": args.scope,
            "toUser": args.target_id,
            "ok": true,
            "kind": "text",
            "messageId": message_id,
            "timestamp": timestamp,
            "refIdx": ref_idx,
            "bytes": args.text.len(),
        }),
    )?;
    record_ref_index(
        state_dir,
        ref_idx.as_deref(),
        message_id.as_deref(),
        args.text,
        args.sender_meta,
    )?;
    Ok(json!({
        "ok": true,
        "kind": "text",
        "messageId": message_id,
        "timestamp": timestamp,
        "refIdx": ref_idx,
    }))
}

pub async fn send_media(
    state: &Arc<Mutex<SharedQqState>>,
    creds: &QqCredentials,
    state_dir: &Path,
    args: MediaSendArgs<'_>,
) -> Result<Value, String> {
    let p = Path::new(args.file_path);
    if !p.is_absolute() {
        return Err("file path must be absolute".to_string());
    }
    let meta = std::fs::metadata(p).map_err(|e| format!("failed to stat {}: {e}", args.file_path))?;
    if meta.len() > MAX_UPLOAD_BYTES {
        return Err(format!("file exceeds {} limit ({} > {MAX_UPLOAD_BYTES})", args.kind, meta.len()));
    }
    let bytes = std::fs::read(p).map_err(|e| format!("failed to read {}: {e}", args.file_path))?;
    let b64 = BASE64_STANDARD.encode(&bytes);
    let media_spec = lookup_media_upload_kind(args.kind);
    let fname = args
        .file_name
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
    let upload_ep = build_scope_endpoint(args.scope, args.target_id, "files");
    let upload = api_request(state, creds, reqwest::Method::POST, &upload_ep, Some(upload_body), 30).await?;
    let file_info = upload
        .get("file_info")
        .and_then(Value::as_str)
        .ok_or_else(|| "qqbot media upload missing file_info".to_string())?;
    let file_uuid = upload.get("file_uuid").and_then(Value::as_str).map(ToString::to_string);
    let mut msg_body = json!({
        "msg_type": 7,
        "media": { "file_info": file_info },
        "msg_seq": 1,
    });
    if let Some(cap) = args.caption.map(str::trim).filter(|s| !s.is_empty()) {
        msg_body["content"] = Value::String(cap.to_string());
    }
    let msg_ep = build_scope_endpoint(args.scope, args.target_id, "messages");
    let msg = api_request(state, creds, reqwest::Method::POST, &msg_ep, Some(msg_body), 20).await?;
    let message_id = msg.get("id").and_then(Value::as_str).map(ToString::to_string);
    let timestamp = msg.get("timestamp").and_then(Value::as_str).map(ToString::to_string);
    let ref_idx = msg
        .get("ext_info")
        .and_then(|e| e.get("ref_idx"))
        .and_then(Value::as_str)
        .map(ToString::to_string);
    append_jsonl_0600(
        &state_dir.join("send-receipts.jsonl"),
        &json!({
            "sentAt": now_iso(),
            "toScope": args.scope,
            "toUser": args.target_id,
            "ok": true,
            "kind": args.kind,
            "filePath": args.file_path,
            "fileName": fname,
            "messageId": message_id,
            "timestamp": timestamp,
            "fileUuid": file_uuid,
            "refIdx": ref_idx,
            "bytes": meta.len(),
        }),
    )?;
    let preview = args.caption.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&fname);
    record_ref_index(
        state_dir,
        ref_idx.as_deref(),
        message_id.as_deref(),
        preview,
        args.sender_meta,
    )?;
    Ok(json!({
        "ok": true,
        "kind": args.kind,
        "filePath": args.file_path,
        "fileName": fname,
        "messageId": message_id,
        "timestamp": timestamp,
        "fileUuid": file_uuid,
        "refIdx": ref_idx,
    }))
}

pub async fn download_inbound_attachment(
    client: &reqwest::Client,
    att: &Value,
    state_dir: &Path,
    conv_id: &str,
    msg_id: &str,
    index: usize,
) -> Result<Value, Value> {
    let filename = att
        .get("filename")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("attachment");
    let content_type = att.get("content_type").and_then(Value::as_str).unwrap_or("");
    let fail = |err: String| {
        json!({ "ok": false, "filename": filename, "contentType": content_type, "error": err })
    };
    let Some(url) = att.get("url").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
        return Err(fail("ATTACHMENT_URL_MISSING".to_string()));
    };
    let dir = state_dir
        .join("attachments")
        .join(sanitize_path_segment(conv_id, "conv"))
        .join(sanitize_path_segment(msg_id, "msg"));
    std::fs::create_dir_all(&dir).map_err(|e| fail(e.to_string()))?;
    let ext = resolve_attachment_ext(content_type, filename);
    let safe_name = sanitize_path_segment(filename, &format!("att-{index}"));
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
        return Err(fail("ATTACHMENT_TOO_LARGE".to_string()));
    }
    std::fs::write(&dest, &bytes).map_err(|e| fail(e.to_string()))?;
    Ok(json!({
        "path": dest.display().to_string(),
        "filename": final_name,
        "contentType": content_type,
        "size": bytes.len(),
    }))
}

fn truncate_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}
