//! Single owner for Dynamic Runtime Topology Enumeration & Re-Attachment.
//!
//! Architectural Boundary:
//! - Non-Runtime (Persistent Logical Graph on Disk): Projects, Bugs, Tickets, Task DAG edges
//!   (`parent_task_id`, `depends_on`, `ticket_id`, `agent_key`), Priority Inbox, and Pause State.
//! - Runtime (Ephemeral Process-Local Bindings): PIDs, `run_id`, `active`, `queue`,
//!   `abort_txs`, and live Agent <-> Task bindings.
//!
//! Whenever a new daemon Runtime boots, it NEVER assumes old runtime handles survived:
//! `rehydrate_runtime_topology` strips all dead process leases, dynamically enumerates all
//! registered Projects & Agents, and re-attaches the persisted logical relationships
//! (`Agents <-> Tasks (DAG) <-> Tickets <-> Priority Inbox`) onto the fresh runtime instance.

use crate::KernelRuntime;
use ha_types::{TaskStage, TicketStatus};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeTopologySnapshot {
    pub boot_pid: u32,
    pub hydrated_at: String,
    pub registered_projects: usize,
    pub registered_agents: usize,
    pub reattached_live_tasks: usize,
    pub reattached_dag_edges: usize,
    pub reattached_ticket_links: usize,
    pub inbox_auto_completed: usize,
    pub inbox_requeued_orphan_claims: usize,
    /// Dynamically enumerated live agent keys grouped by project ID.
    #[serde(default)]
    pub agents_by_project: BTreeMap<String, Vec<String>>,
}

impl KernelRuntime {
    pub fn get_runtime_topology(&self) -> RuntimeTopologySnapshot {
        self.read_config().runtime_topology.clone()
    }

    /// Dynamically enumerates all registered Projects & Agents and re-attaches persistent logical
    /// relationships (`Agents <-> Tasks <-> Tickets <-> Priority Inbox`) onto the current Runtime.
    /// Safe and idempotent to run on boot (and on demand after workspace/registry changes).
    pub fn rehydrate_runtime_topology(
        &self,
        resuming_task_ids: &HashSet<String>,
    ) -> RuntimeTopologySnapshot {
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let tickets_idx = self.load_ticket_ledger_index();
        let terminal_ticket_ids: HashSet<String> = tickets_idx
            .all
            .iter()
            .filter(|t| matches!(t.status, TicketStatus::Resolved | TicketStatus::Rejected))
            .map(|t| t.ticket_id.clone())
            .collect();
        let active_ticket_ids: HashSet<String> = tickets_idx
            .all
            .iter()
            .filter(|t| {
                matches!(
                    t.status,
                    TicketStatus::Open | TicketStatus::Triaged | TicketStatus::InProgress
                )
            })
            .map(|t| t.ticket_id.clone())
            .collect();

        let _inbox_guard = self
            .inbox_write_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (snapshot, inbox_dirty, inbox_to_save) = {
            // 1. Snapshot live task counts, DAG edges, ticket links, and paused IDs from L3.
            let mut live_count_by_agent: BTreeMap<String, usize> = BTreeMap::new();
            let mut reattached_live_tasks = 0usize;
            let mut reattached_dag_edges = 0usize;
            let mut reattached_ticket_links = 0usize;
            let mut terminal_task_ids: HashSet<String> = HashSet::new();
            let mut live_or_resuming_task_ids: HashSet<String> = HashSet::new();
            let paused_ids = {
                let sched = self.read_scheduler();
                for t in sched.tasks.values() {
                    if !t.archived && t.stage != Some(TaskStage::Closed) && sched.active.contains(&t.task_id) {
                        if let Some(ref ak) = t.agent_key {
                            *live_count_by_agent.entry(ak.clone()).or_insert(0) += 1;
                        }
                    }
                    if (t.archived || t.stage == Some(TaskStage::Closed) || t.status.is_terminal())
                        && !resuming_task_ids.contains(&t.task_id)
                    {
                        terminal_task_ids.insert(t.task_id.clone());
                        continue;
                    }
                    reattached_live_tasks += 1;
                    live_or_resuming_task_ids.insert(t.task_id.clone());
                    if t.parent_task_id.is_some() {
                        reattached_dag_edges += 1;
                    }
                    reattached_dag_edges += t.depends_on.len();
                    if let Some(ref tid) = t.ticket_id {
                        if active_ticket_ids.contains(tid) {
                            reattached_ticket_links += 1;
                        }
                    }
                }
                Self::collect_paused_task_ids_in_state(&sched)
            };

            // 2. Refresh registered Projects & Agents live counts in L2.
            let mut agents_by_project: BTreeMap<String, Vec<String>> = BTreeMap::new();
            let mut registered_projects = 0usize;
            let mut registered_agents = 0usize;
            {
                let mut ws_st = self.write_workspaces();
                let refresh_project = |proj: &mut crate::ProjectNode,
                                       reg_projs: &mut usize,
                                       reg_agents: &mut usize,
                                       by_proj: &mut BTreeMap<String, Vec<String>>| {
                    *reg_projs += 1;
                    let mut proj_live = 0usize;
                    let mut keys = Vec::with_capacity(proj.agents.len());
                    for agent in &mut proj.agents {
                        *reg_agents += 1;
                        keys.push(agent.key.clone());
                        let cnt = live_count_by_agent.get(&agent.key).copied().unwrap_or(0);
                        agent.live_task_count = cnt;
                        agent.runtime_status = Some(
                            ha_operators::status_projection_op::derive_agent_runtime_status(true, cnt),
                        );
                        proj_live += cnt;
                    }
                    proj.live_task_count = proj_live;
                    by_proj.insert(proj.id.clone(), keys);
                };

                for gp in &mut ws_st.workspaces.global_projects {
                    refresh_project(
                        gp,
                        &mut registered_projects,
                        &mut registered_agents,
                        &mut agents_by_project,
                    );
                }
                for ws in &mut ws_st.workspaces.workspaces {
                    for p in &mut ws.projects {
                        refresh_project(
                            p,
                            &mut registered_projects,
                            &mut registered_agents,
                            &mut agents_by_project,
                        );
                    }
                }
            }

            // 3. Re-attach Priority Inbox items in L4:
            //    - Auto-complete any item whose referenced Task or Ticket is already terminal.
            //    - Re-queue any `Claimed` item whose claiming Task died and is NOT resuming
            //      so no claimed work is ever orphaned across restarts.
            let (inbox_auto_completed, inbox_requeued_orphan_claims, dirty, inbox_snap) = {
                let mut mailbox = self.write_mailbox();
                let (auto_done, requeued, dirty) = crate::inbox::rehydrate_boot_inbox_items(
                    &mut mailbox.agent_inbox,
                    crate::inbox::InboxReconcileSets {
                        terminal_task_ids: &terminal_task_ids,
                        terminal_ticket_ids: &terminal_ticket_ids,
                        active_ticket_ids: &active_ticket_ids,
                        live_or_resuming_task_ids: &live_or_resuming_task_ids,
                        resuming_task_ids,
                        paused_ids: &paused_ids,
                    },
                    &now,
                );
                let snap = if dirty {
                    Some(mailbox.agent_inbox.clone())
                } else {
                    None
                };
                (auto_done, requeued, dirty, snap)
            };

            // 4. Publish topology snapshot in L1.
            let topo = RuntimeTopologySnapshot {
                boot_pid: std::process::id(),
                hydrated_at: now,
                registered_projects,
                registered_agents,
                reattached_live_tasks,
                reattached_dag_edges,
                reattached_ticket_links,
                inbox_auto_completed,
                inbox_requeued_orphan_claims,
                agents_by_project,
            };
            self.write_config().runtime_topology = topo.clone();
            (topo, dirty, inbox_snap)
        };

        if inbox_dirty {
            if let Some(items) = inbox_to_save {
                if let Err(err) = crate::inbox::try_save_agent_inbox(&self.config.data_root, &items)
                {
                    eprintln!("[topology] failed to persist rehydrated inbox: {err}");
                    self.write_mailbox().agent_inbox =
                        crate::inbox::load_agent_inbox(&self.config.data_root);
                }
            }
        }
        snapshot
    }
}

