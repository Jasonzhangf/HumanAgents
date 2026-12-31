use crate::KernelRuntime;
use futures_util::{SinkExt, StreamExt};
use ha_operators::zterm_bridge_op::{
    build_zterm_relay_ws_url, load_zterm_cli_relay_auth, relay_auth_refresh,
    save_standalone_zterm_auth, StandaloneZTermAuth, ZTermHttpTunnelRequest,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;

const PING_INTERVAL_SECS: u64 = 20;
const DIR_REFRESH_SECS: u64 = 60;
const SSE_HEARTBEAT_SECS: u64 = 10;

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

fn host_display_name(node_id: &str) -> String {
    std::env::var("HOSTNAME")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("HumanAgent ({node_id})"))
}

impl KernelRuntime {
    /// Returns the public ZTerm Relay host ID for this daemon (`ha-<nodeId>`).
    /// Distinct from ZTerm's own host ID so both coexist under the same account.
    pub fn zterm_relay_host_id(&self) -> String {
        format!("ha-{}", self.local_node_id())
    }

    pub fn is_zterm_relay_host_connected(&self) -> bool {
        self.zterm_relay_host_connected.load(Ordering::Relaxed)
    }

    pub fn zterm_relay_base_url(&self) -> Option<String> {
        self.resolve_zterm_relay_credentials()
            .map(|c| c.relay_base_url)
    }

    /// Resolves Relay credentials from HumanAgent's standalone store first, then `~/.zterm/config.json`.
    pub(crate) fn resolve_zterm_relay_credentials(&self) -> Option<StandaloneZTermAuth> {
        self.load_standalone_zterm_auth()
            .or_else(|| load_zterm_cli_relay_auth(None))
    }

    pub(crate) fn spawn_zterm_relay_host_loop(self: &Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let rt = Arc::clone(self);
        tokio::spawn(async move {
            let mut backoff_secs = 1u64;
            loop {
                let Some(mut creds) = rt.resolve_zterm_relay_credentials() else {
                    rt.zterm_relay_host_connected.store(false, Ordering::Relaxed);
                    tokio::time::sleep(std::time::Duration::from_secs(15)).await;
                    continue;
                };
                let host_id = rt.zterm_relay_host_id();
                let device_name = host_display_name(&rt.local_node_id());
                let ws_url = match build_zterm_relay_ws_url(
                    &creds.relay_base_url,
                    "ws/host",
                    &[
                        ("token", &creds.access_token),
                        ("hostId", &host_id),
                        ("deviceId", &host_id),
                        ("deviceName", &device_name),
                        ("platform", os_platform_label()),
                        ("daemonVersion", env!("CARGO_PKG_VERSION")),
                    ],
                ) {
                    Ok(u) => u,
                    Err(err) => {
                        eprintln!("[ha-runtime][zterm-relay] invalid ws url: {err}");
                        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                        continue;
                    }
                };
                match run_zterm_relay_host_session(Arc::clone(&rt), &ws_url, &host_id).await {
                    RelaySessionExit::AuthRejected => {
                        if let Ok(Some(new_tok)) = relay_auth_refresh(
                            &rt.client,
                            &creds.relay_base_url,
                            &creds.access_token,
                        )
                        .await
                        {
                            creds.access_token = new_tok;
                            if rt.load_standalone_zterm_auth().is_some() {
                                if let Err(err) = save_standalone_zterm_auth(&rt.config.data_root, &creds) {
                                    eprintln!("[ha-runtime][zterm-relay] save refreshed auth failed: {err}");
                                }
                            }
                            backoff_secs = 1;
                            continue;
                        }
                        backoff_secs = (backoff_secs * 2).min(15);
                    }
                    RelaySessionExit::Disconnected => {
                        backoff_secs = (backoff_secs * 2).min(15);
                    }
                }
                rt.zterm_relay_host_connected.store(false, Ordering::Relaxed);
                tokio::time::sleep(std::time::Duration::from_secs(backoff_secs)).await;
            }
        });
    }
}

enum RelaySessionExit {
    AuthRejected,
    Disconnected,
}

fn classify_relay_endpoint_kind(host: &str) -> &'static str {
    let lower = host.trim().to_ascii_lowercase();
    if lower.ends_with(".ts.net") {
        return "tailscale";
    }
    if let Ok(ip) = lower.parse::<std::net::Ipv4Addr>() {
        let o = ip.octets();
        if o[0] == 100 && (64..=127).contains(&o[1]) {
            return "tailscale";
        }
        if o[0] == 10
            || (o[0] == 192 && o[1] == 168)
            || (o[0] == 172 && (16..=31).contains(&o[1]))
        {
            return "lan";
        }
    }
    "ipv4"
}

fn build_structured_relay_endpoint(
    raw_url: &str,
    index: usize,
    default_port: u16,
    now_iso: &str,
) -> Option<Value> {
    let clean = raw_url.trim().trim_end_matches('/');
    if clean.is_empty() {
        return None;
    }
    let parsed = reqwest::Url::parse(clean).ok()?;
    let host = parsed.host_str()?.trim();
    if host.is_empty() {
        return None;
    }
    let port = parsed.port_or_known_default().unwrap_or(default_port).max(1);
    let kind = classify_relay_endpoint_kind(host);
    Some(json!({
        "id": format!("ha-ep-{kind}-{index}"),
        "kind": kind,
        "host": host,
        "port": port,
        "wsUrl": clean,
        "authRequired": false,
        "lastSeenAt": now_iso,
    }))
}

fn build_directory_update_envelope(rt: &KernelRuntime, host_id: &str) -> Value {
    let (lan_url, tailscale_url, _) = rt.local_network_endpoints();
    let mut raw_endpoints = Vec::new();
    if let Some(u) = tailscale_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        raw_endpoints.push(u.trim_end_matches('/').to_string());
    }
    if let Some(u) = lan_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let clean = u.trim_end_matches('/').to_string();
        if !raw_endpoints.contains(&clean) {
            raw_endpoints.push(clean);
        }
    }
    if let Some(adv) = rt.advertised_endpoint() {
        let clean = adv.trim().trim_end_matches('/').to_string();
        if !clean.is_empty() && !raw_endpoints.contains(&clean) {
            raw_endpoints.push(clean);
        }
    }
    let port = rt.gateway_port();
    let node_id = rt.local_node_id();
    let now_iso = chrono::Utc::now().to_rfc3339();
    let structured_endpoints: Vec<Value> = raw_endpoints
        .iter()
        .enumerate()
        .filter_map(|(idx, raw)| build_structured_relay_endpoint(raw, idx, port, &now_iso))
        .collect();
    json!({
        "type": "directory-update",
        "directory": {
            "endpoints": structured_endpoints,
            "apps": [{
                "appId": "humanagent",
                "instanceId": format!("ha-{}", std::process::id()),
                "version": env!("CARGO_PKG_VERSION"),
                "protocolVersion": 1,
                "status": if rt.has_active_tasks() { "busy" } else { "online" },
                "capabilities": [
                    "ha.http-tunnel.v1",
                    "ha.sse-resume.v1",
                    "ha.ota-range.v1"
                ],
                "metadata": {
                    "nodeId": node_id,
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

async fn run_zterm_relay_host_session(
    rt: Arc<KernelRuntime>,
    ws_url: &str,
    host_id: &str,
) -> RelaySessionExit {
    let connect_res =
        tokio::time::timeout(std::time::Duration::from_secs(12), tokio_tungstenite::connect_async(ws_url))
            .await;
    let Ok(Ok((ws_stream, _))) = connect_res else {
        if let Ok(Err(tokio_tungstenite::tungstenite::Error::Http(resp))) = connect_res {
            if resp.status().as_u16() == 401 {
                return RelaySessionExit::AuthRejected;
            }
        }
        return RelaySessionExit::Disconnected;
    };

    let (mut sink, mut stream) = ws_stream.split();
    let (tx, mut rx) = mpsc::channel::<Message>(256);

    let writer = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            let send_res =
                tokio::time::timeout(std::time::Duration::from_secs(10), sink.send(msg)).await;
            if !matches!(send_res, Ok(Ok(()))) {
                break;
            }
        }
    });

    let mut ping_iv = tokio::time::interval(std::time::Duration::from_secs(PING_INTERVAL_SECS));
    let mut dir_iv = tokio::time::interval(std::time::Duration::from_secs(DIR_REFRESH_SECS));
    // First tick fires immediately; skip so we wait for relay-ready before publishing directory.
    ping_iv.tick().await;
    dir_iv.tick().await;

    let mut sse_tasks: HashMap<(String, String), JoinHandle<()>> = HashMap::new();
    let mut exit_reason = RelaySessionExit::Disconnected;

    loop {
        tokio::select! {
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
                let Some(Ok(frame)) = incoming else {
                    break;
                };
                match frame {
                    Message::Text(text) => {
                        let Ok(val) = serde_json::from_str::<Value>(&text) else {
                            continue;
                        };
                        let env_type = val.get("type").and_then(Value::as_str).unwrap_or("");
                        if env_type == "relay-ready" {
                            rt.zterm_relay_host_connected.store(true, Ordering::Relaxed);
                            let dir = build_directory_update_envelope(&rt, host_id);
                            if tx.send(Message::Text(dir.to_string().into())).await.is_err() {
                                break;
                            }
                        } else if env_type == "relay-error" {
                            eprintln!("[ha-runtime][zterm-relay] relay-error: {val}");
                        } else if env_type == "relay-peer-close" {
                            if let Some(peer_id) = val.get("peerId").and_then(Value::as_str) {
                                sse_tasks.retain(|(p, _), handle| {
                                    if p == peer_id {
                                        handle.abort();
                                        false
                                    } else {
                                        true
                                    }
                                });
                            }
                        } else if env_type == "relay-signal" {
                            let Some(peer_id) = val.get("peerId").and_then(Value::as_str).map(str::to_string) else {
                                continue;
                            };
                            let Some(msg) = val.get("message") else {
                                continue;
                            };
                            handle_relay_peer_signal(
                                &rt,
                                host_id,
                                &peer_id,
                                msg,
                                &tx,
                                &mut sse_tasks,
                            );
                        }
                    }
                    Message::Ping(payload) => {
                        if tx.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Message::Close(frame_opt) => {
                        if let Some(cf) = frame_opt {
                            if u16::from(cf.code) == 4001 {
                                exit_reason = RelaySessionExit::AuthRejected;
                            }
                        }
                        break;
                    }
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

fn handle_relay_peer_signal(
    rt: &Arc<KernelRuntime>,
    host_id: &str,
    peer_id: &str,
    msg: &Value,
    tx: &mpsc::Sender<Message>,
    sse_tasks: &mut HashMap<(String, String), JoinHandle<()>>,
) {
    let msg_type = msg.get("type").and_then(Value::as_str).unwrap_or("");
    match ha_operators::runtime_wire_op::parse_zterm_relay_peer_signal_kind(msg_type) {
        Some(ha_operators::runtime_wire_op::ZTermRelayPeerSignalKind::HaPing) => {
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
                eprintln!("[ha-runtime][zterm-relay] enqueue ha-pong failed: {err}");
            }
        }
        Some(ha_operators::runtime_wire_op::ZTermRelayPeerSignalKind::HaHttpReq) => {
            let request_id = msg
                .get("requestId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let method = msg
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or("GET")
                .to_string();
            let path = msg
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or("/")
                .to_string();
            let query = msg
                .get("query")
                .and_then(Value::as_str)
                .map(str::to_string)
                .filter(|s| !s.is_empty());
            let mut headers = std::collections::BTreeMap::new();
            if let Some(obj) = msg.get("headers").and_then(Value::as_object) {
                for (k, v) in obj {
                    if let Some(sv) = v.as_str() {
                        headers.insert(k.clone(), sv.to_string());
                    }
                }
            }
            let body_utf8 = msg
                .get("body")
                .and_then(Value::as_str)
                .map(str::to_string);
            let rt_clone = Arc::clone(rt);
            let tx_clone = tx.clone();
            let peer = peer_id.to_string();
            tokio::spawn(async move {
                let req = ZTermHttpTunnelRequest {
                    request_id: request_id.clone(),
                    method,
                    path,
                    query,
                    headers,
                    body_utf8,
                };
                let resp = rt_clone.execute_local_http_tunnel_request_ext(&req).await;
                let accepts_gzip = req.headers.iter().any(|(k, v)| {
                    k.eq_ignore_ascii_case("accept-encoding")
                        && v.to_ascii_lowercase().contains("gzip")
                });
                let mut content_encoding: Option<&'static str> = None;
                let mut is_base64 = resp.body_base64.is_some();
                let mut body_utf8 = resp.body_utf8.unwrap_or_default();
                let mut body_base64 = resp.body_base64;
                if !is_base64
                    && accepts_gzip
                    && body_utf8.len() > 2048
                    && resp.content_type.to_ascii_lowercase().contains("json")
                {
                    use std::io::Write;
                    let mut enc = flate2::write::GzEncoder::new(
                        Vec::new(),
                        flate2::Compression::fast(),
                    );
                    if enc.write_all(body_utf8.as_bytes()).is_ok() {
                        if let Ok(gz) = enc.finish() {
                            let b64 = ha_types::base64_encode(&gz);
                            if b64.len() < body_utf8.len() {
                                body_base64 = Some(b64);
                                body_utf8.clear();
                                is_base64 = true;
                                content_encoding = Some("gzip");
                            }
                        }
                    }
                }
                let mut msg = json!({
                    "type": "ha-http-resp",
                    "requestId": resp.request_id,
                    "status": resp.status,
                    "contentType": resp.content_type,
                    "headers": resp.headers,
                    "isBase64": is_base64,
                    "body": body_utf8,
                });
                if let Some(ce) = content_encoding {
                    msg["contentEncoding"] = Value::String(ce.to_string());
                }
                if let Some(b64) = body_base64 {
                    msg["bodyBase64"] = Value::String(b64);
                }
                let env = json!({
                    "type": "relay-signal",
                    "peerId": peer,
                    "message": msg,
                });
                if let Err(err) = tx_clone.send(Message::Text(env.to_string().into())).await {
                    eprintln!("[ha-runtime][zterm-relay] send ha-http-resp failed: {err}");
                }
            });
        }
        Some(ha_operators::runtime_wire_op::ZTermRelayPeerSignalKind::HaSseSub) => {
            let stream_id = msg
                .get("streamId")
                .and_then(Value::as_str)
                .unwrap_or("main")
                .to_string();
            let active = msg.get("active").and_then(Value::as_bool).unwrap_or(true);
            let key = (peer_id.to_string(), stream_id.clone());
            if let Some(old) = sse_tasks.remove(&key) {
                old.abort();
            }
            if !active {
                return;
            }
            let since_seq = msg.get("sinceSeq").and_then(Value::as_u64);
            let client_boot = msg
                .get("bootId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let rt_clone = Arc::clone(rt);
            let tx_clone = tx.clone();
            let peer = peer_id.to_string();
            let handle = tokio::spawn(async move {
                stream_relay_sse_to_peer(rt_clone, tx_clone, peer, stream_id, since_seq, client_boot)
                    .await;
            });
            sse_tasks.insert(key, handle);
        }
        None => {}
    }
}

async fn send_sse_event_to_peer(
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

async fn stream_relay_sse_to_peer(
    rt: Arc<KernelRuntime>,
    tx: mpsc::Sender<Message>,
    peer_id: String,
    stream_id: String,
    since: Option<u64>,
    client_boot: Option<String>,
) {
    let tasks_version = rt.tasks_version();
    let server_boot_id = rt.boot_id();
    let boot_mismatch = client_boot
        .as_deref()
        .is_some_and(|b| b != server_boot_id);
    let mut resume = rt.resume_sse_frames(since);
    let mut last_seq = resume.latest_seq;

    if boot_mismatch || resume.gap.is_some() {
        let lagged = resume
            .gap
            .as_ref()
            .map(|gap| gap.latest_seq.saturating_sub(gap.requested_since).max(1))
            .unwrap_or_else(|| resume.latest_seq.max(1));
        if !send_sse_event_to_peer(
            &tx,
            &peer_id,
            &stream_id,
            "snapshot",
            None,
            json!({
                "tasksVersion": tasks_version,
                "lagged": lagged,
                "latestSeq": resume.latest_seq,
                "resync": true,
                "bootId": server_boot_id,
            }),
        )
        .await
        {
            return;
        }
    } else {
        if since.is_none() {
            if !send_sse_event_to_peer(
                &tx,
                &peer_id,
                &stream_id,
                "snapshot",
                None,
                json!({
                    "tasksVersion": tasks_version,
                    "seq": resume.latest_seq,
                    "bootId": server_boot_id,
                }),
            )
            .await
            {
                return;
            }
        }
        for frame in &resume.replay {
            let parsed = serde_json::from_slice::<Value>(&frame.json_bytes)
                .unwrap_or_else(|_| json!({}));
            if !send_sse_event_to_peer(&tx, &peer_id, &stream_id, "update", Some(frame.seq), parsed)
                .await
            {
                return;
            }
        }
        if since.is_some() {
            if !send_sse_event_to_peer(
                &tx,
                &peer_id,
                &stream_id,
                "update",
                Some(resume.latest_seq),
                json!({
                    "kind": "stream.caught_up",
                    "seq": resume.latest_seq,
                    "replayed": resume.replay.len(),
                    "bootId": server_boot_id,
                }),
            )
            .await
            {
                return;
            }
        }
    }

    let mut hb_iv = tokio::time::interval(std::time::Duration::from_secs(SSE_HEARTBEAT_SECS));
    hb_iv.tick().await;
    loop {
        tokio::select! {
            _ = hb_iv.tick() => {
                if !send_sse_event_to_peer(
                    &tx,
                    &peer_id,
                    &stream_id,
                    "heartbeat",
                    None,
                    json!({ "ts": chrono::Utc::now().timestamp_millis() }),
                ).await {
                    break;
                }
            }
            ev = resume.rx.recv() => {
                match ev {
                    Ok(frame) => {
                        if frame.seq <= last_seq {
                            continue;
                        }
                        last_seq = frame.seq;
                        let parsed = serde_json::from_slice::<Value>(&frame.json_bytes)
                            .unwrap_or_else(|_| json!({}));
                        if !send_sse_event_to_peer(&tx, &peer_id, &stream_id, "update", Some(frame.seq), parsed).await {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        if !send_sse_event_to_peer(
                            &tx,
                            &peer_id,
                            &stream_id,
                            "snapshot",
                            None,
                            json!({ "lagged": skipped }),
                        ).await {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn relay_host_session_registers_replies_ping_and_streams_sse_heartbeat() {
        let tmp = tempfile::Builder::new()
            .prefix("ha-zterm-relay-host-")
            .tempdir_in(ha_types::test_tmp_root())
            .expect("tempdir");
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(tmp.path().to_path_buf()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let host_id = rt.zterm_relay_host_id();
        assert!(host_id.starts_with("ha-"));

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let ws_url = format!("ws://{addr}/ws/host?token=test&hostId={host_id}");

        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.expect("accept");
            let mut ws = tokio_tungstenite::accept_async(tcp).await.expect("ws accept");
            // 1. Send relay-ready
            ws.send(Message::Text(
                json!({ "type": "relay-ready", "hostId": "ha-test" }).to_string().into(),
            ))
            .await
            .unwrap();
            // 2. Expect directory-update strictly matching ZTerm RELAY_ALLOWED_FIELD_RULES
            let dir_msg = ws.next().await.unwrap().unwrap().into_text().unwrap();
            let dir_val: Value = serde_json::from_str(&dir_msg).unwrap();
            assert_eq!(dir_val["type"], "directory-update");
            assert!(dir_val["directory"]["publishedAt"].as_str().is_some_and(|s| s.contains('T')));
            let eps = dir_val["directory"]["endpoints"].as_array().unwrap();
            for ep in eps {
                assert!(ep["id"].as_str().is_some_and(|s| !s.is_empty()));
                assert!(matches!(ep["kind"].as_str(), Some("tailscale" | "lan" | "ipv4")));
                assert_eq!(ep["authRequired"], false);
                assert!(ep["lastSeenAt"].as_str().is_some_and(|s| s.contains('T')));
                for k in ep.as_object().unwrap().keys() {
                    assert!(matches!(
                        k.as_str(),
                        "id" | "kind" | "host" | "port" | "wsUrl" | "relayHostId" | "authToken" | "authRequired" | "lastSeenAt"
                    ));
                }
            }
            let app = &dir_val["directory"]["apps"][0];
            assert_eq!(app["appId"], "humanagent");
            assert_eq!(app["protocolVersion"], 1);
            assert!(app["updatedAt"].as_str().is_some_and(|s| s.contains('T')));
            let caps = app["capabilities"].as_array().unwrap();
            assert!(caps.iter().any(|c| c == "ha.http-tunnel.v1"));
            assert!(caps.iter().any(|c| c == "ha.ota-range.v1"));

            // 3. Send ha-ping -> expect ha-pong
            ws.send(Message::Text(
                json!({
                    "type": "relay-signal",
                    "peerId": "peer-1",
                    "message": { "type": "ha-ping", "ts": 12345 }
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
            let pong_msg = ws.next().await.unwrap().unwrap().into_text().unwrap();
            let pong_val: Value = serde_json::from_str(&pong_msg).unwrap();
            assert_eq!(pong_val["type"], "relay-signal");
            assert_eq!(pong_val["peerId"], "peer-1");
            assert_eq!(pong_val["message"]["type"], "ha-pong");
            assert_eq!(pong_val["message"]["ts"], 12345);

            // 4. Subscribe SSE -> expect initial snapshot
            ws.send(Message::Text(
                json!({
                    "type": "relay-signal",
                    "peerId": "peer-1",
                    "message": { "type": "ha-sse-sub", "streamId": "s1", "active": true }
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
            let snap_msg = ws.next().await.unwrap().unwrap().into_text().unwrap();
            let snap_val: Value = serde_json::from_str(&snap_msg).unwrap();
            assert_eq!(snap_val["message"]["type"], "ha-sse-event");
            assert_eq!(snap_val["message"]["streamId"], "s1");
            assert_eq!(snap_val["message"]["event"], "snapshot");

            // 5. Close peer and disconnect cleanly
            ws.send(Message::Text(
                json!({ "type": "relay-peer-close", "peerId": "peer-1" }).to_string().into(),
            ))
            .await
            .unwrap();
            let _ = ws.close(None).await;
        });

        let exit = run_zterm_relay_host_session(Arc::clone(&rt), &ws_url, &host_id).await;
        assert!(matches!(exit, RelaySessionExit::Disconnected));
        assert!(!rt.is_zterm_relay_host_connected());
        server.await.unwrap();
    }
}
