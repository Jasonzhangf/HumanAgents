use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub const HUMANAGENT_APP_ID: &str = "humanagent";
pub const ZTERM_HTTP_REQ_TOPIC: &str = "ha.http.proxy.req.v1";
pub const ZTERM_HTTP_RESP_TOPIC: &str = "ha.http.proxy.resp.v1";
pub const ZTERM_SSE_SUB_TOPIC: &str = "ha.sse.proxy.sub.v1";
pub const ZTERM_SSE_EVENT_TOPIC: &str = "ha.sse.proxy.event.v1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZTermHttpTunnelRequest {
    pub request_id: String,
    pub method: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_utf8: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZTermHttpTunnelResponse {
    pub request_id: String,
    pub status: u16,
    pub content_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_utf8: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZTermSseTunnelSubscribe {
    pub stream_id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZTermSseTunnelEvent {
    pub stream_id: String,
    pub event: String,
    pub data: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZTermDaemonRuntime {
    pub base_url: String,
    #[serde(default)]
    pub ws_url: Option<String>,
    pub local_token: String,
    pub device_id: String,
    #[serde(default)]
    pub daemon_host_id: Option<String>,
    #[serde(default = "default_proto_ver")]
    pub protocol_version: u32,
    #[serde(default)]
    pub pid: Option<u64>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

fn default_proto_ver() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZTermEnvelope {
    #[serde(default)]
    pub message_id: String,
    pub source_app_id: String,
    pub target_app_id: String,
    pub topic: String,
    #[serde(default)]
    pub content_type: String,
    pub body: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    #[serde(default = "default_delivery_mode")]
    pub delivery_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_ms: Option<u64>,
}

fn default_delivery_mode() -> String {
    "durable_queue".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZTermSendResult {
    pub ok: bool,
    pub message_id: String,
    pub status: String,
    #[serde(default)]
    pub stage: Option<String>,
    #[serde(default)]
    pub route_kind: Option<String>,
    #[serde(default)]
    pub queued: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZTermInboundRecord {
    pub message_id: String,
    #[serde(default)]
    pub sender_device_id: String,
    #[serde(default)]
    pub sender_daemon_host_id: String,
    pub envelope: ZTermEnvelope,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub received_at: String,
}

pub fn resolve_zterm_runtime_path_with_env(
    data_root: Option<&std::path::Path>,
    explicit_env_file: Option<&str>,
    home_dir: Option<&std::path::Path>,
) -> Option<PathBuf> {
    if let Some(custom) = explicit_env_file.map(str::trim).filter(|s| !s.is_empty()) {
        if matches!(
            custom.to_ascii_lowercase().as_str(),
            "none" | "off" | "false" | "disabled" | "0"
        ) {
            return None;
        }
        return Some(PathBuf::from(custom));
    }
    if let Some(root) = data_root {
        let scoped = root.join("zterm-daemon-runtime.json");
        if scoped.is_file() {
            return Some(scoped);
        }
        let home = home_dir?;
        let primary_ha_root = home.join(".humanagent");
        if crate::tool_ops::fs_sandbox::canonicalize_or_normalize(root)
            != crate::tool_ops::fs_sandbox::canonicalize_or_normalize(&primary_ha_root)
        {
            // Isolated `--data-root` instances must never attach to or consume cross-machine
            // messages from the host user's live `~/.humanagent` ZTerm registration.
            return None;
        }
        return Some(home.join(".zterm").join("daemon-runtime.json"));
    }
    home_dir.map(|h| h.join(".zterm").join("daemon-runtime.json"))
}

pub fn default_zterm_runtime_path() -> Option<PathBuf> {
    let env_file = std::env::var("ZTERM_DAEMON_RUNTIME_FILE").ok();
    let home = std::env::var("HOME").ok().map(PathBuf::from);
    resolve_zterm_runtime_path_with_env(None, env_file.as_deref(), home.as_deref())
}

pub fn zterm_runtime_path_for_data_root(data_root: &std::path::Path) -> Option<PathBuf> {
    let env_file = std::env::var("ZTERM_DAEMON_RUNTIME_FILE").ok();
    let home = std::env::var("HOME").ok().map(PathBuf::from);
    resolve_zterm_runtime_path_with_env(Some(data_root), env_file.as_deref(), home.as_deref())
}

fn parse_zterm_daemon_runtime_file(path: &std::path::Path) -> Option<ZTermDaemonRuntime> {
    let raw = std::fs::read_to_string(path).ok()?;
    let mut rt: ZTermDaemonRuntime = serde_json::from_str(&raw).ok()?;
    rt.base_url = rt.base_url.trim_end_matches('/').to_string();
    if rt.base_url.is_empty() || rt.local_token.is_empty() {
        return None;
    }
    Some(rt)
}

pub fn load_zterm_daemon_runtime() -> Option<ZTermDaemonRuntime> {
    let path = default_zterm_runtime_path()?;
    parse_zterm_daemon_runtime_file(&path)
}

pub fn load_zterm_daemon_runtime_for_data_root(
    data_root: &std::path::Path,
) -> Option<ZTermDaemonRuntime> {
    let path = zterm_runtime_path_for_data_root(data_root)?;
    parse_zterm_daemon_runtime_file(&path)
}

pub async fn zterm_health(client: &Client, rt: &ZTermDaemonRuntime) -> Result<Value, String> {
    let url = format!("{}/v1/health", rt.base_url);
    client
        .get(&url)
        .bearer_auth(&rt.local_token)
        .timeout(std::time::Duration::from_secs(4))
        .send()
        .await
        .map_err(|e| format!("zterm health request failed: {e}"))?
        .json::<Value>()
        .await
        .map_err(|e| format!("zterm health parse failed: {e}"))
}

pub async fn zterm_auth_status(client: &Client, rt: &ZTermDaemonRuntime) -> Result<Value, String> {
    let url = format!("{}/v1/auth/status", rt.base_url);
    client
        .get(&url)
        .bearer_auth(&rt.local_token)
        .timeout(std::time::Duration::from_secs(4))
        .send()
        .await
        .map_err(|e| format!("zterm auth status failed: {e}"))?
        .json::<Value>()
        .await
        .map_err(|e| format!("zterm auth status parse failed: {e}"))
}

pub async fn zterm_auth_login(
    client: &Client,
    rt: &ZTermDaemonRuntime,
    relay_base_url: Option<&str>,
    username: &str,
    password: &str,
) -> Result<Value, String> {
    let url = format!("{}/v1/auth/login", rt.base_url);
    let mut body = json!({
        "username": username,
        "password": password,
        "appId": HUMANAGENT_APP_ID,
    });
    if let Some(r) = relay_base_url.map(str::trim).filter(|s| !s.is_empty()) {
        body["relayBaseUrl"] = Value::String(r.to_string());
    }
    let resp = client
        .post(&url)
        .bearer_auth(&rt.local_token)
        .timeout(std::time::Duration::from_secs(15))
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("zterm login request failed: {e}"))?;
    let status = resp.status();
    let val = resp
        .json::<Value>()
        .await
        .unwrap_or_else(|_| json!({ "ok": false, "status": status.as_u16() }));
    if !status.is_success() || val.get("ok").and_then(|v| v.as_bool()) == Some(false) {
        let msg = val
            .get("message")
            .or_else(|| val.get("error"))
            .and_then(|v| v.as_str())
            .unwrap_or("ZTerm 登录失败");
        return Err(msg.to_string());
    }
    Ok(val)
}

pub async fn zterm_auth_logout(client: &Client, rt: &ZTermDaemonRuntime) -> Result<Value, String> {
    let url = format!("{}/v1/auth/logout", rt.base_url);
    client
        .post(&url)
        .bearer_auth(&rt.local_token)
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
        .map_err(|e| format!("zterm logout failed: {e}"))?
        .json::<Value>()
        .await
        .map_err(|e| format!("zterm logout parse failed: {e}"))
}

pub async fn zterm_register_app(
    client: &Client,
    rt: &ZTermDaemonRuntime,
    instance_id: &str,
    version: &str,
    status: &str,
    metadata: Value,
) -> Result<Value, String> {
    let url = format!("{}/v1/apps/register", rt.base_url);
    let payload = json!({
        "appId": HUMANAGENT_APP_ID,
        "instanceId": instance_id,
        "version": version,
        "protocolVersion": 1,
        "status": status,
        "capabilities": ["ticket.v1", "comm.v1", "workspace.v1"],
        "metadata": metadata,
        "leaseTtlMs": 90_000,
    });
    client
        .post(&url)
        .bearer_auth(&rt.local_token)
        .timeout(std::time::Duration::from_secs(5))
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("zterm register failed: {e}"))?
        .json::<Value>()
        .await
        .map_err(|e| format!("zterm register parse failed: {e}"))
}

pub async fn zterm_heartbeat_app(
    client: &Client,
    rt: &ZTermDaemonRuntime,
    instance_id: &str,
    status: &str,
    metadata: Value,
) -> Result<u16, String> {
    let url = format!("{}/v1/apps/heartbeat", rt.base_url);
    let payload = json!({
        "appId": HUMANAGENT_APP_ID,
        "instanceId": instance_id,
        "status": status,
        "metadata": metadata,
        "leaseTtlMs": 90_000,
    });
    let resp = client
        .post(&url)
        .bearer_auth(&rt.local_token)
        .timeout(std::time::Duration::from_secs(5))
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("zterm heartbeat failed: {e}"))?;
    Ok(resp.status().as_u16())
}

pub async fn zterm_directory(
    client: &Client,
    rt: &ZTermDaemonRuntime,
    app_id: Option<&str>,
) -> Result<Value, String> {
    let url = match app_id {
        Some(id) if !id.trim().is_empty() => format!("{}/v1/directory?appId={}", rt.base_url, id.trim()),
        _ => format!("{}/v1/directory", rt.base_url),
    };
    client
        .get(&url)
        .bearer_auth(&rt.local_token)
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
        .map_err(|e| format!("zterm directory failed: {e}"))?
        .json::<Value>()
        .await
        .map_err(|e| format!("zterm directory parse failed: {e}"))
}

pub async fn zterm_send_message(
    client: &Client,
    rt: &ZTermDaemonRuntime,
    target_device_id: &str,
    envelope: &ZTermEnvelope,
) -> Result<ZTermSendResult, String> {
    let url = format!("{}/v1/messages/send", rt.base_url);
    let payload = json!({
        "targetDeviceId": target_device_id,
        "envelope": envelope,
    });
    client
        .post(&url)
        .bearer_auth(&rt.local_token)
        .timeout(std::time::Duration::from_secs(35))
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("zterm send failed: {e}"))?
        .json::<ZTermSendResult>()
        .await
        .map_err(|e| format!("zterm send parse failed: {e}"))
}

pub async fn zterm_consume_message(
    client: &Client,
    rt: &ZTermDaemonRuntime,
    message_id: &str,
) -> Result<(), String> {
    let url = format!("{}/v1/messages/{}/consume", rt.base_url, message_id);
    let _ = client
        .post(&url)
        .bearer_auth(&rt.local_token)
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
        .map_err(|e| format!("zterm consume failed: {e}"))?;
    Ok(())
}

/// Maximum payload size accepted by ZTerm `/api/v1/deliveries` (64 MiB).
pub const ZTERM_MAX_DELIVERY_BYTES: u64 = 64 * 1024 * 1024;
/// Threshold above which File Hub uploads use raw binary streaming instead of JSON base64.
pub const ZTERM_FILE_HUB_STREAM_THRESHOLD_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZTermDeliveryTarget {
    pub device_id: String,
    pub display_name: String,
    pub platform: String,
    /// Classified kind: `"mobile" | "desktop" | "web" | "server"`
    pub kind: String,
    pub online: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub last_seen_at: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub app_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZTermDeliverRequest {
    pub file_name: String,
    pub target_device_ids: Vec<String>,
    pub sender_agent_id: String,
    pub sender_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_base64: Option<String>,
}

pub fn zterm_is_loopback_base_url(base_url: &str) -> bool {
    let lower = base_url.trim().to_ascii_lowercase();
    lower.starts_with("http://127.0.0.1")
        || lower.starts_with("https://127.0.0.1")
        || lower.starts_with("http://localhost")
        || lower.starts_with("https://localhost")
        || lower.starts_with("http://[::1]")
        || lower.starts_with("https://[::1]")
}

fn classify_zterm_device_kind(platform: &str, device_id: &str, device_name: &str) -> &'static str {
    let p = platform.trim().to_ascii_lowercase();
    let id = device_id.trim().to_ascii_lowercase();
    let name = device_name.trim().to_ascii_lowercase();
    if matches!(p.as_str(), "android" | "ios" | "harmony" | "harmonyos" | "ohos")
        || id.starts_with("zterm-android")
        || id.starts_with("zterm-ios")
        || id.starts_with("zterm-harmony")
        || name.contains("android")
        || name.contains("iphone")
        || name.contains("harmony")
    {
        "mobile"
    } else if p == "web" || id.starts_with("zterm-web") {
        "web"
    } else if matches!(p.as_str(), "darwin" | "win32" | "windows" | "macos") {
        "desktop"
    } else {
        "server"
    }
}

/// Pure extractor converting ZTerm `GET /v1/directory` JSON into sorted delivery targets.
pub fn extract_delivery_targets_from_directory(dir_json: &Value) -> Vec<ZTermDeliveryTarget> {
    let devices = dir_json
        .get("directory")
        .and_then(|d| d.get("devices"))
        .or_else(|| dir_json.get("devices"))
        .and_then(Value::as_array);
    let Some(devices) = devices else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(devices.len());
    for d in devices {
        let device_id = d
            .get("deviceId")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if device_id.is_empty() {
            continue;
        }
        let display_name = d
            .get("displayName")
            .or_else(|| d.get("deviceName"))
            .or_else(|| d.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(device_id)
            .to_string();
        let platform = d
            .get("platform")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let online = d
            .get("client")
            .and_then(|c| c.get("connected"))
            .and_then(Value::as_bool)
            .or_else(|| d.get("online").and_then(Value::as_bool))
            .unwrap_or(false);
        let last_seen_at = d
            .get("client")
            .and_then(|c| c.get("lastSeenAt"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let app_version = d
            .get("appVersion")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let kind = classify_zterm_device_kind(&platform, device_id, &display_name).to_string();
        out.push(ZTermDeliveryTarget {
            device_id: device_id.to_string(),
            display_name,
            platform,
            kind,
            online,
            last_seen_at,
            app_version,
        });
    }
    // Sort: online first, then mobile before web/desktop/server, then newest lastSeenAt first.
    out.sort_by(|a, b| {
        let kind_rank = |k: &str| match k {
            "mobile" => 0u8,
            "web" => 1u8,
            "desktop" => 2u8,
            _ => 3u8,
        };
        b.online
            .cmp(&a.online)
            .then_with(|| kind_rank(&a.kind).cmp(&kind_rank(&b.kind)))
            .then_with(|| b.last_seen_at.cmp(&a.last_seen_at))
            .then_with(|| a.device_id.cmp(&b.device_id))
    });
    out
}

/// Resolves human-friendly delivery target selector (`None`, `"mobile"`, `"all"`, or comma-separated IDs/names).
pub fn resolve_mobile_delivery_target_ids(
    targets: &[ZTermDeliveryTarget],
    requested_target: Option<&str>,
) -> Vec<String> {
    let raw = requested_target.map(str::trim).unwrap_or("mobile");
    if raw.is_empty() || raw.eq_ignore_ascii_case("mobile") || raw.eq_ignore_ascii_case("phone") {
        let online_mobiles: Vec<String> = targets
            .iter()
            .filter(|t| t.kind == "mobile" && t.online)
            .map(|t| t.device_id.clone())
            .collect();
        if !online_mobiles.is_empty() {
            return online_mobiles;
        }
        // When no mobile client is online, target only the most recently seen real mobile device
        // so we do not queue duplicate copies for months-old test emulator entries.
        let mut seen_mobiles: Vec<&ZTermDeliveryTarget> = targets
            .iter()
            .filter(|t| {
                t.kind == "mobile"
                    && !t.last_seen_at.is_empty()
                    && !t.device_id.contains("relay-test")
                    && !t.device_id.contains("emu-verify")
                    && !t.device_id.contains("debug-")
            })
            .collect();
        seen_mobiles.sort_by(|a, b| b.last_seen_at.cmp(&a.last_seen_at));
        if let Some(latest) = seen_mobiles.first() {
            return vec![latest.device_id.clone()];
        }
        return vec!["all".to_string()];
    }
    if raw.eq_ignore_ascii_case("all") {
        return vec!["all".to_string()];
    }
    let mut resolved = Vec::new();
    for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(found) = targets.iter().find(|t| {
            t.device_id.eq_ignore_ascii_case(part) || t.display_name.eq_ignore_ascii_case(part)
        }) {
            if !resolved.contains(&found.device_id) {
                resolved.push(found.device_id.clone());
            }
        } else if !resolved.iter().any(|x| x.eq_ignore_ascii_case(part)) {
            resolved.push(part.to_string());
        }
    }
    if resolved.is_empty() {
        vec!["all".to_string()]
    } else {
        resolved
    }
}

async fn parse_zterm_json_response(resp: reqwest::Response, label: &str) -> Result<Value, String> {
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("{label} read body failed: {e}"))?;
    let val = serde_json::from_str::<Value>(&text)
        .unwrap_or_else(|_| json!({ "ok": status.is_success(), "status": status.as_u16(), "raw": text }));
    if !status.is_success() || val.get("ok").and_then(Value::as_bool) == Some(false) {
        let msg = val
            .get("message")
            .or_else(|| val.get("error"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("{label} failed (HTTP {})", status.as_u16()));
        return Err(msg);
    }
    Ok(val)
}

pub async fn zterm_deliver_file(
    client: &Client,
    rt: &ZTermDaemonRuntime,
    req: &ZTermDeliverRequest,
) -> Result<Value, String> {
    let url = format!("{}/api/v1/deliveries", rt.base_url);
    let resp = client
        .post(&url)
        .bearer_auth(&rt.local_token)
        .timeout(std::time::Duration::from_secs(60))
        .json(req)
        .send()
        .await
        .map_err(|e| format!("zterm deliver request failed: {e}"))?;
    parse_zterm_json_response(resp, "zterm deliver").await
}

pub async fn zterm_list_deliveries(client: &Client, rt: &ZTermDaemonRuntime) -> Result<Value, String> {
    let url = format!("{}/api/v1/deliveries", rt.base_url);
    let resp = client
        .get(&url)
        .bearer_auth(&rt.local_token)
        .timeout(std::time::Duration::from_secs(8))
        .send()
        .await
        .map_err(|e| format!("zterm deliveries list failed: {e}"))?;
    parse_zterm_json_response(resp, "zterm deliveries list").await
}

pub async fn zterm_get_delivery_status(
    client: &Client,
    rt: &ZTermDaemonRuntime,
    attachment_id: &str,
) -> Result<Value, String> {
    let id = attachment_id.trim();
    if id.is_empty() {
        return Err("attachmentId must not be empty".to_string());
    }
    let url = format!("{}/api/v1/deliveries/{}", rt.base_url, url_encode_path_seg(id));
    let resp = client
        .get(&url)
        .bearer_auth(&rt.local_token)
        .timeout(std::time::Duration::from_secs(8))
        .send()
        .await
        .map_err(|e| format!("zterm delivery status failed: {e}"))?;
    parse_zterm_json_response(resp, "zterm delivery status").await
}

pub async fn zterm_file_hub_config(client: &Client, rt: &ZTermDaemonRuntime) -> Result<Value, String> {
    let url = format!("{}/v1/file-hub/config", rt.base_url);
    let resp = client
        .get(&url)
        .bearer_auth(&rt.local_token)
        .timeout(std::time::Duration::from_secs(8))
        .send()
        .await
        .map_err(|e| format!("zterm file-hub config failed: {e}"))?;
    parse_zterm_json_response(resp, "zterm file-hub config").await
}

pub async fn zterm_file_hub_list(client: &Client, rt: &ZTermDaemonRuntime) -> Result<Value, String> {
    let url = format!("{}/v1/file-hub/items", rt.base_url);
    let resp = client
        .get(&url)
        .bearer_auth(&rt.local_token)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| format!("zterm file-hub list failed: {e}"))?;
    parse_zterm_json_response(resp, "zterm file-hub list").await
}

pub async fn zterm_file_hub_put_file(
    client: &Client,
    rt: &ZTermDaemonRuntime,
    file_path: &std::path::Path,
    file_name_override: Option<&str>,
    note: Option<&str>,
) -> Result<Value, String> {
    let meta = std::fs::metadata(file_path)
        .map_err(|e| format!("无法读取待上传文件 {}: {e}", file_path.display()))?;
    if !meta.is_file() {
        return Err(format!("目标不是普通文件：{}", file_path.display()));
    }
    let file_name = file_name_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| file_path.file_name().map(|n| n.to_string_lossy().to_string()))
        .ok_or_else(|| "无法确定文件名".to_string())?;
    let url = format!("{}/v1/file-hub/items", rt.base_url);
    let is_local = zterm_is_loopback_base_url(&rt.base_url);
    let resp = if is_local {
        let mut body = json!({
            "filePath": file_path.to_string_lossy(),
            "fileName": file_name,
        });
        if let Some(n) = note.map(str::trim).filter(|s| !s.is_empty()) {
            body["note"] = Value::String(n.to_string());
        }
        client
            .post(&url)
            .bearer_auth(&rt.local_token)
            .timeout(std::time::Duration::from_secs(120))
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("zterm file-hub put failed: {e}"))?
    } else if meta.len() > ZTERM_FILE_HUB_STREAM_THRESHOLD_BYTES {
        let bytes = std::fs::read(file_path)
            .map_err(|e| format!("读取上传文件失败 {}: {e}", file_path.display()))?;
        let mut req = client
            .post(&url)
            .bearer_auth(&rt.local_token)
            .timeout(std::time::Duration::from_secs(300))
            .header("content-type", "application/octet-stream")
            .header("x-zterm-file-name", url_encode_path_seg(&file_name))
            .header("x-zterm-total-bytes", bytes.len().to_string());
        if let Some(n) = note.map(str::trim).filter(|s| !s.is_empty()) {
            req = req.header("x-zterm-note", url_encode_path_seg(n));
        }
        req.body(bytes)
            .send()
            .await
            .map_err(|e| format!("zterm file-hub stream put failed: {e}"))?
    } else {
        let bytes = std::fs::read(file_path)
            .map_err(|e| format!("读取上传文件失败 {}: {e}", file_path.display()))?;
        let mut body = json!({
            "fileName": file_name,
            "contentBase64": ha_types::base64_encode(&bytes),
        });
        if let Some(n) = note.map(str::trim).filter(|s| !s.is_empty()) {
            body["note"] = Value::String(n.to_string());
        }
        client
            .post(&url)
            .bearer_auth(&rt.local_token)
            .timeout(std::time::Duration::from_secs(120))
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("zterm file-hub put failed: {e}"))?
    };
    parse_zterm_json_response(resp, "zterm file-hub put").await
}

pub async fn zterm_file_hub_pull(
    client: &Client,
    rt: &ZTermDaemonRuntime,
    item_id: &str,
    dest_dir: Option<&str>,
) -> Result<Value, String> {
    let id = item_id.trim();
    if id.is_empty() {
        return Err("itemId must not be empty".to_string());
    }
    let url = format!("{}/v1/file-hub/items/{}/pull", rt.base_url, url_encode_path_seg(id));
    let mut body = json!({});
    if let Some(d) = dest_dir.map(str::trim).filter(|s| !s.is_empty()) {
        body["destDir"] = Value::String(d.to_string());
    }
    let resp = client
        .post(&url)
        .bearer_auth(&rt.local_token)
        .timeout(std::time::Duration::from_secs(180))
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("zterm file-hub pull failed: {e}"))?;
    parse_zterm_json_response(resp, "zterm file-hub pull").await
}

pub async fn zterm_file_hub_delete(
    client: &Client,
    rt: &ZTermDaemonRuntime,
    item_id: &str,
) -> Result<Value, String> {
    let id = item_id.trim();
    if id.is_empty() {
        return Err("itemId must not be empty".to_string());
    }
    let url = format!("{}/v1/file-hub/items/{}", rt.base_url, url_encode_path_seg(id));
    let resp = client
        .delete(&url)
        .bearer_auth(&rt.local_token)
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| format!("zterm file-hub delete failed: {e}"))?;
    parse_zterm_json_response(resp, "zterm file-hub delete").await
}

fn url_encode_path_seg(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push_str(&format!("{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zterm_runtime_and_envelope_serialize_camel_case() {
        let rt: ZTermDaemonRuntime = serde_json::from_value(json!({
            "baseUrl": "http://127.0.0.1:3333",
            "wsUrl": "ws://127.0.0.1:3333",
            "localToken": "tok",
            "deviceId": "mac-studio",
            "daemonHostId": "mac-studio",
            "protocolVersion": 1
        }))
        .unwrap();
        assert_eq!(rt.device_id, "mac-studio");
        let env = ZTermEnvelope {
            message_id: "msg-1".into(),
            source_app_id: HUMANAGENT_APP_ID.into(),
            target_app_id: HUMANAGENT_APP_ID.into(),
            topic: "ticket.create".into(),
            content_type: "application/json".into(),
            body: json!({ "title": "Remote B1" }),
            correlation_id: None,
            delivery_mode: "durable_queue".into(),
            ttl_ms: Some(86_400_000),
        };
        let v = serde_json::to_value(&env).unwrap();
        assert_eq!(v["sourceAppId"], "humanagent");
        assert_eq!(v["deliveryMode"], "durable_queue");

        let treq = ZTermHttpTunnelRequest {
            request_id: "hreq-1".into(),
            method: "POST".into(),
            path: "/acp".into(),
            query: None,
            headers: BTreeMap::from([("content-type".into(), "application/json".into())]),
            body_utf8: Some("{\"method\":\"initialize\"}".into()),
        };
        let tv = serde_json::to_value(&treq).unwrap();
        assert_eq!(tv["requestId"], "hreq-1");
        assert_eq!(tv["bodyUtf8"], "{\"method\":\"initialize\"}");
        let parsed_req: ZTermHttpTunnelRequest = serde_json::from_value(tv).unwrap();
        assert_eq!(parsed_req, treq);

        let sub = ZTermSseTunnelSubscribe {
            stream_id: "sse-1".into(),
            path: "/acp/events".into(),
            session_id: Some("p1:explicit".into()),
            active: true,
        };
        let sv = serde_json::to_value(&sub).unwrap();
        assert_eq!(sv["streamId"], "sse-1");
        assert_eq!(sv["active"], true);

        // Regression test: daemon-lite SSE MessageRecord omits messageId inside envelope
        let inbound: ZTermInboundRecord = serde_json::from_value(json!({
            "messageId": "msg-lite-1",
            "senderDeviceId": "mac-studio",
            "envelope": {
                "sourceAppId": "browser-bridge",
                "targetAppId": "browser-bridge",
                "topic": "browser.op.req.v1",
                "contentType": "application/json",
                "body": { "op": "open" },
                "deliveryMode": "fail_fast"
            }
        }))
        .unwrap();
        assert_eq!(inbound.message_id, "msg-lite-1");
        assert_eq!(inbound.sender_device_id, "mac-studio");
        assert_eq!(inbound.envelope.topic, "browser.op.req.v1");
    }

    #[test]
    fn zterm_runtime_path_isolates_custom_data_root_from_host_home_daemon() {
        let dir = std::env::temp_dir().join(format!(
            "ha-zterm-scope-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let fake_home = dir.join("host-home");
        let host_ha_root = fake_home.join(".humanagent");
        let host_zterm_dir = fake_home.join(".zterm");
        let isolated_e2e_root = dir.join("isolated-e2e-data");
        std::fs::create_dir_all(&host_ha_root).unwrap();
        std::fs::create_dir_all(&host_zterm_dir).unwrap();
        std::fs::create_dir_all(&isolated_e2e_root).unwrap();
        let host_daemon_file = host_zterm_dir.join("daemon-runtime.json");
        std::fs::write(&host_daemon_file, "{}").unwrap();

        assert_eq!(
            resolve_zterm_runtime_path_with_env(Some(&host_ha_root), None, Some(&fake_home)),
            Some(host_daemon_file)
        );
        assert_eq!(
            resolve_zterm_runtime_path_with_env(Some(&isolated_e2e_root), None, Some(&fake_home)),
            None
        );
        assert_eq!(
            resolve_zterm_runtime_path_with_env(
                Some(&host_ha_root),
                Some("disabled"),
                Some(&fake_home),
            ),
            None
        );

        let scoped_file = isolated_e2e_root.join("zterm-daemon-runtime.json");
        std::fs::write(&scoped_file, "{}").unwrap();
        assert_eq!(
            resolve_zterm_runtime_path_with_env(Some(&isolated_e2e_root), None, Some(&fake_home)),
            Some(scoped_file)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extract_and_resolve_delivery_targets_prioritizes_online_then_latest_mobile() {
        let dir = json!({
            "directory": {
                "devices": [
                    {
                        "deviceId": "mac-studio",
                        "deviceName": "Mac Studio",
                        "platform": "darwin",
                        "appVersion": "0.1.6",
                        "client": { "connected": false, "lastSeenAt": "" }
                    },
                    {
                        "deviceId": "zterm-android-old",
                        "deviceName": "ZTerm Android",
                        "platform": "android",
                        "appVersion": "0.1.5",
                        "client": { "connected": false, "lastSeenAt": "2026-11-01T12:00:00Z" }
                    },
                    {
                        "deviceId": "zterm-android-live",
                        "deviceName": "OnePlus 15T",
                        "platform": "android",
                        "appVersion": "0.1.6",
                        "client": { "connected": true, "lastSeenAt": "2026-12-19T07:00:00Z" }
                    },
                    {
                        "deviceId": "zterm-web-1",
                        "deviceName": "ZTerm Client",
                        "platform": "web",
                        "appVersion": "0.1.6",
                        "client": { "connected": false, "lastSeenAt": "2026-12-19T06:00:00Z" }
                    }
                ]
            }
        });
        let targets = extract_delivery_targets_from_directory(&dir);
        assert_eq!(targets[0].device_id, "zterm-android-live");
        assert_eq!(targets[0].kind, "mobile");
        assert!(targets[0].online);
        assert_eq!(resolve_mobile_delivery_target_ids(&targets, None), vec!["zterm-android-live"]);
        assert_eq!(resolve_mobile_delivery_target_ids(&targets, Some("mobile")), vec!["zterm-android-live"]);
        assert_eq!(resolve_mobile_delivery_target_ids(&targets, Some("all")), vec!["all"]);
        assert_eq!(resolve_mobile_delivery_target_ids(&targets, Some("OnePlus 15T")), vec!["zterm-android-live"]);

        // Offline fallback picks only the single most recently seen real mobile device.
        let offline_only: Vec<ZTermDeliveryTarget> = targets
            .into_iter()
            .filter(|t| t.device_id != "zterm-android-live")
            .collect();
        assert_eq!(resolve_mobile_delivery_target_ids(&offline_only, Some("mobile")), vec!["zterm-android-old"]);
        assert_eq!(resolve_mobile_delivery_target_ids(&[], Some("mobile")), vec!["all"]);
        assert!(zterm_is_loopback_base_url("http://127.0.0.1:3333"));
        assert!(!zterm_is_loopback_base_url("http://192.168.0.13:3333"));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ZTermTopicHandler {
    Notification,
    Receipt,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ZTermTopicAction {
    ClusterEnvelope,
    TicketDispatch,
    TicketReport,
    QqbotSend,
    QqbotInbound,
    ProviderError,
    WorkspaceSync,
    TicketCreate,
    TicketResolved,
    TicketRejected,
    CommSend,
    HttpTunnelReq,
    HttpTunnelResp,
    SseSubscribe,
    SseEvent,
}

#[derive(Clone, Copy)]
pub struct ZTermTopicRouteRow {
    pub topic: &'static str,
    pub guard: &'static str,
    pub handler: ZTermTopicHandler,
    pub action: ZTermTopicAction,
}

pub const fn zterm_topic(
    topic: &'static str,
    guard: &'static str,
    action: ZTermTopicAction,
) -> ZTermTopicRouteRow {
    ZTermTopicRouteRow {
        topic,
        guard,
        handler: ZTermTopicHandler::Notification,
        action,
    }
}

pub const fn zterm_receipt_topic(
    topic: &'static str,
    guard: &'static str,
    action: ZTermTopicAction,
) -> ZTermTopicRouteRow {
    ZTermTopicRouteRow {
        topic,
        guard,
        handler: ZTermTopicHandler::Receipt,
        action,
    }
}

// @table:routes protocol=zterm_envelope module=zterm_bridge_op
pub static ZTERM_TOPIC_ROUTE_TABLE: &[ZTermTopicRouteRow] = &[
    zterm_topic(
        crate::cluster_op::CLUSTER_PROTOCOL_VERSION,
        "zterm_cluster_lease_fence",
        ZTermTopicAction::ClusterEnvelope,
    ),
    zterm_receipt_topic(
        crate::cluster_op::CLUSTER_TICKET_DISPATCH_PROTOCOL,
        "zterm_cluster_lease_fence",
        ZTermTopicAction::TicketDispatch,
    ),
    zterm_receipt_topic(
        crate::cluster_op::CLUSTER_TICKET_REPORT_PROTOCOL,
        "zterm_cluster_lease_fence",
        ZTermTopicAction::TicketReport,
    ),
    zterm_topic("qqbot.send", "zterm_authenticated_peer", ZTermTopicAction::QqbotSend),
    zterm_topic("qqbot.inbound", "zterm_authenticated_peer", ZTermTopicAction::QqbotInbound),
    zterm_topic("provider.error", "zterm_authenticated_peer", ZTermTopicAction::ProviderError),
    zterm_topic("workspace.sync", "zterm_authenticated_peer", ZTermTopicAction::WorkspaceSync),
    zterm_receipt_topic("ticket.create", "zterm_project_scope_gate", ZTermTopicAction::TicketCreate),
    zterm_receipt_topic("ticket.resolved", "zterm_origin_ticket_gate", ZTermTopicAction::TicketResolved),
    zterm_receipt_topic("ticket.rejected", "zterm_origin_ticket_gate", ZTermTopicAction::TicketRejected),
    zterm_topic("comm.send", "zterm_explicit_target_coercion", ZTermTopicAction::CommSend),
    zterm_topic("remote.ask_ceo", "zterm_explicit_target_coercion", ZTermTopicAction::CommSend),
    zterm_topic(ZTERM_HTTP_REQ_TOPIC, "zterm_local_bearer_tunnel", ZTermTopicAction::HttpTunnelReq),
    zterm_topic(ZTERM_HTTP_RESP_TOPIC, "zterm_local_bearer_tunnel", ZTermTopicAction::HttpTunnelResp),
    zterm_topic(ZTERM_SSE_SUB_TOPIC, "zterm_local_bearer_tunnel", ZTermTopicAction::SseSubscribe),
    zterm_topic(ZTERM_SSE_EVENT_TOPIC, "zterm_local_bearer_tunnel", ZTermTopicAction::SseEvent),
];

pub fn lookup_zterm_topic_route(topic: &str) -> Option<&'static ZTermTopicRouteRow> {
    appsdk_table_engine::find_rule(ZTERM_TOPIC_ROUTE_TABLE, |r| r.topic == topic)
        .expect("ZTERM_TOPIC_ROUTE_TABLE must be conflict-free")
}











