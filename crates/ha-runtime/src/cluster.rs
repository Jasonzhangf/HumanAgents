use crate::workspace::write_file_atomic;
use crate::KernelRuntime;
use ha_operators::cluster_op::{
    apply_cluster_envelope, evaluate_lease_timeout, promote_to_active_ceo, refresh_peer_liveness,
    ClusterEnvelope, ClusterEnvelopeKind, ClusterNodeRole, ClusterState, EnvelopeApplyOutcome,
    LeaseCheckOutcome, RemoteProjectSummary, CLUSTER_PROTOCOL_VERSION, DEFAULT_CEO_LEASE_TTL_MS,
    DEFAULT_HEARTBEAT_INTERVAL_MS,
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
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        refresh_peer_liveness(&mut st.cluster, now, DEFAULT_CEO_LEASE_TTL_MS);
        st.cluster.clone()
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
            live_tasks,
            waiting_tasks,
            open_tickets,
            projects,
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
    pub fn receive_cluster_envelope(&self, env: ClusterEnvelope) -> Result<Value, KernelError> {
        let now = now_epoch_ms();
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

    /// Background Infrastructure Sync & Heartbeat loop (every 15s, zero LLM tokens):
    /// - Active CEO broadcasts `CeoHeartbeat` with local project summary to all online peers.
    /// - Local President monitors 45s lease TTL (auto-promoting on Active CEO loss) and
    ///   pushes `InfraSyncSnapshot` (project registry + task counts) to Active CEO.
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
                if role == ClusterNodeRole::LocalPresident && should_elect {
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
}
