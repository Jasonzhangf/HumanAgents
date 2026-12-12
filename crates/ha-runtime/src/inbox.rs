//! Single owner for the persisted Agent Priority Inbox (`<data_root>/agent-inbox.json`).
//! Decouples event notification/queueing from model execution: background monitors, escalations,
//! and post-task memory hooks enqueue prioritized items here instead of mechanically firing
//! concurrent `create_task` calls. Agents see all queued items sorted by priority (`P0`..`P3`)
//! and autonomously decide which items to `claim` (individually or in a batch).

use crate::KernelRuntime;
use ha_types::{AgentInboxItem, InboxCategory, InboxItemStatus, InboxPriority, KernelError};
use serde_json::json;
use std::path::Path;

const AGENT_INBOX_FILE: &str = "agent-inbox.json";
const MAX_STORED_INBOX_ITEMS: usize = 500;

#[derive(Debug, Clone)]
pub struct InboxEnqueueInput {
    pub target_agent_key: String,
    pub project_id: Option<String>,
    pub category: InboxCategory,
    pub priority: InboxPriority,
    pub title: String,
    pub summary: String,
    pub source: String,
    pub dedupe_key: Option<String>,
    pub ref_task_id: Option<String>,
    pub ref_ticket_id: Option<String>,
}

pub(crate) fn load_agent_inbox(data_root: &Path) -> Vec<AgentInboxItem> {
    let path = data_root.join(AGENT_INBOX_FILE);
    match ha_store::read_json_document::<Vec<AgentInboxItem>>(&path) {
        Ok(Some(items)) => items,
        Ok(None) => Vec::new(),
        Err(err) => {
            eprintln!("[ha-runtime] failed to load agent inbox {}: {err}", path.display());
            Vec::new()
        }
    }
}

pub(crate) fn save_agent_inbox(data_root: &Path, items: &[AgentInboxItem]) {
    let path = data_root.join(AGENT_INBOX_FILE);
    if let Err(err) = ha_store::write_json_document(&path, items) {
        eprintln!("[ha-runtime] failed to persist agent inbox {}: {err}", path.display());
    }
}

use ha_operators::inbox_op::sort_inbox_items;

impl KernelRuntime {
    /// Enqueues a prioritized item into `target_agent_key`'s persistent task bar.
    /// Deduplicates by `dedupe_key` against any active (`Queued` | `Claimed`) item so repeated
    /// watchdog/approval/memory signals update in place rather than flooding the inbox.
    pub fn enqueue_inbox_item(&self, input: InboxEnqueueInput) -> (AgentInboxItem, bool) {
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let target = input.target_agent_key.trim().to_string();
        let dedupe = input
            .dedupe_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        let (item, created_new, snapshot) = {
            let mut st = self.write_state();
            if let Some(existing) = dedupe.as_deref().and_then(|dk| {
                st.agent_inbox.iter_mut().find(|it| {
                    it.target_agent_key == target
                        && it.dedupe_key.as_deref() == Some(dk)
                        && ha_operators::fsm::is_inbox_active(it.status)
                })
            }) {
                existing.title = input.title;
                existing.summary = input.summary;
                if input.priority.rank() < existing.priority.rank() {
                    existing.priority = input.priority;
                }
                existing.updated_at = now;
                let cloned = existing.clone();
                let snap = st.agent_inbox.clone();
                (cloned, false, snap)
            } else {
                let id = format!("ibx-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
                let item = AgentInboxItem {
                    id,
                    target_agent_key: target.clone(),
                    project_id: input.project_id,
                    category: input.category,
                    priority: input.priority,
                    title: input.title,
                    summary: input.summary,
                    source: input.source,
                    dedupe_key: dedupe,
                    ref_task_id: input.ref_task_id,
                    ref_ticket_id: input.ref_ticket_id,
                    status: InboxItemStatus::Queued,
                    claimed_by_task_id: None,
                    claimed_at: None,
                    created_at: now.clone(),
                    updated_at: now,
                };
                st.agent_inbox.push(item.clone());
                Self::trim_terminal_inbox_items(&mut st.agent_inbox);
                let snap = st.agent_inbox.clone();
                (item, true, snap)
            }
        };

        save_agent_inbox(&self.config.data_root, &snapshot);
        self.broadcast_update(
            "inbox.updated",
            json!({
                "agentKey": item.target_agent_key,
                "itemId": item.id,
                "category": item.category,
                "priority": item.priority,
                "status": item.status,
                "created": created_new,
            }),
        );
        (item, created_new)
    }

    fn trim_terminal_inbox_items(items: &mut Vec<AgentInboxItem>) {
        if items.len() <= MAX_STORED_INBOX_ITEMS {
            return;
        }
        let excess = items.len() - MAX_STORED_INBOX_ITEMS;
        let mut removed = 0usize;
        items.retain(|it| {
            if removed < excess && ha_operators::fsm::is_inbox_terminal(it.status) {
                removed += 1;
                false
            } else {
                true
            }
        });
    }

    /// Lists inbox items sorted by `(status, priority P0..P3, category, created_at)`.
    pub fn list_inbox_items(
        &self,
        agent_key: Option<&str>,
        category: Option<InboxCategory>,
        include_done: bool,
    ) -> Vec<AgentInboxItem> {
        let mut out: Vec<AgentInboxItem> = {
            let st = self.read_state();
            st.agent_inbox
                .iter()
                .filter(|it| {
                    agent_key
                        .map(|ak| it.target_agent_key == ak)
                        .unwrap_or(true)
                        && category.map(|c| it.category == c).unwrap_or(true)
                        && (include_done
                            || matches!(
                                it.status,
                                InboxItemStatus::Queued | InboxItemStatus::Claimed
                            ))
                })
                .cloned()
                .collect()
        };
        sort_inbox_items(&mut out);
        out
    }

    /// Claims one or more `Queued` inbox items on behalf of `agent_key` / `claimed_by_task_id`.
    /// Unclaimed items remain untouched in `Queued` status in the agent's task bar.
    /// Lifecycle bridge (zero broken circuit):
    /// - If a claimed item references a deferred `TaskStatus::Created` task (`ref_task_id`),
    ///   claiming it transitions that task `Created -> Queued -> Running` via `enqueue()`.
    /// - If a claimed item references an `Open` Ticket (`ref_ticket_id`), claiming it marks
    ///   the Ticket `Triaged` (acknowledging ownership without prematurely faking `InProgress`).
    pub fn claim_inbox_items(
        self: &std::sync::Arc<Self>,
        agent_key: Option<&str>,
        ids: &[String],
        claimed_by_task_id: Option<&str>,
    ) -> Result<Vec<AgentInboxItem>, KernelError> {
        let wanted: std::collections::HashSet<&str> = ids
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        if wanted.is_empty() {
            return Err(KernelError::Invalid("inbox ids must not be empty".into()));
        }
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let (claimed, snapshot) = {
            let mut st = self.write_state();
            let mut claimed = Vec::new();
            for it in &mut st.agent_inbox {
                if !wanted.contains(it.id.as_str()) {
                    continue;
                }
                if let Some(ak) = agent_key {
                    if it.target_agent_key != ak {
                        continue;
                    }
                }
                if let Ok(next_st) = ha_operators::fsm::evaluate_inbox_transition(
                    it.status,
                    ha_operators::fsm::InboxOp::Claim,
                ) {
                    it.status = next_st;
                    it.claimed_by_task_id = claimed_by_task_id.map(ToString::to_string);
                    it.claimed_at = Some(now.clone());
                    it.updated_at = now.clone();
                    claimed.push(it.clone());
                } else if it.status == InboxItemStatus::Claimed {
                    claimed.push(it.clone());
                }
            }
            (claimed, st.agent_inbox.clone())
        };
        if claimed.is_empty() {
            return Err(KernelError::Invalid(
                "未找到可认领（queued）的待办项".into(),
            ));
        }
        save_agent_inbox(&self.config.data_root, &snapshot);

        // Bridge 1: Enqueue any referenced `TaskStatus::Created` tasks (batch enqueue then drain once).
        let mut enqueued_any = false;
        for it in &claimed {
            if let Some(ref tid) = it.ref_task_id {
                let is_created = {
                    let st = self.read_state();
                    st.tasks.get(tid).map_or(false, |t| {
                        !t.archived
                            && t.stage != Some(ha_types::TaskStage::Closed)
                            && t.status == ha_types::TaskStatus::Created
                    })
                };
                if is_created && self.enqueue_without_drain(tid).unwrap_or(false) {
                    enqueued_any = true;
                }
            }
            // Bridge 2: Mark referenced `Open` Ticket as `Triaged` on claim.
            if let Some(ref tkt_id) = it.ref_ticket_id {
                let is_open = self
                    .list_structured_tickets(None)
                    .into_iter()
                    .any(|t| t.ticket_id == *tkt_id && t.status == ha_types::TicketStatus::Open);
                if is_open {
                    let actor = agent_key.unwrap_or(it.target_agent_key.as_str());
                    let _ = self.update_structured_ticket(
                        tkt_id,
                        actor,
                        Some(ha_types::TicketStatus::Triaged),
                        None,
                        Some("Agent 已从优先级任务栏认领（inbox.claim）"),
                    );
                }
            }
        }
        if enqueued_any {
            self.drain_queue();
        }

        self.broadcast_update(
            "inbox.updated",
            json!({
                "action": "claimed",
                "ids": claimed.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            }),
        );
        Ok(claimed)
    }

    /// Automatically closes any `Queued` or `Claimed` inbox items linked to a completed Task
    /// or terminal Ticket so no stale/orphaned items remain in an agent's task bar.
    pub fn complete_inbox_items_by_ref(
        &self,
        ref_task_id: Option<&str>,
        ref_ticket_id: Option<&str>,
    ) -> usize {
        if ref_task_id.is_none() && ref_ticket_id.is_none() {
            return 0;
        }
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let (closed_ids, snapshot) = {
            let mut st = self.write_state();
            let mut closed_ids = Vec::new();
            for it in &mut st.agent_inbox {
                if !ha_operators::fsm::is_inbox_active(it.status) {
                    continue;
                }
                let task_match = ref_task_id
                    .map(|tid| {
                        it.ref_task_id.as_deref() == Some(tid)
                            || it.claimed_by_task_id.as_deref() == Some(tid)
                    })
                    .unwrap_or(false);
                let ticket_match = ref_ticket_id
                    .map(|tkt| it.ref_ticket_id.as_deref() == Some(tkt))
                    .unwrap_or(false);
                if task_match || ticket_match {
                    if let Ok(next_st) = ha_operators::fsm::evaluate_inbox_transition(
                        it.status,
                        ha_operators::fsm::InboxOp::Complete,
                    ) {
                        it.status = next_st;
                        it.updated_at = now.clone();
                        closed_ids.push(it.id.clone());
                    }
                }
            }
            if closed_ids.is_empty() {
                return 0;
            }
            (closed_ids, st.agent_inbox.clone())
        };
        save_agent_inbox(&self.config.data_root, &snapshot);
        self.broadcast_update(
            "inbox.updated",
            json!({ "action": "auto_done", "ids": closed_ids }),
        );
        closed_ids.len()
    }

    /// Marks one or more inbox items as `Done` (or `Dismissed` when `dismiss == true`).
    pub fn complete_inbox_items(
        &self,
        ids: &[String],
        dismiss: bool,
    ) -> Result<Vec<AgentInboxItem>, KernelError> {
        let wanted: std::collections::HashSet<&str> = ids
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        if wanted.is_empty() {
            return Err(KernelError::Invalid("inbox ids must not be empty".into()));
        }
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let op = if dismiss {
            ha_operators::fsm::InboxOp::Dismiss
        } else {
            ha_operators::fsm::InboxOp::Complete
        };
        let (updated, snapshot) = {
            let mut st = self.write_state();
            let mut updated = Vec::new();
            for it in &mut st.agent_inbox {
                if wanted.contains(it.id.as_str()) {
                    if let Ok(next_st) =
                        ha_operators::fsm::evaluate_inbox_transition(it.status, op)
                    {
                        it.status = next_st;
                        it.updated_at = now.clone();
                        updated.push(it.clone());
                    }
                }
            }
            (updated, st.agent_inbox.clone())
        };
        save_agent_inbox(&self.config.data_root, &snapshot);
        self.broadcast_update(
            "inbox.updated",
            json!({
                "action": if dismiss { "dismissed" } else { "done" },
                "ids": updated.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            }),
        );
        Ok(updated)
    }

    /// Boot/reconcile sweep via `InboxFSM`: releases any `Claimed` inbox item whose claiming task
    /// is no longer live back to `Queued` so items never become permanent zombies after restarts.
    pub fn reclaim_stale_claimed_inbox_items(&self) -> usize {
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let (reclaimed_ids, snapshot) = {
            let mut st = self.write_state();
            let live_ids: std::collections::HashSet<String> = st
                .tasks
                .values()
                .filter(|t| {
                    !t.archived
                        && t.stage != Some(ha_types::TaskStage::Closed)
                        && matches!(
                            t.status,
                            ha_types::TaskStatus::Running
                                | ha_types::TaskStatus::Queued
                                | ha_types::TaskStatus::Waiting
                                | ha_types::TaskStatus::Blocked
                        )
                })
                .map(|t| t.task_id.clone())
                .chain(st.active.iter().cloned())
                .chain(st.queue.iter().cloned())
                .collect();

            let mut reclaimed_ids = Vec::new();
            for it in &mut st.agent_inbox {
                let claiming_live = it
                    .claimed_by_task_id
                    .as_deref()
                    .map(|tid| live_ids.contains(tid))
                    .unwrap_or(false);
                if ha_operators::fsm::should_reclaim_stale_claimed(it.status, claiming_live) {
                    if let Ok(next_st) = ha_operators::fsm::evaluate_inbox_transition(
                        it.status,
                        ha_operators::fsm::InboxOp::Release,
                    ) {
                        it.status = next_st;
                        it.claimed_by_task_id = None;
                        it.claimed_at = None;
                        it.updated_at = now.clone();
                        reclaimed_ids.push(it.id.clone());
                    }
                }
            }
            if reclaimed_ids.is_empty() {
                return 0;
            }
            (reclaimed_ids, st.agent_inbox.clone())
        };
        save_agent_inbox(&self.config.data_root, &snapshot);
        self.broadcast_update(
            "inbox.updated",
            json!({ "action": "reclaimed_stale", "ids": reclaimed_ids }),
        );
        reclaimed_ids.len()
    }

    /// Atomically drains and acknowledges all `Queued` inbox items targeting `agent_key` at turn
    /// entry via `InboxFSM`, eliminating manual `inbox.list -> inbox.claim -> inbox.complete`
    /// round-trips while preserving deferred-task and ticket-triage lifecycle bridges.
    pub fn drain_and_consume_agent_inbox_for_turn(
        &self,
        agent_key: &str,
        consumer_task_id: Option<&str>,
    ) -> Option<String> {
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let (mut consumed, snapshot) = {
            let mut st = self.write_state();
            let mut consumed = Vec::new();
            for it in &mut st.agent_inbox {
                if it.target_agent_key != agent_key || it.status != InboxItemStatus::Queued {
                    continue;
                }
                if let Ok(next_st) = ha_operators::fsm::evaluate_inbox_transition(
                    it.status,
                    ha_operators::fsm::InboxOp::Complete,
                ) {
                    it.status = next_st;
                    if it.claimed_by_task_id.is_none() {
                        it.claimed_by_task_id = consumer_task_id.map(ToString::to_string);
                    }
                    if it.claimed_at.is_none() {
                        it.claimed_at = Some(now.clone());
                    }
                    it.updated_at = now.clone();
                    consumed.push(it.clone());
                }
            }
            if consumed.is_empty() {
                return None;
            }
            (consumed, st.agent_inbox.clone())
        };
        sort_inbox_items(&mut consumed);
        save_agent_inbox(&self.config.data_root, &snapshot);

        for it in &consumed {
            if let Some(ref tid) = it.ref_task_id {
                if consumer_task_id != Some(tid.as_str()) {
                    let is_created = {
                        let st = self.read_state();
                        st.tasks.get(tid).is_some_and(|t| {
                            !t.archived
                                && t.stage != Some(ha_types::TaskStage::Closed)
                                && t.status == ha_types::TaskStatus::Created
                        })
                    };
                    if is_created {
                        let _ = self.enqueue_without_drain(tid);
                    }
                }
            }
            if let Some(ref tkt_id) = it.ref_ticket_id {
                let is_open = self
                    .list_structured_tickets(None)
                    .into_iter()
                    .any(|t| t.ticket_id == *tkt_id && t.status == ha_types::TicketStatus::Open);
                if is_open {
                    let _ = self.update_structured_ticket(
                        tkt_id,
                        agent_key,
                        Some(ha_types::TicketStatus::Triaged),
                        None,
                        Some("轮次入口自动出队核销（swarm-updates）"),
                    );
                }
            }
        }
        self.broadcast_update(
            "inbox.updated",
            json!({
                "action": "auto_consumed",
                "agentKey": agent_key,
                "ids": consumed.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            }),
        );

        let mut lines = Vec::with_capacity(consumed.len() + 2);
        lines.push(format!(
            "## Swarm 异步回调与通知（共 {} 项 · 已在轮次入口自动出队核销，无需调用 inbox 工具）",
            consumed.len()
        ));
        for it in consumed.iter().take(24) {
            let prio = format!("{:?}", it.priority);
            let snippet: String = it.summary.chars().take(180).collect();
            let mut refs = Vec::new();
            if let Some(ref tid) = it.ref_task_id {
                refs.push(format!("taskId={tid}"));
            }
            if let Some(ref tkt) = it.ref_ticket_id {
                refs.push(format!("ticketId={tkt}"));
            }
            let ref_suffix = if refs.is_empty() {
                String::new()
            } else {
                format!(" ({})", refs.join(", "))
            };
            lines.push(format!(
                "- [{} · {}] {}{} — {}",
                prio,
                it.category.label(),
                it.title,
                ref_suffix,
                snippet.replace('\n', " ")
            ));
        }
        Some(lines.join("\n"))
    }

    /// Formats an agent's current priority-sorted pending task bar (`Queued` items) for read-only
    /// diagnostic previews without mutating state.
    pub fn format_agent_inbox_prompt_section(&self, agent_key: &str) -> Option<String> {
        let items: Vec<AgentInboxItem> = self
            .list_inbox_items(Some(agent_key), None, false)
            .into_iter()
            .filter(|it| it.status == InboxItemStatus::Queued)
            .collect();
        if items.is_empty() {
            return None;
        }
        let mut lines = Vec::with_capacity(items.len() + 2);
        lines.push(format!(
            "## 当前挂起异步事件队列（共 {} 项 · P0 > P1 > P2 > P3）",
            items.len()
        ));
        for it in items.iter().take(20) {
            let prio = format!("{:?}", it.priority);
            let snippet: String = it.summary.chars().take(120).collect();
            lines.push(format!(
                "- [{}] [{} · {}] {} — {}",
                it.id,
                prio,
                it.category.label(),
                it.title,
                snippet.replace('\n', " ")
            ));
        }
        Some(lines.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[test]
    fn inbox_priority_ordering_dedupe_partial_claim_and_restart_persistence() {
        let dir = std::env::temp_dir().join(format!("ha-inbox-{}", uuid::Uuid::new_v4().simple()));
        let make_cfg = || {
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            }))
        };
        let rt = KernelRuntime::new(make_cfg(), true);

        let (w1, new1) = rt.enqueue_inbox_item(InboxEnqueueInput {
            target_agent_key: "proj-a:explicit".into(),
            project_id: Some("proj-a".into()),
            category: InboxCategory::Watchdog,
            priority: InboxPriority::P3,
            title: "看门狗提醒".into(),
            summary: "旧提醒".into(),
            source: "watchdog".into(),
            dedupe_key: Some("wd:1".into()),
            ref_task_id: None,
            ref_ticket_id: None,
        });
        assert!(new1);
        // Same dedupe_key updates in place without duplicating
        let (w1_dup, new1_dup) = rt.enqueue_inbox_item(InboxEnqueueInput {
            target_agent_key: "proj-a:explicit".into(),
            project_id: Some("proj-a".into()),
            category: InboxCategory::Watchdog,
            priority: InboxPriority::P3,
            title: "看门狗提醒".into(),
            summary: "更新后的提醒".into(),
            source: "watchdog".into(),
            dedupe_key: Some("wd:1".into()),
            ref_task_id: None,
            ref_ticket_id: None,
        });
        assert!(!new1_dup);
        assert_eq!(w1.id, w1_dup.id);

        let (m1, _) = rt.enqueue_inbox_item(InboxEnqueueInput {
            target_agent_key: "proj-a:explicit".into(),
            project_id: Some("proj-a".into()),
            category: InboxCategory::Memory,
            priority: InboxPriority::P2,
            title: "记忆整理".into(),
            summary: "大任务结束".into(),
            source: "memory".into(),
            dedupe_key: None,
            ref_task_id: None,
            ref_ticket_id: None,
        });
        let (a1, _) = rt.enqueue_inbox_item(InboxEnqueueInput {
            target_agent_key: "proj-a:explicit".into(),
            project_id: Some("proj-a".into()),
            category: InboxCategory::Approval,
            priority: InboxPriority::P0,
            title: "审批请示".into(),
            summary: "需要裁决".into(),
            source: "escalation".into(),
            dedupe_key: Some("apr:1".into()),
            ref_task_id: None,
            ref_ticket_id: None,
        });
        let (r1, _) = rt.enqueue_inbox_item(InboxEnqueueInput {
            target_agent_key: "proj-a:explicit".into(),
            project_id: Some("proj-a".into()),
            category: InboxCategory::Resource,
            priority: InboxPriority::P0,
            title: "Provider 资源告警".into(),
            summary: "主节点断流".into(),
            source: "monitor".into(),
            dedupe_key: Some("res:1".into()),
            ref_task_id: None,
            ref_ticket_id: None,
        });

        let ordered = rt.list_inbox_items(Some("proj-a:explicit"), None, false);
        assert_eq!(ordered.len(), 4);
        // Resource P0 > Approval P0 > Memory P2 > Watchdog P3
        assert_eq!(ordered[0].id, r1.id);
        assert_eq!(ordered[1].id, a1.id);
        assert_eq!(ordered[2].id, m1.id);
        assert_eq!(ordered[3].id, w1.id);

        // Agent claims ONLY the two P0 items; P2 and P3 stay Queued in the task bar
        let claimed = rt
            .claim_inbox_items(Some("proj-a:explicit"), &[r1.id.clone(), a1.id.clone()], Some("task-1"))
            .unwrap();
        assert_eq!(claimed.len(), 2);
        assert!(claimed.iter().all(|c| c.status == InboxItemStatus::Claimed));

        // Persists across daemon restart
        let rt2 = KernelRuntime::new(make_cfg(), true);
        let after_restart = rt2.list_inbox_items(Some("proj-a:explicit"), None, false);
        assert_eq!(after_restart.len(), 4);
        assert_eq!(
            after_restart
                .iter()
                .filter(|it| it.status == InboxItemStatus::Queued)
                .count(),
            2
        );
        assert_eq!(
            after_restart
                .iter()
                .filter(|it| it.status == InboxItemStatus::Claimed)
                .count(),
            2
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn memory_agent_enforces_single_concurrency_and_skips_small_subagent_tasks() {
        let dir = std::env::temp_dir().join(format!(
            "ha-mem-single-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        // 1) Small subagent child task MUST be skipped (no inbox item, no memory task)
        let small = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "Small worker subtask".into(),
                    directive: "quick edit".into(),
                    project_id: Some("proj-x".into()),
                    parent_task_id: Some("parent-root-1".into()),
                    creator_id: Some("user".into()),
                    subagent_role: Some(ha_types::SubagentRole::Worker),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        assert!(
            rt.activate_memory_agent_for_closed_task(&small.snapshot, "succeeded")
                .is_none(),
            "small subagent child task must not trigger Memory Agent"
        );
        assert!(rt
            .list_inbox_items(Some("proj-x:memory"), Some(InboxCategory::Memory), false)
            .is_empty());

        // 2) First major root task enqueues into Memory inbox and wakes idle Memory Agent (1 task)
        let mut root1 = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "Major feature A".into(),
                    directive: "build feature A".into(),
                    project_id: Some("proj-x".into()),
                    creator_id: Some("user".into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        root1.snapshot.stage = Some(ha_types::TaskStage::Closed);
        root1.snapshot.output = "Major feature A delivered".into();
        let mem_tid1 = rt
            .activate_memory_agent_for_closed_task(&root1.snapshot, "succeeded")
            .expect("idle memory agent should wake for first major task");
        // Keep mem_tid1 actively running in memory
        {
            let mut st = rt.write_state();
            st.active.insert(mem_tid1.clone());
        }

        // 3) Second major root task enqueues into Memory inbox WITHOUT spawning a 2nd concurrent Memory task!
        let mut root2 = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "Major feature B".into(),
                    directive: "build feature B".into(),
                    project_id: Some("proj-x".into()),
                    creator_id: Some("user".into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        root2.snapshot.stage = Some(ha_types::TaskStage::Closed);
        root2.snapshot.output = "Major feature B delivered".into();
        assert!(
            rt.activate_memory_agent_for_closed_task(&root2.snapshot, "succeeded")
                .is_none(),
            "busy memory agent must enforce single concurrency and queue item instead of spawning 2nd task"
        );
        let mem_inbox =
            rt.list_inbox_items(Some("proj-x:memory"), Some(InboxCategory::Memory), false);
        assert_eq!(
            mem_inbox.len(),
            2,
            "memory agent inbox must hold both queued major tasks for batch/sequential claim"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn ticket_inbox_claim_to_task_dag_and_close_full_lifecycle() {
        let dir = std::env::temp_dir().join(format!(
            "ha-lifecycle-bridge-{}",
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

        let (proj_id, tkt_id, task_id, inbox_id) = {
            let rt = KernelRuntime::new(make_cfg(), true);
            let ws = rt.create_workspace("demo", &proj_dir.display().to_string());
            let proj_id = ws.projects[0].id.clone();
            let implicit_key = format!("{proj_id}:implicit");

            // 1) Create persistent Ticket (Open) without auto-running
            let tkt = rt
                .create_structured_ticket_with_wakeup_opt(
                    &proj_id,
                    "feature",
                    "Deferred claimable feature",
                    "Only runs after agent claims it",
                    Some(&format!("{proj_id}:explicit")),
                    "user",
                    None,
                    &[],
                    None,
                    true,
                )
                .unwrap();
            assert_eq!(tkt.status, ha_types::TicketStatus::Open);

            // 2) Create deferred Task in `TaskStatus::Created` (auto_dispatch = false)
            let created = rt
                .create_task(
                    crate::TaskCreateInput {
                        title: "Deferred exec task".into(),
                        directive: "run after claim".into(),
                        project_id: Some(proj_id.clone()),
                        ticket_id: Some(tkt.ticket_id.clone()),
                        initial_owner: Some(implicit_key.clone()),
                        agent_key: Some(implicit_key.clone()),
                        ..Default::default()
                    },
                    false,
                    crate::CreateTrustLevel::Internal,
                )
                .unwrap();
            assert_eq!(created.snapshot.status, ha_types::TaskStatus::Created);

            // 3) Enqueue into agent's Priority Inbox
            let (ibx, _) = rt.enqueue_inbox_item(InboxEnqueueInput {
                target_agent_key: implicit_key,
                project_id: Some(proj_id.clone()),
                category: InboxCategory::Task,
                priority: InboxPriority::P1,
                title: "Deferred exec task".into(),
                summary: "waiting for claim".into(),
                source: "explicit".into(),
                dedupe_key: Some(format!("task:{}", created.snapshot.task_id)),
                ref_task_id: Some(created.snapshot.task_id.clone()),
                ref_ticket_id: Some(tkt.ticket_id.clone()),
            });
            (proj_id, tkt.ticket_id, created.snapshot.task_id, ibx.id)
        };

        // 4) Restart daemon BEFORE claim: unclaimed `Created` task MUST stay `Created` (NOT started!)
        let rt2 = KernelRuntime::new(make_cfg(), false);
        assert_eq!(
            rt2.get_task(&task_id).unwrap().snapshot.status,
            ha_types::TaskStatus::Created,
            "unclaimed Created task must NOT auto-start on restart"
        );

        // 5) Agent claims the inbox item -> Ticket transitions Open -> Triaged AND Task enqueues!
        let implicit_key = format!("{proj_id}:implicit");
        let claimed = rt2
            .claim_inbox_items(Some(&implicit_key), &[inbox_id.clone()], None)
            .unwrap();
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].status, InboxItemStatus::Claimed);

        let tkt_after_claim = rt2
            .list_structured_tickets(Some(&proj_id))
            .into_iter()
            .find(|t| t.ticket_id == tkt_id)
            .unwrap();
        assert_eq!(
            tkt_after_claim.status,
            ha_types::TicketStatus::Triaged,
            "claiming inbox item must transition Open ticket to Triaged"
        );
        let task_after_claim = rt2.get_task(&task_id).unwrap().snapshot.status;
        assert_ne!(
            task_after_claim,
            ha_types::TaskStatus::Created,
            "claiming inbox item must enqueue deferred Created task"
        );

        // Wait briefly for the fake-provider task to finish before resolving its last active Ticket
        // (Active-Ticket Conservation Law forbids resolving the last active Ticket while its Task is live).
        for _ in 0..40 {
            let st = rt2.get_task(&task_id).unwrap().snapshot.status;
            if st.is_terminal() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }

        // 6) Resolving the Ticket automatically marks the linked inbox item Done (zero orphan!)
        let _ = rt2
            .resolve_or_reject_ticket(&tkt_id, &implicit_key, false, "done")
            .unwrap();
        let active_inbox = rt2.list_inbox_items(Some(&implicit_key), None, false);
        assert!(
            active_inbox.is_empty(),
            "resolving ticket must auto-complete linked inbox items: {active_inbox:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
