//! Orchestration services consumed by the edge adapters.
//!
//! State guards expose only cluster state and retain the runtime's existing lock
//! lifetime and poison recovery. Adapters cannot access the runtime state itself.

use crate::{KernelRuntime, RuntimeState, WorkspaceRegistry};
use ha_operators::cluster_op::{ClusterState, RemoteProjectSummary};
use ha_types::{TaskSnapshot, TaskStatus};
use std::ops::{Deref, DerefMut};
use std::path::Path;
use std::sync::{RwLockReadGuard, RwLockWriteGuard};

pub struct ClusterReadGuard<'a>(RwLockReadGuard<'a, RuntimeState>);

impl Deref for ClusterReadGuard<'_> {
    type Target = ClusterState;
    fn deref(&self) -> &ClusterState {
        &self.0.cluster
    }
}

pub struct ClusterWriteGuard<'a>(RwLockWriteGuard<'a, RuntimeState>);

impl Deref for ClusterWriteGuard<'_> {
    type Target = ClusterState;
    fn deref(&self) -> &ClusterState {
        &self.0.cluster
    }
}

impl DerefMut for ClusterWriteGuard<'_> {
    fn deref_mut(&mut self) -> &mut ClusterState {
        &mut self.0.cluster
    }
}

/// Local infrastructure projection captured while incrementing the sync version.
pub struct LocalInfraState {
    pub local_node_id: String,
    pub account_id: Option<String>,
    pub role: ha_operators::cluster_op::ClusterNodeRole,
    pub lease_epoch: u64,
    pub sync_version: u64,
    pub live_tasks: usize,
    pub waiting_tasks: usize,
    pub projects: Vec<RemoteProjectSummary>,
}

pub trait OrchestrationGateway {
    fn gateway_create_task(
        self: &std::sync::Arc<Self>,
        input: ha_operators::task_ops::TaskCreateInput,
        auto_dispatch: bool,
    ) -> Result<crate::ProjectedTask, ha_types::KernelError>;
    fn gateway_append_chat(
        &self,
        role: &str,
        content: &str,
        agent_key: Option<&str>,
        task_id: Option<&str>,
        images: &[ha_types::ImageAttachment],
    );
    fn gateway_subscribe_events(&self) -> tokio::sync::broadcast::Receiver<serde_json::Value>;
    fn gateway_broadcast(&self, kind: &str, payload: serde_json::Value);
    fn has_active_tasks(&self) -> bool;
    fn data_root(&self) -> &Path;
    fn gateway_port(&self) -> u16;
    fn advertised_endpoint(&self) -> Option<String>;
    fn configured_ceo_url(&self) -> Option<String>;
    fn gateway_workspaces(&self) -> WorkspaceRegistry;
    fn read_cluster(&self) -> ClusterReadGuard<'_>;
    fn write_cluster(&self) -> ClusterWriteGuard<'_>;
    fn local_infra_state(&self) -> LocalInfraState;
    fn task_and_cluster_snapshot(&self) -> (Vec<TaskSnapshot>, ClusterState);
}

impl OrchestrationGateway for KernelRuntime {
    fn gateway_create_task(
        self: &std::sync::Arc<Self>,
        input: ha_operators::task_ops::TaskCreateInput,
        auto_dispatch: bool,
    ) -> Result<crate::ProjectedTask, ha_types::KernelError> {
        self.create_task(input, auto_dispatch)
    }

    fn gateway_append_chat(
        &self,
        role: &str,
        content: &str,
        agent_key: Option<&str>,
        task_id: Option<&str>,
        images: &[ha_types::ImageAttachment],
    ) {
        self.append_chat(role, content, agent_key, task_id, images)
    }

    fn gateway_subscribe_events(&self) -> tokio::sync::broadcast::Receiver<serde_json::Value> {
        self.subscribe_events()
    }

    fn gateway_broadcast(&self, kind: &str, payload: serde_json::Value) {
        self.broadcast_update(kind, payload)
    }
    fn has_active_tasks(&self) -> bool {
        !self
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .active
            .is_empty()
    }
    fn data_root(&self) -> &Path {
        &self.config.data_root
    }

    fn gateway_port(&self) -> u16 {
        self.config.port
    }

    fn advertised_endpoint(&self) -> Option<String> {
        self.config.advertise_url.clone()
    }

    fn configured_ceo_url(&self) -> Option<String> {
        self.config.ceo_url.clone()
    }

    fn gateway_workspaces(&self) -> WorkspaceRegistry {
        self.list_workspaces()
    }

    fn read_cluster(&self) -> ClusterReadGuard<'_> {
        ClusterReadGuard(self.state.read().unwrap_or_else(|e| e.into_inner()))
    }

    fn write_cluster(&self) -> ClusterWriteGuard<'_> {
        ClusterWriteGuard(self.state.write().unwrap_or_else(|e| e.into_inner()))
    }

    fn task_and_cluster_snapshot(&self) -> (Vec<TaskSnapshot>, ClusterState) {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        (st.tasks.values().cloned().collect(), st.cluster.clone())
    }

    fn local_infra_state(&self) -> LocalInfraState {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        st.cluster.sync_version = st.cluster.sync_version.saturating_add(1);
        let mut proj_map = std::collections::BTreeMap::new();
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
