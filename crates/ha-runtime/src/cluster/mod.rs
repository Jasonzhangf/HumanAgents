//! Owns runtime coordination of cluster leases, peer synchronization, and reports.
//! `lease` handles persisted cluster state and leadership; `sync` handles exchanges.
//! Cluster adapters use `OrchestrationGateway` as the single entry to orchestration;
//! cluster protocol transformations remain in `ha-operators`.
use crate::workspace::write_file_atomic;
use crate::{KernelRuntime};
use ha_operators::cluster_op::{
    apply_cluster_envelope, apply_ticket_report, enqueue_outbox_item,
    evaluate_lease_timeout, promote_to_active_ceo, record_incoming_ticket_dispatch,
    refresh_peer_liveness, ClusterEnvelope, ClusterEnvelopeKind, ClusterNodeRole, ClusterState,
    ClusterTicketDispatch, ClusterTicketReport, CrossMachineTicketRecord,
    EnvelopeApplyOutcome, LeaseCheckOutcome,
    CLUSTER_PROTOCOL_VERSION, CLUSTER_TICKET_DISPATCH_PROTOCOL,
    DEFAULT_CEO_LEASE_TTL_MS, DEFAULT_HEARTBEAT_INTERVAL_MS,
};
use ha_types::KernelError;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};


mod lease;
mod sync;
pub(crate) use lease::{load_initial_cluster_state, now_epoch_ms};
pub use sync::ProviderErrorReport;

pub struct ClusterReadGuard<'a>(std::sync::RwLockReadGuard<'a, crate::RuntimeState>);

impl std::ops::Deref for ClusterReadGuard<'_> {
    type Target = ha_operators::cluster_op::ClusterState;
    fn deref(&self) -> &Self::Target {
        &self.0.cluster
    }
}

pub struct LocalInfraState {
    pub local_node_id: String,
    pub account_id: Option<String>,
    pub role: ha_operators::cluster_op::ClusterNodeRole,
    pub lease_epoch: u64,
    pub sync_version: u64,
    pub live_tasks: usize,
    pub waiting_tasks: usize,
    pub projects: Vec<ha_operators::cluster_op::RemoteProjectSummary>,
}

impl KernelRuntime {
    pub(crate) fn mutate_cluster<R>(&self, f: impl FnOnce(&mut ha_operators::cluster_op::ClusterState) -> R) -> R {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        f(&mut st.cluster)
    }

    pub fn read_cluster(&self) -> ClusterReadGuard<'_> {
        ClusterReadGuard(self.state.read().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn task_and_cluster_snapshot(&self) -> (Vec<ha_types::TaskSnapshot>, ha_operators::cluster_op::ClusterState) {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        (st.tasks.values().cloned().collect(), st.cluster.clone())
    }

    pub fn publish_local_infra_state(&self) -> LocalInfraState {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        st.cluster.sync_version = st.cluster.sync_version.saturating_add(1);
        let mut proj_map = std::collections::BTreeMap::new();
        for w in &st.workspaces.workspaces {
            for p in &w.projects {
                proj_map.insert(
                    p.id.clone(),
                    ha_operators::cluster_op::RemoteProjectSummary {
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
            let is_live = matches!(t.status, ha_types::TaskStatus::Running | ha_types::TaskStatus::Queued);
            let is_wait = matches!(t.status, ha_types::TaskStatus::Waiting | ha_types::TaskStatus::Blocked);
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
        LocalInfraState {
            local_node_id: st.cluster.local_node_id.clone(),
            account_id: st.cluster.account_id.clone(),
            role: st.cluster.role,
            lease_epoch: st.cluster.lease_epoch,
            sync_version: st.cluster.sync_version,
            live_tasks: live_total,
            waiting_tasks: wait_total,
            projects: proj_map.into_values().collect(),
        }
    }
}
