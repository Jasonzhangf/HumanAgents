//! ZTerm Relay Host WebSocket tunnel (`ws/host`) and host identity/candidate endpoint
//! discovery providing full HarmonyOS & mobile client parity with legacy `ha-runtime`.

use crate::runtime::MiniRuntime;
use crate::tools::encode_base64;
use crate::util::log_warn;
use futures_util::{SinkExt, StreamExt};
use mini_config::{SseReplayOutcome, TaskStatus};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;

const DEFAULT_RELAY_URL: &str = "https://relay.codewhisper.cc:18443/relay";
const PING_INTERVAL_SECS: u64 = 20;
const DIR_REFRESH_SECS: u64 = 60;
const SSE_HEARTBEAT_SECS: u64 = 10;

#[derive(Debug, Clone)]
pub struct RelayCredentials {
    pub relay_base_url: String,
    pub access_token: String,
}

/// Normalize a ZTerm Relay HTTP(S) base URL without trailing slash.
pub fn normalize_relay_base_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        Ok(trimmed.to_string())
    } else {
        Err(format!("unsupported relay base scheme: {trimmed}"))
    }
}

fn percent_encode_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Convert a ZTerm Relay HTTP(S) base URL into a WebSocket URL (`ws://` / `wss://`).
pub fn build_relay_ws_url(
    relay_base_url: &str,
    ws_path: &str,
    query_pairs: &[(&str, &str)],
) -> Result<String, String> {
    let norm = normalize_relay_base_url(relay_base_url)?;
    let ws_base = if let Some(rest) = norm.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = norm.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        return Err(format!("unsupported relay base scheme: {norm}"));
    };
    let clean_path = ws_path.trim_start_matches('/');
    let mut url = format!("{}/{clean_path}", ws_base.trim_end_matches('/'));
    let encoded: Vec<String> = query_pairs
        .iter()
        .filter(|(k, v)| !k.trim().is_empty() && !v.is_empty())
        .map(|(k, v)| {
            format!(
                "{}={}",
                percent_encode_component(k),
                percent_encode_component(v)
            )
        })
        .collect();
    if !encoded.is_empty() {
        url.push('?');
        url.push_str(&encoded.join("&"));
    }
    Ok(url)
}

/// Read `(node_id, role)` from `<data_root>/node.json` when present.
pub fn load_node_identity(data_root: &Path) -> (Option<String>, Option<String>) {
    let raw = match std::fs::read_to_string(data_root.join("node.json")) {
        Ok(s) => s,
        Err(_) => return (None, None),
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return (None, None);
    };
    let node_id = val
        .get("nodeId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let role = val
        .get("role")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    (node_id, role)
}

/// Detect Tailscale + LAN IPv4 candidate endpoints (plus optional `advertise_url`).
pub fn detect_host_candidate_endpoints(advertise_url: Option<&str>, port: u16) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push_unique = |url: String| {
        let norm = url.trim().trim_end_matches('/').to_string();
        if !norm.is_empty() && !out.iter().any(|x| x == &norm) {
            out.push(norm);
        }
    };
    if let Some(adv) = advertise_url {
        push_unique(adv.to_string());
    }
    let mut ts_ips: Vec<String> = Vec::new();
    let mut lan_ips: Vec<String> = Vec::new();
    #[cfg(unix)]
    {
        let output = std::process::Command::new("ifconfig")
            .output()
            .or_else(|_| std::process::Command::new("ip").args(["-4", "addr", "show"]).output());
        if let Ok(o) = output {
            let text = String::from_utf8_lossy(&o.stdout);
            for line in text.lines() {
                let trimmed = line.trim();
                let ip_candidate = trimmed
                    .strip_prefix("inet ")
                    .and_then(|rest| rest.split_whitespace().next())
                    .map(|s| s.split('/').next().unwrap_or(s));
                if let Some(Ok(ip)) = ip_candidate.map(str::parse::<std::net::Ipv4Addr>) {
                    if ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() {
                        continue;
                    }
                    let oct = ip.octets();
                    if oct[0] == 100 && (64..=127).contains(&oct[1]) {
                        ts_ips.push(ip.to_string());
                    } else if (oct[0] == 192 && oct[1] == 168)
                        || oct[0] == 10
                        || (oct[0] == 172 && (16..=31).contains(&oct[1]))
                    {
                        lan_ips.push(ip.to_string());
                    }
                }
            }
        }
    }
    for ip in ts_ips.into_iter().chain(lan_ips) {
        push_unique(format!("http://{ip}:{port}"));
    }
    out
}

fn parse_auth_from_value(val: &Value) -> Option<RelayCredentials> {
    if let Some(token) = val
        .get("accessToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains(['\r', '\n']))
    {
        let base_raw = val
            .get("relayBaseUrl")
            .or_else(|| val.get("relayUrl"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_RELAY_URL);
        if let Ok(relay_base_url) = normalize_relay_base_url(base_raw) {
            return Some(RelayCredentials {
                relay_base_url,
                access_token: token.to_string(),
            });
        }
    }
    let cli = val.get("zterm").and_then(|z| z.get("cli"))?;
    let token = cli
        .get("auth")
        .and_then(|a| a.get("accessToken"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains(['\r', '\n']))?;
    let base_raw = cli
        .get("server")
        .and_then(|s| s.get("relayBaseUrl"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_RELAY_URL);
    let relay_base_url = normalize_relay_base_url(base_raw).ok()?;
    Some(RelayCredentials {
        relay_base_url,
        access_token: token.to_string(),
    })
}

fn load_credentials_from_path(path: &Path) -> Option<RelayCredentials> {
    let raw = std::fs::read_to_string(path).ok()?;
    let val = serde_json::from_str::<Value>(&raw).ok()?;
    parse_auth_from_value(&val)
}

fn os_platform_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "unknown"
    }
}

fn classify_endpoint_kind(host: &str) -> &'static str {
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        let oct = ip.octets();
        if oct[0] == 100 && (64..=127).contains(&oct[1]) {
            return "tailscale";
        }
        if (oct[0] == 192 && oct[1] == 168)
            || oct[0] == 10
            || (oct[0] == 172 && (16..=31).contains(&oct[1]))
        {
            return "lan";
        }
    }
    "public"
}

fn build_directory_update_envelope(rt: &MiniRuntime, host_id: &str) -> Value {
    let port = rt.gateway_port();
    let cfg = rt.kernel_config.load();
    let raw_endpoints = detect_host_candidate_endpoints(cfg.advertise_url.as_deref(), port);
    let now_iso = chrono::Utc::now().to_rfc3339();
    let structured_endpoints: Vec<Value> = raw_endpoints
        .iter()
        .enumerate()
        .filter_map(|(idx, raw)| {
            let parsed = reqwest::Url::parse(raw).ok()?;
            let host = parsed.host_str()?.trim();
            if host.is_empty() {
                return None;
            }
            let ep_port = parsed.port_or_known_default().unwrap_or(port).max(1);
            let kind = classify_endpoint_kind(host);
            Some(json!({
                "id": format!("ha-ep-{kind}-{idx}"),
                "kind": kind,
                "host": host,
                "port": ep_port,
                "wsUrl": raw,
                "authRequired": false,
                "lastSeenAt": now_iso,
            }))
        })
        .collect();
    let has_active = rt.store.snapshot().tasks.values().any(|t| {
        !crate::projection::is_task_archived(t)
            && matches!(t.status, TaskStatus::Running | TaskStatus::Queued)
    });
    json!({
        "type": "directory-update",
        "directory": {
            "endpoints": structured_endpoints,
            "apps": [{
                "appId": "humanagent",
                "instanceId": format!("ha-{}", std::process::id()),
                "version": mini_config::KERNEL_VERSION,
                "protocolVersion": 1,
                "status": if has_active { "busy" } else { "online" },
                "capabilities": [
                    "ha.http-tunnel.v1",
                    "ha.sse-resume.v1",
                    "ha.ota-range.v1"
                ],
                "metadata": {
                    "nodeId": rt.node_id,
                    "relayHostId": host_id,
                    "gatewayPort": port,
                    "candidateEndpoints": raw_endpoints,
                },
                "updatedAt": now_iso,
            }],
            "publishedAt": now_iso,
        }
    })
}

async fn try_refresh_token(
    client: &reqwest::Client,
    creds: &RelayCredentials,
) -> Option<String> {
    let url = format!("{}/api/auth/refresh", creds.relay_base_url);
    let resp = client
        .post(&url)
        .bearer_auth(&creds.access_token)
        .timeout(std::time::Duration::from_secs(12))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let val = resp.json::<Value>().await.ok()?;
    val.get("accessToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains(['\r', '\n']))
        .map(str::to_string)
}

enum SessionExit {
    AuthRejected,
    Disconnected,
}

impl MiniRuntime {
    pub fn zterm_relay_host_id(&self) -> String {
        if let Ok(override_id) = std::env::var("HA_RELAY_HOST_ID") {
            let trimmed = override_id.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
        format!("ha-{}", self.node_id)
    }

    pub fn is_zterm_relay_host_connected(&self) -> bool {
        self.zterm_relay_host_connected.load(Ordering::Relaxed)
    }

    pub fn resolve_zterm_relay_credentials(&self) -> Option<RelayCredentials> {
        if let Ok(url_ov) = std::env::var("HA_ZTERM_RELAY_URL_OVERRIDE") {
            if let Ok(relay_base_url) = normalize_relay_base_url(&url_ov) {
                let token = std::env::var("HA_ZTERM_RELAY_TOKEN_OVERRIDE")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "override-token".to_string());
                return Some(RelayCredentials {
                    relay_base_url,
                    access_token: token,
                });
            }
        }
        load_credentials_from_path(&self.config.data_root.join("zterm-auth.json"))
            .or_else(|| {
                load_credentials_from_path(
                    &self.config.data_root.join("security").join("zterm-auth.json"),
                )
            })
            .or_else(|| {
                std::env::var_os("HOME").and_then(|h| {
                    load_credentials_from_path(
                        &Path::new(&h).join(".zterm").join("config.json"),
                    )
                })
            })
    }

    pub fn zterm_relay_base_url(&self) -> Option<String> {
        self.resolve_zterm_relay_credentials()
            .map(|c| c.relay_base_url)
    }

    pub fn spawn_zterm_relay_host_loop(self: &Arc<Self>) -> JoinHandle<()> {
        let rt = Arc::clone(self);
        tokio::spawn(async move {
            let client = reqwest::Client::builder()
                .connect_timeout(std::time::Duration::from_secs(10))
                .pool_max_idle_per_host(0)
                .build()
                .unwrap_or_else(|_| reqwest::Client::new());
            let mut backoff_secs = 1u64;
            loop {
                if rt.restarting_freeze.load(Ordering::SeqCst) {
                    break;
                }
                let Some(mut creds) = rt.resolve_zterm_relay_credentials() else {
                    rt.zterm_relay_host_connected.store(false, Ordering::Relaxed);
                    tokio::time::sleep(std::time::Duration::from_secs(15)).await;
                    continue;
                };
                let host_id = rt.zterm_relay_host_id();
                let device_name = std::env::var("HOSTNAME")
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| format!("HumanAgent ({})", rt.node_id));
                let ws_url = match build_relay_ws_url(
                    &creds.relay_base_url,
                    "ws/host",
                    &[
                        ("token", &creds.access_token),
                        ("hostId", &host_id),
                        ("deviceId", &host_id),
                        ("deviceName", &device_name),
                        ("platform", os_platform_label()),
                        ("daemonVersion", mini_config::KERNEL_VERSION),
                    ],
                ) {
                    Ok(u) => u,
                    Err(err) => {
                        log_warn("zterm-relay invalid ws url", err);
                        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                        continue;
                    }
                };
                match run_relay_session(Arc::clone(&rt), client.clone(), &ws_url, &host_id).await {
                    SessionExit::AuthRejected => {
                        if let Some(new_tok) = try_refresh_token(&client, &creds).await {
                            creds.access_token = new_tok;
                            backoff_secs = 1;
                            continue;
                        }
                        backoff_secs = (backoff_secs * 2).min(15);
                    }
                    SessionExit::Disconnected => {
                        backoff_secs = (backoff_secs * 2).min(15);
                    }
                }
                rt.zterm_relay_host_connected.store(false, Ordering::Relaxed);
                tokio::time::sleep(std::time::Duration::from_secs(backoff_secs)).await;
            }
            rt.zterm_relay_host_connected.store(false, Ordering::Relaxed);
        })
    }
}

async fn run_relay_session(
    rt: Arc<MiniRuntime>,
    http_client: reqwest::Client,
    ws_url: &str,
    host_id: &str,
) -> SessionExit {
    let connect_res = tokio::time::timeout(
        std::time::Duration::from_secs(12),
        tokio_tungstenite::connect_async(ws_url),
    )
    .await;
    let ws_stream = match connect_res {
        Ok(Ok((ws, _))) => ws,
        Ok(Err(tokio_tungstenite::tungstenite::Error::Http(resp)))
            if resp.status().as_u16() == 401 =>
        {
            return SessionExit::AuthRejected;
        }
        _ => return SessionExit::Disconnected,
    };

    let (mut sink, mut stream) = ws_stream.split();
    let (tx, mut rx) = mpsc::channel::<Message>(256);
    let writer = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            let sent =
                tokio::time::timeout(std::time::Duration::from_secs(10), sink.send(msg)).await;
            if !matches!(sent, Ok(Ok(()))) {
                break;
            }
        }
    });

    let mut ping_iv = tokio::time::interval(std::time::Duration::from_secs(PING_INTERVAL_SECS));
    let mut dir_iv = tokio::time::interval(std::time::Duration::from_secs(DIR_REFRESH_SECS));
    ping_iv.tick().await;
    dir_iv.tick().await;
    let mut shutdown_rx = rt.sse.subscribe_shutdown();
    let mut sse_tasks: HashMap<(String, String), JoinHandle<()>> = HashMap::new();
    let mut exit_reason = SessionExit::Disconnected;

    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => break,
            _ = ping_iv.tick() => {
                if tx.send(Message::Ping(Vec::new().into())).await.is_err() {
                    break;
                }
            }
            _ = dir_iv.tick() => {
                let env = build_directory_update_envelope(&rt, host_id);
                if tx.send(Message::Text(env.to_string().into())).await.is_err() {
                    break;
                }
            }
            incoming = stream.next() => {
                let Some(Ok(frame)) = incoming else { break };
                match frame {
                    Message::Text(text) => {
                        let Ok(val) = serde_json::from_str::<Value>(&text) else { continue };
                        let frame_type = val.get("type").and_then(Value::as_str).unwrap_or("");
                        let frame_kind = appsdk_table_engine::find_rule(
                            crate::g15_tables::RELAY_FRAME_TYPE_TABLE,
                            |r| r.frame_type == frame_type,
                        )
                        .ok()
                        .flatten()
                        .map(|r| r.kind);
                        match frame_kind {
                            Some(crate::g15_tables::RelayFrameKind::RelayReady) => {
                                rt.zterm_relay_host_connected.store(true, Ordering::Relaxed);
                                let dir = build_directory_update_envelope(&rt, host_id);
                                if tx.send(Message::Text(dir.to_string().into())).await.is_err() {
                                    break;
                                }
                            }
                            Some(crate::g15_tables::RelayFrameKind::RelayPeerClose) => {
                                if let Some(peer) = val.get("peerId").and_then(Value::as_str) {
                                    sse_tasks.retain(|(p, _), h| {
                                        if p == peer { h.abort(); false } else { true }
                                    });
                                }
                            }
                            Some(crate::g15_tables::RelayFrameKind::RelaySignal) => {
                                if let (Some(peer), Some(msg)) = (
                                    val.get("peerId").and_then(Value::as_str),
                                    val.get("message"),
                                ) {
                                    handle_peer_signal(
                                        &rt,
                                        &http_client,
                                        host_id,
                                        peer,
                                        msg,
                                        &tx,
                                        &mut sse_tasks,
                                    );
                                }
                            }
                            None => {}
                        }
                    }
                    Message::Ping(payload) => {
                        if tx.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Message::Close(Some(cf)) if u16::from(cf.code) == 4001 => {
                        exit_reason = SessionExit::AuthRejected;
                        break;
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
        }
    }

    rt.zterm_relay_host_connected.store(false, Ordering::Relaxed);
    for (_, handle) in sse_tasks.drain() {
        handle.abort();
    }
    drop(tx);
    writer.abort();
    exit_reason
}

fn handle_peer_signal(
    rt: &Arc<MiniRuntime>,
    http_client: &reqwest::Client,
    host_id: &str,
    peer_id: &str,
    msg: &Value,
    tx: &mpsc::Sender<Message>,
    sse_tasks: &mut HashMap<(String, String), JoinHandle<()>>,
) {
    let msg_type = msg.get("type").and_then(Value::as_str).unwrap_or("");
    let signal_kind = appsdk_table_engine::find_rule(
        crate::g15_tables::RELAY_PEER_SIGNAL_TABLE,
        |r| r.msg_type == msg_type,
    )
    .ok()
    .flatten()
    .map(|r| r.kind);
    match signal_kind {
        Some(crate::g15_tables::RelayPeerSignalKind::HaPing) => {
            let reply = json!({
                "type": "relay-signal",
                "peerId": peer_id,
                "message": {
                    "type": "ha-pong",
                    "ts": msg.get("ts").cloned().unwrap_or(Value::Null),
                    "hostId": host_id,
                }
            });
            if let Err(err) = tx.try_send(Message::Text(reply.to_string().into())) {
                log_warn("zterm-relay send ha-pong", err);
            }
        }
        Some(crate::g15_tables::RelayPeerSignalKind::HaHttpReq) => {
            let request_id = msg.get("requestId").and_then(Value::as_str).unwrap_or("").to_string();
            let method_str = msg.get("method").and_then(Value::as_str).unwrap_or("GET").to_string();
            let path = msg.get("path").and_then(Value::as_str).unwrap_or("/").to_string();
            let query = msg.get("query").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
            let body_utf8 = msg.get("body").and_then(Value::as_str).map(str::to_string);
            let req_headers = msg.get("headers").and_then(Value::as_object).cloned();
            let port = rt.gateway_port();
            let client = http_client.clone();
            let tx_c = tx.clone();
            let peer = peer_id.to_string();
            tokio::spawn(async move {
                let norm_path = if path.starts_with('/') { path } else { format!("/{path}") };
                let url = match query {
                    Some(q) => format!("http://127.0.0.1:{port}{norm_path}?{q}"),
                    None => format!("http://127.0.0.1:{port}{norm_path}"),
                };
                let method = reqwest::Method::from_bytes(method_str.as_bytes()).unwrap_or(reqwest::Method::GET);
                let mut builder = client
                    .request(method, &url)
                    .header(reqwest::header::CONNECTION, "close")
                    .timeout(std::time::Duration::from_secs(30));
                if let Some(hdrs) = req_headers {
                    for (k, v) in hdrs {
                        if let Some(s) = v.as_str() {
                            if !k.eq_ignore_ascii_case("host") {
                                builder = builder.header(k.as_str(), s);
                            }
                        }
                    }
                }
                if let Some(b) = body_utf8 {
                    builder = builder.body(b);
                }
                let out_msg = match builder.send().await {
                    Ok(resp) => {
                        let status = resp.status().as_u16();
                        let ct = resp
                            .headers()
                            .get(reqwest::header::CONTENT_TYPE)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("application/octet-stream")
                            .to_string();
                        let mut hdr_map = serde_json::Map::new();
                        for (k, v) in resp.headers() {
                            if let Ok(s) = v.to_str() {
                                hdr_map.insert(k.as_str().to_string(), json!(s));
                            }
                        }
                        let raw = resp.bytes().await.unwrap_or_default();
                        let is_text = ct.contains("json") || ct.contains("text") || ct.contains("javascript");
                        if is_text {
                            json!({
                                "type": "ha-http-resp",
                                "requestId": request_id,
                                "status": status,
                                "contentType": ct,
                                "headers": hdr_map,
                                "isBase64": false,
                                "body": String::from_utf8_lossy(&raw),
                            })
                        } else {
                            json!({
                                "type": "ha-http-resp",
                                "requestId": request_id,
                                "status": status,
                                "contentType": ct,
                                "headers": hdr_map,
                                "isBase64": true,
                                "body": "",
                                "bodyBase64": encode_base64(&raw),
                            })
                        }
                    }
                    Err(e) => json!({
                        "type": "ha-http-resp",
                        "requestId": request_id,
                        "status": 502,
                        "contentType": "application/json",
                        "headers": {},
                        "isBase64": false,
                        "body": json!({ "ok": false, "error": e.to_string() }).to_string(),
                    }),
                };
                let env = json!({ "type": "relay-signal", "peerId": peer, "message": out_msg });
                if let Err(err) = tx_c.send(Message::Text(env.to_string().into())).await {
                    log_warn("zterm-relay send ha-http-resp", err);
                }
            });
        }
        Some(crate::g15_tables::RelayPeerSignalKind::HaSseSub) => {
            let stream_id = msg.get("streamId").and_then(Value::as_str).unwrap_or("main").to_string();
            let active = msg.get("active").and_then(Value::as_bool).unwrap_or(true);
            let key = (peer_id.to_string(), stream_id.clone());
            if let Some(old) = sse_tasks.remove(&key) {
                old.abort();
            }
            if !active {
                return;
            }
            let since = msg.get("sinceSeq").and_then(Value::as_u64);
            let rt_c = Arc::clone(rt);
            let tx_c = tx.clone();
            let peer = peer_id.to_string();
            let handle = tokio::spawn(async move {
                stream_relay_sse(rt_c, tx_c, peer, stream_id, since).await;
            });
            sse_tasks.insert(key, handle);
        }
        None => {}
    }
}

async fn send_sse_event(
    tx: &mpsc::Sender<Message>,
    peer_id: &str,
    stream_id: &str,
    event: &str,
    seq: Option<u64>,
    data: Value,
) -> bool {
    let env = json!({
        "type": "relay-signal",
        "peerId": peer_id,
        "message": {
            "type": "ha-sse-event",
            "streamId": stream_id,
            "event": event,
            "seq": seq,
            "data": data.to_string(),
        }
    });
    tx.send(Message::Text(env.to_string().into())).await.is_ok()
}

async fn stream_relay_sse(
    rt: Arc<MiniRuntime>,
    tx: mpsc::Sender<Message>,
    peer_id: String,
    stream_id: String,
    since: Option<u64>,
) {
    let boot_id = format!("{}-{}", rt.node_id, rt.started_at_ms);
    let tasks_ver = rt.tasks_version.load(Ordering::SeqCst);
    let mut last_seq = match rt.sse.replay_since(since.unwrap_or(0)) {
        SseReplayOutcome::Gap(g) => {
            if !send_sse_event(
                &tx,
                &peer_id,
                &stream_id,
                "snapshot",
                None,
                json!({ "tasksVersion": tasks_ver, "latestSeq": g.latest_seq, "resync": true, "bootId": boot_id }),
            )
            .await
            {
                return;
            }
            g.latest_seq
        }
        SseReplayOutcome::Replay { frames, latest_seq } => {
            if since.is_none()
                && !send_sse_event(
                    &tx,
                    &peer_id,
                    &stream_id,
                    "snapshot",
                    None,
                    json!({ "tasksVersion": tasks_ver, "seq": latest_seq, "bootId": boot_id }),
                )
                .await
            {
                return;
            }
            for f in frames {
                let parsed = serde_json::from_slice::<Value>(&f.json_bytes).unwrap_or_else(|_| json!({}));
                if !send_sse_event(&tx, &peer_id, &stream_id, "update", Some(f.seq), parsed).await {
                    return;
                }
            }
            latest_seq
        }
    };
    let mut rx = rt.sse.subscribe();
    let mut shutdown_rx = rt.sse.subscribe_shutdown();
    let mut hb = tokio::time::interval(std::time::Duration::from_secs(SSE_HEARTBEAT_SECS));
    hb.tick().await;
    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => break,
            _ = hb.tick() => {
                if !send_sse_event(&tx, &peer_id, &stream_id, "heartbeat", None, json!({ "ts": crate::util::now_ms() })).await {
                    break;
                }
            }
            item = rx.recv() => match item {
                Ok(f) if f.seq > last_seq => {
                    last_seq = f.seq;
                    let parsed = serde_json::from_slice::<Value>(&f.json_bytes).unwrap_or_else(|_| json!({}));
                    if !send_sse_event(&tx, &peer_id, &stream_id, "update", Some(f.seq), parsed).await {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    let v = rt.tasks_version.load(Ordering::SeqCst);
                    if !send_sse_event(&tx, &peer_id, &stream_id, "snapshot", None, json!({ "lagged": skipped, "resync": true, "tasksVersion": v, "bootId": boot_id })).await {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                _ => {}
            }
        }
    }
}
