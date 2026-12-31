//! Public blackbox tests for S9 Edge Channels (`S9_QQBOT_INBOUND` + `S9_CLUSTER_ROUTE`).
//! Verifies end-to-end:
//! - Slash commands (`/list`, `/status`, `/help`) dispatch cleanly via `S9_QQBOT_INBOUND`;
//! - Local project `[proj]`, quote-reply, image attachment, and default `[CEO]` routing deliver
//!   to the target agent and broadcast `qqbot.inbound`;
//! - Invalid explicit targets (`[missing.proj]`) return `target_not_found`, and malformed/empty
//!   inbound payloads fail closed before routing;
//! - Remote `[machine.project]` forwarding routes through `S9_CLUSTER_ROUTE` over direct HTTP
//!   to the target peer endpoint;
//! - `S9_CLUSTER_ROUTE` selects HTTP+fallback, offline durable outbox, and rejects self-routing
//!   or unknown peers when `require_known_peer = true`.

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::cluster_op::{
    ClusterEnvelope, ClusterEnvelopeKind, ClusterNodeRole, CLUSTER_PROTOCOL_VERSION,
};
use ha_plugins::qqbot::{QqbotInboundAttachment, QqbotInboundPayload};
use ha_runtime::KernelRuntime;
use ha_types::{
    default_explicit_agent_for_project, ClusterTransportPlan, DEFAULT_CEO_AGENT_KEY,
};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct RemoveOnDrop(PathBuf);
impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn base_payload(sender_id: &str, text: &str) -> QqbotInboundPayload {
    QqbotInboundPayload {
        batch_id: Some("batch-s9-1".into()),
        sender_id: sender_id.into(),
        target_scope: "c2c".into(),
        target_id: sender_id.into(),
        text: text.into(),
        attachments: vec![],
        failed_attachments: vec![],
        message_ids: vec!["msg-1".into()],
        newly_bound: false,
        is_quote_reply: false,
        quoted_address: None,
        quoted_agent_key: None,
        quoted_project_id: None,
        quoted_task_id: None,
        quoted_text: None,
    }
}

#[tokio::test]
async fn s9_qqbot_inbound_dispatches_slash_local_quote_image_and_rejects_invalid() {
    let dir = std::env::temp_dir().join(format!(
        "ha-s9-inbound-blackbox-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let _cleanup = RemoveOnDrop(dir.clone());

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    assert!(rt.registered_cli_backend_ids().is_empty());
    assert!(rt.registered_edge_gateway_ids().is_empty());
    assert_eq!(rt.qqbot_status().await["pluginLoaded"], false);

    ha_plugins::install_default_plugins(&rt);
    assert_eq!(rt.registered_cli_backend_ids(), vec!["agy", "pi"]);
    assert_eq!(rt.registered_edge_gateway_ids(), vec!["qqbot"]);
    assert_eq!(rt.qqbot_status().await["pluginLoaded"], true);
    assert_eq!(
        rt.cli_backend_plugin("agy")
            .unwrap()
            .parse_endpoint_marker("agy://humanagent?effort=high"),
        Some(("humanagent".into(), Some("high".into())))
    );
    assert_eq!(
        rt.cli_backend_plugin("pi")
            .unwrap()
            .parse_endpoint_marker("pi://native?effort=medium"),
        Some(("native".into(), Some("medium".into())))
    );
    let ws = rt.create_workspace_with_machine("s9-proj", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    rt.pause_project(&proj_id).await;
    let explicit_key = default_explicit_agent_for_project(&proj_id);

    // 1. Slash commands: /list, /status, /help
    let list_res = rt
        .qqbot_receive_inbound(base_payload("qq-u1", "/list"))
        .await
        .unwrap();
    assert_eq!(list_res["ok"], true);
    assert_eq!(list_res["slashCommand"], "list_targets");
    assert!(list_res["reply"].as_str().unwrap().contains("[s9-proj]"));

    let status_res = rt
        .qqbot_receive_inbound(base_payload("qq-u1", "/status"))
        .await
        .unwrap();
    assert_eq!(status_res["ok"], true);
    assert_eq!(status_res["slashCommand"], "status");
    assert!(status_res["reply"].as_str().unwrap().contains("HumanAgent 状态"));

    let help_res = rt
        .qqbot_receive_inbound(base_payload("qq-u1", "/help"))
        .await
        .unwrap();
    assert_eq!(help_res["ok"], true);
    assert_eq!(help_res["slashCommand"], "help");
    assert!(help_res["reply"].as_str().unwrap().contains("QQ Bot 使用说明"));

    // 2. Invalid explicit target -> ok=false, error="target_not_found"
    let not_found = rt
        .qqbot_receive_inbound(base_payload("qq-u1", "[nonexistent.proj] ping"))
        .await
        .unwrap();
    assert_eq!(not_found["ok"], false);
    assert_eq!(not_found["error"], "target_not_found");
    assert_eq!(not_found["requested"], "nonexistent.proj");

    // 3. Invalid empty payload or blank sender -> fails closed
    assert!(rt
        .qqbot_receive_inbound(base_payload("qq-u1", "   "))
        .await
        .is_err());
    assert!(rt
        .qqbot_receive_inbound(base_payload("  ", "hello"))
        .await
        .is_err());

    // 4. Local quote-reply with image attachment -> delivers to explicit agent with assembled prompt
    let img_path = dir.join("qq-sample.png");
    std::fs::write(&img_path, b"PNGDATA").unwrap();
    let mut local_payload = base_payload("qq-u1", "请继续排查");
    local_payload.is_quote_reply = true;
    local_payload.quoted_address = Some("s9-proj".into());
    local_payload.quoted_text = Some("[s9-proj] 上一条状态报告".into());
    local_payload.attachments.push(QqbotInboundAttachment {
        path: img_path.to_string_lossy().into_owned(),
        filename: "qq-sample.png".into(),
        content_type: "image/png".into(),
        size: 7,
    });

    let local_res = rt.qqbot_receive_inbound(local_payload).await.unwrap();
    assert_eq!(local_res["ok"], true);
    assert_eq!(local_res["targetAgent"], explicit_key);
    assert_eq!(local_res["senderHeader"], "[s9-proj]");

    let explicit_chat = rt.read_chat_history(Some(&explicit_key));
    assert!(explicit_chat.iter().any(|entry| {
        let serialized = serde_json::to_string(&entry.data).unwrap_or_default();
        serialized.contains("必须写 [s9-proj]")
            && serialized.contains("（引用消息：[s9-proj] 上一条状态报告）")
            && serialized.contains("请继续排查")
            && serialized.contains("附件路径：")
    }));

    // 5. Default CEO route when no bracket or quote header is provided
    let ceo_res = rt
        .qqbot_receive_inbound(base_payload("qq-u1", "汇报全局状态"))
        .await
        .unwrap();
    assert_eq!(ceo_res["ok"], true);
    assert_eq!(ceo_res["targetAgent"], DEFAULT_CEO_AGENT_KEY);
    assert_eq!(ceo_res["senderHeader"], "[CEO]");
}

#[tokio::test]
async fn s9_qqbot_inbound_forwards_remote_project_over_http_via_s9_cluster_route() {
    let dir = std::env::temp_dir().join(format!(
        "ha-s9-remote-blackbox-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let _cleanup = RemoveOnDrop(dir.clone());

    let captured: Arc<Mutex<Option<(String, Value)>>> = Arc::new(Mutex::new(None));
    let captured_srv = Arc::clone(&captured);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv_handle = tokio::spawn(async move {
        if let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            loop {
                let n = socket.read(&mut tmp).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                let text = String::from_utf8_lossy(&buf);
                if let Some(hdr_end) = text.find("\r\n\r\n") {
                    let headers = &text[..hdr_end];
                    let content_len = headers
                        .lines()
                        .find_map(|line| {
                            let (k, v) = line.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    let body_start = hdr_end + 4;
                    if buf.len() >= body_start + content_len {
                        let req_line = headers.lines().next().unwrap_or("").to_string();
                        let body_json: Value = serde_json::from_slice(
                            &buf[body_start..body_start + content_len],
                        )
                        .unwrap_or(Value::Null);
                        *captured_srv.lock().unwrap() = Some((req_line, body_json));
                        let resp_body = r#"{"ok":true}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            resp_body.len(),
                            resp_body
                        );
                        let _ = socket.write_all(resp.as_bytes()).await;
                        break;
                    }
                }
            }
        }
    });

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    ha_plugins::install_default_plugins(&rt);
    let _ws_remote = rt.create_workspace_with_machine(
        "net-patrol",
        "/root/net-patrol",
        Some("homewrt".into()),
        Some("homewrt".into()),
    );
    rt.receive_cluster_envelope(ClusterEnvelope {
        protocol: CLUSTER_PROTOCOL_VERSION.into(),
        message_id: "env-homewrt-1".into(),
        idempotency_key: "online:homewrt:1".into(),
        kind: ClusterEnvelopeKind::NodeOnline,
        from_node_id: "homewrt".into(),
        to_node_id: None,
        account_id: None,
        lease_epoch: 1,
        sync_version: 1,
        sent_at_ms: 1_000,
        role: Some(ClusterNodeRole::NodeMaster),
        os: Some("linux".into()),
        arch: Some("aarch64".into()),
        endpoint_url: Some(format!("http://{addr}")),
        lan_endpoint: None,
        tailscale_endpoint: None,
        udp_candidates: vec![],
        daemon_version: Some("0.1.0".into()),
        live_tasks: 0,
        waiting_tasks: 0,
        open_tickets: 0,
        projects: vec![],
        system_metrics: None,
        power_mode: None,
        throttle: None,
        capability_manifest: None,
        registry_version: 0,
        node_overrides: std::collections::BTreeMap::new(),
        manual_nodes: std::collections::BTreeMap::new(),
        storage_routing: None,
        observer_node_id: None,
    })
    .unwrap();

    let res = rt
        .qqbot_receive_inbound(base_payload("qq-user-remote", "[homewrt.net-patrol] check link"))
        .await
        .unwrap();

    assert_eq!(res["ok"], true);
    assert_eq!(res["remote"], true);
    assert_eq!(res["machineId"], "homewrt");
    assert_eq!(res["target"], "[homewrt.net-patrol]");
    assert_eq!(res["transport"], "http");

    srv_handle.await.unwrap();
    let (req_line, body_json) = captured.lock().unwrap().take().expect("mock server must receive POST");
    assert!(req_line.starts_with("POST /api/qqbot/inbound "), "{req_line}");
    assert_eq!(body_json["text"], "[net-patrol] check link");
    assert_eq!(body_json["senderId"], "qq-user-remote");
}

#[test]
fn s9_cluster_route_adjudicates_peers_outbox_and_rejects_self_routing() {
    let dir = std::env::temp_dir().join(format!(
        "ha-s9-cluster-blackbox-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let _cleanup = RemoveOnDrop(dir.clone());

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    ha_plugins::install_default_plugins(&rt);

    rt.receive_cluster_envelope(ClusterEnvelope {
        protocol: CLUSTER_PROTOCOL_VERSION.into(),
        message_id: "env-peer-http".into(),
        idempotency_key: "online:peer-http:1".into(),
        kind: ClusterEnvelopeKind::NodeOnline,
        from_node_id: "peer-http".into(),
        to_node_id: None,
        account_id: None,
        lease_epoch: 1,
        sync_version: 1,
        sent_at_ms: 1_000,
        role: Some(ClusterNodeRole::NodeMaster),
        os: Some("linux".into()),
        arch: Some("x86_64".into()),
        endpoint_url: Some("https://100.77.1.5:18790/".into()),
        lan_endpoint: None,
        tailscale_endpoint: None,
        udp_candidates: vec![],
        daemon_version: Some("0.1.0".into()),
        live_tasks: 0,
        waiting_tasks: 0,
        open_tickets: 0,
        projects: vec![],
        system_metrics: None,
        power_mode: None,
        throttle: None,
        capability_manifest: None,
        registry_version: 0,
        node_overrides: std::collections::BTreeMap::new(),
        manual_nodes: std::collections::BTreeMap::new(),
        storage_routing: None,
        observer_node_id: None,
    })
    .unwrap();

    rt.receive_cluster_envelope(ClusterEnvelope {
        protocol: CLUSTER_PROTOCOL_VERSION.into(),
        message_id: "env-peer-zterm".into(),
        idempotency_key: "online:peer-zterm:1".into(),
        kind: ClusterEnvelopeKind::NodeOnline,
        from_node_id: "peer-zterm".into(),
        to_node_id: None,
        account_id: None,
        lease_epoch: 1,
        sync_version: 1,
        sent_at_ms: 1_000,
        role: Some(ClusterNodeRole::NodeMaster),
        os: Some("linux".into()),
        arch: Some("aarch64".into()),
        endpoint_url: None,
        lan_endpoint: None,
        tailscale_endpoint: None,
        udp_candidates: vec![],
        daemon_version: Some("0.1.0".into()),
        live_tasks: 0,
        waiting_tasks: 0,
        open_tickets: 0,
        projects: vec![],
        system_metrics: None,
        power_mode: None,
        throttle: None,
        capability_manifest: None,
        registry_version: 0,
        node_overrides: std::collections::BTreeMap::new(),
        manual_nodes: std::collections::BTreeMap::new(),
        storage_routing: None,
        observer_node_id: None,
    })
    .unwrap();

    let http_route = rt.admit_cluster_route( "peer-http", "qqbot.inbound", true).unwrap();
    assert_eq!(
        *http_route.transport(),
        ClusterTransportPlan::DirectHttpWithZtermFallback {
            http_url: "https://100.77.1.5:18790/api/qqbot/inbound".into(),
            zterm_delivery_mode: "durable_queue",
        }
    );
    assert!(http_route.peer_known());
    assert!(http_route.peer_online());

    let zterm_route = rt.admit_cluster_route( "peer-zterm", "ha.ticket.dispatch.v1", true).unwrap();
    assert_eq!(
        *zterm_route.transport(),
        ClusterTransportPlan::ZtermRelay {
            delivery_mode: "reliable",
        }
    );
    assert!(zterm_route.peer_known());
    assert!(zterm_route.peer_online());

    let outbox_route = rt.admit_cluster_route_with_options(
        "peer-offline",
        "ha.ticket.dispatch.v1",
        false,
        true,
    )
    .unwrap();
    assert_eq!(*outbox_route.transport(), ClusterTransportPlan::DurableOutboxQueue);
    assert!(!outbox_route.peer_known());
    assert!(!outbox_route.peer_online());

    let local_id = rt.local_node_id();
    let self_err = rt.admit_cluster_route( &local_id, "qqbot.inbound", false).unwrap_err();
    assert!(self_err.to_string().contains("local node"), "{self_err}");

    let unknown_err = rt.admit_cluster_route( "ghost-node", "qqbot.inbound", true).unwrap_err();
    assert!(
        unknown_err.to_string().contains("unknown cluster target node"),
        "{unknown_err}"
    );
}

#[tokio::test]
async fn qqbot_quote_reply_to_project_approval_routes_directly_and_clears_approval_inbox() {
    let dir = std::env::temp_dir().join(format!(
        "ha-s9-approval-quote-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ws_dir = dir.join("ficlash");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let _cleanup = RemoveOnDrop(dir.clone());

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    ha_plugins::install_default_plugins(&rt);

    let ws = rt.create_workspace_with_machine("FIClash", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = default_explicit_agent_for_project(&proj_id);

    let task = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "鸿蒙与 Android 接入 OTA 发布".into(),
                directive: "检查模拟器协议".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                ..Default::default()
            },
            false,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = task.snapshot.task_id;
    rt.escalate_task_blocked(
        &tid,
        ha_types::ApprovalKind::Feedback,
        "请在本机终端运行 Emulator -license",
        &explicit_key,
    )
    .unwrap();

    assert!(rt.get_task(&tid).unwrap().snapshot.pending_approval.is_some());
    assert!(
        rt.list_pending_approvals_for_agent(Some(&explicit_key))
            .iter()
            .any(|t| t.snapshot.task_id == tid),
        "task must start pending in approval list"
    );

    let mut payload = base_payload(
        "qq-u1",
        "你自己点击，帮我通过这个认证就好了，我授权你去接受这个协议",
    );
    payload.is_quote_reply = true;
    payload.quoted_address = Some("需要你审批".into());
    payload.quoted_text = Some(format!(
        "[需要你审批] {proj_id} · 「鸿蒙与 Android 接入 OTA 发布」\n问题：请在本机终端运行 Emulator -license\n回复：批准 {tid} 或 拒绝 {tid}"
    ));

    let res = rt.qqbot_receive_inbound(payload).await.unwrap();
    assert_eq!(res["ok"], true);
    assert_eq!(
        res["targetAgent"],
        Value::String(explicit_key.clone()),
        "legacy approval quote-reply must route directly to owning explicit agent, not CEO: {res}"
    );
    assert!(
        rt.get_task(&tid).unwrap().snapshot.pending_approval.is_none(),
        "approval must be cleared after QQ quote-reply"
    );
    assert!(
        !rt.list_pending_approvals_for_agent(Some(&explicit_key))
            .iter()
            .any(|t| t.snapshot.task_id == tid),
        "task must leave approval inbox after QQ quote-reply"
    );
    assert!(
        rt.read_chat_history(Some(DEFAULT_CEO_AGENT_KEY)).is_empty(),
        "CEO must never receive project approval quote-reply"
    );
    assert!(
        rt.read_chat_history(Some(&explicit_key)).iter().any(|entry| {
            serde_json::to_string(&entry.data)
                .unwrap_or_default()
                .contains("我授权你去接受这个协议")
        }),
        "owning explicit agent chat must receive the user's QQ reply"
    );
}

// A single isolated intake has completed before we drain its synchronous broadcasts.
// Never feed the responder the expected body, the inbound payload or the intake result.
async fn fake_ceo_reply(
    rt: &KernelRuntime,
    mut events: tokio::sync::broadcast::Receiver<ha_types::SseFrame>,
    after_seq: u64,
) -> (Value, String, u64) {
    use tokio::sync::broadcast::error::TryRecvError;
    let mut chats = Vec::new();
    let mut deliveries = Vec::new();
    loop {
        let event = match events.try_recv() {
            Ok(event) => event,
            Err(TryRecvError::Empty) => break,
            Err(err) => panic!("lost delivery event: {err}"),
        };
        match event.kind {
            "chat.message" => {
                let chat = event.data_value().unwrap();
                if chat["role"] == "user" {
                    chats.push(chat);
                }
            }
            "qqbot.inbound" => deliveries.push(event.data_value().unwrap()),
            _ => {}
        }
    }
    assert_eq!(deliveries.len(), 1, "{deliveries:?}");
    assert_eq!(chats.len(), 1, "{chats:?}");
    let delivery = deliveries.pop().unwrap();
    let agent = delivery["targetAgent"].as_str().unwrap();
    assert_eq!(agent, DEFAULT_CEO_AGENT_KEY);
    assert_eq!(chats[0]["agentKey"], agent);
    let session = chats[0]["sessionId"].as_str().unwrap();
    assert_eq!(session, rt.resolve_external_ingress_session_id(agent));
    let history = rt.read_chat_history_for_session(Some(agent), Some(session));
    let current: Vec<_> = history
        .iter()
        .filter(|entry| {
            entry.seq > after_seq && entry.data.get("role").and_then(Value::as_str) == Some("user")
        })
        .collect();
    assert_eq!(current.len(), 1, "{current:?}");
    let prompt = current[0].data["content"].as_str().unwrap();
    let header = delivery["senderHeader"].as_str().unwrap();
    let batch = delivery["batchId"].as_str().unwrap();
    let body = prompt.lines().last().unwrap();
    let reply = format!("{header} 已收到：{body}\n{session} {batch}");
    let meta = rt.qqbot_sender_meta_for(Some(agent), None, chats[0]["taskId"].as_str());
    let sent = rt
        .qqbot_send_with_meta(Some(&reply), None, None, None, Some(&meta))
        .await
        .unwrap();
    assert_eq!(sent["ok"], true, "{sent}");
    assert!(sent.get("error").is_none());
    (delivery, prompt.to_owned(), current[0].seq)
}

async fn check_ceo_relay(cases: Vec<(QqbotInboundPayload, &str)>) {
    let dir = PathBuf::from(ha_types::test_tmp_root()).join(format!(
        "ha-s9-quote-unresolved-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let _cleanup = RemoveOnDrop(dir.clone());

    // The fake CEO uses the normal outbound relay; no QQ credentials or contacts.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (tx, mut replies) = tokio::sync::mpsc::unbounded_channel();
    let server = tokio::spawn(async move {
        use tokio::io::{AsyncBufReadExt, BufReader};
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(socket);
            let mut line = String::new();
            stream.read_line(&mut line).await.unwrap();
            assert!(line.starts_with("POST /api/op/qqbot/global "), "{line}");
            let mut size = None;
            loop {
                line.clear();
                assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                let (key, value) = line.split_once(':').unwrap();
                if key.eq_ignore_ascii_case("content-length") {
                    size = Some(value.trim().parse::<usize>().unwrap());
                }
            }
            let mut buf = vec![0; size.unwrap()];
            stream.read_exact(&mut buf).await.unwrap();
            tx.send(serde_json::from_slice::<Value>(&buf).unwrap())
                .unwrap();
            stream.get_mut().write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}",
            ).await.unwrap();
        }
    });
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        ceo_url: Some(url.clone()),
        data_root: Some(dir),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    ha_plugins::install_default_plugins(&rt);

    assert_eq!(rt.configured_ceo_url().as_deref(), Some(url.as_str()));
    assert!(!rt.is_active_ceo_node());
    let session = rt.resolve_external_ingress_session_id(DEFAULT_CEO_AGENT_KEY);
    let mut after_seq = 0;
    // The HTTP send contract carries no QQ recipient or reply ID. Only the fake
    // relay maps the echoed event batch back to the original C2C binding.
    let mut bindings = std::collections::HashMap::new();
    for (payload, expected_prompt) in cases {
        let batch = payload.batch_id.clone().unwrap();
        let ids = payload.message_ids.clone();
        let is_quote = payload.is_quote_reply;
        assert_eq!(payload.target_scope, "c2c");
        assert_eq!(payload.target_id, payload.sender_id);
        assert!(bindings
            .insert(
                batch.clone(),
                (payload.target_id.clone(), ids.last().unwrap().clone())
            )
            .is_none());
        let events = rt.subscribe_events();
        let res = rt.qqbot_receive_inbound(payload).await.unwrap();
        assert_eq!(res["ok"], true, "{res}");
        assert!(res.get("error").is_none(), "{res}");
        assert!(res["chat"].get("error").is_none(), "{res}");
        assert_eq!(res["targetAgent"], DEFAULT_CEO_AGENT_KEY);
        assert_eq!(res["senderHeader"], "[CEO]");
        assert!(replies.is_empty(), "unexpected automatic QQ reply");

        let (event, prompt, seq) = fake_ceo_reply(&rt, events, after_seq).await;
        after_seq = seq;
        assert_eq!(event["batchId"], batch);
        assert_eq!(event["messageCount"], ids.len());
        assert_eq!(event["isQuoteReply"], is_quote);
        let (instructions, delivered) = prompt.split_once('\n').unwrap();
        assert!(instructions.contains("必须写 [CEO]"));
        assert_eq!(delivered, expected_prompt);
        let outbound = replies.try_recv().unwrap();
        assert_eq!(outbound["op"], "send");
        assert_eq!(outbound["senderMeta"]["agentKey"], DEFAULT_CEO_AGENT_KEY);
        let text = outbound["text"].as_str().unwrap();
        let (answer, correlation) = text.split_once('\n').unwrap();
        let (reply_session, reply_batch) = correlation.split_once(' ').unwrap();
        assert_eq!(reply_session, session);
        let (target, reply_to) = &bindings[reply_batch];
        assert_eq!(target, "qq-u1");
        assert_eq!(reply_to, ids.last().unwrap());
        assert_eq!(
            answer,
            format!("[CEO] 已收到：{}", expected_prompt.lines().last().unwrap())
        );
        assert!(replies.is_empty(), "duplicate QQ reply");
    }
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
}

#[tokio::test]
async fn qqbot_unresolved_quote_delivers_once_to_ceo() {
    let mut cases = Vec::new();
    for (id, address, body, expected) in [
        ("normal", None, "普通回信对照", "普通回信对照"),
        (
            "missing",
            None,
            "继续查缺失引用",
            "（引用消息：之前的进度报告）\n继续查缺失引用",
        ),
        (
            "stale",
            Some("stale-deleted-proj"),
            "继续查过期引用",
            "（引用消息：之前的进度报告）\n继续查过期引用",
        ),
    ] {
        let mut payload = base_payload("qq-u1", body);
        payload.batch_id = Some(format!("batch-{id}"));
        payload.message_ids = vec![format!("msg-{id}")];
        payload.is_quote_reply = id != "normal";
        payload.quoted_address = address.map(str::to_owned);
        payload.quoted_text = payload.is_quote_reply.then(|| "之前的进度报告".into());
        cases.push((payload, expected));
    }
    check_ceo_relay(cases).await;
}

#[tokio::test]
async fn qqbot_ceo_batch_keeps_both_appended_unresolved_previews() {
    use ha_plugins::qqbot::{QqbotBatchCoalescer, QqbotBatchInboundMessage};
    use std::time::{Duration, Instant};

    let mut coalescer = QqbotBatchCoalescer::new(Duration::from_secs(30), Duration::from_secs(60));
    let start = Instant::now();
    for (offset, id, body, address, preview) in [
        (0, "m1", "先汇报进度", None, None),
        (1, "m2", "再查第一项", None, Some("第一份报告")),
        (
            2,
            "m3",
            "再查第二项",
            Some("deleted-proj"),
            Some("第二份报告"),
        ),
    ] {
        let msg = QqbotBatchInboundMessage {
            sender_id: "qq-u1".into(),
            message_id: id.into(),
            content: body.into(),
            attachments: vec![],
            failed_attachments: vec![],
            newly_bound: false,
            is_quote_reply: preview.is_some(),
            quoted_address: address.map(str::to_owned),
            quoted_agent_key: None,
            quoted_project_id: None,
            quoted_task_id: None,
            quoted_text: preview.map(str::to_owned),
        };
        assert!(coalescer
            .ingest(msg, "local", &[], &[], start + Duration::from_secs(offset))
            .is_empty());
    }
    let mut due = coalescer.drain_due(start + Duration::from_secs(33));
    assert_eq!(due.len(), 1);
    let batch = due.pop().unwrap();
    assert_eq!(batch.message_ids, ["m1", "m2", "m3"]);
    assert!(coalescer
        .drain_due(start + Duration::from_secs(70))
        .is_empty());
    check_ceo_relay(vec![(batch, "先汇报进度\n\n（引用消息：第一份报告）\n再查第一项\n\n（引用消息：第二份报告）\n再查第二项")]).await;
}

#[tokio::test]
async fn qqbot_quote_reply_permission_approval_requires_explicit_verb_and_clears_inbox_on_approve() {
    let dir = std::env::temp_dir().join(format!(
        "ha-s9-perm-quote-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ws_dir = dir.join("ficlash");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let _cleanup = RemoveOnDrop(dir.clone());

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    ha_plugins::install_default_plugins(&rt);

    let ws = rt.create_workspace_with_machine("FIClash", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = default_explicit_agent_for_project(&proj_id);

    let task = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "执行权限审批".into(),
                directive: "需要授权".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                ..Default::default()
            },
            false,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = task.snapshot.task_id;
    rt.escalate_task_blocked(
        &tid,
        ha_types::ApprovalKind::Permission,
        "申请写入外部路径",
        &explicit_key,
    )
    .unwrap();

    // Free text must NOT grant permission approval and must NOT go to CEO
    let mut free_text = base_payload("qq-u1", "好的你看着办吧");
    free_text.is_quote_reply = true;
    free_text.quoted_address = Some("FIClash".into());
    free_text.quoted_text = Some(format!("[FIClash] 需要你审批\n回复：批准 {tid} 或 拒绝 {tid}"));
    let free_res = rt.qqbot_receive_inbound(free_text).await.unwrap();
    assert_eq!(free_res["ok"], false, "free text must fail closed on permission approval: {free_res}");
    assert!(rt.get_task(&tid).unwrap().snapshot.pending_approval.is_some());
    assert!(rt.read_chat_history(Some(DEFAULT_CEO_AGENT_KEY)).is_empty());

    // Explicit verb without repeating task-id clears permission approval directly
    let mut approve = base_payload("qq-u1", "批准");
    approve.is_quote_reply = true;
    approve.quoted_address = Some("FIClash".into());
    approve.quoted_text = Some(format!("[FIClash] 需要你审批\n回复：批准 {tid} 或 拒绝 {tid}"));
    let ok_res = rt.qqbot_receive_inbound(approve).await.unwrap();
    assert_eq!(ok_res["ok"], true, "explicit quoted approve must succeed: {ok_res}");
    assert!(rt.get_task(&tid).unwrap().snapshot.pending_approval.is_none());
    assert!(rt.read_chat_history(Some(DEFAULT_CEO_AGENT_KEY)).is_empty());
}

#[tokio::test]
async fn qqbot_batch_coalescer_locks_target_for_30s_and_splits_on_target_switch_or_unresolved_quote() {
    use ha_operators::qqbot_op::QqWorkspaceRouteView;
    use ha_plugins::qqbot::{QqbotBatchCoalescer, QqbotBatchInboundMessage};
    use std::time::{Duration, Instant};

    let dir = PathBuf::from(ha_types::test_tmp_root()).join(format!(
        "ha-s9-sticky-batch-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ws_a_dir = dir.join("ws-alpha");
    let ws_b_dir = dir.join("ws-beta");
    std::fs::create_dir_all(&ws_a_dir).unwrap();
    std::fs::create_dir_all(&ws_b_dir).unwrap();
    let _cleanup = RemoveOnDrop(dir.clone());
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    ha_plugins::install_default_plugins(&rt);
    let ws_a = rt.create_workspace_with_machine("Alpha", ws_a_dir.to_str().unwrap(), None, None);
    let proj_a = ws_a.projects[0].id.clone();
    let ws_b = rt.create_workspace_with_machine("Beta", ws_b_dir.to_str().unwrap(), None, None);
    let proj_b = ws_b.projects[0].id.clone();
    let explicit_a = default_explicit_agent_for_project(&proj_a);
    let explicit_b = default_explicit_agent_for_project(&proj_b);

    let ws_views = vec![
        QqWorkspaceRouteView {
            workspace_name: "Alpha".into(),
            machine_id: None,
            projects: vec![(proj_a.clone(), "Alpha".into())],
        },
        QqWorkspaceRouteView {
            workspace_name: "Beta".into(),
            machine_id: None,
            projects: vec![(proj_b.clone(), "Beta".into())],
        },
    ];
    let img_path = dir.join("followup.png");
    std::fs::write(&img_path, b"png-bytes").unwrap();

    let mut coalescer = QqbotBatchCoalescer::new(Duration::from_secs(30), Duration::from_secs(60));
    let t0 = Instant::now();

    let msg = |id: &str, content: &str, is_quote: bool, q_addr: Option<&str>, q_agent: Option<&str>, q_proj: Option<&str>, atts: Vec<QqbotInboundAttachment>| {
        QqbotBatchInboundMessage {
            sender_id: "qq-u1".into(),
            message_id: id.into(),
            content: content.into(),
            attachments: atts,
            failed_attachments: Vec::new(),
            newly_bound: false,
            is_quote_reply: is_quote,
            quoted_address: q_addr.map(ToString::to_string),
            quoted_agent_key: q_agent.map(ToString::to_string),
            quoted_project_id: q_proj.map(ToString::to_string),
            quoted_task_id: None,
            quoted_text: q_addr.map(|a| format!("[{a}] 之前消息")),
        }
    };

    // 1. Quote-reply to Alpha + plain text + plain image follow-up within 30s -> ONE merged batch to Alpha, zero CEO.
    assert!(coalescer
        .ingest(
            msg("m1", "第一句引用回复", true, Some("Alpha"), Some(&explicit_a), Some(&proj_a), vec![]),
            "local",
            &ws_views,
            &[],
            t0,
        )
        .is_empty());
    assert!(coalescer
        .ingest(
            msg("m2", "补充文字", false, None, None, None, vec![]),
            "local",
            &ws_views,
            &[],
            t0 + Duration::from_secs(10),
        )
        .is_empty());
    assert!(coalescer
        .ingest(
            msg(
                "m3",
                "[Alpha] 同目标带头补充",
                false,
                None,
                None,
                None,
                vec![QqbotInboundAttachment {
                    path: img_path.display().to_string(),
                    filename: "followup.png".into(),
                    content_type: "image/png".into(),
                    size: 9,
                }],
            ),
            "local",
            &ws_views,
            &[],
            t0 + Duration::from_secs(20),
        )
        .is_empty());

    // Not due yet at t0 + 49s (m3 refreshed quiet window to t0 + 50s).
    assert!(coalescer.drain_due(t0 + Duration::from_secs(49)).is_empty());
    let due_alpha = coalescer.drain_due(t0 + Duration::from_secs(50));
    assert_eq!(due_alpha.len(), 1);
    assert_eq!(due_alpha[0].message_ids, vec!["m1", "m2", "m3"]);
    assert_eq!(due_alpha[0].attachments.len(), 1);
    assert!(due_alpha[0].is_quote_reply);
    assert_eq!(due_alpha[0].text, "第一句引用回复\n\n补充文字\n\n同目标带头补充");
    let res_alpha = rt.qqbot_receive_inbound(due_alpha.into_iter().next().unwrap()).await.unwrap();
    assert_eq!(res_alpha["ok"], true, "res_alpha={res_alpha}");
    assert_eq!(res_alpha["targetAgent"], explicit_a);
    assert!(rt.read_chat_history(Some(DEFAULT_CEO_AGENT_KEY)).is_empty());

    // 2. Target switch within 30s: Alpha quote followed by Beta quote flushes Alpha immediately and batches Beta.
    let t1 = t0 + Duration::from_secs(100);
    assert!(coalescer
        .ingest(
            msg("m4", "Alpha 问题", true, Some("Alpha"), Some(&explicit_a), Some(&proj_a), vec![]),
            "local",
            &ws_views,
            &[],
            t1,
        )
        .is_empty());
    let switched = coalescer.ingest(
        msg("m5", "Beta 新问题", true, Some("Beta"), Some(&explicit_b), Some(&proj_b), vec![]),
        "local",
        &ws_views,
        &[],
        t1 + Duration::from_secs(5),
    );
    assert_eq!(switched.len(), 1, "target switch must flush previous batch immediately");
    assert_eq!(switched[0].message_ids, vec!["m4"]);
    let sw_res = rt.qqbot_receive_inbound(switched.into_iter().next().unwrap()).await.unwrap();
    assert_eq!(sw_res["targetAgent"], explicit_a);

    // Follow-up without address merges into Beta (NOT Alpha or CEO).
    assert!(coalescer
        .ingest(
            msg("m6", "Beta 补充", false, None, None, None, vec![]),
            "local",
            &ws_views,
            &[],
            t1 + Duration::from_secs(10),
        )
        .is_empty());
    let due_beta = coalescer.drain_due(t1 + Duration::from_secs(40));
    assert_eq!(due_beta.len(), 1);
    assert_eq!(due_beta[0].message_ids, vec!["m5", "m6"]);
    assert_eq!(due_beta[0].text, "Beta 新问题\n\nBeta 补充");
    let beta_res = rt.qqbot_receive_inbound(due_beta.into_iter().next().unwrap()).await.unwrap();
    assert_eq!(beta_res["targetAgent"], explicit_b);

    // 3. Default CEO batch + plain follow-up within 30s merges into ONE CEO delivery.
    let t2 = t0 + Duration::from_secs(200);
    assert!(coalescer
        .ingest(msg("m7", "给CEO第一句", false, None, None, None, vec![]), "local", &ws_views, &[], t2)
        .is_empty());
    assert!(coalescer
        .ingest(msg("m8", "给CEO第二句", false, None, None, None, vec![]), "local", &ws_views, &[], t2 + Duration::from_secs(5))
        .is_empty());
    let due_ceo = coalescer.drain_due(t2 + Duration::from_secs(36));
    assert_eq!(due_ceo.len(), 1);
    assert_eq!(due_ceo[0].text, "给CEO第一句\n\n给CEO第二句");
    let ceo_res = rt.qqbot_receive_inbound(due_ceo.into_iter().next().unwrap()).await.unwrap();
    assert_eq!(ceo_res["targetAgent"], DEFAULT_CEO_AGENT_KEY);

    // 4. An unresolved quote flushes Alpha and starts a separate CEO batch.
    let t4 = t0 + Duration::from_secs(400);
    let ceo_count_before = rt.read_chat_history(Some(DEFAULT_CEO_AGENT_KEY)).len();
    assert!(coalescer
        .ingest(
            msg("m10", "[Alpha] 正常消息", false, None, None, None, vec![]),
            "local",
            &ws_views,
            &[],
            t4
        )
        .is_empty());
    let flushed = coalescer.ingest(
        msg(
            "m11",
            "坏引用",
            true,
            Some("ghost-proj"),
            None,
            None,
            vec![],
        ),
        "local",
        &ws_views,
        &[],
        t4 + Duration::from_secs(5),
    );
    assert_eq!(flushed.len(), 1);
    let r_ok = rt
        .qqbot_receive_inbound(flushed.into_iter().next().unwrap())
        .await
        .unwrap();
    assert_eq!(r_ok["ok"], true);
    assert_eq!(r_ok["targetAgent"], explicit_a);
    assert_eq!(
        rt.read_chat_history(Some(DEFAULT_CEO_AGENT_KEY)).len(),
        ceo_count_before
    );
    let due = coalescer.drain_due(t4 + Duration::from_secs(36));
    assert_eq!(due.len(), 1);
    let quote = due.into_iter().next().unwrap();
    assert_eq!(quote.target_id, "qq-u1");
    assert_eq!(quote.message_ids, ["m11"]);
    assert_eq!(quote.quoted_text.as_deref(), Some("[ghost-proj] 之前消息"));
    assert_eq!(quote.text, "坏引用");
    let delivered = rt.qqbot_receive_inbound(quote).await.unwrap();
    assert_eq!(delivered["targetAgent"], DEFAULT_CEO_AGENT_KEY);
    assert!(coalescer.drain_due(t4 + Duration::from_secs(70)).is_empty());
}
