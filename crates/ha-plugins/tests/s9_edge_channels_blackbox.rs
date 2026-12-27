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
        http_route.transport,
        ClusterTransportPlan::DirectHttpWithZtermFallback {
            http_url: "https://100.77.1.5:18790/api/qqbot/inbound".into(),
            zterm_delivery_mode: "durable_queue",
        }
    );
    assert!(http_route.peer_known);
    assert!(http_route.peer_online);

    let zterm_route = rt.admit_cluster_route( "peer-zterm", "ha.ticket.dispatch.v1", true).unwrap();
    assert_eq!(
        zterm_route.transport,
        ClusterTransportPlan::ZtermRelay {
            delivery_mode: "reliable",
        }
    );
    assert!(zterm_route.peer_known);
    assert!(zterm_route.peer_online);

    let outbox_route = rt.admit_cluster_route_with_options(
        "peer-offline",
        "ha.ticket.dispatch.v1",
        false,
        true,
    )
    .unwrap();
    assert_eq!(outbox_route.transport, ClusterTransportPlan::DurableOutboxQueue);
    assert!(!outbox_route.peer_known);
    assert!(!outbox_route.peer_online);

    let local_id = rt.local_node_id();
    let self_err = rt.admit_cluster_route( &local_id, "qqbot.inbound", false).unwrap_err();
    assert!(self_err.to_string().contains("local node"), "{self_err}");

    let unknown_err = rt.admit_cluster_route( "ghost-node", "qqbot.inbound", true).unwrap_err();
    assert!(
        unknown_err.to_string().contains("unknown cluster target node"),
        "{unknown_err}"
    );
}
