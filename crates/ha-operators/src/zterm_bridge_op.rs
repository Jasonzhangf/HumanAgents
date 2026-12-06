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

pub fn default_zterm_runtime_path() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("ZTERM_DAEMON_RUNTIME_FILE") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    std::env::var("HOME")
        .ok()
        .map(|h| PathBuf::from(h).join(".zterm").join("daemon-runtime.json"))
}

pub fn load_zterm_daemon_runtime() -> Option<ZTermDaemonRuntime> {
    let path = default_zterm_runtime_path()?;
    let raw = std::fs::read_to_string(path).ok()?;
    let mut rt: ZTermDaemonRuntime = serde_json::from_str(&raw).ok()?;
    rt.base_url = rt.base_url.trim_end_matches('/').to_string();
    if rt.base_url.is_empty() || rt.local_token.is_empty() {
        return None;
    }
    Some(rt)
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
}
