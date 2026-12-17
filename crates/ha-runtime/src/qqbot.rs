//! Native integrated QQ Bot channel manager for HumanAgent CEO (Zero-Collab).
//!
//! Driven by `ha_operators::qqbot_op` tables and `S9_EDGE_CHANNELS` (`S9_QQBOT_INBOUND` / `S9_CLUSTER_ROUTE`).

use ha_operators::qqbot_op::{
    decide_qq_outbound_delivery_plan, format_qq_targets_reply,
    QqOutboundDeliveryPlan, QqResolvedRoute, QqWorkspaceRouteView,
    QQ_HELP_TEXT,
};
use ha_types::{
    ClusterTransportPlan, ImageAttachment, KernelError, QqbotDispatchRoute, QqbotSlashCommand,
    DEFAULT_CEO_AGENT_KEY,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

use crate::{KernelRuntime};

pub(crate) use ha_types::base64_encode as encode_base64;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QqbotInboundAttachment {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub content_type: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QqbotInboundPayload {
    #[serde(default)]
    pub batch_id: Option<String>,
    #[serde(default)]
    pub sender_id: String,
    #[serde(default)]
    pub target_scope: String,
    #[serde(default)]
    pub target_id: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub attachments: Vec<QqbotInboundAttachment>,
    #[serde(default)]
    pub failed_attachments: Vec<Value>,
    #[serde(default)]
    pub message_ids: Vec<String>,
    #[serde(default)]
    pub newly_bound: bool,
    #[serde(default)]
    pub is_quote_reply: bool,
    #[serde(default)]
    pub quoted_address: Option<String>,
    #[serde(default)]
    pub quoted_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QqbotRouteTarget {
    LocalAgent {
        agent_key: String,
        sender_header: String,
        body: String,
    },
    RemoteProject {
        machine_id: String,
        project_address: String,
        sender_header: String,
        body: String,
    },
    NotFound {
        requested: String,
    },
}

impl From<QqResolvedRoute> for QqbotRouteTarget {
    fn from(r: QqResolvedRoute) -> Self {
        match r {
            QqResolvedRoute::LocalAgent {
                agent_key,
                sender_header,
                body,
            } => Self::LocalAgent {
                agent_key,
                sender_header,
                body,
            },
            QqResolvedRoute::RemoteProject {
                machine_id,
                project_address,
                sender_header,
                body,
            } => Self::RemoteProject {
                machine_id,
                project_address,
                sender_header,
                body,
            },
            QqResolvedRoute::NotFound { requested } => Self::NotFound { requested },
        }
    }
}

impl KernelRuntime {
    pub fn qqbot_dir(&self) -> PathBuf {
        self.data_root().join("qqbot")
    }

    pub fn qqbot_state_dir(&self) -> PathBuf {
        self.qqbot_dir().join("state")
    }

    pub async fn qqbot_status(&self) -> Value {
        crate::qqbot_native::native_qqbot_status(&self.client, &self.qqbot_state_dir()).await
    }

    pub async fn qqbot_start_qr_pair(&self) -> Result<Value, String> {
        let pair = self.qqbot_generate_pair_code()?;
        Ok(json!({
            "ok": true,
            "engine": "rust-native",
            "qrSession": {
                "status": "pair_code_ready",
                "code": pair.get("code").cloned().unwrap_or(Value::Null),
                "expiresAt": pair.get("expiresAt").cloned().unwrap_or(Value::Null),
            }
        }))
    }

    pub fn qqbot_cancel_qr_pair(&self) -> Value {
        let _ = std::fs::remove_file(self.qqbot_state_dir().join("qr-session.json"));
        let _ = std::fs::remove_file(self.qqbot_state_dir().join("pairing.json"));
        json!({ "ok": true, "cancelled": true })
    }

    pub fn qqbot_generate_pair_code(&self) -> Result<Value, String> {
        let state_dir = self.qqbot_state_dir();
        let _ = std::fs::create_dir_all(&state_dir);
        let code = format!(
            "HA{}",
            &uuid::Uuid::new_v4().simple().to_string()[..6].to_uppercase()
        );
        let expires_at = (chrono::Utc::now() + chrono::Duration::minutes(10))
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let payload = json!({
            "code": code,
            "createdAt": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            "expiresAt": expires_at,
        });
        std::fs::write(
            state_dir.join("pairing.json"),
            serde_json::to_string_pretty(&payload).unwrap_or_default(),
        )
        .map_err(|e| format!("failed to write pairing.json: {e}"))?;
        Ok(json!({
            "ok": true,
            "code": code,
            "expiresAt": expires_at,
        }))
    }

    pub async fn qqbot_start_gateway(self: &Arc<Self>, daemon_port: u16) -> Result<Value, String> {
        crate::qqbot_native::native_start_gateway(self, daemon_port).await
    }

    pub fn qqbot_stop_gateway(&self) -> Value {
        crate::qqbot_native::native_stop_gateway(&self.qqbot_state_dir());
        json!({ "ok": true, "stopped": true, "engine": "rust-native" })
    }

    pub async fn qqbot_select_bot(
        self: &Arc<Self>,
        app_id: &str,
        daemon_port: u16,
    ) -> Result<Value, String> {
        let app_id = app_id.trim();
        if app_id.is_empty() {
            return Err("appId is required".to_string());
        }
        let state_dir = self.qqbot_state_dir();
        crate::qqbot_native::maybe_migrate_legacy_state(&state_dir);
        let all = crate::qqbot_native::load_all_credentials(&state_dir);
        let found = all
            .into_iter()
            .find(|c| c.app_id == app_id)
            .ok_or_else(|| {
                format!(
                    "bot appId not found: {}",
                    crate::qqbot_native::mask_id(app_id)
                )
            })?;
        crate::qqbot_native::write_active_app_id(&state_dir, Some(&found.app_id))?;
        let prof =
            crate::qqbot_native::resolve_bot_profile(&self.client, &found, &state_dir, true).await;
        let selected = json!({
            "ok": true,
            "activeAppId": found.app_id,
            "appIdMasked": crate::qqbot_native::mask_id(&found.app_id),
            "botName": prof.and_then(|p| p.bot_name),
        });
        let _ = self.qqbot_start_gateway(daemon_port).await;
        let status = self.qqbot_status().await;
        Ok(json!({ "ok": true, "selected": selected, "status": status }))
    }

    pub async fn qqbot_remove_bot(
        self: &Arc<Self>,
        app_id: &str,
        daemon_port: u16,
    ) -> Result<Value, String> {
        let app_id = app_id.trim();
        if app_id.is_empty() {
            return Err("appId is required".to_string());
        }
        let state_dir = self.qqbot_state_dir();
        crate::qqbot_native::maybe_migrate_legacy_state(&state_dir);
        let all = crate::qqbot_native::load_all_credentials(&state_dir);
        let remaining: Vec<_> = all.into_iter().filter(|c| c.app_id != app_id).collect();
        let creds_json = serde_json::to_string_pretty(&remaining)
            .map_err(|e| format!("serialize credentials failed: {e}"))?
            + "\n";
        ha_store::write_file_atomic(&state_dir.join("credentials.json"), &creds_json)
            .map_err(|e| e.to_string())?;
        let active_id = crate::qqbot_native::read_active_app_id(&state_dir);
        let next_active = remaining.first().map(|c| c.app_id.as_str());
        if active_id.as_deref() == Some(app_id) {
            let _ = crate::qqbot_native::write_active_app_id(&state_dir, next_active);
        }
        let removed = json!({
            "ok": true,
            "removedAppId": crate::qqbot_native::mask_id(app_id),
            "remainingCount": remaining.len(),
            "activeAppId": next_active,
        });
        if !remaining.is_empty() {
            let _ = self.qqbot_start_gateway(daemon_port).await;
        } else {
            let _ = self.qqbot_stop_gateway();
        }
        let status = self.qqbot_status().await;
        Ok(json!({ "ok": true, "removed": removed, "status": status }))
    }

    /// Outbound QQ delivery routed via `QQ_OUTBOUND_DELIVERY_DECISION_TABLE`.
    pub async fn qqbot_send(
        &self,
        text: Option<&str>,
        image_path: Option<&str>,
        file_path: Option<&str>,
        file_name: Option<&str>,
    ) -> Result<Value, String> {
        let state_dir = self.qqbot_state_dir();
        let has_local_creds = state_dir.join("credentials.json").is_file();
        let clean_img = image_path.map(str::trim).filter(|s| !s.is_empty());
        let clean_fp = file_path.map(str::trim).filter(|s| !s.is_empty());

        let plan = decide_qq_outbound_delivery_plan(
            has_local_creds,
            self.is_active_ceo_node(),
            clean_img.is_some(),
            clean_fp.is_some(),
        );

        if plan == QqOutboundDeliveryPlan::RelayToActiveCeo {
            let (ceo_id, ceo_http) = {
                let cluster = self.read_cluster();
                let cid = cluster.active_ceo_node_id.clone();
                let url = self
                    .configured_ceo_url()
                    .or_else(|| {
                        cid.as_deref().and_then(|id| {
                            cluster.peers.get(id).and_then(|p| p.endpoint_url.clone())
                        })
                    })
                    .map(|u| u.trim().trim_end_matches('/').to_string())
                    .filter(|u| !u.is_empty());
                (cid, url)
            };
            let relay_payload = json!({
                "text": text,
                "imagePath": image_path,
                "filePath": file_path,
                "fileName": file_name,
            });
            if let Some(base_url) = ceo_http {
                let url = format!("{base_url}/api/op/qqbot/global");
                let http_payload = json!({
                    "op": "send",
                    "text": text,
                    "imagePath": image_path,
                    "filePath": file_path,
                    "fileName": file_name,
                });
                if let Ok(resp) = self
                    .client
                    .post(&url)
                    .timeout(std::time::Duration::from_secs(15))
                    .json(&http_payload)
                    .send()
                    .await
                {
                    if resp.status().is_success() {
                        if let Ok(v) = resp.json::<Value>().await {
                            return Ok(v);
                        }
                    }
                }
            }
            if let Some(cid) = ceo_id {
                let res = self
                    .send_remote_envelope(&cid, "qqbot.send", relay_payload, "durable_queue")
                    .await
                    .map_err(|e| format!("qqbot.send relay to CEO failed: {e}"))?;
                return Ok(json!({ "ok": res.ok, "relayedToCeo": cid, "delivery": res }));
            }
            return Err("no local QQBot credentials and Active CEO is unreachable".to_string());
        }

        crate::qqbot_native::maybe_migrate_legacy_state(&state_dir);
        let creds = crate::qqbot_native::load_active_credentials(&state_dir)?;
        let target = crate::qqbot_native::read_target(&state_dir).ok_or_else(|| {
            "no bound QQ target yet (send a C2C message or scan QR first)".to_string()
        })?;

        match plan {
            QqOutboundDeliveryPlan::LocalSendImage => {
                crate::qqbot_native::native_send_media(
                    &self.client,
                    &creds,
                    &state_dir,
                    &target.scope,
                    &target.target_id,
                    "image",
                    clean_img.unwrap_or(""),
                    file_name,
                    text,
                )
                .await
            }
            QqOutboundDeliveryPlan::LocalSendFile => {
                crate::qqbot_native::native_send_media(
                    &self.client,
                    &creds,
                    &state_dir,
                    &target.scope,
                    &target.target_id,
                    "file",
                    clean_fp.unwrap_or(""),
                    file_name,
                    text,
                )
                .await
            }
            QqOutboundDeliveryPlan::LocalSendText | QqOutboundDeliveryPlan::RelayToActiveCeo => {
                let content = text.map(str::trim).unwrap_or("");
                crate::qqbot_native::native_send_text(
                    &self.client,
                    &creds,
                    &state_dir,
                    &target.scope,
                    &target.target_id,
                    content,
                    None,
                )
                .await
            }
        }
    }

    pub fn qqbot_list_targets(&self) -> Value {
        let local_node = self.local_node_id();
        let reg = self.list_workspaces();
        let (active_tasks, peers) = {
            let (tasks, cluster) = self.task_and_cluster_snapshot();
            let tasks: Vec<ha_types::TaskSnapshot> = tasks
                .into_iter()
                .filter(|t| !t.archived && t.stage != Some(ha_types::TaskStage::Closed))
                .collect();
            let peers = cluster.peers;
            (tasks, peers)
        };

        let mut targets = Vec::new();
        let ceo_live = active_tasks
            .iter()
            .filter(|t| t.agent_key.as_deref() == Some(DEFAULT_CEO_AGENT_KEY))
            .count();
        targets.push(json!({
            "address": "ceo",
            "label": "全局 CEO 总控",
            "remote": false,
            "machineId": local_node,
            "online": true,
            "busy": ceo_live > 0,
            "liveCount": ceo_live,
        }));

        for w in &reg.workspaces {
            let is_remote = w.machine_id.is_some();
            let machine_id = w.machine_id.clone().unwrap_or_else(|| local_node.clone());
            let addr = if is_remote {
                format!("{}.{}", machine_id, w.name)
            } else {
                w.name.clone()
            };
            let proj_ids: Vec<&str> = w.projects.iter().map(|p| p.id.as_str()).collect();
            let live_cnt = active_tasks
                .iter()
                .filter(|t| {
                    t.project_id
                        .as_deref()
                        .map(|pid| proj_ids.contains(&pid))
                        .unwrap_or(false)
                })
                .count();
            let online = if is_remote {
                peers.get(&machine_id).map(|p| p.online).unwrap_or(true)
            } else {
                true
            };
            let label = w
                .projects
                .first()
                .map(|p| format!("{} / {}", w.name, p.name))
                .unwrap_or_else(|| w.name.clone());
            targets.push(json!({
                "address": addr,
                "label": label,
                "remote": is_remote,
                "machineId": machine_id,
                "online": online,
                "busy": live_cnt > 0,
                "liveCount": live_cnt,
            }));
        }

        json!({
            "ok": true,
            "localNodeId": local_node,
            "targets": targets,
        })
    }

    pub(crate) fn qqbot_route_views(&self) -> (String, Vec<QqWorkspaceRouteView>, Vec<String>) {
        let local_node = self.local_node_id();
        let reg = self.list_workspaces();
        let ws_views: Vec<QqWorkspaceRouteView> = reg
            .workspaces
            .iter()
            .map(|w| QqWorkspaceRouteView {
                workspace_name: w.name.clone(),
                machine_id: w.machine_id.clone(),
                projects: w
                    .projects
                    .iter()
                    .map(|p| (p.id.clone(), p.name.clone()))
                    .collect(),
            })
            .collect();
        let peer_ids: Vec<String> = self.read_cluster().peers.keys().cloned().collect();
        (local_node, ws_views, peer_ids)
    }

    async fn format_qqbot_slash_reply(&self, command: QqbotSlashCommand) -> String {
        match command {
            QqbotSlashCommand::ListTargets => format_qq_targets_reply(&self.qqbot_list_targets()),
            QqbotSlashCommand::Status => {
                let q = self.qqbot_status().await;
                format!(
                    "[CEO] HumanAgent 状态\n- 节点：{} (rust-native)\n- 当前机器人：{}\n- 网关状态：在线 (PID {})\n- 活跃任务数：{}",
                    self.local_node_id(),
                    q.get("botName").and_then(Value::as_str).unwrap_or("已绑定"),
                    std::process::id(),
                    self.read_state().active.len()
                )
            }
            QqbotSlashCommand::Help => QQ_HELP_TEXT.to_string(),
        }
    }

    /// Receives a coalesced inbound QQ Bot batch via `S9_QQBOT_INBOUND` and `S9_CLUSTER_ROUTE`.
    pub async fn qqbot_receive_inbound(
        self: &Arc<Self>,
        payload: QqbotInboundPayload,
    ) -> Result<Value, KernelError> {
        let admitted = self.admit_qqbot_inbound(&payload)?;
        match admitted.route {
            QqbotDispatchRoute::SlashCommand { command, .. } => {
                let reply = self.format_qqbot_slash_reply(command).await;
                let _ = self.qqbot_send(Some(&reply), None, None, None).await;
                self.broadcast_update(
                    "qqbot.inbound",
                    json!({
                        "batchId": payload.batch_id,
                        "slashCommand": command.as_str(),
                        "messageCount": payload.message_ids.len(),
                    }),
                );
                Ok(json!({
                    "ok": true,
                    "slashCommand": command.as_str(),
                    "reply": reply,
                }))
            }
            QqbotDispatchRoute::RejectInvalid {
                requested,
                reply_text,
            } => {
                let _ = self.qqbot_send(Some(&reply_text), None, None, None).await;
                Ok(json!({
                    "ok": false,
                    "error": "target_not_found",
                    "requested": requested,
                }))
            }
            QqbotDispatchRoute::RemoteNodeForward {
                machine_id,
                sender_header,
                forwarded_text,
                ..
            } => {
                let cluster_route = self.admit_cluster_route(
                    &machine_id,
                    "qqbot.inbound",
                    false,
                )?;
                let mut fwd = payload.clone();
                fwd.text = forwarded_text;

                let mut relayed_http = false;
                let zterm_mode = match &cluster_route.transport {
                    ClusterTransportPlan::DirectHttpWithZtermFallback {
                        http_url,
                        zterm_delivery_mode,
                    } => {
                        if let Ok(resp) = self
                            .client
                            .post(http_url)
                            .timeout(std::time::Duration::from_secs(10))
                            .json(&fwd)
                            .send()
                            .await
                        {
                            if resp.status().is_success() {
                                relayed_http = true;
                            }
                        }
                        *zterm_delivery_mode
                    }
                    ClusterTransportPlan::ZtermRelay { delivery_mode } => *delivery_mode,
                    ClusterTransportPlan::DurableOutboxQueue => "durable_queue",
                };

                if relayed_http {
                    Ok(json!({
                        "ok": true,
                        "remote": true,
                        "machineId": machine_id,
                        "target": sender_header,
                        "transport": "http",
                    }))
                } else {
                    let res = self
                        .send_remote_envelope(&machine_id, "qqbot.inbound", json!(fwd), zterm_mode)
                        .await
                        .map_err(|e| {
                            KernelError::Invalid(format!("远端投递失败 ({machine_id}): {e}"))
                        })?;
                    Ok(json!({
                        "ok": res.ok,
                        "remote": true,
                        "machineId": machine_id,
                        "target": sender_header,
                        "transport": "zterm",
                    }))
                }
            }
            QqbotDispatchRoute::LocalChatDeliver {
                agent_key,
                sender_header,
                assembled_prompt,
                ..
            } => {
                let mut local_images: Vec<ImageAttachment> = Vec::new();
                for att in &payload.attachments {
                    if !att.path.is_empty()
                        && att.content_type.to_lowercase().starts_with("image/")
                        && att.size <= 4 * 1024 * 1024
                    {
                        if let Ok(bytes) = std::fs::read(&att.path) {
                            let b64 = encode_base64(&bytes);
                            let mime = att
                                .content_type
                                .split(';')
                                .next()
                                .unwrap_or("image/jpeg")
                                .trim()
                                .to_string();
                            local_images.push(ImageAttachment {
                                id: Some(format!("qq-img-{}", local_images.len() + 1)),
                                name: Some(att.filename.clone()),
                                mime_type: mime.clone(),
                                data_url: format!("data:{mime};base64,{b64}"),
                                size_bytes: Some(bytes.len() as u64),
                            });
                        }
                    }
                }
                let res = self
                    .receive_chat(&assembled_prompt, Some(&agent_key), None, local_images)
                    .await?;
                self.broadcast_update(
                    "qqbot.inbound",
                    json!({
                        "batchId": payload.batch_id,
                        "targetAgent": agent_key,
                        "senderHeader": sender_header,
                        "isQuoteReply": payload.is_quote_reply,
                        "messageCount": payload.message_ids.len(),
                        "attachmentCount": payload.attachments.len(),
                    }),
                );
                Ok(json!({
                    "ok": true,
                    "targetAgent": agent_key,
                    "senderHeader": sender_header,
                    "chat": res,
                }))
            }
        }
    }
}


impl KernelRuntime {
    /// Adjudicates one inbound QQ Bot payload through `S9_QQBOT_INBOUND`.
    pub fn admit_qqbot_inbound(
        &self,
        payload: &QqbotInboundPayload,
    ) -> Result<ha_types::AdmittedQqbotInbound, ha_types::KernelError> {
        use ha_operators::subjects::s9_edge_channels::{
            s9_qqbot_inbound, QqbotInboundAttachmentMeta, QqbotInboundRequest,
            S9QqbotInboundContext, DEFAULT_S9_QQBOT_INBOUND_POLICY_TABLE,
        };
        use pipeline_runtime::ontology::CompositeChip;

        let (local_node_id, workspaces, peer_ids) = self.qqbot_route_views();
        let failed_attachments = payload
            .failed_attachments
            .iter()
            .map(|v| {
                serde_json::from_value::<ha_types::QqbotFailedAttachment>(v.clone()).map_err(|e| {
                    ha_types::KernelError::Invalid(format!("invalid failedAttachments entry: {e}"))
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let attachments: Vec<QqbotInboundAttachmentMeta> = payload
            .attachments
            .iter()
            .map(|att| QqbotInboundAttachmentMeta {
                path: att.path.clone(),
                filename: att.filename.clone(),
                content_type: att.content_type.clone(),
                size: att.size,
            })
            .collect();
        let ctx = S9QqbotInboundContext {
            policy: &DEFAULT_S9_QQBOT_INBOUND_POLICY_TABLE,
            local_node_id: &local_node_id,
            workspaces: &workspaces,
            peer_ids: &peer_ids,
            attachments: &attachments,
            failed_attachments: &failed_attachments,
            is_quote_reply: payload.is_quote_reply,
            quoted_address: payload.quoted_address.as_deref(),
            quoted_text: payload.quoted_text.as_deref(),
        };
        let res = s9_qqbot_inbound()
            .run(
                &ctx,
                QqbotInboundRequest {
                    channel: "qqbot",
                    batch_id: payload.batch_id.as_deref(),
                    sender_id: &payload.sender_id,
                    text: &payload.text,
                },
            )
            .map_err(ha_types::KernelError::Invalid);
        res
    }
}
