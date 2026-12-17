use crate::{KernelRuntime, OrchestrationGateway};
use ha_operators::acp_op::project_runtime_event_to_acp_notification;
use ha_operators::zterm_bridge_op::{
    zterm_auth_login, zterm_auth_logout, zterm_auth_status, zterm_consume_message, zterm_directory,
    zterm_health, zterm_heartbeat_app, zterm_register_app, zterm_send_message, ZTermEnvelope,
    ZTermHttpTunnelRequest, ZTermHttpTunnelResponse, ZTermInboundRecord, ZTermSendResult,
    ZTermSseTunnelEvent, ZTermSseTunnelSubscribe, HUMANAGENT_APP_ID, ZTERM_HTTP_REQ_TOPIC,
    ZTERM_HTTP_RESP_TOPIC, ZTERM_SSE_EVENT_TOPIC, ZTERM_SSE_SUB_TOPIC,
};
use ha_types::{ConsoleAgentRole, KernelError};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

impl KernelRuntime {
    pub(crate) fn build_zterm_app_metadata(&self) -> Value {
        let reg = self.gateway_workspaces();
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
            "port": self.gateway_port(),
        })
    }

    pub fn remote_machine_for_project(&self, project_id: &str) -> Option<(String, Option<String>)> {
        let workspaces = self.gateway_workspaces();
        for w in &workspaces.workspaces {
            if let Some(ref mid) = w.machine_id {
                if !mid.trim().is_empty() && w.projects.iter().any(|p| p.id == project_id) {
                    return Some((mid.clone(), w.machine_name.clone()));
                }
            }
        }
        None
    }

    fn load_scoped_zterm_runtime(&self) -> Option<ha_operators::zterm_bridge_op::ZTermDaemonRuntime> {
        ha_operators::zterm_bridge_op::load_zterm_daemon_runtime_for_data_root(
            &self.config.data_root,
        )
    }

    pub async fn zterm_status(&self) -> Value {
        let Some(rt) = self.load_scoped_zterm_runtime() else {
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
        const ZTERM_MACHINES_TTL: std::time::Duration = std::time::Duration::from_secs(10);
        let mut cache_guard = self.zterm_machines_cache.lock().await;
        if let Some((at, ref val)) = *cache_guard {
            if at.elapsed() < ZTERM_MACHINES_TTL {
                return val.clone();
            }
        }
        let Some(rt) = self.load_scoped_zterm_runtime() else {
            return json!({
                "ok": true,
                "daemonAvailable": false,
                "localDeviceId": null,
                "machines": [],
            });
        };
        let (auth_res, dir_res) = tokio::join!(
            zterm_auth_status(&self.client, &rt),
            zterm_directory(&self.client, &rt, Some(HUMANAGENT_APP_ID)),
        );
        let auth = auth_res.ok();
        let dir_ha = dir_res.ok();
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
        let payload = json!({
            "ok": true,
            "daemonAvailable": true,
            "localDeviceId": rt.device_id,
            "loggedIn": auth.as_ref().and_then(|a| a.get("loggedIn").and_then(|v| v.as_bool())).unwrap_or(false),
            "user": auth.as_ref().and_then(|a| a.get("user")).cloned(),
            "machines": machines,
        });
        *cache_guard = Some((std::time::Instant::now(), payload.clone()));
        payload
    }

    pub async fn zterm_login(
        &self,
        relay_base_url: Option<&str>,
        username: &str,
        password: &str,
    ) -> Result<Value, KernelError> {
        let rt = self
            .load_scoped_zterm_runtime()
            .ok_or_else(|| KernelError::Invalid("本机未检测到运行中的 zterm-daemon（~/.zterm/daemon-runtime.json 缺失）".into()))?;
        let res = zterm_auth_login(&self.client, &rt, relay_base_url, username, password)
            .await
            .map_err(KernelError::Invalid)?;
        *self.zterm_machines_cache.lock().await = None;
        self.gateway_broadcast("zterm.auth_changed", json!({ "loggedIn": true }));
        Ok(res)
    }

    pub async fn zterm_logout(&self) -> Result<Value, KernelError> {
        let rt = self
            .load_scoped_zterm_runtime()
            .ok_or_else(|| KernelError::Invalid("本机未检测到运行中的 zterm-daemon".into()))?;
        let res = zterm_auth_logout(&self.client, &rt)
            .await
            .map_err(KernelError::Invalid)?;
        *self.zterm_machines_cache.lock().await = None;
        self.gateway_broadcast("zterm.auth_changed", json!({ "loggedIn": false }));
        Ok(res)
    }

    pub async fn send_remote_envelope(
        &self,
        target_device_id: &str,
        topic: &str,
        body: Value,
        delivery_mode: &str,
    ) -> Result<ZTermSendResult, KernelError> {
        let rt = self
            .load_scoped_zterm_runtime()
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
                if let Some(zt) = hb_rt.load_scoped_zterm_runtime() {
                    let busy = hb_rt.has_active_tasks();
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
                let Some(zt) = rt_arc.load_scoped_zterm_runtime() else {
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

    pub(crate) fn dispatch_zterm_topic_message(
        self: &Arc<Self>,
        topic: &str,
        sender_dev: &str,
        body: &Value,
    ) -> Result<bool, KernelError> {
        let Some(row) =
            appsdk_table_engine::find_rule(ZTERM_TOPIC_ROUTE_TABLE, |r| r.topic == topic)
                .expect("ZTERM_TOPIC_ROUTE_TABLE must be conflict-free")
        else {
            return Ok(false);
        };
        if row.guard.is_empty() {
            return Err(KernelError::Invalid(format!(
                "zterm topic `{topic}` missing guard"
            )));
        }
        match row.handler {
            ZTermTopicHandler::Notification(handler) => handler(self, sender_dev, body),
            ZTermTopicHandler::Receipt(handler) => handler(self, sender_dev, body)?,
        }
        Ok(true)
    }

    async fn handle_zterm_inbound_record(
        self: &Arc<Self>,
        zt: &ha_operators::zterm_bridge_op::ZTermDaemonRuntime,
        rec: ZTermInboundRecord,
    ) {
        if let Err(error) = self.dispatch_zterm_topic_message(
            rec.envelope.topic.as_str(),
            &rec.sender_device_id,
            &rec.envelope.body,
        ) {
            eprintln!("[ha-runtime][zterm] message {} not consumed: {error}", rec.message_id);
            return;
        }
        if let Err(error) = zterm_consume_message(&self.client, zt, &rec.message_id).await {
            eprintln!("[ha-runtime][zterm] consume {} failed: {error}", rec.message_id);
        }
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
        let url = format!("http://127.0.0.1:{}/{clean_path}{query}", self.gateway_port());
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
            let mut rx = rt_clone.gateway_subscribe_events();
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
}

pub struct ZTermTopicRouteRow {
    pub topic: &'static str,
    pub guard: &'static str,
    pub handler: ZTermTopicHandler,
}

pub enum ZTermTopicHandler {
    Notification(fn(&Arc<KernelRuntime>, &str, &Value)),
    Receipt(fn(&Arc<KernelRuntime>, &str, &Value) -> Result<(), KernelError>),
}

const fn zterm_topic(
    topic: &'static str,
    guard: &'static str,
    handler: fn(&Arc<KernelRuntime>, &str, &Value),
) -> ZTermTopicRouteRow {
    ZTermTopicRouteRow { topic, guard, handler: ZTermTopicHandler::Notification(handler) }
}

const fn zterm_receipt_topic(
    topic: &'static str,
    guard: &'static str,
    handler: fn(&Arc<KernelRuntime>, &str, &Value) -> Result<(), KernelError>,
) -> ZTermTopicRouteRow {
    ZTermTopicRouteRow { topic, guard, handler: ZTermTopicHandler::Receipt(handler) }
}

fn zterm_str<'a>(body: &'a Value, key: &str) -> Option<&'a str> {
    body.get(key).and_then(Value::as_str)
}

fn zterm_on_cluster_envelope(rt: &Arc<KernelRuntime>, _: &str, body: &Value) {
    if let Ok(env) = serde_json::from_value::<ha_operators::cluster_op::ClusterEnvelope>(body.clone()) {
        let _ = rt.receive_cluster_envelope(env);
    }
}

fn zterm_on_ticket_dispatch(rt: &Arc<KernelRuntime>, sender_dev: &str, body: &Value) -> Result<(), KernelError> {
    let dispatch = serde_json::from_value::<ha_operators::cluster_op::ClusterTicketDispatch>(body.clone())?;
    if dispatch.issuer_node_id != sender_dev {
        return Err(KernelError::Invalid("ticket dispatch issuer does not match transport sender".into()));
    }
    rt.receive_cross_machine_ticket_dispatch(dispatch)?;
    Ok(())
}

fn zterm_on_ticket_report(rt: &Arc<KernelRuntime>, sender_dev: &str, body: &Value) -> Result<(), KernelError> {
    let report = serde_json::from_value::<ha_operators::cluster_op::ClusterTicketReport>(body.clone())?;
    if report.executor_node_id != sender_dev {
        return Err(KernelError::Invalid("ticket report executor does not match transport sender".into()));
    }
    rt.receive_cross_machine_ticket_report(report)?;
    Ok(())
}

fn zterm_on_qqbot_send(rt: &Arc<KernelRuntime>, _: &str, body: &Value) {
    let text = zterm_str(body, "text").map(ToString::to_string);
    let image_path = zterm_str(body, "imagePath").map(ToString::to_string);
    let file_path = zterm_str(body, "filePath").map(ToString::to_string);
    let file_name = zterm_str(body, "fileName").map(ToString::to_string);
    let rt_clone = Arc::clone(rt);
    tokio::spawn(async move {
        let _ = rt_clone
            .qqbot_send(text.as_deref(), image_path.as_deref(), file_path.as_deref(), file_name.as_deref())
            .await;
    });
}

fn zterm_on_qqbot_inbound(rt: &Arc<KernelRuntime>, _: &str, body: &Value) {
    if let Ok(payload) = serde_json::from_value::<crate::qqbot::QqbotInboundPayload>(body.clone()) {
        let rt_clone = Arc::clone(rt);
        tokio::spawn(async move {
            let _ = rt_clone.qqbot_receive_inbound(payload).await;
        });
    }
}

fn zterm_on_provider_error(rt: &Arc<KernelRuntime>, sender_dev: &str, body: &Value) {
    if let Ok(mut report) = serde_json::from_value::<crate::cluster::ProviderErrorReport>(body.clone()) {
        if report.source_node_id.trim().is_empty() {
            report.source_node_id = sender_dev.to_string();
        }
        let _ = rt.receive_provider_error_report(report);
    }
}

fn zterm_on_workspace_sync(rt: &Arc<KernelRuntime>, _: &str, body: &Value) {
    let cwd = zterm_str(body, "cwd").unwrap_or("");
    if !cwd.trim().is_empty() {
        let _ = rt.upsert_synced_workspace(
            zterm_str(body, "workspaceId"),
            zterm_str(body, "name").unwrap_or(""),
            cwd,
            zterm_str(body, "projectId"),
            zterm_str(body, "projectName"),
            body.get("createIfMissing").and_then(Value::as_bool).unwrap_or(true),
        );
    }
}

fn zterm_on_ticket_create(rt: &Arc<KernelRuntime>, sender_dev: &str, body: &Value) -> Result<(), KernelError> {
    let required = |key| zterm_str(body, key).filter(|s| !s.trim().is_empty())
        .ok_or_else(|| KernelError::Invalid(format!("ticket.create requires {key}")));
    let project_id = required("projectId")?;
    let desc = zterm_str(body, "description").unwrap_or("");
    let bug_ctx = zterm_str(body, "bugContext").unwrap_or("");
    let full_desc = if bug_ctx.trim().is_empty() { desc.to_string() } else { format!("{desc}{bug_ctx}") };
    let from_agent = required("fromAgentKey")?;
    let remote_origin = ha_types::RemoteTicketOrigin {
        node_id: sender_dev.to_string(),
        from_agent_key: from_agent.to_string(),
        origin_ticket_id: required("originTicketId")?.to_string(),
    };
    let bug_ids: Vec<String> = serde_json::from_value(body.get("bugIds").cloned()
        .ok_or_else(|| KernelError::Invalid("ticket.create requires bugIds".into()))?)?;
    let lock_path = rt.data_root().join("cluster-ticket-receive.lock");
    rt.store.with_path_lock(&lock_path, || rt.create_structured_ticket_with_wakeup_opt(
        project_id,
        required("kind")?,
        required("title")?,
        &full_desc,
        None,
        &format!("remote:{sender_dev}:{from_agent}"),
        None,
        &bug_ids,
        Some(remote_origin),
        false,
    ))?;
    Ok(())
}

fn finish_remote_ticket(
    rt: &Arc<KernelRuntime>,
    sender_dev: &str,
    body: &Value,
    rejected: bool,
) -> Result<(), KernelError> {
    let origin_tkt = zterm_str(body, "originTicketId").unwrap_or("");
    if !origin_tkt.is_empty() {
        let summary = zterm_str(body, "summary").unwrap_or("远端节点已结案");
        rt.resolve_or_reject_ticket(origin_tkt, &format!("remote:{sender_dev}"), rejected, summary)?;
    }
    Ok(())
}

fn zterm_on_ticket_resolved(rt: &Arc<KernelRuntime>, sender_dev: &str, body: &Value) -> Result<(), KernelError> {
    finish_remote_ticket(rt, sender_dev, body, false)
}

fn zterm_on_ticket_rejected(rt: &Arc<KernelRuntime>, sender_dev: &str, body: &Value) -> Result<(), KernelError> {
    finish_remote_ticket(rt, sender_dev, body, true)
}

fn zterm_on_comm_send(rt: &Arc<KernelRuntime>, sender_dev: &str, body: &Value) {
    let to_agent_raw = zterm_str(body, "toAgentKey").unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY);
    let to_agent_resolved = if let Some(ws_name) = to_agent_raw.strip_prefix("workspace:") {
        let q = ws_name.trim();
        let reg = rt.gateway_workspaces();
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
    let from_agent = zterm_str(body, "fromAgentKey")
        .or_else(|| zterm_str(body, "agentKey"))
        .unwrap_or("remote");
    let subject = zterm_str(body, "subject")
        .or_else(|| zterm_str(body, "taskTitle"))
        .unwrap_or("跨机器消息");
    let text = zterm_str(body, "body")
        .or_else(|| zterm_str(body, "question"))
        .unwrap_or("");
    let remote_from = format!("remote:{sender_dev}:{from_agent}");
    let _ = rt.send_agent_comm(&remote_from, &safe_target, subject, text);
    rt.gateway_append_chat(
        "user",
        &format!("[来自机器 {sender_dev} · {from_agent} · {subject}]\n{text}"),
        Some(&safe_target),
        None,
        &[],
    );
}

fn zterm_on_http_tunnel_req(rt: &Arc<KernelRuntime>, sender_dev: &str, body: &Value) {
    if let Ok(req) = serde_json::from_value::<ZTermHttpTunnelRequest>(body.clone()) {
        let rt_clone = Arc::clone(rt);
        let reply_dev = sender_dev.to_string();
        tokio::spawn(async move {
            let resp = rt_clone.execute_local_http_tunnel_request(&req).await;
            let payload = serde_json::to_value(&resp).unwrap_or_else(|_| json!({}));
            let _ = rt_clone
                .send_remote_envelope(&reply_dev, ZTERM_HTTP_RESP_TOPIC, payload, "best_effort")
                .await;
        });
    }
}

fn zterm_on_http_tunnel_resp(rt: &Arc<KernelRuntime>, _: &str, body: &Value) {
    if let Ok(resp) = serde_json::from_value::<ZTermHttpTunnelResponse>(body.clone()) {
        let tx = rt
            .pending_http_tunnels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&resp.request_id);
        if let Some(tx) = tx {
            let _ = tx.send(resp);
        }
    }
}

fn zterm_on_sse_subscribe(rt: &Arc<KernelRuntime>, sender_dev: &str, body: &Value) {
    if let Ok(sub) = serde_json::from_value::<ZTermSseTunnelSubscribe>(body.clone()) {
        rt.handle_zterm_sse_subscribe(sender_dev, sub);
    }
}

fn zterm_on_sse_event(rt: &Arc<KernelRuntime>, _: &str, body: &Value) {
    if let Ok(ev) = serde_json::from_value::<ZTermSseTunnelEvent>(body.clone()) {
        let _ = rt.sse_tunnel_tx.send(ev);
    }
}

// @table:routes protocol=zterm_envelope module=zterm_bridge
pub static ZTERM_TOPIC_ROUTE_TABLE: &[ZTermTopicRouteRow] = &[
    zterm_topic(ha_operators::cluster_op::CLUSTER_PROTOCOL_VERSION, "zterm_cluster_lease_fence", zterm_on_cluster_envelope),
    zterm_receipt_topic(ha_operators::cluster_op::CLUSTER_TICKET_DISPATCH_PROTOCOL, "zterm_cluster_lease_fence", zterm_on_ticket_dispatch),
    zterm_receipt_topic(ha_operators::cluster_op::CLUSTER_TICKET_REPORT_PROTOCOL, "zterm_cluster_lease_fence", zterm_on_ticket_report),
    zterm_topic("qqbot.send", "zterm_authenticated_peer", zterm_on_qqbot_send),
    zterm_topic("qqbot.inbound", "zterm_authenticated_peer", zterm_on_qqbot_inbound),
    zterm_topic("provider.error", "zterm_authenticated_peer", zterm_on_provider_error),
    zterm_topic("workspace.sync", "zterm_authenticated_peer", zterm_on_workspace_sync),
    zterm_receipt_topic("ticket.create", "zterm_project_scope_gate", zterm_on_ticket_create),
    zterm_receipt_topic("ticket.resolved", "zterm_origin_ticket_gate", zterm_on_ticket_resolved),
    zterm_receipt_topic("ticket.rejected", "zterm_origin_ticket_gate", zterm_on_ticket_rejected),
    zterm_topic("comm.send", "zterm_explicit_target_coercion", zterm_on_comm_send),
    zterm_topic("remote.ask_ceo", "zterm_explicit_target_coercion", zterm_on_comm_send),
    zterm_topic(ZTERM_HTTP_REQ_TOPIC, "zterm_local_bearer_tunnel", zterm_on_http_tunnel_req),
    zterm_topic(ZTERM_HTTP_RESP_TOPIC, "zterm_local_bearer_tunnel", zterm_on_http_tunnel_resp),
    zterm_topic(ZTERM_SSE_SUB_TOPIC, "zterm_local_bearer_tunnel", zterm_on_sse_subscribe),
    zterm_topic(ZTERM_SSE_EVENT_TOPIC, "zterm_local_bearer_tunnel", zterm_on_sse_event),
];

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use std::collections::BTreeSet;

    #[tokio::test]
    async fn cross_machine_ticket_round_trip_uses_receipt_routes_and_replays_once() {
        let ceo_dir = std::env::temp_dir().join(format!("ha-cluster-ceo-{}", Uuid::new_v4().simple()));
        let pres_dir = std::env::temp_dir().join(format!("ha-cluster-pres-{}", Uuid::new_v4().simple()));
        let project_dir = pres_dir.join("workspace");
        std::fs::create_dir_all(&ceo_dir).unwrap();
        std::fs::create_dir_all(&project_dir).unwrap();
        std::fs::write(ceo_dir.join("node.json"), json!({"nodeId":"ceo-node","role":"active_ceo","leaseEpoch":3}).to_string()).unwrap();
        std::fs::write(pres_dir.join("node.json"), json!({"nodeId":"pres-node","role":"local_president","leaseEpoch":3}).to_string()).unwrap();
        let ceo = KernelRuntime::new(resolve_kernel_config(Some(ConfigOverrides { data_root: Some(ceo_dir.clone()), provider: Some("fake".into()), ..Default::default() })), true);
        let pres = KernelRuntime::new(resolve_kernel_config(Some(ConfigOverrides { data_root: Some(pres_dir.clone()), provider: Some("fake".into()), ..Default::default() })), true);
        let project = pres.create_workspace("remote", project_dir.to_str().unwrap()).projects[0].id.clone();
        let origin_task = ceo.create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "Remote work".into(),
                directive: "Run remote verification".into(),
                project_id: Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID.into()),
                agent_key: Some(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
                initial_owner: Some(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
                task_kind: Some(ha_types::TaskKind::Simple),
                ..Default::default()
            },
            true,
            crate::CreateTrustLevel::Internal,
        ).unwrap().snapshot;
        let dispatched = ceo.dispatch_cross_machine_ticket("pres-node", &origin_task.task_id, &project, "Remote work", "Run remote verification", "simple", &[], None, Some("origin-ticket-1".into())).unwrap();
        let dispatch = dispatched["dispatch"].clone();
        let dispatch_topic = ha_operators::cluster_op::CLUSTER_TICKET_DISPATCH_PROTOCOL;
        assert!(pres.dispatch_zterm_topic_message(dispatch_topic, "ceo-node", &dispatch).unwrap());
        let local_ticket_id = pres.cluster_status().remote_tickets["origin-ticket-1"]
            .local_task_id.clone().expect("accepted dispatch must retain local Ticket identity");
        assert!(ceo.dispatch_zterm_topic_message(dispatch_topic, "unexpected-node", &dispatch).is_err());
        let cluster_path = pres_dir.join("cluster-state.json");
        let cluster_backup = pres_dir.join("cluster-state.test-backup");
        std::fs::rename(&cluster_path, &cluster_backup).unwrap();
        std::fs::create_dir(&cluster_path).unwrap();
        assert!(pres.resolve_or_reject_ticket(
            &local_ticket_id,
            "remote:pres-node",
            false,
            "Structured result whose durable report write must fail",
        ).is_err(), "structured callback persistence failure must reach the resolver");
        std::fs::remove_dir(&cluster_path).unwrap();
        std::fs::rename(&cluster_backup, &cluster_path).unwrap();
        let report = pres.cluster_status().pending_outbox.iter()
            .find(|item| item.topic == ha_operators::cluster_op::CLUSTER_TICKET_REPORT_PROTOCOL)
            .expect("failed structured callback must retain its report for recovery")
            .payload.clone();
        let report_topic = ha_operators::cluster_op::CLUSTER_TICKET_REPORT_PROTOCOL;
        assert!(ceo.dispatch_zterm_topic_message(report_topic, "pres-node", &report).unwrap());
        assert!(ceo.dispatch_zterm_topic_message(report_topic, "pres-node", &report).unwrap());
        assert!(ceo.dispatch_zterm_topic_message(report_topic, "unexpected-node", &report).is_err());
        assert!(ceo.dispatch_zterm_topic_message(
            "ticket.resolved",
            "pres-node",
            &json!({"originTicketId":"missing-ticket","summary":"legacy callback must expose settlement failure"}),
        ).is_err(), "legacy completion receipt must propagate receive-side settlement errors");
        assert_eq!(ceo.cluster_status().remote_tickets["origin-ticket-1"].status,
            ha_operators::cluster_op::CrossMachineTicketStatus::Completed);
        drop((ceo, pres));
        std::fs::remove_dir_all(ceo_dir).unwrap();
        std::fs::remove_dir_all(pres_dir).unwrap();
    }

    #[test]
    fn zterm_topic_route_table_is_unique_and_coerces_implicit_comm_target_to_explicit() {
        let mut seen = BTreeSet::new();
        for row in ZTERM_TOPIC_ROUTE_TABLE {
            assert!(
                seen.insert(row.topic),
                "duplicate topic `{}` in ZTERM_TOPIC_ROUTE_TABLE",
                row.topic
            );
            assert!(
                !row.guard.is_empty(),
                "empty guard on topic `{}` in ZTERM_TOPIC_ROUTE_TABLE",
                row.topic
            );
        }
        assert_eq!(ZTERM_TOPIC_ROUTE_TABLE.len(), 16);

        let dir = std::env::temp_dir().join(format!("ha-zterm-tbl-{}", Uuid::new_v4().simple()));
        let ws_dir = dir.join("ws");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        assert!(rt.dispatch_zterm_topic_message(
            "workspace.sync",
            "dev-remote",
            &json!({ "name": "synced-ws", "cwd": ws_dir.display().to_string(), "projectId": "proj-z", "projectName": "ProjZ" })
        ).unwrap());
        assert!(rt.project_exists("proj-z"));

        let mut ticket_body = json!({
            "projectId": "proj-z", "kind": "dev", "title": "Remote feature work",
            "description": "Implement the explicitly filed feature", "fromAgentKey": "global:ceo",
            "originTicketId": "tkt-remote-1", "bugIds": ["BUG-nonexistent-999"]
        });
        assert!(rt.dispatch_zterm_topic_message("ticket.create", "dev-remote", &ticket_body).is_err());
        assert!(rt.list_structured_tickets(Some("proj-z")).is_empty());
        let feature = rt.create_bug(Some("proj-z"), ha_types::BugKind::Feature,
            "Remote feature", "Explicit feature archive", None, None, vec![], vec![], "user").unwrap();
        ticket_body["bugIds"] = json!([feature.bug_id]);
        let ticket_journal = dir.join("tickets.jsonl");
        std::fs::create_dir_all(&ticket_journal).unwrap();
        assert!(rt.dispatch_zterm_topic_message("ticket.create", "dev-remote", &ticket_body).is_err());
        assert!(rt.list_structured_tickets(Some("proj-z")).is_empty());
        std::fs::remove_dir(&ticket_journal).unwrap();
        assert!(rt.dispatch_zterm_topic_message("ticket.create", "dev-remote", &ticket_body).unwrap());
        let tickets = rt.list_structured_tickets(Some("proj-z"));
        assert_eq!(tickets.len(), 1);
        let task_count = rt.list_tasks(Some("proj-z")).len();
        assert!(rt.dispatch_zterm_topic_message("ticket.create", "dev-remote", &ticket_body).unwrap());
        assert_eq!(rt.list_structured_tickets(Some("proj-z")), tickets);
        assert_eq!(rt.list_tasks(Some("proj-z")).len(), task_count);
        ticket_body["kind"] = json!("task");
        assert!(rt.dispatch_zterm_topic_message("ticket.create", "dev-remote", &ticket_body).is_err());

        let implicit_target = ha_types::agent_key_for_project("proj-z", ConsoleAgentRole::Implicit);
        let explicit_target = ha_types::agent_key_for_project("proj-z", ConsoleAgentRole::Explicit);
        assert!(rt.dispatch_zterm_topic_message(
            "comm.send",
            "dev-remote",
            &json!({
                "toAgentKey": implicit_target,
                "fromAgentKey": "worker",
                "subject": "跨机同步",
                "body": "测试封装边界"
            })
        ).unwrap());
        let explicit_inbox = rt.list_agent_inbox(&explicit_target);
        assert!(!explicit_inbox.is_empty(), "remote comm to :implicit must coerce to :explicit");
        assert!(!rt.dispatch_zterm_topic_message("unknown.topic", "dev-remote", &json!({})).unwrap());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
