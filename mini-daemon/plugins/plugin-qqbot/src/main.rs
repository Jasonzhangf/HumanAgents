//! Plane 3 — Pure-Rust Edge Gateway Sidecar: `plugin-qqbot`.
//!
//! Zero Node.js / zero `qqbot-bridge.mjs`. Preserves state-file compatibility with
//! `~/.humanagent/qqbot/state/` and implements full REST + RFC 6455 WS Gateway.

mod api;
mod gateway;
mod routing;
mod state;

use api::{resolve_bot_profile, send_media, send_text, MediaSendArgs, TextSendArgs};
use gateway::{spawn_gateway, stop_gateway};
use mini_config::{PluginKind, PluginRiskTier};
use plugin_common::{
    build_meta, opt_str, resolve_data_root, run_sidecar_server, FnSidecarService, RpcServiceError,
    SidecarCallContext, SidecarTransportConfig,
};
use routing::canonical_rpc_method;
use serde_json::{json, Value};
use state::{
    generate_pairing_file, load_active_credentials, load_all_credentials, mask_id, now_iso,
    read_active_app_id, read_json_safe, read_target, save_all_credentials,
    write_active_app_id, write_json_0600, QqOutboundSenderMeta, RuntimeConfig, SharedQqState,
};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

async fn build_status(state: &Arc<Mutex<SharedQqState>>, version: &str) -> Result<Value, RpcServiceError> {
    let (state_dir, gw_running, gw_connected, gw_event) = {
        let guard = state.lock().map_err(|e| RpcServiceError::internal(format!("state lock poisoned: {e}")))?;
        let (running, connected, ev) = if let Some(ref h) = guard.gateway {
            let alive = !h.task.is_finished();
            let conn = alive && h.connected.load(Ordering::Relaxed);
            let label = h.event.lock().map(|g| g.clone()).unwrap_or_else(|_| "unknown".to_string());
            (alive, conn, if alive { label } else { "stopped".to_string() })
        } else {
            (false, false, "stopped".to_string())
        };
        (guard.config.state_dir.clone(), running, connected, ev)
    };

    let all_creds = load_all_credentials(&state_dir);
    let active_creds = load_active_credentials(&state_dir).ok();
    let mut bots = Vec::with_capacity(all_creds.len());
    for c in &all_creds {
        let prof = resolve_bot_profile(state, c, &state_dir, false).await;
        let masked = mask_id(&c.app_id);
        let is_active = active_creds.as_ref().is_some_and(|a| a.app_id == c.app_id);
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
        .find(|b| b.get("isActive").and_then(Value::as_bool).unwrap_or(false))
        .or_else(|| bots.first());
    let target = read_target(&state_dir);
    let gw_file = read_json_safe(&state_dir.join("gateway-status.json"));
    let pairing_code = state::read_active_pair_code(&state_dir);
    let qr_session = read_json_safe(&state_dir.join("qr-session.json")).map(|q| {
        json!({
            "status": q.get("status").cloned().unwrap_or(Value::Null),
            "code": q.get("code").cloned().unwrap_or(Value::Null),
            "qrUrl": q.get("qrUrl").cloned().unwrap_or(Value::Null),
            "qrDataUrl": q.get("qrDataUrl").cloned().unwrap_or(Value::Null),
            "appIdMasked": q.get("appId").and_then(Value::as_str).map(mask_id),
            "error": q.get("error").cloned().unwrap_or(Value::Null),
            "expiresAt": q.get("expiresAt").cloned().unwrap_or(Value::Null),
            "updatedAt": q.get("updatedAt").cloned().unwrap_or(Value::Null),
        })
    });

    Ok(json!({
        "ok": true,
        "channel": "qqbot",
        "engine": "rust-native",
        "pluginVersion": version,
        "stateDir": state_dir.display().to_string(),
        "hasCredentials": active_creds.is_some(),
        "activeAppId": active_bot.and_then(|b| b.get("appId")).cloned().unwrap_or(Value::Null),
        "appIdMasked": active_bot.and_then(|b| b.get("appIdMasked")).cloned().unwrap_or(Value::Null),
        "botName": active_bot.and_then(|b| b.get("botName")).cloned().unwrap_or(Value::Null),
        "bots": bots,
        "targetBound": target.is_some(),
        "targetScope": target.as_ref().map(|t| t.scope.as_str()),
        "targetMasked": target.as_ref().map(|t| mask_id(&t.target_id)),
        "targetBoundAt": target.as_ref().and_then(|t| t.bound_at.as_deref()),
        "gatewayRunning": gw_running,
        "gatewayConnected": gw_connected,
        "connected": gw_connected,
        "gatewayEvent": gw_event,
        "gatewayUpdatedAt": gw_file.and_then(|g| g.get("updatedAt").cloned()).unwrap_or(Value::Null),
        "pairingCode": pairing_code,
        "pairingActive": pairing_code.is_some(),
        "qrSession": qr_session,
    }))
}

fn advertised_methods() -> Vec<&'static str> {
    vec![
        "qqbot.status",
        "qqbot.start",
        "qqbot.gateway_start",
        "qqbot.stop",
        "qqbot.gateway_stop",
        "qqbot.send",
        "qqbot.pair_code",
        "qqbot.select_bot",
        "qqbot.remove_bot",
        "qqbot.qr_start",
        "qqbot.qr_cancel",
    ]
}

#[derive(Clone, Copy)]
enum QqbotMethod {
    Status,
    Start,
    Stop,
    PairCode,
    QrStart,
    QrCancel,
    SelectBot,
    RemoveBot,
    Send,
}

// @table:protocols object=QqbotMethod module=plugin_qqbot dir=in protocol=qqbot_dispatch
const QQBOT_METHOD_TABLE: &[(&str, QqbotMethod)] = &[
    ("qqbot.status", QqbotMethod::Status),
    ("qqbot.start", QqbotMethod::Start),
    ("qqbot.stop", QqbotMethod::Stop),
    ("qqbot.pair_code", QqbotMethod::PairCode),
    ("qqbot.qr_start", QqbotMethod::QrStart),
    ("qqbot.qr_cancel", QqbotMethod::QrCancel),
    ("qqbot.select_bot", QqbotMethod::SelectBot),
    ("qqbot.remove_bot", QqbotMethod::RemoveBot),
    ("qqbot.send", QqbotMethod::Send),
];

// @table:protocols object=QqbotMethodAlias module=plugin_qqbot dir=in protocol=qqbot_alias
const QQBOT_LOCAL_ALIAS_TABLE: &[(&str, &str)] = &[
    ("qqbot.gateway_start", "qqbot.start"),
    ("qqbot.gateway_stop", "qqbot.stop"),
];

fn resolve_qqbot_method(method: &str) -> Option<&'static str> {
    let normalized = appsdk_table_engine::find_rule(QQBOT_LOCAL_ALIAS_TABLE, |(a, _)| *a == method)
        .ok()
        .flatten()
        .map(|(_, c)| *c)
        .unwrap_or(method);
    canonical_rpc_method(normalized)
}

async fn handle_method(
    method: &str,
    params: Value,
    _ctx: &SidecarCallContext,
    version: &str,
    state: &Arc<Mutex<SharedQqState>>,
) -> Result<Value, RpcServiceError> {
    let Some(canon) = resolve_qqbot_method(method) else {
        return Err(RpcServiceError::method_not_found("plugin-qqbot", method));
    };
    let Some((_, action)) = appsdk_table_engine::find_rule(QQBOT_METHOD_TABLE, |(m, _)| *m == canon)
        .map_err(|e| RpcServiceError::internal(format!("qqbot method table error: {e}")))?
    else {
        return Err(RpcServiceError::method_not_found("plugin-qqbot", method));
    };
    let state_dir = state
        .lock()
        .map_err(|e| RpcServiceError::internal(format!("state lock poisoned: {e}")))?
        .config
        .state_dir
        .clone();

    match action {
        QqbotMethod::Status => build_status(state, version).await,
        QqbotMethod::Start => {
            if let Some(app_id) = opt_str(&params, "appId").or_else(|| opt_str(&params, "botId")) {
                write_active_app_id(&state_dir, Some(app_id)).map_err(RpcServiceError::internal)?;
            }
            let creds = load_active_credentials(&state_dir).map_err(RpcServiceError::invalid_params)?;
            spawn_gateway(state, creds).map_err(RpcServiceError::internal)?;
            let status = build_status(state, version).await?;
            Ok(json!({ "ok": true, "engine": "rust-native", "status": status }))
        }
        QqbotMethod::Stop => {
            stop_gateway(state).map_err(RpcServiceError::internal)?;
            Ok(json!({ "ok": true, "stopped": true, "engine": "rust-native" }))
        }
        QqbotMethod::PairCode => {
            generate_pairing_file(&state_dir).map_err(RpcServiceError::internal)
        }
        QqbotMethod::QrStart => {
            let pair = generate_pairing_file(&state_dir).map_err(RpcServiceError::internal)?;
            let qr = json!({
                "status": "pair_code_ready",
                "code": pair.get("code").cloned().unwrap_or(Value::Null),
                "expiresAt": pair.get("expiresAt").cloned().unwrap_or(Value::Null),
                "updatedAt": now_iso(),
            });
            write_json_0600(&state_dir.join("qr-session.json"), &qr)
                .map_err(RpcServiceError::internal)?;
            Ok(json!({ "ok": true, "engine": "rust-native", "qrSession": qr }))
        }
        QqbotMethod::QrCancel => {
            for name in ["qr-session.json", "pairing.json"] {
                let p = state_dir.join(name);
                if let Err(e) = std::fs::remove_file(&p) {
                    if e.kind() != std::io::ErrorKind::NotFound {
                        return Err(RpcServiceError::internal(format!("remove {} failed: {e}", p.display())));
                    }
                }
            }
            Ok(json!({ "ok": true, "cancelled": true }))
        }
        QqbotMethod::SelectBot => {
            let app_id = opt_str(&params, "appId")
                .or_else(|| opt_str(&params, "botId"))
                .ok_or_else(|| RpcServiceError::invalid_params("appId is required"))?;
            let all = load_all_credentials(&state_dir);
            let found = all
                .into_iter()
                .find(|c| c.app_id == app_id)
                .ok_or_else(|| RpcServiceError::invalid_params(format!("bot appId not found: {}", mask_id(app_id))))?;
            write_active_app_id(&state_dir, Some(&found.app_id)).map_err(RpcServiceError::internal)?;
            let prof = resolve_bot_profile(state, &found, &state_dir, true).await;
            let status = build_status(state, version).await?;
            Ok(json!({
                "ok": true,
                "selected": {
                    "appId": found.app_id,
                    "appIdMasked": mask_id(&found.app_id),
                    "botName": prof.and_then(|p| p.bot_name),
                },
                "status": status,
            }))
        }
        QqbotMethod::RemoveBot => {
            let app_id = opt_str(&params, "appId")
                .or_else(|| opt_str(&params, "botId"))
                .ok_or_else(|| RpcServiceError::invalid_params("appId is required"))?;
            let all = load_all_credentials(&state_dir);
            let remaining: Vec<_> = all.into_iter().filter(|c| c.app_id != app_id).collect();
            save_all_credentials(&state_dir, &remaining).map_err(RpcServiceError::internal)?;
            let active_id = read_active_app_id(&state_dir);
            let next_active = remaining.first().map(|c| c.app_id.as_str());
            if active_id.as_deref() == Some(app_id) {
                write_active_app_id(&state_dir, next_active).map_err(RpcServiceError::internal)?;
            }
            if remaining.is_empty() {
                stop_gateway(state).map_err(RpcServiceError::internal)?;
            }
            let status = build_status(state, version).await?;
            Ok(json!({
                "ok": true,
                "removedAppId": mask_id(app_id),
                "remainingCount": remaining.len(),
                "activeAppId": next_active,
                "status": status,
            }))
        }
        QqbotMethod::Send => {
            let creds = load_active_credentials(&state_dir).map_err(RpcServiceError::invalid_params)?;
            let saved_target = read_target(&state_dir);
            let scope = opt_str(&params, "scope")
                .or_else(|| saved_target.as_ref().map(|t| t.scope.as_str()))
                .unwrap_or("c2c");
            let target_id = opt_str(&params, "targetId")
                .or_else(|| opt_str(&params, "to"))
                .or_else(|| saved_target.as_ref().map(|t| t.target_id.as_str()))
                .ok_or_else(|| RpcServiceError::invalid_params("no bound QQ target yet"))?;
            let sender_meta: Option<QqOutboundSenderMeta> = params
                .get("senderMeta")
                .and_then(|v| serde_json::from_value(v.clone()).ok());
            if let Some(img) = opt_str(&params, "imagePath") {
                return send_media(
                    state,
                    &creds,
                    &state_dir,
                    MediaSendArgs {
                        scope,
                        target_id,
                        kind: "image",
                        file_path: img,
                        file_name: opt_str(&params, "fileName"),
                        caption: opt_str(&params, "text"),
                        sender_meta: sender_meta.as_ref(),
                    },
                )
                .await
                .map_err(RpcServiceError::internal);
            }
            if let Some(fp) = opt_str(&params, "filePath") {
                return send_media(
                    state,
                    &creds,
                    &state_dir,
                    MediaSendArgs {
                        scope,
                        target_id,
                        kind: "file",
                        file_path: fp,
                        file_name: opt_str(&params, "fileName"),
                        caption: opt_str(&params, "text"),
                        sender_meta: sender_meta.as_ref(),
                    },
                )
                .await
                .map_err(RpcServiceError::internal);
            }
            let text = opt_str(&params, "text")
                .ok_or_else(|| RpcServiceError::invalid_params("text, imagePath, or filePath is required"))?;
            send_text(
                state,
                &creds,
                &state_dir,
                TextSendArgs {
                    scope,
                    target_id,
                    text,
                    reply_msg_id: opt_str(&params, "replyMsgId"),
                    sender_meta: sender_meta.as_ref(),
                },
            )
            .await
            .map_err(RpcServiceError::internal)
        }
    }
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let data_root = resolve_data_root(&json!({}));
    let config = RuntimeConfig::from_env(&data_root);
    let state_dir = config.state_dir.clone();
    let state = Arc::new(Mutex::new(SharedQqState::new(config)));
    let disable_autostart = std::env::var("HA_QQBOT_DISABLE_AUTOSTART").as_deref() == Ok("1");
    let in_rehearsal = !std::env::var("HA_REHEARSAL_MODE").unwrap_or_default().is_empty();
    if !disable_autostart && !in_rehearsal {
        if let Ok(creds) = load_active_credentials(&state_dir) {
            if let Err(err) = spawn_gateway(&state, creds) {
                eprintln!("[plugin-qqbot] auto-start gateway failed: {err}");
            }
        }
    }
    let meta = build_meta(
        "plugin-qqbot",
        "0.2.0",
        PluginKind::EdgeGateway,
        PluginRiskTier::High,
        vec!["gateway.qqbot", "channel.inbound", "channel.outbound", "ws.rfc6455"],
        advertised_methods(),
    );
    let version = meta.version.clone();
    let svc = FnSidecarService::new(meta, move |method, params, ctx| {
        let ver = version.clone();
        let st = Arc::clone(&state);
        Box::pin(async move { handle_method(method, params, ctx, &ver, &st).await })
    });
    run_sidecar_server(svc, SidecarTransportConfig::from_env_and_args()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use plugin_common::DrainController;
    use std::path::PathBuf;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::Message;

    fn test_temp_dir(label: &str) -> PathBuf {
        let dir = PathBuf::from(format!(
            "/Volumes/extension/tmp/humanagent/plugin-qqbot-test-{label}-{}-{}",
            std::process::id(),
            state::next_seq()
        ));
        std::fs::create_dir_all(&dir).expect("create test temp dir");
        dir
    }

    fn test_ctx() -> SidecarCallContext {
        SidecarCallContext {
            rehearsal_mode: None,
            drain: Arc::new(DrainController::default()),
        }
    }

    async fn read_http_request(stream: &mut tokio::net::TcpStream) -> (String, String, String) {
        let mut buf = Vec::with_capacity(4096);
        let mut chunk = [0u8; 2048];
        let mut expected_total: Option<usize> = None;
        loop {
            let n = stream.read(&mut chunk).await.expect("read http req");
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if expected_total.is_none() {
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let hdr = String::from_utf8_lossy(&buf[..pos]);
                    let content_len = hdr
                        .lines()
                        .find_map(|line| {
                            let lower = line.to_ascii_lowercase();
                            lower.strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    expected_total = Some(pos + 4 + content_len);
                }
            }
            if let Some(total) = expected_total {
                if buf.len() >= total {
                    break;
                }
            }
        }
        let raw = String::from_utf8_lossy(&buf).to_string();
        let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
        let first = head.lines().next().unwrap_or("");
        let mut parts = first.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let path = parts.next().unwrap_or("").to_string();
        (method, path, body.to_string())
    }

    async fn send_http_json(stream: &mut tokio::net::TcpStream, status: &str, body: Value) {
        let payload = body.to_string();
        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            payload.len(),
            payload
        );
        stream.write_all(resp.as_bytes()).await.expect("write http resp");
        stream.flush().await.expect("flush http resp");
    }

    #[tokio::test]
    async fn gateway_identify_heartbeat_pairing_dispatch_and_receipts() {
        let dir = test_temp_dir("e2e");
        let sent_messages: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let callbacks: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let ws_seen: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));

        let ws_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock ws");
        let ws_addr = ws_listener.local_addr().expect("ws addr");
        let ws_url = format!("ws://{ws_addr}/websocket");

        let http_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock http");
        let http_addr = http_listener.local_addr().expect("http addr");
        let http_base = format!("http://{http_addr}");

        let ws_seen_srv = Arc::clone(&ws_seen);
        let ws_task = tokio::spawn(async move {
            let (tcp, _) = ws_listener.accept().await.expect("accept ws");
            let mut ws = tokio_tungstenite::accept_async(tcp).await.expect("ws handshake");
            ws.send(Message::Text(json!({ "op": 10, "d": { "heartbeat_interval": 80 } }).to_string().into()))
                .await
                .expect("send hello");

            let mut got_identify = false;
            let mut got_heartbeat = false;
            for _ in 0..10 {
                let Some(Ok(Message::Text(raw))) = tokio::time::timeout(Duration::from_secs(3), ws.next()).await.ok().flatten() else {
                    break;
                };
                let val: Value = serde_json::from_str(&raw).expect("parse client ws json");
                let op = val.get("op").and_then(Value::as_u64).unwrap_or(999);
                ws_seen_srv.lock().expect("lock ws_seen").push(val.clone());
                if op == 2 {
                    got_identify = true;
                    ws.send(Message::Text(json!({
                        "op": 0,
                        "s": 1,
                        "t": "READY",
                        "d": { "session_id": "sess-test-1" }
                    }).to_string().into())).await.expect("send ready");
                } else if op == 1 {
                    got_heartbeat = true;
                    ws.send(Message::Text(json!({ "op": 11 }).to_string().into())).await.expect("send hb ack");
                }
                if got_identify && got_heartbeat {
                    ws.send(Message::Text(json!({
                        "op": 0,
                        "s": 2,
                        "t": "C2C_MESSAGE_CREATE",
                        "d": {
                            "id": "m-pair-1",
                            "author": { "user_openid": "openid-alice-12345" },
                            "content": "PAIRME1"
                        }
                    }).to_string().into())).await.expect("send pair msg");
                    tokio::time::sleep(Duration::from_millis(80)).await;
                    ws.send(Message::Text(json!({
                        "op": 0,
                        "s": 3,
                        "t": "C2C_MESSAGE_CREATE",
                        "d": {
                            "id": "m-chat-2",
                            "author": { "user_openid": "openid-alice-12345" },
                            "content": "[proj-alpha] hello from qq"
                        }
                    }).to_string().into())).await.expect("send chat msg");
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        });

        let sent_srv = Arc::clone(&sent_messages);
        let cb_srv = Arc::clone(&callbacks);
        let ws_url_srv = ws_url.clone();
        let http_task = tokio::spawn(async move {
            for _ in 0..16 {
                let Ok((mut stream, _)) = tokio::time::timeout(Duration::from_secs(3), http_listener.accept()).await.unwrap_or_else(|_| Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "done"))) else {
                    break;
                };
                let (method, path, body) = read_http_request(&mut stream).await;
                let parsed_body: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                if path == "/app/getAppAccessToken" {
                    send_http_json(&mut stream, "200 OK", json!({ "access_token": "tok-123", "expires_in": 7200 })).await;
                } else if path == "/gateway" {
                    send_http_json(&mut stream, "200 OK", json!({ "url": ws_url_srv })).await;
                } else if path == "/users/@me" {
                    send_http_json(&mut stream, "200 OK", json!({ "id": "bot-1", "username": "MiniTestBot" })).await;
                } else if path.starts_with("/v2/users/") && path.ends_with("/messages") && method == "POST" {
                    sent_srv.lock().expect("lock sent").push(parsed_body);
                    send_http_json(&mut stream, "200 OK", json!({
                        "id": "out-msg-1",
                        "timestamp": "2027-01-01T00:00:00Z",
                        "ext_info": { "ref_idx": "ref-xyz" }
                    })).await;
                } else if path == "/api/chat" && method == "POST" {
                    cb_srv.lock().expect("lock cb").push(parsed_body);
                    send_http_json(&mut stream, "200 OK", json!({ "ok": true })).await;
                } else {
                    send_http_json(&mut stream, "404 Not Found", json!({ "error": path })).await;
                }
            }
        });

        write_json_0600(
            &dir.join("credentials.json"),
            &json!([{ "appId": "1029384756", "appSecret": "sec-1" }, { "appId": "999888777", "appSecret": "sec-2" }]),
        ).expect("write creds");
        write_json_0600(
            &dir.join("pairing.json"),
            &json!({ "code": "PAIRME1", "expiresAt": "2099-01-01T00:00:00Z" }),
        ).expect("write pairing");

        let cfg = RuntimeConfig {
            state_dir: dir.clone(),
            token_url: format!("{http_base}/app/getAppAccessToken"),
            api_base: http_base.clone(),
            gateway_callback_url: format!("{http_base}/api/chat"),
            min_heartbeat_ms: 50,
            allow_insecure_ws: true,
        };
        let st = Arc::new(Mutex::new(SharedQqState::new(cfg)));
        let ctx = test_ctx();

        handle_method("qqbot.start", json!({ "appId": "1029384756" }), &ctx, "0.2.0", &st).await.expect("qqbot.start");
        for _ in 0..40 {
            if !callbacks.lock().expect("lock cb").is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        assert!(ws_seen.lock().expect("lock ws").iter().any(|v| v["op"] == 2), "must send Identify");
        assert!(ws_seen.lock().expect("lock ws").iter().any(|v| v["op"] == 1), "must send Heartbeat");
        assert!(dir.join("target.json").exists(), "pairing must write target.json");
        assert!(!dir.join("pairing.json").exists(), "pairing must remove pairing.json");
        assert!(dir.join("inbox.jsonl").exists(), "chat dispatch must append inbox.jsonl");
        let cb_list = callbacks.lock().expect("lock cb").clone();
        assert_eq!(cb_list.len(), 1);
        assert_eq!(cb_list[0]["payload"]["routeKind"], "project");
        assert_eq!(cb_list[0]["payload"]["routeTarget"], "proj-alpha");
        assert_eq!(cb_list[0]["payload"]["body"], "hello from qq");

        let send_res = handle_method(
            "qqbot.send",
            json!({ "text": "[proj-alpha] reply ok", "senderMeta": { "address": "proj-alpha" } }),
            &ctx,
            "0.2.0",
            &st,
        ).await.expect("qqbot.send");
        assert_eq!(send_res["ok"], true);
        assert_eq!(send_res["refIdx"], "ref-xyz");
        let receipts = std::fs::read_to_string(dir.join("send-receipts.jsonl")).expect("read receipts");
        assert!(receipts.contains("out-msg-1"));
        let ref_index = read_json_safe(&dir.join("ref-index.json")).expect("read ref-index");
        assert_eq!(ref_index["ref-xyz"]["address"], "proj-alpha");

        let qr = handle_method("qqbot.qr_start", json!({}), &ctx, "0.2.0", &st).await.expect("qr_start");
        assert_eq!(qr["ok"], true);
        let cancel = handle_method("qqbot.qr_cancel", json!({}), &ctx, "0.2.0", &st).await.expect("qr_cancel");
        assert_eq!(cancel["cancelled"], true);

        let sel = handle_method("qqbot.select_bot", json!({ "appId": "999888777" }), &ctx, "0.2.0", &st).await.expect("select_bot");
        assert_eq!(sel["selected"]["appId"], "999888777");
        let rem = handle_method("qqbot.remove_bot", json!({ "appId": "999888777" }), &ctx, "0.2.0", &st).await.expect("remove_bot");
        assert_eq!(rem["remainingCount"], 1);
        let stop = handle_method("qqbot.stop", json!({}), &ctx, "0.2.0", &st).await.expect("stop");
        assert_eq!(stop["stopped"], true);

        ws_task.abort();
        http_task.abort();
        if let Err(err) = std::fs::remove_dir_all(&dir) {
            eprintln!("[test cleanup] remove {} failed: {err}", dir.display());
        }
    }

    #[tokio::test]
    async fn gateway_start_and_stop_aliases_route_cleanly() {
        let methods = advertised_methods();
        assert!(methods.contains(&"qqbot.gateway_start"));
        assert!(methods.contains(&"qqbot.gateway_stop"));
        assert_eq!(resolve_qqbot_method("qqbot.gateway_start"), Some("qqbot.start"));
        assert_eq!(resolve_qqbot_method("qqbot.gateway_stop"), Some("qqbot.stop"));

        let dir = test_temp_dir("aliases");
        let cfg = RuntimeConfig {
            state_dir: dir.clone(),
            token_url: "http://127.0.0.1:1/token".to_string(),
            api_base: "http://127.0.0.1:1".to_string(),
            gateway_callback_url: "http://127.0.0.1:1/api/chat".to_string(),
            min_heartbeat_ms: 50,
            allow_insecure_ws: true,
        };
        let st = Arc::new(Mutex::new(SharedQqState::new(cfg)));
        let ctx = test_ctx();

        // gateway_start reaches qqbot.start (fails on missing credentials, not method_not_found).
        let start_err = handle_method("qqbot.gateway_start", json!({}), &ctx, "0.2.0", &st)
            .await
            .expect_err("missing creds expected");
        assert_ne!(start_err.code, mini_config::JSONRPC_ERR_METHOD_NOT_FOUND);

        // gateway_stop routes cleanly to qqbot.stop.
        let stop_res = handle_method("qqbot.gateway_stop", json!({}), &ctx, "0.2.0", &st)
            .await
            .expect("qqbot.gateway_stop");
        assert_eq!(stop_res["ok"], true);
        assert_eq!(stop_res["stopped"], true);

        if let Err(err) = std::fs::remove_dir_all(&dir) {
            eprintln!("[test cleanup] remove {} failed: {err}", dir.display());
        }
    }

    #[test]
    fn resume_payload_and_routing_tables_behave() {
        let resume = gateway::build_auth_payload("tok", Some("sid-9"), Some(42));
        assert_eq!(resume["op"], routing::QQ_OP_RESUME);
        assert_eq!(resume["d"]["session_id"], "sid-9");
        assert_eq!(resume["d"]["seq"], 42);
        assert_eq!(routing::decide_ws_close_recovery(4004), (true, true));
        assert_eq!(routing::decide_ws_close_recovery(4009), (true, false));
        assert_eq!(
            routing::resolve_inbound_route("[mac2.codex] run tests", None),
            routing::ResolvedRoute::RemoteProject {
                machine_id: "mac2".into(),
                project: "codex".into(),
                body: "run tests".into(),
            }
        );
    }
}
