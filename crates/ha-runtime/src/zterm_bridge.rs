use crate::KernelRuntime;
use ha_operators::zterm_bridge_op::{
    load_zterm_daemon_runtime, zterm_auth_login, zterm_auth_logout, zterm_auth_status,
    zterm_consume_message, zterm_directory, zterm_health, zterm_heartbeat_app, zterm_register_app,
    zterm_send_message, ZTermEnvelope, ZTermInboundRecord, ZTermSendResult, HUMANAGENT_APP_ID,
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
        let dir_all = zterm_directory(&self.client, &rt, None).await.ok();
        let devices = dir_all
            .as_ref()
            .and_then(|d| d.get("directory"))
            .and_then(|d| d.get("devices"))
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let machines: Vec<Value> = devices
            .into_iter()
            .map(|dev| {
                let device_id = dev
                    .get("deviceId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let device_name = dev
                    .get("deviceName")
                    .and_then(|v| v.as_str())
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
                let remote_projects = ha_app
                    .and_then(|a| a.get("metadata"))
                    .and_then(|m| m.get("projects"))
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                json!({
                    "deviceId": device_id,
                    "deviceName": device_name,
                    "isLocal": device_id == rt.device_id,
                    "online": online,
                    "hasHumanAgent": has_humanagent,
                    "projects": remote_projects,
                })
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
                let from_agent = body
                    .get("fromAgentKey")
                    .and_then(|v| v.as_str())
                    .unwrap_or("remote");
                let remote_from = format!("remote:{sender_dev}:{from_agent}");
                if !project_id.is_empty() && self.project_exists(project_id) {
                    let _ = self.create_structured_ticket(
                        project_id,
                        kind,
                        title,
                        desc,
                        None,
                        &remote_from,
                        None,
                    );
                }
            }
            "comm.send" => {
                let to_agent = body
                    .get("toAgentKey")
                    .and_then(|v| v.as_str())
                    .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY);
                // Enforce cross-machine encapsulation: never allow direct remote comm to `:implicit`
                let safe_target = if ConsoleAgentRole::from_agent_key(to_agent) == ConsoleAgentRole::Implicit {
                    let pid = ha_types::project_id_from_agent_key(to_agent);
                    ha_types::agent_key_for_project(pid, ConsoleAgentRole::Explicit)
                } else {
                    to_agent.to_string()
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
            _ => {}
        }
        let _ = zterm_consume_message(&self.client, zt, &rec.message_id).await;
    }
}
