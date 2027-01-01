//! Pure-Rust RFC 6455 TLS WebSocket Gateway powered by `tokio-tungstenite`.
//!
//! Handles Hello, Heartbeat, Identify, Resume, Reconnect, InvalidSession, Dispatch
//! (`READY`, `RESUMED`, `C2C_MESSAGE_CREATE`), pairing bind/rebind, slash commands,
//! attachment download, `inbox.jsonl`, and project/CEO callbacks to `HA_GATEWAY_URL`.

use crate::api::{download_inbound_attachment, fetch_gateway_url, get_access_token, send_text, TextSendArgs};
use crate::routing::{
    classify_dispatch_event, classify_gateway_opcode, decide_ws_close_recovery,
    evaluate_pairing_bind_decision, extract_quote_info, format_slash_reply, parse_slash_command,
    post_chat_callback, reconnect_delay_ms, resolve_inbound_route, QqDispatchEventKind,
    QqGatewayOpcodeKind, QqPairingBindAction, ResolvedRoute, QQ_FULL_INTENTS, QQ_OP_HEARTBEAT,
    QQ_OP_IDENTIFY, QQ_OP_RESUME,
};
use crate::state::{
    append_jsonl_0600, next_seq, now_iso, read_active_pair_code, read_target,
    write_gateway_status, write_target, GatewayHandle, QqCredentials, SharedQqState,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::{HashSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::Message;

const DEDUP_RING_CAPACITY: usize = 500;

pub fn build_auth_payload(
    token: &str,
    session_id: Option<&str>,
    last_seq: Option<u64>,
) -> Value {
    match (session_id, last_seq) {
        (Some(sid), Some(seq)) => json!({
            "op": QQ_OP_RESUME,
            "d": {
                "token": format!("QQBot {token}"),
                "session_id": sid,
                "seq": seq,
            }
        }),
        _ => json!({
            "op": QQ_OP_IDENTIFY,
            "d": {
                "token": format!("QQBot {token}"),
                "intents": QQ_FULL_INTENTS,
                "shard": [0, 1],
            }
        }),
    }
}

pub fn stop_gateway(state: &Arc<Mutex<SharedQqState>>) -> Result<(), String> {
    let (old, state_dir) = {
        let mut guard = state.lock().map_err(|e| format!("state lock poisoned: {e}"))?;
        (guard.gateway.take(), guard.config.state_dir.clone())
    };
    if let Some(handle) = old {
        if let Err(err) = handle.stop_tx.send(true) {
            eprintln!("[plugin-qqbot] gateway stop signal skipped (receiver closed): {err}");
        }
        handle.task.abort();
    }
    if state_dir.join("gateway-status.json").exists() {
        write_gateway_status(&state_dir, "stopped", false, None)?;
    }
    Ok(())
}

pub fn spawn_gateway(
    state: &Arc<Mutex<SharedQqState>>,
    creds: QqCredentials,
) -> Result<(), String> {
    stop_gateway(state)?;
    let (state_dir, gateway_callback_url, min_hb_ms, allow_insecure_ws) = {
        let guard = state.lock().map_err(|e| format!("state lock poisoned: {e}"))?;
        (
            guard.config.state_dir.clone(),
            guard.config.gateway_callback_url.clone(),
            guard.config.min_heartbeat_ms,
            guard.config.allow_insecure_ws,
        )
    };
    let (stop_tx, stop_rx) = watch::channel(false);
    let connected = Arc::new(AtomicBool::new(false));
    let event = Arc::new(Mutex::new("starting".to_string()));
    write_gateway_status(&state_dir, "starting", false, Some(&gateway_callback_url))?;

    let state_bg = Arc::clone(state);
    let conn_bg = Arc::clone(&connected);
    let event_bg = Arc::clone(&event);
    let loop_ctx = GatewayLoopContext {
        state: state_bg,
        creds,
        state_dir,
        gateway_callback_url,
        min_hb_ms,
        allow_insecure_ws,
        stop_rx,
        conn_flag: conn_bg,
        event_label: event_bg,
    };
    let task = tokio::spawn(run_gateway_loop(loop_ctx));

    let mut guard = state.lock().map_err(|e| format!("state lock poisoned: {e}"))?;
    guard.gateway = Some(GatewayHandle {
        stop_tx,
        task,
        connected,
        event,
    });
    Ok(())
}

fn update_status_label(event_label: &Mutex<String>, connected: &AtomicBool, label: &str, is_conn: bool) {
    connected.store(is_conn, Ordering::Relaxed);
    if let Ok(mut guard) = event_label.lock() {
        *guard = label.to_string();
    }
}

struct GatewayLoopContext {
    state: Arc<Mutex<SharedQqState>>,
    creds: QqCredentials,
    state_dir: std::path::PathBuf,
    gateway_callback_url: String,
    min_hb_ms: u64,
    allow_insecure_ws: bool,
    stop_rx: watch::Receiver<bool>,
    conn_flag: Arc<AtomicBool>,
    event_label: Arc<Mutex<String>>,
}

async fn run_gateway_loop(ctx: GatewayLoopContext) {
    let GatewayLoopContext {
        state,
        creds,
        state_dir,
        gateway_callback_url,
        min_hb_ms,
        allow_insecure_ws,
        mut stop_rx,
        conn_flag,
        event_label,
    } = ctx;
    let mut session_id: Option<String> = None;
    let mut last_seq: Option<u64> = None;
    let mut force_refresh_token = false;
    let mut reconnect_attempt: usize = 0;
    let mut seen_ids: VecDeque<String> = VecDeque::with_capacity(DEDUP_RING_CAPACITY);
    let mut seen_set: HashSet<String> = HashSet::with_capacity(DEDUP_RING_CAPACITY);

    loop {
        if *stop_rx.borrow() {
            break;
        }
        let token = match get_access_token(&state, &creds, force_refresh_token).await {
            Ok(t) => {
                force_refresh_token = false;
                t
            }
            Err(e) => {
                eprintln!("[plugin-qqbot] token error: {e}");
                update_status_label(&event_label, &conn_flag, "token_error", false);
                let delay = reconnect_delay_ms(reconnect_attempt);
                reconnect_attempt += 1;
                if wait_or_stop(&mut stop_rx, delay).await {
                    break;
                }
                continue;
            }
        };

        let gw_url = match fetch_gateway_url(&state, &creds).await {
            Ok(u) => u,
            Err(e) => {
                eprintln!("[plugin-qqbot] /gateway error: {e}");
                update_status_label(&event_label, &conn_flag, "gateway_error", false);
                let delay = reconnect_delay_ms(reconnect_attempt);
                reconnect_attempt += 1;
                if wait_or_stop(&mut stop_rx, delay).await {
                    break;
                }
                continue;
            }
        };

        if !allow_insecure_ws && !gw_url.starts_with("wss://") {
            eprintln!("[plugin-qqbot] refusing non-TLS gateway URL: {gw_url}");
            update_status_label(&event_label, &conn_flag, "insecure_url_rejected", false);
            break;
        }

        let ws_stream = match tokio_tungstenite::connect_async(&gw_url).await {
            Ok((stream, _resp)) => {
                reconnect_attempt = 0;
                stream
            }
            Err(e) => {
                eprintln!("[plugin-qqbot] ws connect failed: {e}");
                update_status_label(&event_label, &conn_flag, "connect_error", false);
                let delay = reconnect_delay_ms(reconnect_attempt);
                reconnect_attempt += 1;
                if wait_or_stop(&mut stop_rx, delay).await {
                    break;
                }
                continue;
            }
        };

        let (mut write, mut read) = ws_stream.split();
        let mut hb_interval = tokio::time::interval(Duration::from_secs(30));
        hb_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut hb_active = false;

        loop {
            tokio::select! {
                changed = stop_rx.changed() => {
                    if changed.is_err() || *stop_rx.borrow() {
                        break;
                    }
                }
                _ = hb_interval.tick(), if hb_active => {
                    let hb = json!({ "op": QQ_OP_HEARTBEAT, "d": last_seq });
                    if let Err(err) = write.send(Message::Text(hb.to_string().into())).await {
                        eprintln!("[plugin-qqbot] heartbeat send failed: {err}");
                        break;
                    }
                }
                maybe_msg = read.next() => {
                    let msg = match maybe_msg {
                        Some(Ok(m)) => m,
                        Some(Err(e)) => {
                            eprintln!("[plugin-qqbot] ws read error: {e}");
                            break;
                        }
                        None => break,
                    };
                    match msg {
                        Message::Ping(p) => {
                            if let Err(e) = write.send(Message::Pong(p)).await {
                                eprintln!("[plugin-qqbot] pong send failed: {e}");
                                break;
                            }
                        }
                        Message::Pong(_) => {}
                        Message::Close(frame) => {
                            let code = frame.as_ref().map(|f| u16::from(f.code)).unwrap_or(1000);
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
                        Message::Text(raw) => {
                            let Ok(payload) = serde_json::from_str::<Value>(&raw) else {
                                continue;
                            };
                            if let Some(s) = payload.get("s").and_then(Value::as_u64) {
                                last_seq = Some(s);
                            }
                            let op = payload.get("op").and_then(Value::as_u64).unwrap_or(999);
                            match classify_gateway_opcode(op) {
                                Some(QqGatewayOpcodeKind::Hello) => {
                                    let raw_hb = payload
                                        .get("d")
                                        .and_then(|d| d.get("heartbeat_interval"))
                                        .and_then(Value::as_u64)
                                        .unwrap_or(30_000);
                                    let hb_ms = raw_hb.clamp(min_hb_ms.max(10), 120_000);
                                    hb_interval = tokio::time::interval(Duration::from_millis(hb_ms));
                                    hb_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                                    hb_interval.reset();
                                    hb_active = true;
                                    let auth = build_auth_payload(&token, session_id.as_deref(), last_seq);
                                    if let Err(e) = write.send(Message::Text(auth.to_string().into())).await {
                                        eprintln!("[plugin-qqbot] auth frame send failed: {e}");
                                        break;
                                    }
                                }
                                Some(QqGatewayOpcodeKind::HeartbeatAck) => {}
                                Some(QqGatewayOpcodeKind::Reconnect) => break,
                                Some(QqGatewayOpcodeKind::InvalidSession) => {
                                    let can_resume = payload.get("d").and_then(Value::as_bool).unwrap_or(false);
                                    if !can_resume {
                                        session_id = None;
                                        last_seq = None;
                                        force_refresh_token = true;
                                    }
                                    break;
                                }
                                Some(QqGatewayOpcodeKind::Dispatch) => {
                                    let event_name = payload.get("t").and_then(Value::as_str).unwrap_or("");
                                    let d = payload.get("d").cloned().unwrap_or(Value::Null);
                                    match classify_dispatch_event(event_name) {
                                        Some(QqDispatchEventKind::Ready) => {
                                            if let Some(sid) = d.get("session_id").and_then(Value::as_str) {
                                                session_id = Some(sid.to_string());
                                            }
                                            update_status_label(&event_label, &conn_flag, "ready", true);
                                            if let Err(e) = write_gateway_status(&state_dir, "ready", true, Some(&gateway_callback_url)) {
                                                eprintln!("[plugin-qqbot] write gateway-status.json failed: {e}");
                                            }
                                        }
                                        Some(QqDispatchEventKind::Resumed) => {
                                            update_status_label(&event_label, &conn_flag, "resumed", true);
                                            if let Err(e) = write_gateway_status(&state_dir, "resumed", true, Some(&gateway_callback_url)) {
                                                eprintln!("[plugin-qqbot] write gateway-status.json failed: {e}");
                                            }
                                        }
                                        Some(QqDispatchEventKind::C2cMessageCreate) => {
                                            let c2c_ctx = C2cContext {
                                                state: &state,
                                                creds: &creds,
                                                state_dir: &state_dir,
                                                gateway_callback_url: &gateway_callback_url,
                                                connected: conn_flag.load(Ordering::Relaxed),
                                            };
                                            handle_c2c_message(&c2c_ctx, &d, &mut seen_ids, &mut seen_set).await;
                                        }
                                        None => {}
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

        if *stop_rx.borrow() {
            break;
        }
        update_status_label(&event_label, &conn_flag, "reconnecting", false);
        let delay = reconnect_delay_ms(reconnect_attempt);
        reconnect_attempt += 1;
        if wait_or_stop(&mut stop_rx, delay).await {
            break;
        }
    }
    update_status_label(&event_label, &conn_flag, "stopped", false);
}

async fn wait_or_stop(stop_rx: &mut watch::Receiver<bool>, delay_ms: u64) -> bool {
    tokio::select! {
        changed = stop_rx.changed() => changed.is_err() || *stop_rx.borrow(),
        _ = tokio::time::sleep(Duration::from_millis(delay_ms)) => false,
    }
}

struct C2cContext<'a> {
    state: &'a Arc<Mutex<SharedQqState>>,
    creds: &'a QqCredentials,
    state_dir: &'a Path,
    gateway_callback_url: &'a str,
    connected: bool,
}

async fn handle_c2c_message(
    ctx: &C2cContext<'_>,
    d: &Value,
    seen_ids: &mut VecDeque<String>,
    seen_set: &mut HashSet<String>,
) {
    let C2cContext {
        state,
        creds,
        state_dir,
        gateway_callback_url,
        connected,
    } = *ctx;
    let msg_id = d
        .get("id")
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("msg-{}", next_seq()));
    if !seen_set.insert(msg_id.clone()) {
        return;
    }
    seen_ids.push_back(msg_id.clone());
    if seen_ids.len() > DEDUP_RING_CAPACITY {
        if let Some(old) = seen_ids.pop_front() {
            seen_set.remove(&old);
        }
    }

    let sender_id = d
        .get("author")
        .and_then(|a| a.get("user_openid").or_else(|| a.get("id")))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    if sender_id.is_empty() {
        return;
    }
    let content = d
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();

    let target = read_target(state_dir);
    let active_code = read_active_pair_code(state_dir);
    let sender_matches = target
        .as_ref()
        .is_some_and(|t| sender_id == t.sender_id.as_deref().unwrap_or(&t.target_id));

    let newly_bound = match evaluate_pairing_bind_decision(
        target.is_some(),
        active_code.as_deref(),
        &content,
        sender_matches,
    ) {
        QqPairingBindAction::DropUnauthorizedOrUnpaired => return,
        QqPairingBindAction::BindWithPairCodeAndAck { bound_via, ack_text }
        | QqPairingBindAction::RebindWithPairCodeAndAck { bound_via, ack_text } => {
            if let Err(e) = write_target(state_dir, &sender_id, bound_via) {
                eprintln!("[plugin-qqbot] write target.json failed: {e}");
            }
            let pairing_path = state_dir.join("pairing.json");
            if let Err(e) = std::fs::remove_file(&pairing_path) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("[plugin-qqbot] remove {} failed: {e}", pairing_path.display());
                }
            }
            if let Err(e) = send_text(
                state,
                creds,
                state_dir,
                TextSendArgs {
                    scope: "c2c",
                    target_id: &sender_id,
                    text: ack_text,
                    reply_msg_id: Some(&msg_id),
                    sender_meta: None,
                },
            )
            .await
            {
                eprintln!("[plugin-qqbot] pairing ack send failed: {e}");
            }
            return;
        }
        QqPairingBindAction::AutoBindFirstC2cAndProceed { bound_via } => {
            if let Err(e) = write_target(state_dir, &sender_id, bound_via) {
                eprintln!("[plugin-qqbot] auto-bind target.json failed: {e}");
            }
            true
        }
        QqPairingBindAction::AllowBoundSender => false,
    };

    if let Some(cmd) = parse_slash_command(&content) {
        let reply = format_slash_reply(cmd, &creds.app_id, connected);
        if let Err(e) = send_text(
            state,
            creds,
            state_dir,
            TextSendArgs {
                scope: "c2c",
                target_id: &sender_id,
                text: &reply,
                reply_msg_id: Some(&msg_id),
                sender_meta: None,
            },
        )
        .await
        {
            eprintln!("[plugin-qqbot] slash command reply failed: {e}");
        }
        return;
    }

    let client = match state.lock() {
        Ok(g) => g.client.clone(),
        Err(e) => {
            eprintln!("[plugin-qqbot] state lock poisoned: {e}");
            return;
        }
    };
    let mut saved_atts = Vec::new();
    let mut failed_atts = Vec::new();
    if let Some(raw_atts) = d.get("attachments").and_then(Value::as_array) {
        for (idx, att) in raw_atts.iter().enumerate() {
            match download_inbound_attachment(&client, att, state_dir, &sender_id, &msg_id, idx + 1).await {
                Ok(ok) => saved_atts.push(ok),
                Err(err) => failed_atts.push(err),
            }
        }
    }

    let quote = extract_quote_info(state_dir, d);
    let route = resolve_inbound_route(&content, quote.address.as_deref());
    let (route_kind, route_target, body_text) = match route {
        ResolvedRoute::Ceo { body } => ("ceo", "ceo".to_string(), body),
        ResolvedRoute::Project { address, body } => ("project", address, body),
        ResolvedRoute::RemoteProject { machine_id, project, body } => {
            ("remote_project", format!("{machine_id}.{project}"), body)
        }
    };

    let inbox_entry = json!({
        "receivedAt": now_iso(),
        "messageId": msg_id,
        "senderId": sender_id,
        "content": content,
        "routeKind": route_kind,
        "routeTarget": route_target,
        "body": body_text,
        "newlyBound": newly_bound,
        "attachments": saved_atts,
        "failedAttachments": failed_atts,
        "isQuoteReply": quote.is_quote,
        "quotedAddress": quote.address,
        "quotedAgentKey": quote.agent_key,
        "quotedProjectId": quote.project_id,
        "quotedTaskId": quote.task_id,
        "quotedPreview": quote.preview,
    });
    if let Err(e) = append_jsonl_0600(&state_dir.join("inbox.jsonl"), &inbox_entry) {
        eprintln!("[plugin-qqbot] append inbox.jsonl failed: {e}");
    }
    if let Err(e) = post_chat_callback(&client, gateway_callback_url, &inbox_entry).await {
        eprintln!("[plugin-qqbot] callback POST failed: {e}");
    }
}
