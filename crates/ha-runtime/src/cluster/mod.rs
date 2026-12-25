//! Owns runtime coordination of cluster leases, peer synchronization, and reports.
//! `lease` handles persisted cluster state and leadership; `sync` handles exchanges.
//! Cluster adapters use `KernelRuntime` as the single entry to orchestration;
//! cluster protocol transformations remain in `ha-operators`.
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
use std::time::{SystemTime, UNIX_EPOCH};


mod lease;
mod sync;
pub mod transport;
pub mod udp_punch;
pub(crate) use lease::{load_initial_cluster_state, now_epoch_ms};
pub use sync::ProviderErrorReport;

pub struct ClusterReadGuard<'a>(std::sync::RwLockReadGuard<'a, crate::RuntimeConfigState>);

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
        let mut st = self.write_config();
        f(&mut st.cluster)
    }

    pub fn read_cluster(&self) -> ClusterReadGuard<'_> {
        ClusterReadGuard(self.read_config())
    }

    pub fn task_and_cluster_snapshot(&self) -> (Vec<ha_types::TaskSnapshot>, ha_operators::cluster_op::ClusterState) {
        let cluster = self.read_config().cluster.clone();
        let tasks = self.read_scheduler().tasks.values().map(|v| v.as_ref().clone()).collect();
        (tasks, cluster)
    }

    pub fn publish_local_infra_state(&self) -> LocalInfraState {
        let mut proj_map = std::collections::BTreeMap::new();
        {
            let ws_st = self.read_workspaces();
            for w in &ws_st.workspaces.workspaces {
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
        }
        let mut live_total = 0usize;
        let mut wait_total = 0usize;
        {
            let sched = self.read_scheduler();
            for t in sched.tasks.values() {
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
        }
        let mut cfg = self.write_config();
        cfg.cluster.sync_version = cfg.cluster.sync_version.saturating_add(1);
        LocalInfraState {
            local_node_id: cfg.cluster.local_node_id.clone(),
            account_id: cfg.cluster.account_id.clone(),
            role: cfg.cluster.role,
            lease_epoch: cfg.cluster.lease_epoch,
            sync_version: cfg.cluster.sync_version,
            live_tasks: live_total,
            waiting_tasks: wait_total,
            projects: proj_map.into_values().collect(),
        }
    }
}
