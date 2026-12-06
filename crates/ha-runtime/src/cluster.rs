use crate::workspace::write_file_atomic;
use crate::KernelRuntime;
use ha_operators::cluster_op::{
    apply_cluster_envelope, apply_ticket_report, drain_outbox_for_peer, enqueue_outbox_item,
    evaluate_lease_timeout, promote_to_active_ceo, record_incoming_ticket_dispatch,
    refresh_peer_liveness, ClusterEnvelope, ClusterEnvelopeKind, ClusterNodeRole, ClusterState,
    ClusterTicketDispatch, ClusterTicketReport, CrossMachineTicketRecord, CrossMachineTicketStatus,
    EnvelopeApplyOutcome, LeaseCheckOutcome, PendingClusterOutboxItem, RemoteProjectSummary,
    CLUSTER_PROTOCOL_VERSION, CLUSTER_TICKET_DISPATCH_PROTOCOL, CLUSTER_TICKET_REPORT_PROTOCOL,
    DEFAULT_CEO_LEASE_TTL_MS, DEFAULT_HEARTBEAT_INTERVAL_MS,
};
use ha_types::{KernelError, TaskStatus};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub(crate) fn cluster_state_path(data_root: &Path) -> PathBuf {
    data_root.join("cluster-state.json")
}

pub(crate) fn load_initial_cluster_state(data_root: &Path) -> ClusterState {
    let now = now_epoch_ms();
    if let Ok(raw) = std::fs::read_to_string(cluster_state_path(data_root)) {
        if let Ok(mut parsed) = serde_json::from_str::<ClusterState>(&raw) {
            if parsed.last_ceo_heartbeat_ms == 0 {
                parsed.last_ceo_heartbeat_ms = now;
            }
            return parsed;
        }
    }
    // Fallback to persisted node.json written by `humanagent-rs daemon install`
    if let Ok(raw) = std::fs::read_to_string(data_root.join("node.json")) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            let node_id = v
                .get("nodeId")
                .and_then(|x| x.as_str())
                .unwrap_or("local-node")
                .to_string();
            let account_id = v
                .get("accountId")
                .and_then(|x| x.as_str())
                .map(ToString::to_string);
            let role = match v.get("role").and_then(|x| x.as_str()) {
                Some("local_president") => ClusterNodeRole::LocalPresident,
                _ => ClusterNodeRole::ActiveCeo,
            };
            let lease_epoch = v.get("leaseEpoch").and_then(|x| x.as_u64()).unwrap_or(1).max(1);
            return ClusterState {
                active_ceo_node_id: if role == ClusterNodeRole::ActiveCeo {
                    Some(node_id.clone())
                } else {
                    None
                },
                local_node_id: node_id,
                account_id,
                role,
                lease_epoch,
                last_ceo_heartbeat_ms: now,
                sync_version: 1,
                peers: BTreeMap::new(),
                remote_tickets: BTreeMap::new(),
                pending_outbox: Vec::new(),
            };
        }
    }
    ClusterState {
        local_node_id: "local-node".to_string(),
        account_id: None,
        role: ClusterNodeRole::ActiveCeo,
        lease_epoch: 1,
        active_ceo_node_id: Some("local-node".to_string()),
        last_ceo_heartbeat_ms: now,
        sync_version: 1,
        peers: BTreeMap::new(),
        remote_tickets: BTreeMap::new(),
        pending_outbox: Vec::new(),
    }
}

impl KernelRuntime {
    pub(crate) fn persist_cluster_state(&self) {
        let snap = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.cluster.clone()
        };
        if let Ok(body) = serde_json::to_string_pretty(&snap) {
            let _ = write_file_atomic(&cluster_state_path(&self.config.data_root), &body);
        }
        // Keep node.json role & leaseEpoch in sync when present so /api/health always reflects live state
        let node_path = self.config.data_root.join("node.json");
        if let Ok(raw) = std::fs::read_to_string(&node_path) {
            if let Ok(mut v) = serde_json::from_str::<Value>(&raw) {
                if let Some(obj) = v.as_object_mut() {
                    obj.insert(
                        "role".into(),
                        Value::String(match snap.role {
                            ClusterNodeRole::ActiveCeo => "active_ceo".into(),
                            ClusterNodeRole::LocalPresident => "local_president".into(),
                        }),
                    );
                    obj.insert("leaseEpoch".into(), Value::Number(snap.lease_epoch.into()));
                    if let Ok(nb) = serde_json::to_string_pretty(&v) {
                        let _ = write_file_atomic(&node_path, &nb);
                    }
                }
            }
        }
    }

    pub fn cluster_status(&self) -> ClusterState {
        let now = now_epoch_ms();
        let mut snapshot = self
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .cluster
            .clone();
        refresh_peer_liveness(&mut snapshot, now, DEFAULT_CEO_LEASE_TTL_MS);
        snapshot
    }

    pub fn node_nicknames_path(&self) -> PathBuf {
        self.config.data_root.join("node-nicknames.json")
    }

    pub fn load_node_nicknames(&self) -> BTreeMap<String, String> {
        std::fs::read_to_string(self.node_nicknames_path())
            .ok()
            .and_then(|raw| serde_json::from_str::<BTreeMap<String, String>>(&raw).ok())
            .unwrap_or_default()
    }

    pub fn set_node_nickname(&self, node_id: &str, nickname: &str) -> Result<BTreeMap<String, String>, String> {
        let nid = node_id.trim();
        if nid.is_empty() {
            return Err("nodeId is required".into());
        }
        let mut map = self.load_node_nicknames();
        let clean = nickname.trim();
        if clean.is_empty() {
            map.remove(nid);
        } else {
            map.insert(nid.to_string(), clean.to_string());
        }
        let body = serde_json::to_string_pretty(&map)
            .map_err(|e| format!("failed to serialize node-nicknames.json: {e}"))?;
        write_file_atomic(&self.node_nicknames_path(), &body).map_err(|e| e.to_string())?;
        Ok(map)
    }

    /// Resolves `machine.workspace` / `nickname.workspace` / `machine.ceo` addressing into
    /// `(target_node_id, display_name, target_agent_key_or_workspace_ref)`.
    pub fn resolve_machine_workspace_address(
        &self,
        raw: &str,
    ) -> Option<(String, Option<String>, String)> {
        let trimmed = raw.trim();
        let (machine_part, rest) = trimmed.split_once('.')?;
        let machine_q = machine_part.trim();
        let target_part = rest.trim();
        if machine_q.is_empty() || target_part.is_empty() {
            return None;
        }
        let mq_lower = machine_q.to_ascii_lowercase();
        let nicknames = self.load_node_nicknames();
        let cluster = self.cluster_status();

        // 1. Match by nickname (case-insensitive)
        let mut matched_node_id = nicknames
            .iter()
            .find(|(_, nick)| nick.trim().to_ascii_lowercase() == mq_lower)
            .map(|(nid, _)| nid.clone());

        // 2. Match by cluster peer node_id
        if matched_node_id.is_none() {
            matched_node_id = cluster
                .peers
                .keys()
                .find(|nid| nid.to_ascii_lowercase() == mq_lower)
                .cloned();
        }

        // 3. Do not route as remote if it points to local node
        let node_id = matched_node_id?;
        if node_id == cluster.local_node_id {
            return None;
        }
        let display_name = nicknames.get(&node_id).cloned();

        // Parse second segment (`workspace` or `workspace.role` or `ceo`)
        let (ws_or_proj, _maybe_role) = target_part
            .split_once('.')
            .map(|(a, b)| (a.trim(), Some(b.trim())))
            .unwrap_or((target_part, None));
        let ws_lower = ws_or_proj.to_ascii_lowercase();
        let target_key = if matches!(ws_lower.as_str(), "ceo" | "全局" | "总控") {
            ha_types::DEFAULT_CEO_AGENT_KEY.to_string()
        } else if let Some(peer) = cluster.peers.get(&node_id) {
            if let Some(proj) = peer.projects.iter().find(|p| {
                p.project_id.eq_ignore_ascii_case(ws_or_proj)
                    || p.name.eq_ignore_ascii_case(ws_or_proj)
            }) {
                ha_types::agent_key_for_project(&proj.project_id, ha_types::ConsoleAgentRole::Explicit)
            } else {
                format!("workspace:{ws_or_proj}")
            }
        } else {
            format!("workspace:{ws_or_proj}")
        };
        Some((node_id, display_name, target_key))
    }

    pub fn build_local_infra_envelope(
        &self,
        kind: ClusterEnvelopeKind,
        to_node_id: Option<String>,
    ) -> ClusterEnvelope {
        let now = now_epoch_ms();
        let open_tickets = self
            .list_structured_tickets(None)
            .into_iter()
            .filter(|t| {
                matches!(
                    t.status,
                    ha_types::TicketStatus::Open | ha_types::TicketStatus::InProgress
                )
            })
            .count();

        let (local_node_id, account_id, role, lease_epoch, sync_version, live_tasks, waiting_tasks, projects) = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            st.cluster.sync_version = st.cluster.sync_version.saturating_add(1);
            let mut proj_map: BTreeMap<String, RemoteProjectSummary> = BTreeMap::new();
            for w in &st.workspaces.workspaces {
                for p in &w.projects {
                    proj_map.insert(
                        p.id.clone(),
                        RemoteProjectSummary {
                            project_id: p.id.clone(),
                            name: p.name.clone(),
                            cwd: Some(w.cwd.clone()),
                            live_tasks: 0,
                            waiting_tasks: 0,
                            total_tasks: 0,
                        },
                    );
                }
            }
            let mut live_total = 0usize;
            let mut wait_total = 0usize;
            for t in st.tasks.values() {
                if t.archived {
                    continue;
                }
                let is_live = matches!(t.status, TaskStatus::Running | TaskStatus::Queued);
                let is_wait = matches!(t.status, TaskStatus::Waiting | TaskStatus::Blocked);
                if is_live {
                    live_total += 1;
                }
                if is_wait {
                    wait_total += 1;
                }
                if let Some(pid) = t.project_id.as_deref() {
                    if let Some(ps) = proj_map.get_mut(pid) {
                        ps.total_tasks += 1;
                        if is_live {
                            ps.live_tasks += 1;
                        }
                        if is_wait {
                            ps.waiting_tasks += 1;
                        }
                    }
                }
            }
            (
                st.cluster.local_node_id.clone(),
                st.cluster.account_id.clone(),
                st.cluster.role,
                st.cluster.lease_epoch,
                st.cluster.sync_version,
                live_total,
                wait_total,
                proj_map.into_values().collect::<Vec<_>>(),
            )
        };

        let system_metrics = self.latest_system_metrics();
        let power_mode = Some(self.power_mode_config());
        let throttle = Some(self.current_power_throttle());
        let msg_id = format!("cmsg-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        ClusterEnvelope {
            protocol: CLUSTER_PROTOCOL_VERSION.to_string(),
            message_id: msg_id.clone(),
            idempotency_key: format!("{:?}:{local_node_id}:{lease_epoch}:{sync_version}", kind),
            kind,
            from_node_id: local_node_id,
            to_node_id,
            account_id,
            lease_epoch,
            sync_version,
            sent_at_ms: now,
            role: Some(role),
            os: Some(std::env::consts::OS.to_string()),
            arch: Some(std::env::consts::ARCH.to_string()),
            endpoint_url: self.config.advertise_url.clone(),
            daemon_version: Some(env!("CARGO_PKG_VERSION").to_string()),
            live_tasks,
            waiting_tasks,
            open_tickets,
            projects,
            system_metrics,
            power_mode,
            throttle,
        }
    }

    /// Promotes this node (`LocalPresident` -> `ActiveCeo`), bumps `leaseEpoch`,
    /// persists `cluster-state.json` + `node.json`, and returns the `CeoHandover` envelope.
    pub fn promote_local_to_active_ceo(self: &Arc<Self>) -> ClusterEnvelope {
        let now = now_epoch_ms();
        {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            promote_to_active_ceo(&mut st.cluster, now);
        }
        self.persist_cluster_state();
        let env = self.build_local_infra_envelope(ClusterEnvelopeKind::CeoHandover, None);
        self.broadcast_update("cluster.updated", json!({ "cluster": self.cluster_status() }));
        let rt = Arc::clone(self);
        let env_clone = env.clone();
        if tokio::runtime::Handle::try_current().is_ok() {
            tokio::spawn(async move {
                rt.relay_cluster_envelope_to_peers(&env_clone).await;
            });
        }
        env
    }

    /// Receives an incoming `ha.infra.sync.v1` cluster envelope (from ZTerm relay or HTTP API),
    /// enforces `leaseEpoch` fencing, updates peer project/task state, and demotes on higher epoch.
    /// Also triggers automatic outbox reconciliation if queued messages exist for this reconnected peer.
    pub fn receive_cluster_envelope(self: &Arc<Self>, env: ClusterEnvelope) -> Result<Value, KernelError> {
        let now = now_epoch_ms();
        let peer_id = env.from_node_id.clone();
        let outcome = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            apply_cluster_envelope(&mut st.cluster, &env, now)
        };
        match outcome {
            EnvelopeApplyOutcome::RejectedStaleEpoch {
                current_epoch,
                incoming_epoch,
            } => Err(KernelError::Invalid(format!(
                "stale_epoch: incoming leaseEpoch {incoming_epoch} < current leaseEpoch {current_epoch}"
            ))),
            EnvelopeApplyOutcome::IgnoredSelf => Ok(json!({ "ok": true, "ignored": "self" })),
            EnvelopeApplyOutcome::Accepted {
                demoted_to_president,
            } => {
                self.persist_cluster_state();
                let status = self.cluster_status();
                let has_outbox = status
                    .pending_outbox
                    .iter()
                    .any(|item| item.target_node_id == peer_id);
                if has_outbox && tokio::runtime::Handle::try_current().is_ok() {
                    let rt = Arc::clone(self);
                    let pid = peer_id.clone();
                    tokio::spawn(async move {
                        rt.flush_cluster_outbox_for_peer(&pid).await;
                    });
                }
                self.broadcast_update("cluster.updated", json!({ "cluster": status }));
                Ok(json!({
                    "ok": true,
                    "accepted": true,
                    "demotedToPresident": demoted_to_president,
                    "role": status.role,
                    "leaseEpoch": status.lease_epoch,
                    "activeCeoNodeId": status.active_ceo_node_id,
                }))
            }
        }
    }

    /// Dispatches a cross-machine Ticket from `ActiveCeo` to a target `LocalPresident` node.
    /// If the target peer is offline or ZTerm delivery fails, the envelope is durably queued in
    /// `pending_outbox` and automatically flushed upon peer reconnection.
    pub fn dispatch_cross_machine_ticket(
        self: &Arc<Self>,
        target_node_id: &str,
        project_id: &str,
        title: &str,
        directive: &str,
        parent_ticket_id: Option<String>,
        explicit_ticket_id: Option<String>,
    ) -> Result<Value, KernelError> {
        let now = now_epoch_ms();
        let target = target_node_id.trim();
        let pid = project_id.trim();
        let clean_title = title.trim();
        let clean_dir = directive.trim();
        if target.is_empty() || pid.is_empty() || clean_title.is_empty() {
            return Err(KernelError::Invalid(
                "targetNodeId, projectId, and title are required".into(),
            ));
        }

        let (dispatch, peer_online) = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            if st.cluster.role != ClusterNodeRole::ActiveCeo {
                return Err(KernelError::Invalid(
                    "only active_ceo can originate cross-machine ticket dispatch".into(),
                ));
            }
            let ticket_id = explicit_ticket_id
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    format!("tkt-ceo-{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
                });
            let project_name = st
                .cluster
                .peers
                .get(target)
                .and_then(|p| p.projects.iter().find(|pr| pr.project_id == pid))
                .map(|pr| pr.name.clone());
            let peer_online = st
                .cluster
                .peers
                .get(target)
                .map(|p| p.online)
                .unwrap_or(false);
            let msg_id = format!("ctd-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
            let dispatch = ClusterTicketDispatch {
                protocol: CLUSTER_TICKET_DISPATCH_PROTOCOL.to_string(),
                message_id: msg_id.clone(),
                idempotency_key: format!("dispatch:{ticket_id}:{}", st.cluster.lease_epoch),
                ticket_id: ticket_id.clone(),
                parent_ticket_id: parent_ticket_id.clone(),
                issuer_node_id: st.cluster.local_node_id.clone(),
                target_node_id: target.to_string(),
                project_id: pid.to_string(),
                project_name: project_name.clone(),
                title: clean_title.to_string(),
                directive: if clean_dir.is_empty() {
                    clean_title.to_string()
                } else {
                    clean_dir.to_string()
                },
                lease_epoch: st.cluster.lease_epoch,
                sent_at_ms: now,
            };
            st.cluster.remote_tickets.insert(
                ticket_id.clone(),
                CrossMachineTicketRecord {
                    ticket_id,
                    parent_ticket_id,
                    issuer_node_id: dispatch.issuer_node_id.clone(),
                    target_node_id: dispatch.target_node_id.clone(),
                    project_id: dispatch.project_id.clone(),
                    project_name,
                    title: dispatch.title.clone(),
                    directive: dispatch.directive.clone(),
                    status: CrossMachineTicketStatus::Dispatched,
                    lease_epoch: dispatch.lease_epoch,
                    local_task_id: None,
                    summary: None,
                    block_reason: None,
                    updated_at_ms: now,
                },
            );
            let payload = serde_json::to_value(&dispatch).unwrap_or_else(|_| json!({}));
            if !peer_online {
                enqueue_outbox_item(
                    &mut st.cluster,
                    PendingClusterOutboxItem {
                        id: msg_id,
                        target_node_id: target.to_string(),
                        topic: CLUSTER_TICKET_DISPATCH_PROTOCOL.to_string(),
                        payload,
                        created_at_ms: now,
                    },
                );
            }
            (dispatch, peer_online)
        };

        self.persist_cluster_state();
        self.broadcast_update("cluster.updated", json!({ "cluster": self.cluster_status() }));

        if peer_online && tokio::runtime::Handle::try_current().is_ok() {
            let rt = Arc::clone(self);
            let target_s = target.to_string();
            let dispatch_c = dispatch.clone();
            tokio::spawn(async move {
                let payload = serde_json::to_value(&dispatch_c).unwrap_or_else(|_| json!({}));
                if rt
                    .send_remote_envelope(
                        &target_s,
                        CLUSTER_TICKET_DISPATCH_PROTOCOL,
                        payload.clone(),
                        "reliable",
                    )
                    .await
                    .is_err()
                {
                    let mut st = rt.state.write().unwrap_or_else(|e| e.into_inner());
                    enqueue_outbox_item(
                        &mut st.cluster,
                        PendingClusterOutboxItem {
                            id: dispatch_c.message_id.clone(),
                            target_node_id: target_s,
                            topic: CLUSTER_TICKET_DISPATCH_PROTOCOL.to_string(),
                            payload,
                            created_at_ms: now_epoch_ms(),
                        },
                    );
                    drop(st);
                    rt.persist_cluster_state();
                }
            });
        }

        Ok(json!({
            "ok": true,
            "queuedForReconnect": !peer_online,
            "dispatch": dispatch,
        }))
    }

    /// Receives a cross-machine Ticket dispatch on `LocalPresident` (via ZTerm or HTTP),
    /// enforces `lease_epoch` fencing, and idempotently registers a local structured ticket.
    pub fn receive_cross_machine_ticket_dispatch(
        self: &Arc<Self>,
        dispatch: ClusterTicketDispatch,
    ) -> Result<Value, KernelError> {
        let now = now_epoch_ms();
        let created_local_ticket_id = if self.project_exists(&dispatch.project_id) {
            let remote_from = ha_types::agent_key_for_project(
                &format!("remote:{}", dispatch.issuer_node_id),
                ha_types::ConsoleAgentRole::Ceo,
            );
            self.create_structured_ticket_full(
                &dispatch.project_id,
                "task",
                &dispatch.title,
                &dispatch.directive,
                None,
                &remote_from,
                None,
                &[],
                Some(ha_types::RemoteTicketOrigin {
                    node_id: dispatch.issuer_node_id.clone(),
                    from_agent_key: remote_from.clone(),
                    origin_ticket_id: dispatch.ticket_id.clone(),
                }),
            )
            .ok()
            .map(|t| t.ticket_id)
        } else {
            None
        };

        let newly_accepted = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            record_incoming_ticket_dispatch(
                &mut st.cluster,
                &dispatch,
                created_local_ticket_id.clone(),
                now,
            )
            .map_err(KernelError::Invalid)?
        };
        self.persist_cluster_state();
        self.broadcast_update("cluster.updated", json!({ "cluster": self.cluster_status() }));
        Ok(json!({
            "ok": true,
            "accepted": newly_accepted,
            "duplicate": !newly_accepted,
            "ticketId": dispatch.ticket_id,
            "localTicketId": created_local_ticket_id,
        }))
    }

    /// Sends a cross-machine Ticket return report (`completed` or `blocked`) from `LocalPresident`
    /// back to the originating `ActiveCeo`. Queues into `pending_outbox` if offline.
    pub fn send_cross_machine_ticket_report(
        self: &Arc<Self>,
        ticket_id: &str,
        status: &str,
        summary: &str,
        block_reason: Option<String>,
    ) -> Result<Value, KernelError> {
        let now = now_epoch_ms();
        let (report, origin_online) = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            let rec = st
                .cluster
                .remote_tickets
                .get(ticket_id)
                .cloned()
                .ok_or_else(|| KernelError::Invalid(format!("remote ticket not found: {ticket_id}")))?;
            let msg_id = format!("ctr-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
            let report = ClusterTicketReport {
                protocol: CLUSTER_TICKET_REPORT_PROTOCOL.to_string(),
                message_id: msg_id.clone(),
                idempotency_key: format!("report:{ticket_id}:{status}:{}", st.cluster.lease_epoch),
                ticket_id: ticket_id.to_string(),
                origin_node_id: rec.issuer_node_id.clone(),
                executor_node_id: st.cluster.local_node_id.clone(),
                project_id: rec.project_id.clone(),
                status: status.to_string(),
                summary: summary.to_string(),
                block_reason: block_reason.clone(),
                lease_epoch: st.cluster.lease_epoch,
                sent_at_ms: now,
            };
            apply_ticket_report(&mut st.cluster, &report, now).map_err(KernelError::Invalid)?;
            let origin_online = st
                .cluster
                .peers
                .get(&rec.issuer_node_id)
                .map(|p| p.online)
                .unwrap_or(false);
            if !origin_online {
                let payload = serde_json::to_value(&report).unwrap_or_else(|_| json!({}));
                enqueue_outbox_item(
                    &mut st.cluster,
                    PendingClusterOutboxItem {
                        id: msg_id,
                        target_node_id: rec.issuer_node_id.clone(),
                        topic: CLUSTER_TICKET_REPORT_PROTOCOL.to_string(),
                        payload,
                        created_at_ms: now,
                    },
                );
            }
            (report, origin_online)
        };
        self.persist_cluster_state();
        self.broadcast_update("cluster.updated", json!({ "cluster": self.cluster_status() }));

        if origin_online && tokio::runtime::Handle::try_current().is_ok() {
            let rt = Arc::clone(self);
            let report_c = report.clone();
            tokio::spawn(async move {
                let payload = serde_json::to_value(&report_c).unwrap_or_else(|_| json!({}));
                if rt
                    .send_remote_envelope(
                        &report_c.origin_node_id,
                        CLUSTER_TICKET_REPORT_PROTOCOL,
                        payload.clone(),
                        "reliable",
                    )
                    .await
                    .is_err()
                {
                    let mut st = rt.state.write().unwrap_or_else(|e| e.into_inner());
                    enqueue_outbox_item(
                        &mut st.cluster,
                        PendingClusterOutboxItem {
                            id: report_c.message_id.clone(),
                            target_node_id: report_c.origin_node_id.clone(),
                            topic: CLUSTER_TICKET_REPORT_PROTOCOL.to_string(),
                            payload,
                            created_at_ms: now_epoch_ms(),
                        },
                    );
                    drop(st);
                    rt.persist_cluster_state();
                }
            });
        }

        Ok(json!({
            "ok": true,
            "queuedForReconnect": !origin_online,
            "report": report,
        }))
    }

    /// Receives a cross-machine Ticket return report (`completed` or `blocked`) on `ActiveCeo`.
    pub fn receive_cross_machine_ticket_report(
        &self,
        report: ClusterTicketReport,
    ) -> Result<Value, KernelError> {
        let now = now_epoch_ms();
        let next_status = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            apply_ticket_report(&mut st.cluster, &report, now).map_err(KernelError::Invalid)?
        };
        self.persist_cluster_state();
        let status_label = match next_status {
            CrossMachineTicketStatus::Completed => "已完成",
            CrossMachineTicketStatus::Blocked => "受阻待决策",
            _ => "已更新",
        };
        let reason_line = report
            .block_reason
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|r| format!("\n阻塞原因：{r}"))
            .unwrap_or_default();
        let report_msg = format!(
            "[跨机器回报 · 节点 {} · {}] {}\n{}{}",
            report.executor_node_id,
            status_label,
            report.ticket_id,
            report.summary,
            reason_line
        );
        self.append_chat(
            "system",
            &report_msg,
            Some(ha_types::DEFAULT_CEO_AGENT_KEY),
            None,
            &[],
        );
        let _ = self.send_agent_comm(
            &format!("remote:{}", report.executor_node_id),
            ha_types::DEFAULT_CEO_AGENT_KEY,
            &format!("跨机器 Ticket {} {}", report.ticket_id, status_label),
            &report_msg,
        );
        self.broadcast_update("cluster.updated", json!({ "cluster": self.cluster_status() }));
        Ok(json!({
            "ok": true,
            "ticketId": report.ticket_id,
            "status": next_status,
        }))
    }

    /// Flushes queued `pending_outbox` items for a peer once it reconnects.
    pub(crate) async fn flush_cluster_outbox_for_peer(&self, peer_node_id: &str) {
        let items = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            drain_outbox_for_peer(&mut st.cluster, peer_node_id)
        };
        if items.is_empty() {
            return;
        }
        let mut failed = Vec::new();
        for item in items {
            if self
                .send_remote_envelope(&item.target_node_id, &item.topic, item.payload.clone(), "reliable")
                .await
                .is_err()
            {
                failed.push(item);
            }
        }
        if !failed.is_empty() {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            for item in failed {
                enqueue_outbox_item(&mut st.cluster, item);
            }
        }
        self.persist_cluster_state();
    }

    pub(crate) async fn relay_cluster_envelope_to_peers(&self, env: &ClusterEnvelope) {
        let targets: Vec<String> = if let Some(ref to) = env.to_node_id {
            vec![to.clone()]
        } else {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.cluster
                .peers
                .values()
                .filter(|p| p.online && p.node_id != st.cluster.local_node_id)
                .map(|p| p.node_id.clone())
                .collect()
        };
        if targets.is_empty() {
            return;
        }
        let payload = serde_json::to_value(env).unwrap_or_else(|_| json!({}));
        for target_dev in targets {
            let _ = self
                .send_remote_envelope(&target_dev, CLUSTER_PROTOCOL_VERSION, payload.clone(), "best_effort")
                .await;
        }
    }

    /// Pushes local `InfraSyncSnapshot` directly to the configured central CEO HTTP endpoint (`--ceo-url`).
    pub async fn sync_with_ceo_url(&self, ceo_url: &str) -> Result<Value, String> {
        let base = ceo_url.trim().trim_end_matches('/');
        if base.is_empty() {
            return Err("ceo_url is empty".into());
        }
        let snap = self.build_local_infra_envelope(ClusterEnvelopeKind::InfraSyncSnapshot, None);
        let url = format!("{base}/api/cluster/envelope");
        let resp = self
            .client
            .post(&url)
            .header("x-ha-node-id", &snap.from_node_id)
            .json(&snap)
            .send()
            .await
            .map_err(|e| format!("ceo_url post failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("ceo_url returned HTTP {}", resp.status()));
        }
        let body = resp.json::<Value>().await.unwrap_or_else(|_| json!({ "ok": true }));
        let now = now_epoch_ms();
        {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            st.cluster.last_ceo_heartbeat_ms = now;
            if let Some(ceo_id) = body
                .get("activeCeoNodeId")
                .or_else(|| body.get("localNodeId"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            {
                st.cluster.active_ceo_node_id = Some(ceo_id.to_string());
            }
        }
        Ok(body)
    }

    /// Background Infrastructure Sync & Heartbeat loop (every 15s, zero LLM tokens):
    /// - Active CEO broadcasts `CeoHeartbeat` with local project summary to all online peers.
    /// - Local President monitors 45s lease TTL (auto-promoting on Active CEO loss) and
    ///   pushes `InfraSyncSnapshot` (project registry + task counts) to Active CEO via
    ///   direct `--ceo-url` HTTP (when configured) and/or ZTerm relay.
    pub(crate) fn spawn_cluster_infra_loop(self: &Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let rt = Arc::clone(self);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_millis(
                DEFAULT_HEARTBEAT_INTERVAL_MS,
            ));
            loop {
                interval.tick().await;
                if let Some(ref ceo_url) = rt.config.ceo_url {
                    let _ = rt.sync_with_ceo_url(ceo_url).await;
                }
                let now = now_epoch_ms();
                let (role, active_ceo, should_elect) = {
                    let mut st = rt.state.write().unwrap_or_else(|e| e.into_inner());
                    refresh_peer_liveness(&mut st.cluster, now, DEFAULT_CEO_LEASE_TTL_MS);
                    let elect = matches!(
                        evaluate_lease_timeout(&st.cluster, now, DEFAULT_CEO_LEASE_TTL_MS),
                        LeaseCheckOutcome::ShouldElect { .. }
                    );
                    (
                        st.cluster.role,
                        st.cluster.active_ceo_node_id.clone(),
                        elect,
                    )
                };
                if role == ClusterNodeRole::LocalPresident && should_elect && rt.config.ceo_url.is_none() {
                    let _ = rt.promote_local_to_active_ceo();
                    continue;
                }
                match role {
                    ClusterNodeRole::ActiveCeo => {
                        let hb = rt.build_local_infra_envelope(ClusterEnvelopeKind::CeoHeartbeat, None);
                        rt.relay_cluster_envelope_to_peers(&hb).await;
                    }
                    ClusterNodeRole::LocalPresident => {
                        if let Some(ceo_id) = active_ceo {
                            let snap = rt.build_local_infra_envelope(
                                ClusterEnvelopeKind::InfraSyncSnapshot,
                                Some(ceo_id),
                            );
                            rt.relay_cluster_envelope_to_peers(&snap).await;
                        }
                    }
                }
            }
        });
    }

    pub fn is_active_ceo_node(&self) -> bool {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        st.cluster.role == ClusterNodeRole::ActiveCeo
    }

    pub fn local_node_id(&self) -> String {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        st.cluster.local_node_id.clone()
    }

    /// Receives a structured provider error report (from a local project agent or a remote
    /// `local_president` node) and routes it directly to Active CEO (`global:ceo`) for
    /// diagnosis and remediation, deduplicating active reports for the same
    /// `(sourceNodeId, providerId, code)` so broken providers never spam duplicate tasks.
    pub fn receive_provider_error_report(
        self: &Arc<Self>,
        report: ProviderErrorReport,
    ) -> Result<Value, KernelError> {
        let dedup_tag = format!(
            "[provider-error:{}:{}:{}]",
            report.source_node_id.trim(),
            report.provider_id.trim(),
            report.code.trim()
        );
        let existing_open_tid = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.tasks.values().find_map(|t| {
                let is_open = !t.archived && t.stage != Some(ha_types::TaskStage::Closed);
                let is_ceo = t.agent_key.as_deref() == Some(ha_types::DEFAULT_CEO_AGENT_KEY)
                    || t.current_owner.as_deref() == Some(ha_types::DEFAULT_CEO_AGENT_KEY);
                let is_monitor = t.creator_id.as_deref() == Some("framework-provider-monitor");
                if is_open && is_ceo && is_monitor && t.directive.contains(&dedup_tag) {
                    Some(t.task_id.clone())
                } else {
                    None
                }
            })
        };
        if let Some(existing_tid) = existing_open_tid {
            self.broadcast_update(
                "provider.error_reported",
                json!({
                    "deduplicated": true,
                    "ceoTaskId": existing_tid,
                    "sourceNodeId": report.source_node_id,
                    "providerId": report.provider_id,
                    "code": report.code,
                }),
            );
            return Ok(json!({
                "ok": true,
                "deduplicated": true,
                "ceoTaskId": existing_tid,
            }));
        }

        let tried = if report.tried_providers.is_empty() {
            "无".to_string()
        } else {
            report.tried_providers.join(", ")
        };
        let proj_str = report.project_id.as_deref().unwrap_or("global");
        let tkt_str = report.ticket_id.as_deref().unwrap_or("无");
        let sample_str = report.error_sample_path.as_deref().unwrap_or("无");
        let title = format!(
            "Provider 异常处置：[{}] {} ({})",
            report.source_node_id, report.provider_id, report.code
        );
        let directive = format!(
            "[Provider 异常上报] {dedup_tag}\n\
             - 来源节点：{node}\n\
             - 受损任务：{tid}（「{ttitle}」）\n\
             - 所属项目 / Agent：{proj} / {agent}\n\
             - 关联 Ticket：{tkt}\n\
             - Provider / Model：{prov} / {model}\n\
             - 错误码：{code}\n\
             - 已尝试 Provider：{tried}\n\
             - 错误样本：{sample}\n\
             - 错误详情：{msg}\n\n\
             请 CEO 按 Provider 异常处置规则立即排查并处理（严禁将该错误甩回同一故障节点或伪造人类权限审批）：\n\
             1) 诊断根因（例如远端节点缺少本地 RCC 代理 127.0.0.1:4444、网络/鉴权/配额异常或模型路由不可用）；\n\
             2) 按 CEO 专项规则自动修复（如通过 remote.exec 修正远端 provider 配置/代理，或切换健康 providerId 重派受损任务）；\n\
             3) 仅当所有自动修复路径失败或需要用户提供凭据/配额决策时，通过 ask.user 给出明确根因与备选方案。",
            node = report.source_node_id,
            tid = report.task_id,
            ttitle = report.task_title,
            proj = proj_str,
            agent = report.agent_key,
            tkt = tkt_str,
            prov = report.provider_id,
            model = report.model,
            code = report.code,
            tried = tried,
            sample = sample_str,
            msg = report.message,
        );
        let from_sender = format!("remote:{}:{}", report.source_node_id, report.agent_key);
        let _ = self.send_agent_comm(
            &from_sender,
            ha_types::DEFAULT_CEO_AGENT_KEY,
            &title,
            &directive,
        );
        let created = self.create_task(
            crate::TaskCreateInput {
                title,
                directive,
                project_id: Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string()),
                parent_task_id: None,
                ticket_id: report.ticket_id.clone(),
                creator_id: Some("framework-provider-monitor".into()),
                initial_owner: Some(ha_types::DEFAULT_CEO_AGENT_KEY.to_string()),
                agent_key: Some(ha_types::DEFAULT_CEO_AGENT_KEY.to_string()),
                workspace_cwd: None,
                ..Default::default()
            },
            true,
        )?;
        self.broadcast_update(
            "provider.error_reported",
            json!({
                "deduplicated": false,
                "ceoTaskId": created.snapshot.task_id,
                "sourceNodeId": report.source_node_id,
                "providerId": report.provider_id,
                "code": report.code,
            }),
        );
        Ok(json!({
            "ok": true,
            "deduplicated": false,
            "ceoTaskId": created.snapshot.task_id,
        }))
    }

    /// Routes any terminal provider error to the cluster's Active CEO (`global:ceo`).
    /// - On the Active CEO node: invokes `receive_provider_error_report` directly (skipping
    ///   recursive self-reports when `global:ceo` itself failed).
    /// - On a remote `local_president` node: forwards via direct HTTP `POST /api/cluster/provider-error`
    ///   with durable ZTerm `provider.error` envelope fallback.
    pub fn report_provider_error_to_active_ceo(self: &Arc<Self>, report: ProviderErrorReport) {
        let (is_ceo, active_ceo_id, ceo_http_url) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let is_ceo = st.cluster.role == ClusterNodeRole::ActiveCeo;
            let ceo_id = st.cluster.active_ceo_node_id.clone();
            let http_url = self
                .config
                .ceo_url
                .clone()
                .or_else(|| {
                    ceo_id.as_deref().and_then(|id| {
                        st.cluster
                            .peers
                            .get(id)
                            .and_then(|p| p.endpoint_url.clone())
                    })
                })
                .map(|u| u.trim().trim_end_matches('/').to_string())
                .filter(|u| !u.is_empty());
            (is_ceo, ceo_id, http_url)
        };

        if is_ceo {
            if report.agent_key == ha_types::DEFAULT_CEO_AGENT_KEY
                || report.task_title.starts_with("Provider 异常处置：")
            {
                return;
            }
            let _ = self.receive_provider_error_report(report);
            return;
        }

        let rt = Arc::clone(self);
        tokio::spawn(async move {
            if let Some(base_url) = ceo_http_url {
                let url = format!("{base_url}/api/cluster/provider-error");
                if let Ok(cli) = reqwest::Client::builder()
                    .timeout(std::time::Duration::from_secs(6))
                    .build()
                {
                    if let Ok(resp) = cli.post(&url).json(&report).send().await {
                        if resp.status().is_success() {
                            return;
                        }
                    }
                }
            }
            if let Some(ceo_id) = active_ceo_id {
                let _ = rt
                    .send_remote_envelope(&ceo_id, "provider.error", json!(report), "durable_queue")
                    .await;
            }
        });
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderErrorReport {
    pub source_node_id: String,
    pub task_id: String,
    pub task_title: String,
    #[serde(default)]
    pub project_id: Option<String>,
    pub agent_key: String,
    pub provider_id: String,
    pub model: String,
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub tried_providers: Vec<String>,
    #[serde(default)]
    pub ticket_id: Option<String>,
    #[serde(default)]
    pub error_sample_path: Option<String>,
}

#[cfg(test)]
mod provider_error_tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[tokio::test]
    async fn receive_provider_error_report_routes_to_ceo_and_deduplicates() {
        let dir = std::env::temp_dir().join(format!(
            "ha-prov-err-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = crate::KernelRuntime::new(cfg, true);

        let report = ProviderErrorReport {
            source_node_id: "homewrt".into(),
            task_id: "task-92276845".into(),
            task_title: "Ticket [tkt-ceo-0001] 网络巡检".into(),
            project_id: Some("proj-d2dc3313".into()),
            agent_key: "proj-d2dc3313:explicit".into(),
            provider_id: "rcc-responses".into(),
            model: "gpt-5.4".into(),
            code: "provider.network".into(),
            message: "error sending request for url (http://127.0.0.1:4444/v1/responses)".into(),
            tried_providers: vec!["rcc-responses".into()],
            ticket_id: Some("tkt-ceo-0001".into()),
            error_sample_path: None,
        };

        let r1 = rt
            .receive_provider_error_report(report.clone())
            .expect("first report should create CEO task");
        assert_eq!(r1["ok"], true);
        assert_eq!(r1["deduplicated"], false);
        let ceo_tid = r1["ceoTaskId"].as_str().expect("ceoTaskId").to_string();
        let ceo_task = rt.get_task(&ceo_tid).expect("CEO task must exist");
        assert_eq!(
            ceo_task.snapshot.agent_key.as_deref(),
            Some(ha_types::DEFAULT_CEO_AGENT_KEY)
        );
        assert!(ceo_task.snapshot.title.contains("homewrt"));
        assert!(ceo_task.snapshot.directive.contains("127.0.0.1:4444"));

        // Second identical report while CEO task is still open must deduplicate.
        let r2 = rt
            .receive_provider_error_report(report)
            .expect("second report should deduplicate");
        assert_eq!(r2["deduplicated"], true);
        assert_eq!(r2["ceoTaskId"], ceo_tid);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
