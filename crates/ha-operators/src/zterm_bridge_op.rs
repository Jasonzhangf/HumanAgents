use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use pipeline_runtime::operators::parse_gate;

pub const HUMANAGENT_APP_ID: &str = "humanagent";
pub const ZTERM_HTTP_REQ_TOPIC: &str = "ha.http.proxy.req.v1";
pub const ZTERM_HTTP_RESP_TOPIC: &str = "ha.http.proxy.resp.v1";
pub const ZTERM_SSE_SUB_TOPIC: &str = "ha.sse.proxy.sub.v1";
pub const ZTERM_SSE_EVENT_TOPIC: &str = "ha.sse.proxy.event.v1";
pub const ZTERM_UDP_OFFER_TOPIC: &str = "ha.udp.punch.offer.v1";
pub const ZTERM_UDP_ANSWER_TOPIC: &str = "ha.udp.punch.answer.v1";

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
    if let Some(custom) = parse_gate::first_non_empty(&[explicit_env_file.as_deref()]) {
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

async fn zterm_send_authed_json<T: serde::de::DeserializeOwned>(
    req: reqwest::RequestBuilder,
    token: &str,
    timeout_secs: u64,
    req_label: &str,
    parse_label: &str,
) -> Result<T, String> {
    req.bearer_auth(token)
        .timeout(std::time::Duration::from_secs(timeout_secs))
        .send()
        .await
        .map_err(|e| format!("{req_label}: {e}"))?
        .json::<T>()
        .await
        .map_err(|e| format!("{parse_label}: {e}"))
}

pub async fn zterm_health(client: &Client, rt: &ZTermDaemonRuntime) -> Result<Value, String> {
    zterm_send_authed_json(
        client.get(format!("{}/v1/health", rt.base_url)),
        &rt.local_token,
        4,
        "zterm health request failed",
        "zterm health parse failed",
    )
    .await
}

pub async fn zterm_auth_status(client: &Client, rt: &ZTermDaemonRuntime) -> Result<Value, String> {
    zterm_send_authed_json(
        client.get(format!("{}/v1/auth/status", rt.base_url)),
        &rt.local_token,
        4,
        "zterm auth status failed",
        "zterm auth status parse failed",
    )
    .await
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
    if let Some(r) = parse_gate::first_non_empty(&[relay_base_url.as_deref()]) {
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
    zterm_send_authed_json(
        client.post(format!("{}/v1/auth/logout", rt.base_url)),
        &rt.local_token,
        5,
        "zterm logout failed",
        "zterm logout parse failed",
    )
    .await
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
    let resp = client
        .post(&url)
        .bearer_auth(&rt.local_token)
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
        .map_err(|e| format!("zterm consume failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("zterm consume failed: HTTP {}", resp.status()));
    }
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
    ha_types::text_match::is_loopback_base_url(base_url)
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

async fn zterm_checked_request(
    req: reqwest::RequestBuilder,
    token: &str,
    timeout_secs: u64,
    req_err_prefix: &str,
    parse_label: &str,
) -> Result<Value, String> {
    let resp = req
        .bearer_auth(token)
        .timeout(std::time::Duration::from_secs(timeout_secs))
        .send()
        .await
        .map_err(|e| format!("{req_err_prefix}: {e}"))?;
    parse_zterm_json_response(resp, parse_label).await
}

pub async fn zterm_deliver_file(
    client: &Client,
    rt: &ZTermDaemonRuntime,
    req: &ZTermDeliverRequest,
) -> Result<Value, String> {
    zterm_checked_request(
        client.post(format!("{}/api/v1/deliveries", rt.base_url)).json(req),
        &rt.local_token,
        60,
        "zterm deliver request failed",
        "zterm deliver",
    )
    .await
}

pub async fn zterm_list_deliveries(client: &Client, rt: &ZTermDaemonRuntime) -> Result<Value, String> {
    zterm_checked_request(
        client.get(format!("{}/api/v1/deliveries", rt.base_url)),
        &rt.local_token,
        8,
        "zterm deliveries list failed",
        "zterm deliveries list",
    )
    .await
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
    zterm_checked_request(
        client.get(url),
        &rt.local_token,
        8,
        "zterm delivery status failed",
        "zterm delivery status",
    )
    .await
}

pub async fn zterm_file_hub_config(client: &Client, rt: &ZTermDaemonRuntime) -> Result<Value, String> {
    zterm_checked_request(
        client.get(format!("{}/v1/file-hub/config", rt.base_url)),
        &rt.local_token,
        8,
        "zterm file-hub config failed",
        "zterm file-hub config",
    )
    .await
}

pub async fn zterm_file_hub_list(client: &Client, rt: &ZTermDaemonRuntime) -> Result<Value, String> {
    zterm_checked_request(
        client.get(format!("{}/v1/file-hub/items", rt.base_url)),
        &rt.local_token,
        10,
        "zterm file-hub list failed",
        "zterm file-hub list",
    )
    .await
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
        if let Some(n) = parse_gate::first_non_empty(&[note.as_deref()]) {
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
        if let Some(n) = parse_gate::first_non_empty(&[note.as_deref()]) {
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
        if let Some(n) = parse_gate::first_non_empty(&[note.as_deref()]) {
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
    if let Some(d) = parse_gate::first_non_empty(&[dest_dir.as_deref()]) {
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
    UdpPunchOffer,
    UdpPunchAnswer,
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

// @table:protocols protocol=zterm_envelope module=zterm_bridge_op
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
    zterm_topic(ZTERM_UDP_OFFER_TOPIC, "zterm_udp_punch_signaling", ZTermTopicAction::UdpPunchOffer),
    zterm_topic(ZTERM_UDP_ANSWER_TOPIC, "zterm_udp_punch_signaling", ZTermTopicAction::UdpPunchAnswer),
];

pub fn lookup_zterm_topic_route(topic: &str) -> Option<&'static ZTermTopicRouteRow> {
    appsdk_table_engine::find_rule(ZTERM_TOPIC_ROUTE_TABLE, |r| r.topic == topic)
        .expect("ZTERM_TOPIC_ROUTE_TABLE must be conflict-free")
}

pub use crate::zterm_shell_wrap_policy_op::{
    select_zterm_exec_route, ZTermCommandShape, ZTermCommandWrapMode, ZTermExecMode,
    ZTermExecRouteRow, ZTermShellKind, ZTermShellWrapPolicyRow, ZTERM_EXEC_ROUTE_TABLE,
    ZTERM_SHELL_WRAP_POLICY_TABLE,
};

pub fn detect_zterm_shell_kind(raw_device_name: Option<&str>, platform: Option<&str>) -> ZTermShellKind {
    if let Some(name) = raw_device_name {
        let lower = name.to_ascii_lowercase();
        let has_ps_segment = lower
            .split('|')
            .map(str::trim)
            .any(|seg| seg == "powershell");
        if has_ps_segment {
            return ZTermShellKind::PowerShell;
        }
    }
    if let Some(plat) = platform {
        let lower = plat.trim().to_ascii_lowercase();
        if lower == "win32" || lower == "windows" {
            return ZTermShellKind::PowerShell;
        }
    }
    ZTermShellKind::Posix
}

pub fn classify_zterm_command_shape(command: &str) -> ZTermCommandShape {
    if command.contains('\n') || command.contains('\r') || command.contains("<<") {
        return ZTermCommandShape::MultilineOrComment;
    }
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for ch in command.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '\'' => in_single = true,
            '"' => in_double = true,
            '#' => return ZTermCommandShape::MultilineOrComment,
            _ => {}
        }
    }
    ZTermCommandShape::SimpleSingleLine
}

pub fn wrap_zterm_exec_command(command: &str, shell: ZTermShellKind) -> Result<String, String> {
    let shape = classify_zterm_command_shape(command);
    let row = appsdk_table_engine::find_rule(ZTERM_SHELL_WRAP_POLICY_TABLE, |r| {
        r.shell == shell && r.shape == shape
    })
    .map_err(|code| format!("ZTERM_SHELL_WRAP_POLICY_TABLE 规则冲突：{code}"))?
    .ok_or_else(|| "ZTERM_SHELL_WRAP_POLICY_TABLE 无匹配规则（TABLE_NO_MATCH）。".to_string())?;
    match row.wrap_mode {
        ZTermCommandWrapMode::PassRaw => Ok(command.to_string()),
        ZTermCommandWrapMode::EvalBase64Posix => Ok(format!(
            "eval \"$(printf '%s' '{}' | base64 -d)\"",
            ha_types::base64_encode(command.as_bytes())
        )),
        ZTermCommandWrapMode::InvokeBase64PowerShell => Ok(format!(
            "$__zt=[System.Text.Encoding]::UTF8.GetString([System.Convert]::FromBase64String('{}')); Invoke-Expression $__zt",
            ha_types::base64_encode(command.as_bytes())
        )),
    }
}

pub struct ZTermExecCliRequest<'a> {
    pub device: &'a str,
    pub command: &'a str,
    pub shell_kind: ZTermShellKind,
    pub session: Option<&'a str>,
    pub cwd: Option<&'a str>,
    pub ttl: Option<&'a str>,
    pub timeout_ms: u64,
    pub json_output: bool,
}

pub fn build_zterm_exec_args(req: &ZTermExecCliRequest<'_>) -> Result<Vec<String>, String> {
    let device = req.device.trim();
    if device.is_empty() {
        return Err("zterm exec requires non-empty `device`".to_string());
    }
    let wrapped = wrap_zterm_exec_command(req.command, req.shell_kind)?;
    let mut args = vec![
        "exec".to_string(),
        "--device".to_string(),
        device.to_string(),
        "--timeout".to_string(),
        req.timeout_ms.max(1_000).to_string(),
    ];
    if let Some(session) = parse_gate::first_non_empty(&[req.session.as_deref()]) {
        args.push("--session".to_string());
        args.push(session.to_string());
    }
    if let Some(cwd) = parse_gate::first_non_empty(&[req.cwd.as_deref()]) {
        args.push("--cwd".to_string());
        args.push(cwd.to_string());
    }
    if let Some(ttl) = parse_gate::first_non_empty(&[req.ttl.as_deref()]) {
        args.push("--ttl".to_string());
        args.push(ttl.to_string());
    }
    if req.json_output {
        args.push("--json".to_string());
    }
    args.push("--".to_string());
    args.push(wrapped);
    Ok(args)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZTermExecParsedOutput {
    pub ok: bool,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub stdout: String,
    pub stderr: String,
    pub device: Option<String>,
    pub device_id: Option<String>,
    pub session: Option<String>,
    pub cwd: Option<String>,
    pub message: Option<String>,
    pub parsed_json: bool,
}

fn parse_last_json_object(raw: &str) -> Option<Value> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        if val.is_object() {
            return Some(val);
        }
    }
    for (idx, ch) in trimmed.char_indices().rev() {
        if ch == '{' {
            if let Ok(val) = serde_json::from_str::<Value>(&trimmed[idx..]) {
                if val.is_object() {
                    return Some(val);
                }
            }
        }
    }
    None
}

pub fn parse_zterm_exec_json_output(
    raw_stdout: &str,
    raw_stderr: &str,
    process_exit_code: Option<i32>,
) -> ZTermExecParsedOutput {
    if let Some(val) = parse_last_json_object(raw_stdout) {
        let has_receipt_key = val.get("exitCode").is_some()
            || val.get("ok").is_some()
            || val.get("stdout").is_some();
        if has_receipt_key {
            let exit_code = val
                .get("exitCode")
                .and_then(Value::as_i64)
                .map(|c| c as i32)
                .or(process_exit_code);
            let timed_out = val
                .get("timedOut")
                .and_then(Value::as_bool)
                .unwrap_or(exit_code == Some(124));
            let ok = val
                .get("ok")
                .and_then(Value::as_bool)
                .unwrap_or(exit_code == Some(0));
            let stdout = val
                .get("stdout")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let message = val
                .get("message")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let json_stderr = val
                .get("stderr")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let mut stderr_parts: Vec<String> = Vec::new();
            if let Some(s) = json_stderr {
                stderr_parts.push(s);
            }
            if let Some(ref m) = message {
                if !stderr_parts.iter().any(|p| p == m) {
                    stderr_parts.push(m.clone());
                }
            }
            let raw_err_trim = raw_stderr.trim();
            if !raw_err_trim.is_empty() && !stderr_parts.iter().any(|p| p == raw_err_trim) {
                stderr_parts.push(raw_err_trim.to_string());
            }
            return ZTermExecParsedOutput {
                ok,
                exit_code,
                timed_out,
                stdout,
                stderr: stderr_parts.join("\n"),
                device: val.get("device").and_then(Value::as_str).map(ToString::to_string),
                device_id: val.get("deviceId").and_then(Value::as_str).map(ToString::to_string),
                session: val.get("session").and_then(Value::as_str).map(ToString::to_string),
                cwd: val.get("cwd").and_then(Value::as_str).map(ToString::to_string),
                message,
                parsed_json: true,
            };
        }
    }
    let timed_out = process_exit_code == Some(124);
    let ok = process_exit_code == Some(0);
    ZTermExecParsedOutput {
        ok,
        exit_code: process_exit_code,
        timed_out,
        stdout: raw_stdout.to_string(),
        stderr: raw_stderr.to_string(),
        device: None,
        device_id: None,
        session: None,
        cwd: None,
        message: None,
        parsed_json: false,
    }
}

fn is_executable_file(path: &std::path::Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        return std::fs::metadata(path)
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false);
    }
    #[cfg(not(unix))]
    {
        true
    }
}

pub fn resolve_zterm_cli_bin_with_env(
    env_bin: Option<&str>,
    path_env: Option<&str>,
    home: Option<&str>,
) -> PathBuf {
    if let Some(raw) = parse_gate::first_non_empty(&[env_bin.as_deref()]) {
        let candidate = PathBuf::from(raw);
        if is_executable_file(&candidate) {
            return candidate;
        }
    }
    if let Some(paths) = path_env {
        for dir in std::env::split_paths(paths) {
            let candidate = dir.join("zterm");
            if is_executable_file(&candidate) {
                return candidate;
            }
        }
    }
    for fixed in ["/opt/homebrew/bin/zterm", "/usr/local/bin/zterm"] {
        let candidate = PathBuf::from(fixed);
        if is_executable_file(&candidate) {
            return candidate;
        }
    }
    if let Some(h) = parse_gate::first_non_empty(&[home.as_deref()]) {
        let candidate = PathBuf::from(h).join(".local").join("bin").join("zterm");
        if is_executable_file(&candidate) {
            return candidate;
        }
    }
    PathBuf::from("zterm")
}

pub fn resolve_zterm_cli_bin() -> PathBuf {
    let env_bin = std::env::var("ZTERM_BIN").ok();
    let path_env = std::env::var("PATH").ok();
    let home = std::env::var("HOME").ok();
    resolve_zterm_cli_bin_with_env(env_bin.as_deref(), path_env.as_deref(), home.as_deref())
}

pub fn check_zterm_cli_auth_ready_in_config_json(raw: &str) -> bool {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return false;
    };
    let cli = val.get("zterm").and_then(|z| z.get("cli"));
    let has_token = cli
        .and_then(|c| c.get("auth"))
        .and_then(|a| a.get("accessToken"))
        .and_then(Value::as_str)
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    let has_relay = cli
        .and_then(|c| c.get("server"))
        .and_then(|s| s.get("relayBaseUrl"))
        .and_then(Value::as_str)
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    has_token && has_relay
}

pub fn check_zterm_cli_auth_ready(home: Option<&str>) -> bool {
    let home_dir = home
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from));
    let Some(base) = home_dir else {
        return false;
    };
    let cfg_path = base.join(".zterm").join("config.json");
    let Ok(raw) = std::fs::read_to_string(cfg_path) else {
        return false;
    };
    check_zterm_cli_auth_ready_in_config_json(&raw)
}

pub fn is_zterm_cli_binary_available(path: &std::path::Path) -> bool {
    is_executable_file(path)
}

/// Parses existing ZTerm CLI Relay credentials from `~/.zterm/config.json` so `humanagent-rs`
/// can automatically open a public Relay `/ws/host` uplink without asking the user to log in twice.
pub fn parse_zterm_cli_relay_auth_from_config_json(raw: &str) -> Option<StandaloneZTermAuth> {
    let val = serde_json::from_str::<Value>(raw).ok()?;
    let cli = val.get("zterm").and_then(|z| z.get("cli"))?;
    let auth = cli.get("auth")?;
    let access_token = auth
        .get("accessToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains(['\r', '\n']))?
        .to_string();
    let user_obj = auth.get("user");
    let user_id = user_obj
        .and_then(|u| u.get("id"))
        .or_else(|| auth.get("userId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("zterm-cli")
        .to_string();
    let username = user_obj
        .and_then(|u| u.get("username"))
        .or_else(|| auth.get("username"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&user_id)
        .to_string();
    let relay_raw = cli
        .get("server")
        .and_then(|s| s.get("relayBaseUrl"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(ZTERM_DEFAULT_RELAY_URL);
    let relay_base_url = normalize_zterm_relay_base_url(relay_raw).ok()?;
    Some(StandaloneZTermAuth {
        relay_base_url,
        access_token,
        user_id,
        username,
        device_id: None,
        device_name: None,
        ws: None,
        updated_at: None,
    })
}

pub fn load_zterm_cli_relay_auth(home: Option<&str>) -> Option<StandaloneZTermAuth> {
    let home_dir = home
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))?;
    let raw = std::fs::read_to_string(home_dir.join(".zterm").join("config.json")).ok()?;
    parse_zterm_cli_relay_auth_from_config_json(&raw)
}

fn percent_encode_query_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        let safe = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if safe {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Converts a ZTerm Relay HTTP(S) base URL into a WebSocket endpoint URL (`ws://` / `wss://`).
pub fn build_zterm_relay_ws_url(
    relay_base_url: &str,
    ws_path: &str,
    query_pairs: &[(&str, &str)],
) -> Result<String, String> {
    let norm = normalize_zterm_relay_base_url(relay_base_url)?;
    let ws_base = if let Some(rest) = norm.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = norm.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        return Err(format!("unsupported relay base scheme: {norm}"));
    };
    let clean_base = ws_base.trim_end_matches('/');
    let clean_path = ws_path.trim_start_matches('/');
    let mut url = format!("{clean_base}/{clean_path}");
    if !query_pairs.is_empty() {
        let encoded: Vec<String> = query_pairs
            .iter()
            .filter(|(k, v)| !k.trim().is_empty() && !v.is_empty())
            .map(|(k, v)| {
                format!(
                    "{}={}",
                    percent_encode_query_component(k),
                    percent_encode_query_component(v)
                )
            })
            .collect();
        if !encoded.is_empty() {
            url.push('?');
            url.push_str(&encoded.join("&"));
        }
    }
    Ok(url)
}

// ============================================================================
// Pure-Rust Standalone ZTerm Relay Client (Android / daemon-less hosts)
// ============================================================================

pub const ZTERM_STANDALONE_AUTH_FILENAME: &str = "zterm-standalone-auth.json";
pub const ZTERM_DEFAULT_RELAY_URL: &str = "https://relay.codewhisper.cc:18443/relay";
pub const ZTERM_PEER_EXEC_MAX_OUTPUT_BYTES: usize = 256 * 1024;
pub const ZTERM_DEFAULT_PEER_HTTP_PORT: u64 = 10086;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StandaloneZTermWsUrls {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub devices: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
}

/// Persisted standalone ZTerm Account Center credentials (`<data_root>/zterm-standalone-auth.json`,
/// mode `0600` on Unix/Android). `Debug` redacts `access_token`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StandaloneZTermAuth {
    pub relay_base_url: String,
    pub access_token: String,
    pub user_id: String,
    pub username: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ws: Option<StandaloneZTermWsUrls>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

impl std::fmt::Debug for StandaloneZTermAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StandaloneZTermAuth")
            .field("relay_base_url", &self.relay_base_url)
            .field(
                "access_token",
                &if self.access_token.is_empty() {
                    ""
                } else {
                    "[REDACTED]"
                },
            )
            .field("user_id", &self.user_id)
            .field("username", &self.username)
            .field("device_id", &self.device_id)
            .field("device_name", &self.device_name)
            .field("ws", &self.ws)
            .field("updated_at", &self.updated_at)
            .finish()
    }
}

impl StandaloneZTermAuth {
    /// Safe JSON projection excluding `accessToken`.
    pub fn redacted_view(&self) -> Value {
        json!({
            "relayBaseUrl": self.relay_base_url,
            "loggedIn": !self.access_token.trim().is_empty(),
            "hasAccessToken": !self.access_token.trim().is_empty(),
            "userId": self.user_id,
            "username": self.username,
            "user": {
                "id": self.user_id,
                "username": self.username,
            },
            "deviceId": self.device_id,
            "deviceName": self.device_name,
            "ws": self.ws,
            "updatedAt": self.updated_at,
        })
    }
}

/// Result returned by `relay_auth_login`. `access_token` is retained in memory for immediate
/// persistence, but skipped during serialization and redacted in `Debug`.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZTermRelayAuthResult {
    pub relay_base_url: String,
    #[serde(default, skip_serializing)]
    pub access_token: String,
    pub has_access_token: bool,
    pub user: Value,
    pub directory: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ws: Option<StandaloneZTermWsUrls>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<Value>,
}

impl std::fmt::Debug for ZTermRelayAuthResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ZTermRelayAuthResult")
            .field("relay_base_url", &self.relay_base_url)
            .field(
                "access_token",
                &if self.access_token.is_empty() {
                    ""
                } else {
                    "[REDACTED]"
                },
            )
            .field("has_access_token", &self.has_access_token)
            .field("user", &self.user)
            .field("directory", &self.directory)
            .field("ws", &self.ws)
            .field("turn", &self.turn)
            .finish()
    }
}

pub fn standalone_zterm_auth_path(data_root: &std::path::Path) -> PathBuf {
    data_root.join(ZTERM_STANDALONE_AUTH_FILENAME)
}

pub fn load_standalone_zterm_auth(data_root: &std::path::Path) -> Option<StandaloneZTermAuth> {
    let path = standalone_zterm_auth_path(data_root);
    let raw = std::fs::read_to_string(path).ok()?;
    let mut auth: StandaloneZTermAuth = serde_json::from_str(&raw).ok()?;
    auth.relay_base_url = normalize_zterm_relay_base_url(&auth.relay_base_url).ok()?;
    if auth.access_token.trim().is_empty()
        || auth.access_token.contains(['\r', '\n'])
        || auth.user_id.trim().is_empty()
    {
        return None;
    }
    Some(auth)
}

pub fn save_standalone_zterm_auth(
    data_root: &std::path::Path,
    auth: &StandaloneZTermAuth,
) -> Result<(), String> {
    let normalized_url = normalize_zterm_relay_base_url(&auth.relay_base_url)?;
    if auth.access_token.trim().is_empty() || auth.access_token.contains(['\r', '\n']) {
        return Err("standalone ZTerm auth requires a valid accessToken".to_string());
    }
    if auth.user_id.trim().is_empty() {
        return Err("standalone ZTerm auth requires non-empty userId".to_string());
    }
    let mut to_save = auth.clone();
    to_save.relay_base_url = normalized_url;
    let body = serde_json::to_string_pretty(&to_save)
        .map_err(|e| format!("failed to serialize standalone ZTerm auth: {e}"))?;
    let path = standalone_zterm_auth_path(data_root);
    ha_types::atomic_write_bytes_with_mode(&path, body.as_bytes(), Some(0o600))
        .map_err(|e| format!("failed to persist {}: {e}", path.display()))
}

pub fn delete_standalone_zterm_auth(data_root: &std::path::Path) -> Result<bool, String> {
    let path = standalone_zterm_auth_path(data_root);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(format!("failed to remove {}: {err}", path.display())),
    }
}

/// Normalizes and validates an HTTP/HTTPS ZTerm Relay or Peer base URL.
pub fn normalize_zterm_relay_base_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("ZTerm Relay URL must not be empty".to_string());
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("ZTerm Relay URL must not contain whitespace or control characters".to_string());
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|e| format!("invalid ZTerm Relay URL `{trimmed}`: {e}"))?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(format!(
                "unsupported ZTerm Relay URL scheme `{other}` (expected http or https)"
            ));
        }
    }
    if parsed.host_str().is_none_or(|h| h.trim().is_empty()) {
        return Err("ZTerm Relay URL must include a host".to_string());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("ZTerm Relay URL must not embed user credentials".to_string());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("ZTerm Relay URL must not include query or fragment".to_string());
    }
    Ok(parsed.as_str().trim_end_matches('/').to_string())
}

fn validate_bearer_token(access_token: &str) -> Result<&str, String> {
    let trimmed = access_token.trim();
    if trimmed.is_empty() || trimmed.contains(['\r', '\n']) {
        return Err("missing valid ZTerm Bearer access token".to_string());
    }
    Ok(trimmed)
}

fn extract_ws_urls(val: Option<&Value>) -> Option<StandaloneZTermWsUrls> {
    let obj = val?.as_object()?;
    let pick = |k: &str| {
        obj.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    };
    let ws = StandaloneZTermWsUrls {
        devices: pick("devices"),
        host: pick("host"),
        client: pick("client"),
    };
    if ws.devices.is_some() || ws.host.is_some() || ws.client.is_some() {
        Some(ws)
    } else {
        None
    }
}

fn format_relay_http_error(stage: &str, status: reqwest::StatusCode, body: &str) -> String {
    let parsed_msg = serde_json::from_str::<Value>(body).ok().and_then(|v| {
        v.get("message")
            .or_else(|| v.get("error").and_then(Value::as_str).map(|_| &v["error"]))
            .or_else(|| v.get("error").and_then(|e| e.get("message")))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    });
    match status.as_u16() {
        401 | 403 => parsed_msg
            .map(|m| format!("zterm relay {stage} auth failed (HTTP {}): {m}", status.as_u16()))
            .unwrap_or_else(|| format!("zterm relay {stage} auth failed (HTTP {})", status.as_u16())),
        _ => parsed_msg
            .map(|m| format!("zterm relay {stage} failed (HTTP {}): {m}", status.as_u16()))
            .unwrap_or_else(|| format!("zterm relay {stage} failed (HTTP {})", status.as_u16())),
    }
}

/// Logs in against ZTerm Account Center (`POST /api/auth/login`).
pub async fn relay_auth_login(
    client: &Client,
    relay_base_url: &str,
    username: &str,
    password: &str,
) -> Result<ZTermRelayAuthResult, String> {
    let base = normalize_zterm_relay_base_url(relay_base_url)?;
    let user_trimmed = username.trim();
    if user_trimmed.is_empty() {
        return Err("ZTerm login requires non-empty username".to_string());
    }
    if password.is_empty() {
        return Err("ZTerm login requires non-empty password".to_string());
    }
    let url = format!("{base}/api/auth/login");
    let resp = client
        .post(&url)
        .header("accept", "application/json")
        .timeout(std::time::Duration::from_secs(15))
        .json(&json!({
            "username": user_trimmed,
            "password": password,
        }))
        .send()
        .await
        .map_err(|e| format!("zterm relay login network failure: {e}"))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("zterm relay login read body failed: {e}"))?;
    if !status.is_success() {
        return Err(format_relay_http_error("login", status, &text));
    }
    let val: Value = serde_json::from_str(&text)
        .map_err(|e| format!("zterm relay login returned invalid JSON: {e}"))?;
    let access_token = val
        .get("accessToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains(['\r', '\n']))
        .ok_or_else(|| "zterm relay login response missing valid accessToken".to_string())?
        .to_string();
    let user = val
        .get("user")
        .cloned()
        .filter(Value::is_object)
        .ok_or_else(|| "zterm relay login response missing user object".to_string())?;
    let directory = val
        .get("directory")
        .cloned()
        .unwrap_or_else(|| json!({ "schemaVersion": 1, "devices": [] }));
    let ws = extract_ws_urls(val.get("ws"));
    let turn = val.get("turn").cloned().filter(|v| !v.is_null());
    Ok(ZTermRelayAuthResult {
        relay_base_url: base,
        has_access_token: true,
        access_token,
        user,
        directory,
        ws,
        turn,
    })
}

/// Validates the current Bearer session against ZTerm Account Center (`GET /api/auth/me`).
pub async fn relay_auth_me(
    client: &Client,
    relay_base_url: &str,
    access_token: &str,
) -> Result<Value, String> {
    let base = normalize_zterm_relay_base_url(relay_base_url)?;
    let token = validate_bearer_token(access_token)?;
    let url = format!("{base}/api/auth/me");
    let resp = client
        .get(&url)
        .header("accept", "application/json")
        .bearer_auth(token)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| format!("zterm relay me network failure: {e}"))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("zterm relay me read body failed: {e}"))?;
    if !status.is_success() {
        return Err(format_relay_http_error("me", status, &text));
    }
    let val: Value = serde_json::from_str(&text)
        .map_err(|e| format!("zterm relay me returned invalid JSON: {e}"))?;
    Ok(val)
}

/// Optional token refresh (`POST /api/auth/refresh`). Returns `Ok(None)` when unsupported (`404`/`405`/`501`).
pub async fn relay_auth_refresh(
    client: &Client,
    relay_base_url: &str,
    access_token: &str,
) -> Result<Option<String>, String> {
    let base = normalize_zterm_relay_base_url(relay_base_url)?;
    let token = validate_bearer_token(access_token)?;
    let url = format!("{base}/api/auth/refresh");
    let resp = client
        .post(&url)
        .header("accept", "application/json")
        .bearer_auth(token)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| format!("zterm relay refresh network failure: {e}"))?;
    let status = resp.status();
    if matches!(status.as_u16(), 404 | 405 | 501) {
        return Ok(None);
    }
    let text = resp
        .text()
        .await
        .map_err(|e| format!("zterm relay refresh read body failed: {e}"))?;
    if !status.is_success() {
        return Err(format_relay_http_error("refresh", status, &text));
    }
    let val: Value = serde_json::from_str(&text)
        .map_err(|e| format!("zterm relay refresh returned invalid JSON: {e}"))?;
    let refreshed = val
        .get("accessToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains(['\r', '\n']))
        .map(ToString::to_string);
    Ok(refreshed)
}

/// Fetches account device directory (`GET /api/directory`).
pub async fn relay_fetch_directory(
    client: &Client,
    relay_base_url: &str,
    access_token: &str,
) -> Result<Value, String> {
    let base = normalize_zterm_relay_base_url(relay_base_url)?;
    let token = validate_bearer_token(access_token)?;
    let url = format!("{base}/api/directory");
    let resp = client
        .get(&url)
        .header("accept", "application/json")
        .bearer_auth(token)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| format!("zterm relay directory network failure: {e}"))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("zterm relay directory read body failed: {e}"))?;
    if !status.is_success() {
        return Err(format_relay_http_error("directory", status, &text));
    }
    let val: Value = serde_json::from_str(&text)
        .map_err(|e| format!("zterm relay directory returned invalid JSON: {e}"))?;
    Ok(val)
}

/// Pure extractor converting ZTerm `/api/directory` or `/v1/directory` JSON into machine cards.
pub fn project_standalone_machines_from_directory(
    dir_json: &Value,
    local_device_id: Option<&str>,
) -> Vec<Value> {
    let devices = dir_json
        .get("directory")
        .and_then(|d| d.get("devices"))
        .or_else(|| dir_json.get("devices"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    devices
        .into_iter()
        .filter_map(|dev| {
            let device_id = dev
                .get("deviceId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?
                .to_string();
            let raw_name = dev
                .get("deviceName")
                .or_else(|| dev.get("displayName"))
                .and_then(Value::as_str)
                .unwrap_or(&device_id)
                .to_string();
            let platform = dev.get("platform").and_then(Value::as_str);
            let device_name = raw_name
                .split('|')
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&device_id)
                .to_string();
            let daemon = dev.get("daemon").and_then(Value::as_object);
            let daemon_connected = daemon
                .and_then(|d| d.get("presence"))
                .and_then(|p| p.get("connected"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let client_connected = dev
                .get("client")
                .and_then(|c| c.get("connected"))
                .and_then(Value::as_bool)
                .or_else(|| dev.get("online").and_then(Value::as_bool))
                .unwrap_or(false);
            let online = daemon_connected || client_connected;
            let apps = daemon
                .and_then(|d| d.get("apps"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let ha_app = apps
                .iter()
                .find(|a| a.get("appId").and_then(Value::as_str) == Some(HUMANAGENT_APP_ID));
            let has_humanagent = ha_app
                .and_then(|a| a.get("status").and_then(Value::as_str))
                .map(|s| s != "offline")
                .unwrap_or(false);
            let ha_port = ha_app
                .and_then(|a| a.get("metadata"))
                .and_then(|m| m.get("port"))
                .and_then(Value::as_u64)
                .unwrap_or(ZTERM_DEFAULT_PEER_HTTP_PORT);
            let endpoints = daemon
                .and_then(|d| d.get("endpoints"))
                .or_else(|| dev.get("endpoints"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let pick_host = |kind: &str| -> Option<String> {
                endpoints.iter().find_map(|ep| {
                    if ep.get("kind").and_then(Value::as_str) == Some(kind) {
                        ep.get("host")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|h| !h.is_empty() && *h != "127.0.0.1" && *h != "localhost")
                            .map(ToString::to_string)
                    } else {
                        None
                    }
                })
            };
            let tailscale_ip = pick_host("tailscale");
            let lan_ip = pick_host("lan");
            let app_meta = ha_app.and_then(|a| a.get("metadata"));
            let meta_ts_url = app_meta
                .and_then(|m| m.get("tailscaleUrl"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let meta_lan_url = app_meta
                .and_then(|m| m.get("lanUrl"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let tailscale_url = meta_ts_url.or_else(|| {
                if has_humanagent {
                    tailscale_ip.as_deref().map(|h| format!("http://{h}:{ha_port}"))
                } else {
                    None
                }
            });
            let lan_url = meta_lan_url.or_else(|| {
                if has_humanagent {
                    lan_ip.as_deref().map(|h| format!("http://{h}:{ha_port}"))
                } else {
                    None
                }
            });
            let endpoint_url = tailscale_url.clone().or_else(|| lan_url.clone());
            let remote_projects = if has_humanagent {
                app_meta
                    .and_then(|m| m.get("projects"))
                    .cloned()
                    .unwrap_or_else(|| json!([]))
            } else {
                json!([])
            };
            let shell_kind = detect_zterm_shell_kind(Some(&raw_name), platform);
            let is_local = local_device_id.is_some_and(|lid| lid == device_id);
            let has_daemon = daemon.is_some();
            if !has_daemon && !has_humanagent && endpoint_url.is_none() {
                // Skip pure web/mobile viewer entries without daemon or peer endpoint.
                return None;
            }
            Some(json!({
                "deviceId": device_id,
                "deviceName": device_name,
                "rawDeviceName": raw_name,
                "platform": platform.unwrap_or(""),
                "isLocal": is_local,
                "online": online,
                "hasHumanAgent": has_humanagent,
                "ztermExecAvailable": daemon_connected || (online && endpoint_url.is_some()),
                "shellKind": shell_kind.as_str(),
                "tailscaleIp": tailscale_ip,
                "lanIp": lan_ip,
                "lanUrl": lan_url,
                "tailscaleUrl": tailscale_url,
                "endpointUrl": endpoint_url,
                "projects": remote_projects,
            }))
        })
        .collect()
}

pub struct RelayPeerExecRequest<'a> {
    pub peer_base_url: &'a str,
    pub command: &'a str,
    pub cwd: Option<&'a str>,
    pub timeout_secs: u64,
    pub bearer_token: Option<&'a str>,
    pub cluster_secret: Option<&'a str>,
    pub source_node_id: Option<&'a str>,
}

/// Pure parser normalizing peer-exec JSON responses from `POST /api/zterm/peer-exec`.
pub fn parse_peer_exec_response(
    http_status: u16,
    raw_body: &str,
    fallback_device: &str,
    route_used: &str,
) -> Result<Value, String> {
    let parsed: Option<Value> = serde_json::from_str(raw_body).ok();
    if !(200..300).contains(&http_status) {
        let msg = parsed
            .as_ref()
            .and_then(|v| {
                v.get("error")
                    .or_else(|| v.get("message"))
                    .and_then(Value::as_str)
            })
            .filter(|s| !s.trim().is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("peer-exec failed (HTTP {http_status})"));
        return Err(msg);
    }
    let val = parsed.ok_or_else(|| {
        format!("peer-exec returned invalid JSON (HTTP {http_status})")
    })?;
    let exit_code = val.get("exitCode").and_then(Value::as_i64).map(|c| c as i32);
    let timed_out = val.get("timedOut").and_then(Value::as_bool).unwrap_or(false);
    let ok = val
        .get("ok")
        .and_then(Value::as_bool)
        .unwrap_or(!timed_out && exit_code == Some(0));
    let device_id = val
        .get("deviceId")
        .or_else(|| val.get("device"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback_device);
    let stdout = val.get("stdout").and_then(Value::as_str).unwrap_or("");
    let stderr = val.get("stderr").and_then(Value::as_str).unwrap_or("");
    Ok(json!({
        "ok": ok,
        "device": val.get("device").and_then(Value::as_str).unwrap_or(fallback_device),
        "deviceId": device_id,
        "cwd": val.get("cwd").cloned().unwrap_or(Value::Null),
        "shell": val.get("shell").cloned().unwrap_or(Value::Null),
        "shellKind": val.get("shellKind").and_then(Value::as_str).unwrap_or("posix"),
        "exitCode": exit_code,
        "timedOut": timed_out,
        "truncated": val.get("truncated").and_then(Value::as_bool).unwrap_or(false),
        "durationMs": val.get("durationMs").and_then(Value::as_u64).unwrap_or(0),
        "stdout": stdout,
        "stderr": stderr,
        "routeUsed": route_used,
        "message": val.get("message").cloned().unwrap_or(Value::Null),
    }))
}

/// Calls a peer HumanAgent daemon's `POST /api/zterm/peer-exec` endpoint directly over HTTP(S).
pub async fn relay_peer_exec_http(
    client: &Client,
    req: &RelayPeerExecRequest<'_>,
) -> Result<Value, String> {
    let base = normalize_zterm_relay_base_url(req.peer_base_url)?;
    let cmd = req.command.trim();
    if cmd.is_empty() {
        return Err("peer-exec requires non-empty command".to_string());
    }
    let bounded_timeout = req.timeout_secs.clamp(1, 300);
    let url = format!("{base}/api/zterm/peer-exec");
    let mut payload = json!({
        "command": cmd,
        "timeoutSecs": bounded_timeout,
    });
    if let Some(cwd) = parse_gate::first_non_empty(&[req.cwd]) {
        payload["cwd"] = Value::String(cwd.to_string());
    }
    let mut builder = client
        .post(&url)
        .header("accept", "application/json")
        .timeout(std::time::Duration::from_secs(bounded_timeout.saturating_add(10)))
        .json(&payload);
    if let Some(tok) = req.bearer_token.map(str::trim).filter(|s| !s.is_empty() && !s.contains(['\r', '\n'])) {
        builder = builder.bearer_auth(tok);
    }
    if let Some(secret) = req.cluster_secret.map(str::trim).filter(|s| !s.is_empty() && !s.contains(['\r', '\n'])) {
        builder = builder.header("x-ha-cluster-secret", secret);
    }
    if let Some(node_id) = req.source_node_id.map(str::trim).filter(|s| !s.is_empty()) {
        builder = builder.header("x-ha-node-id", node_id);
    }
    let resp = builder
        .send()
        .await
        .map_err(|e| format!("peer-exec request to `{base}` failed: {e}"))?;
    let status = resp.status().as_u16();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("peer-exec read body from `{base}` failed: {e}"))?;
    parse_peer_exec_response(status, &text, &base, ZTermExecMode::DirectPeerHttp.as_str())
}

/// Constant-time byte slice comparison for bearer tokens and cluster secrets.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Truncates a UTF-8 string to at most `max_bytes` without splitting a codepoint.
pub fn truncate_utf8_capped(s: &str, max_bytes: usize) -> (String, bool) {
    if s.len() <= max_bytes {
        return (s.to_string(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    (s[..end].to_string(), true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zterm_exec_route_table_is_exhaustive_and_conflict_free() {
        for is_android in [false, true] {
            for daemon_available in [false, true] {
                for cli_available in [false, true] {
                    for has_peer_http in [false, true] {
                        for has_cluster in [false, true] {
                            let res = select_zterm_exec_route(
                                is_android,
                                daemon_available,
                                cli_available,
                                has_peer_http,
                                has_cluster,
                            );
                            assert!(
                                res.is_ok(),
                                "route table conflict/gap for android={is_android} daemon={daemon_available} cli={cli_available} peer={has_peer_http} cluster={has_cluster}: {res:?}"
                            );
                        }
                    }
                }
            }
        }
        assert_eq!(
            select_zterm_exec_route(false, true, true, true, true).unwrap().0,
            Some(ZTermExecMode::LocalDaemonCli)
        );
        assert_eq!(
            select_zterm_exec_route(true, true, true, true, true).unwrap().0,
            Some(ZTermExecMode::DirectPeerHttp)
        );
        assert_eq!(
            select_zterm_exec_route(true, false, false, false, true).unwrap().0,
            Some(ZTermExecMode::MultiPathCluster)
        );
        assert_eq!(
            select_zterm_exec_route(true, false, false, false, false).unwrap().0,
            None
        );
        assert_eq!(
            select_zterm_exec_route(false, false, false, true, false).unwrap().0,
            Some(ZTermExecMode::DirectPeerHttp)
        );
        assert_eq!(
            select_zterm_exec_route(false, true, false, false, true).unwrap().0,
            Some(ZTermExecMode::MultiPathCluster)
        );
    }

    #[test]
    fn normalize_relay_url_validates_and_trims() {
        assert_eq!(
            normalize_zterm_relay_base_url("  https://relay.example.com:8443/  ").unwrap(),
            "https://relay.example.com:8443"
        );
        assert_eq!(
            normalize_zterm_relay_base_url("http://100.77.11.8:10086").unwrap(),
            "http://100.77.11.8:10086"
        );
        assert!(normalize_zterm_relay_base_url("").is_err());
        assert!(normalize_zterm_relay_base_url("ftp://relay.example.com").is_err());
        assert!(normalize_zterm_relay_base_url("https://user:pass@relay.example.com").is_err());
        assert!(normalize_zterm_relay_base_url("https://relay.example.com?foo=bar").is_err());
        assert!(normalize_zterm_relay_base_url("https://relay example.com").is_err());
    }

    #[test]
    fn standalone_auth_redacts_secrets_in_debug_and_views() {
        let auth = StandaloneZTermAuth {
            relay_base_url: "https://relay.example.com".into(),
            access_token: "super-secret-jwt-token".into(),
            user_id: "u-123".into(),
            username: "alice".into(),
            device_id: Some("dev-android-1".into()),
            device_name: Some("Pixel".into()),
            ws: Some(StandaloneZTermWsUrls {
                devices: Some("wss://relay.example.com/ws/devices".into()),
                host: None,
                client: None,
            }),
            updated_at: Some("1700000000".into()),
        };
        let dbg = format!("{auth:?}");
        assert!(!dbg.contains("super-secret-jwt-token"));
        assert!(dbg.contains("[REDACTED]"));
        let view = auth.redacted_view().to_string();
        assert!(!view.contains("super-secret-jwt-token"));
        assert!(view.contains("\"loggedIn\":true"));
        assert!(view.contains("\"username\":\"alice\""));

        let res = ZTermRelayAuthResult {
            relay_base_url: "https://relay.example.com".into(),
            access_token: "another-secret-token".into(),
            has_access_token: true,
            user: json!({ "id": "u-123", "username": "alice" }),
            directory: json!({ "schemaVersion": 1, "devices": [] }),
            ws: None,
            turn: None,
        };
        let serialized = serde_json::to_string(&res).unwrap();
        let res_dbg = format!("{res:?}");
        assert!(!serialized.contains("another-secret-token"));
        assert!(!res_dbg.contains("another-secret-token"));
        assert!(serialized.contains("\"hasAccessToken\":true"));
    }

    #[test]
    fn parse_peer_exec_response_handles_ok_and_errors() {
        let ok_body = json!({
            "ok": true,
            "deviceId": "mac-studio",
            "exitCode": 0,
            "timedOut": false,
            "stdout": "hello\n",
            "stderr": "",
            "durationMs": 42,
            "shellKind": "posix",
        })
        .to_string();
        let parsed = parse_peer_exec_response(200, &ok_body, "fallback", "direct_peer_http").unwrap();
        assert_eq!(parsed["ok"], true);
        assert_eq!(parsed["deviceId"], "mac-studio");
        assert_eq!(parsed["exitCode"], 0);
        assert_eq!(parsed["stdout"], "hello\n");
        assert_eq!(parsed["routeUsed"], "direct_peer_http");

        let err_body = json!({ "ok": false, "error": "unauthorized" }).to_string();
        assert_eq!(
            parse_peer_exec_response(401, &err_body, "fallback", "direct_peer_http").unwrap_err(),
            "unauthorized"
        );
        assert!(parse_peer_exec_response(200, "not-json", "fallback", "direct_peer_http").is_err());
    }

    #[test]
    fn project_standalone_machines_extracts_endpoints_and_filters_viewers() {
        let dir = json!({
            "directory": {
                "schemaVersion": 1,
                "devices": [
                    {
                        "deviceId": "dev-mac",
                        "deviceName": "Mac Studio|zsh",
                        "platform": "darwin",
                        "daemon": {
                            "presence": { "connected": true },
                            "endpoints": [
                                { "kind": "tailscale", "host": "100.64.0.10" },
                                { "kind": "lan", "host": "192.168.1.20" }
                            ],
                            "apps": [
                                {
                                    "appId": "humanagent",
                                    "status": "online",
                                    "metadata": { "port": 10086, "projects": [] }
                                }
                            ]
                        }
                    },
                    {
                        "deviceId": "dev-web",
                        "deviceName": "Web Viewer",
                        "platform": "web",
                        "client": { "connected": true },
                        "daemon": null
                    }
                ]
            }
        });
        let machines = project_standalone_machines_from_directory(&dir, Some("dev-android"));
        assert_eq!(machines.len(), 1);
        assert_eq!(machines[0]["deviceId"], "dev-mac");
        assert_eq!(machines[0]["online"], true);
        assert_eq!(machines[0]["tailscaleUrl"], "http://100.64.0.10:10086");
        assert_eq!(machines[0]["lanUrl"], "http://192.168.1.20:10086");
        assert_eq!(machines[0]["endpointUrl"], "http://100.64.0.10:10086");
        assert_eq!(machines[0]["shellKind"], "posix");
    }

    #[test]
    fn constant_time_eq_and_utf8_truncation_work() {
        assert!(constant_time_eq(b"secret", b"secret"));
        assert!(!constant_time_eq(b"secret", b"secreu"));
        assert!(!constant_time_eq(b"secret", b"secret1"));

        let s = "你好世界"; // 12 UTF-8 bytes
        let (cut, truncated) = truncate_utf8_capped(s, 7);
        assert!(truncated);
        assert_eq!(cut, "你好");
        let (full, truncated_full) = truncate_utf8_capped(s, 12);
        assert!(!truncated_full);
        assert_eq!(full, s);
    }

    #[test]
    fn parse_zterm_cli_relay_auth_and_build_ws_url_work() {
        let cfg = r#"{
            "zterm": {
                "cli": {
                    "auth": {
                        "accessToken": "tok-abc-123",
                        "user": { "id": "u-1", "username": "jason" }
                    },
                    "server": {
                        "relayBaseUrl": "https://relay.codewhisper.cc:18443/relay/"
                    }
                }
            }
        }"#;
        let auth = parse_zterm_cli_relay_auth_from_config_json(cfg).expect("parsed cli auth");
        assert_eq!(auth.access_token, "tok-abc-123");
        assert_eq!(auth.user_id, "u-1");
        assert_eq!(auth.username, "jason");
        assert_eq!(auth.relay_base_url, "https://relay.codewhisper.cc:18443/relay");

        let ws_url = build_zterm_relay_ws_url(
            &auth.relay_base_url,
            "ws/host",
            &[("token", "a+b"), ("hostId", "ha-mac studio")],
        )
        .expect("ws url");
        assert_eq!(
            ws_url,
            "wss://relay.codewhisper.cc:18443/relay/ws/host?token=a%2Bb&hostId=ha-mac%20studio"
        );

        let local_ws =
            build_zterm_relay_ws_url("http://127.0.0.1:9000/relay", "/ws/client", &[]).unwrap();
        assert_eq!(local_ws, "ws://127.0.0.1:9000/relay/ws/client");
        assert!(parse_zterm_cli_relay_auth_from_config_json("{}").is_none());
    }
}











