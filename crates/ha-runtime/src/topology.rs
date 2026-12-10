//! Single owner for Dynamic Runtime Topology Enumeration & Re-Attachment.
//!
//! Architectural Boundary:
//! - Non-Runtime (Persistent Logical Graph on Disk): Projects, Bugs, Tickets, Task DAG edges
//!   (`parent_task_id`, `depends_on`, `ticket_id`, `agent_key`), Priority Inbox, and Pause State.
//! - Runtime (Ephemeral Process-Local Bindings): PIDs, `TaskLease` / `run_id`, `active`, `queue`,
//!   `abort_txs`, and live Agent <-> Task bindings.
//!
//! Whenever a new daemon Runtime boots, it NEVER assumes old runtime handles survived:
//! `rehydrate_runtime_topology` strips all dead process leases, dynamically enumerates all
//! registered Projects & Agents, and re-attaches the persisted logical relationships
//! (`Agents <-> Tasks (DAG) <-> Tickets <-> Priority Inbox`) onto the fresh runtime instance.

use crate::KernelRuntime;
use ha_operators::fsm::{evaluate_inbox_transition, InboxOp};
use ha_types::{AgentRuntimeStatus, TaskStage, TicketStatus};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeTopologySnapshot {
    pub boot_pid: u32,
    pub hydrated_at: String,
    pub registered_projects: usize,
    pub registered_agents: usize,
    pub cleared_stale_leases: usize,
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
        self.read_state().runtime_topology.clone()
    }

    /// Dynamically enumerates all registered Projects & Agents and re-attaches persistent logical
    /// relationships (`Agents <-> Tasks <-> Tickets <-> Priority Inbox`) onto the current Runtime.
    /// Safe and idempotent to run on boot (and on demand after workspace/registry changes).
    pub fn rehydrate_runtime_topology(
        &self,
        resuming_task_ids: &HashSet<String>,
    ) -> RuntimeTopologySnapshot {
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let tickets = self.list_structured_tickets(None);
        let terminal_ticket_ids: HashSet<String> = tickets
            .iter()
            .filter(|t| matches!(t.status, TicketStatus::Resolved | TicketStatus::Rejected))
            .map(|t| t.ticket_id.clone())
            .collect();
        let active_ticket_ids: HashSet<String> = tickets
            .iter()
            .filter(|t| {
                matches!(
                    t.status,
                    TicketStatus::Open | TicketStatus::Triaged | TicketStatus::InProgress
                )
            })
            .map(|t| t.ticket_id.clone())
            .collect();

        let snapshot = {
            let mut st = self.write_state();
            let mut inbox_candidate = st.agent_inbox.clone();

            // 1. Strip dead process leases from EVERY task snapshot (old PID/run_id is gone).
            let active_ids = st.active.clone();
            let mut cleared_stale_leases = 0usize;
            for snap in st.tasks.values_mut() {
                if !active_ids.contains(&snap.task_id) && snap.active_lease.is_some() {
                    snap.active_lease = None;
                    cleared_stale_leases += 1;
                }
            }

            // 2. Dynamically enumerate all registered Projects & Agents and refresh live counts.
            let mut agents_by_project: BTreeMap<String, Vec<String>> = BTreeMap::new();
            let mut registered_projects = 0usize;
            let mut registered_agents = 0usize;

            let live_count_by_agent: BTreeMap<String, usize> = {
                let mut map = BTreeMap::new();
                for t in st.tasks.values() {
                    if t.archived || t.stage == Some(TaskStage::Closed) {
                        continue;
                    }
                    let is_live = st.active.contains(&t.task_id)
                        || st.queue.iter().any(|q| q == &t.task_id)
                        || resuming_task_ids.contains(&t.task_id);
                    if is_live {
                        if let Some(ref ak) = t.agent_key {
                            *map.entry(ak.clone()).or_insert(0) += 1;
                        }
                    }
                }
                map
            };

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
                    agent.runtime_status = if cnt > 0 {
                        Some(AgentRuntimeStatus::Busy)
                    } else {
                        Some(AgentRuntimeStatus::Idle)
                    };
                    proj_live += cnt;
                }
                proj.live_task_count = proj_live;
                by_proj.insert(proj.id.clone(), keys);
            };

            for gp in &mut st.workspaces.global_projects {
                refresh_project(
                    gp,
                    &mut registered_projects,
                    &mut registered_agents,
                    &mut agents_by_project,
                );
            }
            for ws in &mut st.workspaces.workspaces {
                for p in &mut ws.projects {
                    refresh_project(
                        p,
                        &mut registered_projects,
                        &mut registered_agents,
                        &mut agents_by_project,
                    );
                }
            }

            // 3. Re-enumerate live Tasks, DAG edges (`parent_task_id` / `depends_on`), and Ticket links.
            let mut reattached_live_tasks = 0usize;
            let mut reattached_dag_edges = 0usize;
            let mut reattached_ticket_links = 0usize;
            let mut terminal_task_ids: HashSet<String> = HashSet::new();
            let mut live_or_resuming_task_ids: HashSet<String> = HashSet::new();

            for t in st.tasks.values() {
                if t.archived || t.stage == Some(TaskStage::Closed) || t.status.is_terminal() {
                    if !resuming_task_ids.contains(&t.task_id) {
                        terminal_task_ids.insert(t.task_id.clone());
                        continue;
                    }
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

            // 4. Re-attach Priority Inbox items to the fresh runtime:
            //    - Auto-complete any item whose referenced Task or Ticket is already terminal.
            //    - Re-queue any `Claimed` item whose claiming Task died and is NOT resuming
            //      so no claimed work is ever orphaned across restarts.
            let paused_ids = Self::collect_paused_task_ids_in_state(&st);
            let mut inbox_auto_completed = 0usize;
            let mut inbox_requeued_orphan_claims = 0usize;
            let mut dirty = false;

            for it in &mut inbox_candidate {
                let ref_task_terminal = it
                    .ref_task_id
                    .as_deref()
                    .map(|tid| terminal_task_ids.contains(tid))
                    .unwrap_or(false);
                let ref_ticket_terminal = it
                    .ref_ticket_id
                    .as_deref()
                    .map(|tkt| terminal_ticket_ids.contains(tkt))
                    .unwrap_or(false);
                if ref_task_terminal || ref_ticket_terminal {
                    if let Ok(next_st) = evaluate_inbox_transition(it.status, InboxOp::Complete) {
                        it.status = next_st;
                        it.updated_at = now.clone();
                        inbox_auto_completed += 1;
                        dirty = true;
                    }
                    continue;
                }
                let claimer_alive = it
                    .claimed_by_task_id
                    .as_deref()
                    .map(|cid| {
                        live_or_resuming_task_ids.contains(cid)
                            || resuming_task_ids.contains(cid)
                            || paused_ids.contains(cid)
                    })
                    .unwrap_or(false);
                let ref_task_alive = it
                    .ref_task_id
                    .as_deref()
                    .map(|tid| {
                        live_or_resuming_task_ids.contains(tid)
                            || resuming_task_ids.contains(tid)
                            || paused_ids.contains(tid)
                    })
                    .unwrap_or(false);
                if !claimer_alive && !ref_task_alive {
                    if let Ok(next_st) = evaluate_inbox_transition(it.status, InboxOp::Release) {
                        it.status = next_st;
                        it.claimed_by_task_id = None;
                        it.claimed_at = None;
                        it.updated_at = now.clone();
                        inbox_requeued_orphan_claims += 1;
                        dirty = true;
                    }
                }
            }

            let mut topo = RuntimeTopologySnapshot {
                boot_pid: std::process::id(),
                hydrated_at: now,
                registered_projects,
                registered_agents,
                cleared_stale_leases,
                reattached_live_tasks,
                reattached_dag_edges,
                reattached_ticket_links,
                inbox_auto_completed,
                inbox_requeued_orphan_claims,
                agents_by_project,
            };
            if dirty {
                match crate::inbox::save_agent_inbox(&self.config.data_root, &inbox_candidate) {
                    Ok(()) => st.agent_inbox = inbox_candidate,
                    Err(e) => {
                        eprintln!(
                            "[ha-runtime] rehydrate inbox failed for {}: {e}",
                            st.cluster.local_node_id
                        );
                        topo.inbox_auto_completed = 0;
                        topo.inbox_requeued_orphan_claims = 0;
                    }
                }
            }
            st.runtime_topology = topo.clone();
            topo
        };
        snapshot
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inbox::InboxEnqueueInput;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_types::{InboxCategory, InboxItemStatus, InboxPriority};

    #[tokio::test]
    async fn boot_topology_rehydrates_agents_strips_dead_leases_and_reattaches_inbox_cleanly() {
        let dir = std::env::temp_dir().join(format!(
            "ha-topology-rehydrate-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("demo");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let make_cfg = || {
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            }))
        };

        let (proj_id, orphan_inbox_id, stale_inbox_id, claimed_stale_before, already_done_before) = {
            let rt = KernelRuntime::new(make_cfg(), true);
            let ws = rt.create_workspace("demo", &proj_dir.display().to_string());
            let proj_id = ws.projects[0].id.clone();
            let explicit_key = format!("{proj_id}:explicit");

            // 1) An inbox item claimed by a task that died before restart -> must re-queue on boot
            let (ibx_orphan, _) = rt.enqueue_inbox_item(InboxEnqueueInput {
                target_agent_key: explicit_key.clone(),
                project_id: Some(proj_id.clone()),
                category: InboxCategory::Approval,
                priority: InboxPriority::P0,
                title: "Pending approval".into(),
                summary: "needs decision".into(),
                source: "escalation".into(),
                dedupe_key: Some("apr:orphan".into()),
                ref_task_id: None,
                ref_ticket_id: None,
            })
                .expect("persist inbox item");
            rt.claim_inbox_items(
                Some(&explicit_key),
                &[ibx_orphan.id.clone()],
                Some("dead-task-9999"),
            )
            .unwrap();

            // 2) An inbox item whose referenced Ticket was already Resolved -> must auto-complete on boot
            let tkt_done = rt
                .create_structured_ticket_with_wakeup_opt(
                    &proj_id,
                    "task",
                    "Finished ticket",
                    "done",
                    Some(&explicit_key),
                    "user",
                    None,
                    &[],
                    None,
                    true,
                )
                .unwrap();
            let (ibx_done, _) = rt.enqueue_inbox_item(InboxEnqueueInput {
                target_agent_key: explicit_key.clone(),
                project_id: Some(proj_id.clone()),
                category: InboxCategory::Task,
                priority: InboxPriority::P1,
                title: "Finished ticket notice".into(),
                summary: "already resolved".into(),
                source: "ticket".into(),
                dedupe_key: None,
                ref_task_id: None,
                ref_ticket_id: Some(tkt_done.ticket_id.clone()),
            })
                .expect("persist inbox item");
            // Mark ticket resolved directly before restart
            let _ = rt
                .resolve_or_reject_ticket(&tkt_done.ticket_id, &explicit_key, false, "completed")
                .unwrap();
            let already_done_before = rt
                .list_inbox_items(Some(&explicit_key), None, true)
                .into_iter()
                .find(|it| it.id == ibx_done.id)
                .expect("resolved ticket item stays in the inbox");
            assert_eq!(already_done_before.status, InboxItemStatus::Done);

            // Re-insert a stale Queued item pointing to the already-resolved ticket to simulate crash skew
            let (ibx_stale, _) = rt.enqueue_inbox_item(InboxEnqueueInput {
                target_agent_key: explicit_key.clone(),
                project_id: Some(proj_id.clone()),
                category: InboxCategory::Task,
                priority: InboxPriority::P1,
                title: "Stale resolved notice".into(),
                summary: "should auto-close on boot".into(),
                source: "ticket".into(),
                dedupe_key: Some("stale:resolved".into()),
                ref_task_id: None,
                ref_ticket_id: Some(tkt_done.ticket_id.clone()),
            })
                .expect("persist inbox item");
            // A terminal reference must win over the dead claimer: Complete, never Release.
            let (ibx_claimed_stale, _) = rt.enqueue_inbox_item(InboxEnqueueInput {
                target_agent_key: explicit_key.clone(),
                project_id: Some(proj_id.clone()),
                category: InboxCategory::Task,
                priority: InboxPriority::P1,
                title: "Claimed stale resolved notice".into(),
                summary: "terminal reference wins over dead claimer".into(),
                source: "ticket".into(),
                dedupe_key: Some("stale:claimed:resolved".into()),
                ref_task_id: None,
                ref_ticket_id: Some(tkt_done.ticket_id),
            })
                .expect("persist claimed stale fixture");
            let claimed_stale = rt
                .claim_inbox_items(
                    Some(&explicit_key),
                    &[ibx_claimed_stale.id.clone()],
                    Some("dead-task-9999"),
                )
                .expect("claim stale terminal-ticket item");
            assert_eq!(claimed_stale.len(), 1);
            let claimed_stale_before = claimed_stale[0].clone();
            assert_eq!(claimed_stale_before.status, InboxItemStatus::Claimed);
            assert_eq!(
                claimed_stale_before.claimed_by_task_id.as_deref(),
                Some("dead-task-9999")
            );
            assert!(claimed_stale_before.claimed_at.is_some());
            (
                proj_id,
                ibx_orphan.id,
                ibx_stale.id,
                claimed_stale_before,
                already_done_before,
            )
        };

        // Boot a brand-new Runtime on the same persisted `dir`
        let rt_boot = KernelRuntime::new(make_cfg(), false);
        let topo = rt_boot.get_runtime_topology();
        assert!(topo.registered_projects >= 2);
        assert!(topo.registered_agents >= 4);
        assert!(topo.agents_by_project.contains_key(&proj_id));
        assert_eq!(topo.inbox_requeued_orphan_claims, 1);
        assert_eq!(topo.inbox_auto_completed, 2);

        let explicit_key = format!("{proj_id}:explicit");
        let items = rt_boot.list_inbox_items(Some(&explicit_key), None, true);
        let path = dir.join("agent-inbox.json");
        let disk_items: Vec<ha_types::AgentInboxItem> =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for observed in [&items, &disk_items] {
            assert_eq!(observed.len(), 4);
            let orphan_after = observed.iter().find(|i| i.id == orphan_inbox_id).unwrap();
            assert_eq!(
                orphan_after.status,
                InboxItemStatus::Queued,
                "claimed item from dead runtime must re-attach as Queued on fresh boot"
            );
            assert!(orphan_after.claimed_by_task_id.is_none());
            assert!(orphan_after.claimed_at.is_none());
            let stale_after = observed.iter().find(|i| i.id == stale_inbox_id).unwrap();
            assert_eq!(
                stale_after.status,
                InboxItemStatus::Done,
                "inbox item referencing already-resolved ticket must auto-complete on boot"
            );
            let claimed_stale_after = observed
                .iter()
                .find(|i| i.id == claimed_stale_before.id)
                .unwrap();
            assert_eq!(claimed_stale_after.status, InboxItemStatus::Done);
            assert_eq!(
                claimed_stale_after.claimed_by_task_id, claimed_stale_before.claimed_by_task_id,
                "Complete must preserve old claim attribution"
            );
            assert_eq!(
                claimed_stale_after.claimed_at, claimed_stale_before.claimed_at,
                "Complete must preserve the old claim timestamp"
            );
            let already_done_after = observed
                .iter()
                .find(|i| i.id == already_done_before.id)
                .unwrap();
            assert_eq!(
                serde_json::to_value(already_done_after).unwrap(),
                serde_json::to_value(&already_done_before).unwrap(),
                "denied Complete must leave the entire Done item unchanged"
            );
        }
        for item in &items {
            let persisted = disk_items.iter().find(|it| it.id == item.id).unwrap();
            assert_eq!(
                serde_json::to_value(persisted).unwrap(),
                serde_json::to_value(item).unwrap(),
                "all four live items must match the committed disk snapshot"
            );
        }
        let bytes_before = std::fs::read(&path).unwrap();
        #[cfg(unix)]
        let metadata_before = std::fs::metadata(&path).unwrap();
        let second_fold = rt_boot.rehydrate_runtime_topology(&HashSet::new());
        assert_eq!(second_fold.inbox_requeued_orphan_claims, 0);
        assert_eq!(second_fold.inbox_auto_completed, 0);
        assert_eq!(std::fs::read(&path).unwrap(), bytes_before);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let after = std::fs::metadata(&path).unwrap();
            assert_eq!(
                (after.dev(), after.ino()),
                (metadata_before.dev(), metadata_before.ino()),
                "second fold must not rewrite the inbox"
            );
        }
        let second_items = rt_boot.list_inbox_items(Some(&explicit_key), None, true);
        assert_eq!(
            serde_json::to_value(&second_items).unwrap(),
            serde_json::to_value(&items).unwrap()
        );
        println!(
            "BUG0103 topology restart Release={} Complete={} four live/disk items agree; second fold Release={} Complete={} bytes/dev/inode unchanged",
            topo.inbox_requeued_orphan_claims,
            topo.inbox_auto_completed,
            second_fold.inbox_requeued_orphan_claims,
            second_fold.inbox_auto_completed
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
