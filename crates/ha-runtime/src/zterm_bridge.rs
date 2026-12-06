use crate::KernelRuntime;
use ha_operators::acp_op::project_runtime_event_to_acp_notification;
use ha_operators::zterm_bridge_op::{
    load_zterm_daemon_runtime, zterm_auth_login, zterm_auth_logout, zterm_auth_status,
    zterm_consume_message, zterm_directory, zterm_health, zterm_heartbeat_app, zterm_register_app,
    zterm_send_message, ZTermEnvelope, ZTermHttpTunnelRequest, ZTermHttpTunnelResponse,
    ZTermInboundRecord, ZTermSendResult, ZTermSseTunnelEvent, ZTermSseTunnelSubscribe,
    HUMANAGENT_APP_ID, ZTERM_HTTP_REQ_TOPIC, ZTERM_HTTP_RESP_TOPIC, ZTERM_SSE_EVENT_TOPIC,
    ZTERM_SSE_SUB_TOPIC,
};
use ha_types::{ConsoleAgentRole, KernelError};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

impl KernelRuntime {
    pub(crate) fn build_zterm_app_metadata(&self) -> Value {
        let reg = self.list_workspaces();
        let projects: Vec<Value> = reg
            .workspaces
            .iter()
            .filter(|w| w.machine_id.is_none())
            .flat_map(|w| {
                w.projects.iter().map(move |p| {
                    json!({
                        "projectId": p.id,
                        "name": p.name,
                        "workspaceName": w.name,
                        "cwd": p.cwd,
                        "explicitAgentKey": ha_types::agent_key_for_project(&p.id, ConsoleAgentRole::Explicit),
                    })
                })
            })
            .collect();
        json!({
            "projects": projects,
            "port": self.config.port,
        })
    }

    pub fn remote_machine_for_project(&self, project_id: &str) -> Option<(String, Option<String>)> {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        for w in &st.workspaces.workspaces {
            if let Some(ref mid) = w.machine_id {
                if !mid.trim().is_empty() && w.projects.iter().any(|p| p.id == project_id) {
                    return Some((mid.clone(), w.machine_name.clone()));
                }
            }
        }
        None
    }

    pub async fn zterm_status(&self) -> Value {
        let Some(rt) = load_zterm_daemon_runtime() else {
            return json!({
                "ok": true,
                "daemonAvailable": false,
                "reason": "missing_daemon_runtime_json",
                "loggedIn": false,
            });
        };
        let health = zterm_health(&self.client, &rt).await;
        let auth = zterm_auth_status(&self.client, &rt).await.ok();
        let dir = zterm_directory(&self.client, &rt, Some(HUMANAGENT_APP_ID))
            .await
            .ok();
        match health {
            Ok(h) => json!({
                "ok": true,
                "daemonAvailable": true,
                "deviceId": rt.device_id,
                "baseUrl": rt.base_url,
                "health": h,
                "auth": auth,
                "loggedIn": auth.as_ref().and_then(|a| a.get("loggedIn").and_then(|v| v.as_bool())).unwrap_or(false),
                "directory": dir.as_ref().and_then(|d| d.get("directory")).cloned(),
            }),
            Err(err) => json!({
                "ok": true,
                "daemonAvailable": false,
                "deviceId": rt.device_id,
                "baseUrl": rt.base_url,
                "reason": err,
                "loggedIn": false,
            }),
        }
    }

    pub async fn zterm_list_machines(&self) -> Value {
        let Some(rt) = load_zterm_daemon_runtime() else {
            return json!({
                "ok": true,
                "daemonAvailable": false,
                "localDeviceId": null,
                "machines": [],
            });
        };
        let auth = zterm_auth_status(&self.client, &rt).await.ok();
        let dir_ha = zterm_directory(&self.client, &rt, Some(HUMANAGENT_APP_ID)).await.ok();
        let devices = dir_ha
            .as_ref()
            .and_then(|d| d.get("directory"))
            .and_then(|d| d.get("devices"))
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let machines: Vec<Value> = devices
            .into_iter()
            .filter_map(|dev| {
                let device_id = dev
                    .get("deviceId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let raw_name = dev
                    .get("deviceName")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&device_id);
                let device_name = raw_name
                    .split('|')
                    .next()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&device_id)
                    .to_string();
                let online = dev
                    .get("daemon")
                    .and_then(|d| d.get("presence"))
                    .and_then(|p| p.get("connected"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let apps = dev
                    .get("daemon")
                    .and_then(|d| d.get("apps"))
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                let ha_app = apps
                    .iter()
                    .find(|a| a.get("appId").and_then(|v| v.as_str()) == Some(HUMANAGENT_APP_ID));
                let has_humanagent = ha_app
                    .and_then(|a| a.get("status").and_then(|v| v.as_str()))
                    .map(|s| s != "offline")
                    .unwrap_or(false);
                if !has_humanagent {
                    return None;
                }
                let ha_port = ha_app
                    .and_then(|a| a.get("metadata"))
                    .and_then(|m| m.get("port"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(10086);
                let endpoints = dev
                    .get("daemon")
                    .and_then(|d| d.get("endpoints"))
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                let pick_host = |kind: &str| -> Option<String> {
                    endpoints.iter().find_map(|ep| {
                        if ep.get("kind").and_then(|v| v.as_str()) == Some(kind) {
                            ep.get("host")
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .filter(|h| !h.is_empty() && *h != "127.0.0.1" && *h != "localhost")
                                .map(ToString::to_string)
                        } else {
                            None
                        }
                    })
                };
                // Prefer Tailscale IP for reliable cross-network direct access, fallback to LAN IP
                let direct_host = pick_host("tailscale").or_else(|| pick_host("lan"));
                let endpoint_url = direct_host.map(|h| format!("http://{h}:{ha_port}"));
                let remote_projects = ha_app
                    .and_then(|a| a.get("metadata"))
                    .and_then(|m| m.get("projects"))
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                Some(json!({
                    "deviceId": device_id,
                    "deviceName": device_name,
                    "isLocal": device_id == rt.device_id,
                    "online": online,
                    "hasHumanAgent": true,
                    "endpointUrl": endpoint_url,
                    "projects": remote_projects,
                }))
            })
            .collect();
        json!({
            "ok": true,
            "daemonAvailable": true,
            "localDeviceId": rt.device_id,
            "loggedIn": auth.as_ref().and_then(|a| a.get("loggedIn").and_then(|v| v.as_bool())).unwrap_or(false),
            "user": auth.as_ref().and_then(|a| a.get("user")).cloned(),
            "machines": machines,
        })
    }

    pub async fn zterm_login(
        &self,
        relay_base_url: Option<&str>,
        username: &str,
        password: &str,
    ) -> Result<Value, KernelError> {
        let rt = load_zterm_daemon_runtime()
            .ok_or_else(|| KernelError::Invalid("本机未检测到运行中的 zterm-daemon（~/.zterm/daemon-runtime.json 缺失）".into()))?;
        let res = zterm_auth_login(&self.client, &rt, relay_base_url, username, password)
            .await
            .map_err(KernelError::Invalid)?;
        self.broadcast_update("zterm.auth_changed", json!({ "loggedIn": true }));
        Ok(res)
    }

    pub async fn zterm_logout(&self) -> Result<Value, KernelError> {
        let rt = load_zterm_daemon_runtime()
            .ok_or_else(|| KernelError::Invalid("本机未检测到运行中的 zterm-daemon".into()))?;
        let res = zterm_auth_logout(&self.client, &rt)
            .await
            .map_err(KernelError::Invalid)?;
        self.broadcast_update("zterm.auth_changed", json!({ "loggedIn": false }));
        Ok(res)
    }

    pub async fn send_remote_envelope(
        &self,
        target_device_id: &str,
        topic: &str,
        body: Value,
        delivery_mode: &str,
    ) -> Result<ZTermSendResult, KernelError> {
        let rt = load_zterm_daemon_runtime()
            .ok_or_else(|| KernelError::Invalid("本机未检测到运行中的 zterm-daemon，无法发送跨机器消息".into()))?;
        let env = ZTermEnvelope {
            message_id: format!("ha-msg-{}", Uuid::new_v4().simple()),
            source_app_id: HUMANAGENT_APP_ID.into(),
            target_app_id: HUMANAGENT_APP_ID.into(),
            topic: topic.to_string(),
            content_type: "application/json".into(),
            body,
            correlation_id: None,
            delivery_mode: delivery_mode.to_string(),
            ttl_ms: Some(86_400_000),
        };
        zterm_send_message(&self.client, &rt, target_device_id, &env)
            .await
            .map_err(KernelError::Invalid)
    }

    pub(crate) fn spawn_zterm_bridge_loop(self: &Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let rt_arc = Arc::clone(self);
        let instance_id = format!("ha-{}", std::process::id());
        // 1. Registration + 25s heartbeat loop
        let hb_rt = Arc::clone(&rt_arc);
        let hb_inst = instance_id.clone();
        tokio::spawn(async move {
            let mut registered = false;
            loop {
                if let Some(zt) = load_zterm_daemon_runtime() {
                    let busy = !hb_rt
                        .state
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .active
                        .is_empty();
                    let status = if busy { "busy" } else { "online" };
                    let meta = hb_rt.build_zterm_app_metadata();
                    if !registered {
                        if zterm_register_app(&hb_rt.client, &zt, &hb_inst, "0.1.0", status, meta)
                            .await
                            .is_ok()
                        {
                            registered = true;
                        }
                    } else {
                        match zterm_heartbeat_app(&hb_rt.client, &zt, &hb_inst, status, meta).await {
                            Ok(200) => {}
                            _ => registered = false,
                        }
                    }
                } else {
                    registered = false;
                }
                tokio::time::sleep(std::time::Duration::from_secs(25)).await;
            }
        });

        // 2. Inbound SSE stream subscriber for `appId=humanagent`
        tokio::spawn(async move {
            let mut backoff_secs = 2u64;
            loop {
                let Some(zt) = load_zterm_daemon_runtime() else {
                    tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                    continue;
                };
                let stream_url = format!("{}/v1/messages/stream?appId={}", zt.base_url, HUMANAGENT_APP_ID);
                let resp = rt_arc
                    .client
                    .get(&stream_url)
                    .bearer_auth(&zt.local_token)
                    .send()
                    .await;
                let Ok(mut resp) = resp else {
                    tokio::time::sleep(std::time::Duration::from_secs(backoff_secs)).await;
                    backoff_secs = (backoff_secs * 2).min(15);
                    continue;
                };
                if !resp.status().is_success() {
                    tokio::time::sleep(std::time::Duration::from_secs(backoff_secs)).await;
                    backoff_secs = (backoff_secs * 2).min(15);
                    continue;
                }
                backoff_secs = 2;
                let mut buf = String::new();
                while let Ok(Some(bytes)) = resp.chunk().await {
                    buf.push_str(&String::from_utf8_lossy(&bytes));
                    while let Some(pos) = buf.find("\n\n") {
                        let block = buf[..pos].to_string();
                        buf.drain(..pos + 2);
                        let mut event_name = String::new();
                        let mut data_lines = Vec::new();
                        for line in block.lines() {
                            if let Some(ev) = line.strip_prefix("event:") {
                                event_name = ev.trim().to_string();
                            } else if let Some(d) = line.strip_prefix("data:") {
                                data_lines.push(d.trim().to_string());
                            }
                        }
                        if event_name == "message" && !data_lines.is_empty() {
                            let joined = data_lines.join("\n");
                            if let Ok(rec) = serde_json::from_str::<ZTermInboundRecord>(&joined) {
                                rt_arc.handle_zterm_inbound_record(&zt, rec).await;
                            }
                        }
                    }
                }
                tokio::time::sleep(std::time::Duration::from_secs(backoff_secs)).await;
            }
        });
    }

    async fn handle_zterm_inbound_record(
        self: &Arc<Self>,
        zt: &ha_operators::zterm_bridge_op::ZTermDaemonRuntime,
        rec: ZTermInboundRecord,
    ) {
        let sender_dev = rec.sender_device_id.clone();
        let body = &rec.envelope.body;
        match rec.envelope.topic.as_str() {
            ha_operators::cluster_op::CLUSTER_PROTOCOL_VERSION => {
                if let Ok(env) =
                    serde_json::from_value::<ha_operators::cluster_op::ClusterEnvelope>(body.clone())
                {
                    let _ = self.receive_cluster_envelope(env);
                }
            }
            ha_operators::cluster_op::CLUSTER_TICKET_DISPATCH_PROTOCOL => {
                if let Ok(dispatch) = serde_json::from_value::<
                    ha_operators::cluster_op::ClusterTicketDispatch,
                >(body.clone())
                {
                    let _ = self.receive_cross_machine_ticket_dispatch(dispatch);
                }
            }
            ha_operators::cluster_op::CLUSTER_TICKET_REPORT_PROTOCOL => {
                if let Ok(report) = serde_json::from_value::<
                    ha_operators::cluster_op::ClusterTicketReport,
                >(body.clone())
                {
                    let _ = self.receive_cross_machine_ticket_report(report);
                }
            }
            "qqbot.send" => {
                let text = body.get("text").and_then(|v| v.as_str()).map(ToString::to_string);
                let image_path = body.get("imagePath").and_then(|v| v.as_str()).map(ToString::to_string);
                let file_path = body.get("filePath").and_then(|v| v.as_str()).map(ToString::to_string);
                let file_name = body.get("fileName").and_then(|v| v.as_str()).map(ToString::to_string);
                let rt = Arc::clone(self);
                tokio::spawn(async move {
                    let _ = rt
                        .qqbot_send(
                            text.as_deref(),
                            image_path.as_deref(),
                            file_path.as_deref(),
                            file_name.as_deref(),
                        )
                        .await;
                });
            }
            "qqbot.inbound" => {
                if let Ok(payload) = serde_json::from_value::<crate::qqbot::QqbotInboundPayload>(body.clone()) {
                    let rt = Arc::clone(self);
                    tokio::spawn(async move {
                        let _ = rt.qqbot_receive_inbound(payload).await;
                    });
                }
            }
            "provider.error" => {
                if let Ok(mut report) = serde_json::from_value::<
                    crate::cluster::ProviderErrorReport,
                >(body.clone())
                {
                    if report.source_node_id.trim().is_empty() {
                        report.source_node_id = sender_dev.to_string();
                    }
                    let _ = self.receive_provider_error_report(report);
                }
            }
            "workspace.sync" => {
                let ws_id = body.get("workspaceId").and_then(|v| v.as_str());
                let name = body.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let cwd = body.get("cwd").and_then(|v| v.as_str()).unwrap_or("");
                let proj_id = body.get("projectId").and_then(|v| v.as_str());
                let proj_name = body.get("projectName").and_then(|v| v.as_str());
                let create_if_missing = body
                    .get("createIfMissing")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                if !cwd.trim().is_empty() {
                    let _ = self.upsert_synced_workspace(
                        ws_id,
                        name,
                        cwd,
                        proj_id,
                        proj_name,
                        create_if_missing,
                    );
                }
            }
            "ticket.create" => {
                let project_id = body
                    .get("projectId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let title = body
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("跨机器 Ticket");
                let kind = body
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("task");
                let desc = body
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let bug_ctx = body
                    .get("bugContext")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let full_desc = if bug_ctx.trim().is_empty() {
                    desc.to_string()
                } else {
                    format!("{desc}{bug_ctx}")
                };
                let from_agent = body
                    .get("fromAgentKey")
                    .and_then(|v| v.as_str())
                    .unwrap_or("remote");
                let origin_ticket_id = body
                    .get("originTicketId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let remote_origin = ha_types::RemoteTicketOrigin {
                    node_id: sender_dev.to_string(),
                    from_agent_key: from_agent.to_string(),
                    origin_ticket_id: origin_ticket_id.to_string(),
                };
                let remote_from = format!("remote:{sender_dev}:{from_agent}");
                if !project_id.is_empty() && !self.project_exists(project_id) {
                    if let Some(ws_cwd) = body
                        .get("workspaceCwd")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.trim().is_empty())
                    {
                        let ws_id = body.get("workspaceId").and_then(|v| v.as_str());
                        let ws_name = body.get("workspaceName").and_then(|v| v.as_str()).unwrap_or("");
                        let proj_name = body.get("projectName").and_then(|v| v.as_str());
                        let _ = self.upsert_synced_workspace(
                            ws_id,
                            ws_name,
                            ws_cwd,
                            Some(project_id),
                            proj_name,
                            true,
                        );
                    }
                }
                if !project_id.is_empty() && self.project_exists(project_id) {
                    let _ = self.create_structured_ticket_full(
                        project_id,
                        kind,
                        title,
                        &full_desc,
                        None,
                        &remote_from,
                        None,
                        &[],
                        Some(remote_origin),
                    );
                }
            }
            kind_arm @ ("ticket.resolved" | "ticket.rejected") => {
                let rejected = kind_arm == "ticket.rejected";
                let origin_tkt = body
                    .get("originTicketId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let summary = body
                    .get("summary")
                    .and_then(|v| v.as_str())
                    .unwrap_or("远端节点已结案");
                let actor = format!("remote:{sender_dev}");
                if !origin_tkt.is_empty() {
                    let _ = self.resolve_or_reject_ticket(origin_tkt, &actor, rejected, summary);
                }
            }
            "comm.send" => {
                let to_agent_raw = body
                    .get("toAgentKey")
                    .and_then(|v| v.as_str())
                    .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY);
                let to_agent_resolved = if let Some(ws_name) = to_agent_raw.strip_prefix("workspace:") {
                    let q = ws_name.trim();
                    let reg = self.list_workspaces();
                    let found_pid = reg.workspaces.iter().find_map(|w| {
                        if w.name.eq_ignore_ascii_case(q) {
                            w.projects.first().map(|p| p.id.clone())
                        } else {
                            w.projects
                                .iter()
                                .find(|p| p.name.eq_ignore_ascii_case(q) || p.id.eq_ignore_ascii_case(q))
                                .map(|p| p.id.clone())
                        }
                    });
                    match found_pid {
                        Some(pid) => ha_types::agent_key_for_project(&pid, ConsoleAgentRole::Explicit),
                        None => ha_types::DEFAULT_CEO_AGENT_KEY.to_string(),
                    }
                } else {
                    to_agent_raw.to_string()
                };
                // Enforce cross-machine encapsulation: never allow direct remote comm to `:implicit`
                let safe_target = if ConsoleAgentRole::from_agent_key(&to_agent_resolved) == ConsoleAgentRole::Implicit {
                    let pid = ha_types::project_id_from_agent_key(&to_agent_resolved);
                    ha_types::agent_key_for_project(pid, ConsoleAgentRole::Explicit)
                } else {
                    to_agent_resolved
                };
                let from_agent = body
                    .get("fromAgentKey")
                    .and_then(|v| v.as_str())
                    .unwrap_or("remote");
                let subject = body
                    .get("subject")
                    .and_then(|v| v.as_str())
                    .unwrap_or("跨机器消息");
                let text = body
                    .get("body")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let remote_from = format!("remote:{sender_dev}:{from_agent}");
                let _ = self.send_agent_comm(&remote_from, &safe_target, subject, text);
                self.append_chat(
                    "user",
                    &format!("[来自机器 {sender_dev} · {from_agent} · {subject}]\n{text}"),
                    Some(&safe_target),
                    None,
                    &[],
                );
            }
            ZTERM_HTTP_REQ_TOPIC => {
                if let Ok(req) = serde_json::from_value::<ZTermHttpTunnelRequest>(body.clone()) {
                    let rt_clone = Arc::clone(self);
                    let reply_dev = sender_dev.clone();
                    tokio::spawn(async move {
                        let resp = rt_clone.execute_local_http_tunnel_request(&req).await;
                        let payload = serde_json::to_value(&resp).unwrap_or_else(|_| json!({}));
                        let _ = rt_clone
                            .send_remote_envelope(
                                &reply_dev,
                                ZTERM_HTTP_RESP_TOPIC,
                                payload,
                                "best_effort",
                            )
                            .await;
                    });
                }
            }
            ZTERM_HTTP_RESP_TOPIC => {
                if let Ok(resp) = serde_json::from_value::<ZTermHttpTunnelResponse>(body.clone()) {
                    let tx = self
                        .pending_http_tunnels
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&resp.request_id);
                    if let Some(tx) = tx {
                        let _ = tx.send(resp);
                    }
                }
            }
            ZTERM_SSE_SUB_TOPIC => {
                if let Ok(sub) = serde_json::from_value::<ZTermSseTunnelSubscribe>(body.clone()) {
                    self.handle_zterm_sse_subscribe(&sender_dev, sub);
                }
            }
            ZTERM_SSE_EVENT_TOPIC => {
                if let Ok(ev) = serde_json::from_value::<ZTermSseTunnelEvent>(body.clone()) {
                    let _ = self.sse_tunnel_tx.send(ev);
                }
            }
            _ => {}
        }
        let _ = zterm_consume_message(&self.client, zt, &rec.message_id).await;
    }

    /// Executes an inbound ZTerm-tunneled HTTP request against this Daemon's own local HTTP server.
    pub async fn execute_local_http_tunnel_request(
        &self,
        req: &ZTermHttpTunnelRequest,
    ) -> ZTermHttpTunnelResponse {
        let clean_path = req.path.trim_start_matches('/');
        let query = req
            .query
            .as_deref()
            .filter(|q| !q.is_empty())
            .map(|q| format!("?{q}"))
            .unwrap_or_default();
        let url = format!("http://127.0.0.1:{}/{clean_path}{query}", self.config.port);
        let method = match reqwest::Method::from_bytes(req.method.as_bytes()) {
            Ok(m) => m,
            Err(_) => {
                return ZTermHttpTunnelResponse {
                    request_id: req.request_id.clone(),
                    status: 405,
                    content_type: "application/json; charset=utf-8".into(),
                    body_utf8: Some(json!({ "ok": false, "error": "unsupported method" }).to_string()),
                    error: Some("unsupported_method".into()),
                };
            }
        };
        let mut builder = self
            .client
            .request(method, &url)
            .timeout(std::time::Duration::from_secs(25))
            .header("x-ha-proxy-hop", "1");
        for (k, v) in &req.headers {
            let lower = k.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "content-type" | "accept" | "authorization" | "x-ha-node-id" | "x-ha-principal"
            ) {
                builder = builder.header(k.as_str(), v.as_str());
            }
        }
        if let Some(ref body) = req.body_utf8 {
            if !body.is_empty() {
                builder = builder.body(body.clone());
            }
        }
        match builder.send().await {
            Ok(resp) => {
                let status = resp.status().as_u16();
                let content_type = resp
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("application/json; charset=utf-8")
                    .to_string();
                match resp.text().await {
                    Ok(text) => ZTermHttpTunnelResponse {
                        request_id: req.request_id.clone(),
                        status,
                        content_type,
                        body_utf8: Some(text),
                        error: None,
                    },
                    Err(e) => ZTermHttpTunnelResponse {
                        request_id: req.request_id.clone(),
                        status: 502,
                        content_type: "application/json; charset=utf-8".into(),
                        body_utf8: Some(json!({ "ok": false, "error": e.to_string() }).to_string()),
                        error: Some(e.to_string()),
                    },
                }
            }
            Err(e) => ZTermHttpTunnelResponse {
                request_id: req.request_id.clone(),
                status: 502,
                content_type: "application/json; charset=utf-8".into(),
                body_utf8: Some(json!({ "ok": false, "error": e.to_string() }).to_string()),
                error: Some(e.to_string()),
            },
        }
    }

    /// Sends an HTTP request to a remote peer Daemon transparently through the ZTerm envelope tunnel.
    pub async fn proxy_http_via_zterm(
        &self,
        target_device_id: &str,
        req: ZTermHttpTunnelRequest,
    ) -> Result<ZTermHttpTunnelResponse, String> {
        let req_id = req.request_id.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        {
            self.pending_http_tunnels
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(req_id.clone(), tx);
        }
        let payload = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
        if let Err(err) = self
            .send_remote_envelope(target_device_id, ZTERM_HTTP_REQ_TOPIC, payload, "best_effort")
            .await
        {
            self.pending_http_tunnels
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&req_id);
            return Err(format!("zterm tunnel send failed: {err}"));
        }
        match tokio::time::timeout(std::time::Duration::from_secs(30), rx).await {
            Ok(Ok(resp)) => Ok(resp),
            Ok(Err(_)) => Err("zterm tunnel response channel closed".into()),
            Err(_) => {
                self.pending_http_tunnels
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                Err("zterm tunnel request timed out (30s)".into())
            }
        }
    }

    fn handle_zterm_sse_subscribe(self: &Arc<Self>, requester_device_id: &str, sub: ZTermSseTunnelSubscribe) {
        let stream_id = sub.stream_id.clone();
        {
            let mut relays = self
                .active_sse_relays
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(old) = relays.remove(&stream_id) {
                old.abort();
            }
            if !sub.active {
                return;
            }
        }
        let rt_clone = Arc::clone(self);
        let target_dev = requester_device_id.to_string();
        let is_acp = sub.path.contains("acp/events");
        let session_filter = sub.session_id.clone();
        let sid_key = stream_id.clone();
        let handle = tokio::spawn(async move {
            let mut rx = rt_clone.subscribe_events();
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(1800);
            let mut consecutive_errs = 0u8;
            loop {
                let recv = tokio::time::timeout_at(deadline, rx.recv()).await;
                let Ok(Ok(ev_val)) = recv else {
                    break;
                };
                let (event_name, data_str) = if is_acp {
                    let Some(notif) = project_runtime_event_to_acp_notification(&ev_val, session_filter.as_deref()) else {
                        continue;
                    };
                    ("acp".to_string(), notif.to_string())
                } else {
                    ("update".to_string(), ev_val.to_string())
                };
                let msg = ZTermSseTunnelEvent {
                    stream_id: stream_id.clone(),
                    event: event_name,
                    data: data_str,
                };
                let payload = serde_json::to_value(&msg).unwrap_or_else(|_| json!({}));
                if rt_clone
                    .send_remote_envelope(&target_dev, ZTERM_SSE_EVENT_TOPIC, payload, "best_effort")
                    .await
                    .is_ok()
                {
                    consecutive_errs = 0;
                } else {
                    consecutive_errs = consecutive_errs.saturating_add(1);
                    if consecutive_errs >= 3 {
                        break;
                    }
                }
            }
            rt_clone
                .active_sse_relays
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&stream_id);
        });
        self.active_sse_relays
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(sid_key, handle);
    }

    pub fn subscribe_zterm_sse_tunnel(&self) -> tokio::sync::broadcast::Receiver<ZTermSseTunnelEvent> {
        self.sse_tunnel_tx.subscribe()
    }

    pub async fn start_zterm_sse_tunnel(
        &self,
        target_device_id: &str,
        stream_id: &str,
        path: &str,
        session_id: Option<String>,
    ) -> Result<(), String> {
        let sub = ZTermSseTunnelSubscribe {
            stream_id: stream_id.to_string(),
            path: path.to_string(),
            session_id,
            active: true,
        };
        let payload = serde_json::to_value(&sub).unwrap_or_else(|_| json!({}));
        self.send_remote_envelope(target_device_id, ZTERM_SSE_SUB_TOPIC, payload, "best_effort")
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    pub async fn stop_zterm_sse_tunnel(&self, target_device_id: &str, stream_id: &str) {
        let sub = ZTermSseTunnelSubscribe {
            stream_id: stream_id.to_string(),
            path: String::new(),
            session_id: None,
            active: false,
        };
        let payload = serde_json::to_value(&sub).unwrap_or_else(|_| json!({}));
        let _ = self
            .send_remote_envelope(target_device_id, ZTERM_SSE_SUB_TOPIC, payload, "best_effort")
            .await;
    }
}
