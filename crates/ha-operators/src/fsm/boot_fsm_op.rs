//! Pure FSM Boot-Recovery Operator (`ha_operators::fsm::boot_fsm_op`).
//! Boot and live queueing use the same task admission plan.

use super::task_fsm_op::{
    automatic_wake_op, effective_runtime_slot, AutomaticWake,
};
#[cfg(test)]
use super::task_fsm_op::{evaluate_task_transition, TaskOp, TaskOpContext};
use crate::table_rows::select;
#[cfg(test)]
use ha_types::{TaskStage, TicketStatus, DEFAULT_CEO_AGENT_KEY};
use ha_types::{
    canonical_project_id, ConsoleAgentRole, InboxCategory, TaskCategory, TaskSnapshot,
    TaskStatus, TicketRecord,
};
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootResumeTask {
    pub task_id: String,
    pub holder: String,
    pub creator_id: Option<String>,
    pub prev_status: TaskStatus,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HolderWakeupItem {
    pub project_id: Option<String>,
    pub category: InboxCategory,
    pub dedupe_key: String,
    pub inbox_title: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootWakeHolder {
    pub holder: String,
    pub project_id: Option<String>,
    pub items: Vec<HolderWakeupItem>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct BootRecoveryPlan {
    pub resume_tasks: Vec<BootResumeTask>,
    pub wake_holders: Vec<BootWakeHolder>,
}

struct Pauses<'a> {
    projects: &'a HashSet<String>,
    agents: &'a HashSet<String>,
}

impl Pauses<'_> {
    fn contains(&self, agent: Option<&str>, project: Option<&str>) -> bool {
        agent.is_some_and(|key| self.agents.contains(key))
            || project.is_some_and(|pid| self.projects.contains(pid)
                || self.projects.contains(canonical_project_id(pid)))
    }

    fn task(&self, s: &TaskSnapshot) -> bool {
        self.contains(s.agent_key.as_deref(), s.project_id.as_deref())
    }
}

const BOOT_RESUME: &[(fn(&TaskSnapshot, &str, bool) -> bool, fn(&TaskSnapshot, &str) -> BootResumeTask)] = &[
    (|s, holder, unfinished| !s.is_design_member()
        && s.task_category != TaskCategory::MemoryAudit
        && ConsoleAgentRole::from_agent_key(holder) != ConsoleAgentRole::Memory
        && (unfinished || s.parent_task_id.is_some() || s.subagent_role.is_some()
            || !matches!(s.agent_key.as_deref().map(ConsoleAgentRole::from_agent_key),
                Some(ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit))),
     |s, holder| BootResumeTask {
        task_id: s.task_id.clone(), holder: holder.to_owned(), creator_id: s.creator_id.clone(),
        prev_status: s.status, title: s.title.clone(),
     }),
];

/// Computes the deterministic, idempotent SESE Boot Recovery Plan backed by `TaskOp::Enqueue`:
/// - Strictly RUNNING-ONLY continuation: ONLY tasks whose persisted pre-restart FSM state was
///   `TaskLifecycleState::Running` (and not paused, `MemoryAudit`, `DesignMember`, or idle shared
///   main session without unfinished inbound turn) resume in-place from their persisted state.
/// - NEVER wakes un-dispatched `Open`/`Triaged`/`InProgress` tickets, `Created`/`Queued` tasks,
///   `Stopped` tasks, `ReadyForReview` tasks, or `Blocked` tasks when nothing was running.
pub fn resolve_boot_recovery_plan(
    tasks: &[TaskSnapshot],
    _tickets: &[TicketRecord],
    shared_main_with_unfinished_turn: &HashSet<String>,
    paused_projects: &HashSet<String>,
    paused_agents: &HashSet<String>,
) -> BootRecoveryPlan {
    let pauses = Pauses { projects: paused_projects, agents: paused_agents };
    let resume_tasks = tasks.iter().filter_map(|snap| {
        let holder = effective_runtime_slot(snap);
        automatic_wake_op(snap, AutomaticWake::Boot, pauses.task(snap) || paused_agents.contains(holder))?;
        let unfinished = shared_main_with_unfinished_turn.contains(&snap.task_id);
        let rule = select(BOOT_RESUME, |r| r.0(snap, holder, unfinished))?;
        Some(rule.1(snap, holder))
    }).collect();

    BootRecoveryPlan {
        resume_tasks,
        wake_holders: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsm::{enabled_task_operations, is_task_op_enabled};
    use ha_types::PendingApproval;

    fn mk_task(id: &str, agent_key: &str, status: TaskStatus) -> TaskSnapshot {
        let mut s: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": id,
            "title": id,
            "directive": "do work",
            "projectId": "proj-a",
            "creatorId": "user",
            "currentOwner": agent_key,
            "agentKey": agent_key,
            "ownerEpoch": 1,
            "stage": "executing",
            "status": status,
            "createdAt": "2026-12-09T00:00:00Z",
            "updatedAt": "2026-12-09T00:00:00Z"
        }))
        .unwrap();
        s.status = status;
        s.stage = Some(TaskStage::Executing);
        s
    }

    fn mk_ticket(id: &str, status: TicketStatus, assignee: &str, linked: Option<&str>) -> TicketRecord {
        TicketRecord {
            ticket_id: id.into(),
            parent_ticket_id: None,
            project_id: "proj-a".into(),
            kind: "bug".into(),
            title: format!("Ticket {id}"),
            description: "desc".into(),
            status,
            assignee_agent_key: assignee.into(),
            from_agent_key: DEFAULT_CEO_AGENT_KEY.into(),
            from_project_id: None,
            from_task_id: None,
            linked_task_id: linked.map(ToString::to_string),
            remote_origin: None,
            bug_ids: vec![],
            review_receipts: vec![],
            summary: None,
            resolution: None,
            remote_delivery_outcome: None,
            remote_report_idempotency_key: None,
            remote_report_summary: None,
            remote_delivery_proof: None,
            created_at: "2026-12-09T00:00:00Z".into(),
            updated_at: "2026-12-09T00:00:00Z".into(),
        }
    }

    #[test]
    fn fsm_enqueue_ask_user_and_accept_human_reply_enforce_single_source_guards() {
        let mut t = mk_task("t1", "proj-a:implicit", TaskStatus::Queued);
        assert!(evaluate_task_transition(&t, TaskOp::Enqueue, &TaskOpContext::default()).is_ok());
        assert!(evaluate_task_transition(
            &t,
            TaskOp::Enqueue,
            &TaskOpContext {
                is_paused: true,
                ..Default::default()
            }
        )
        .is_err());

        // Implicit cannot call AskUser; Explicit CAN call AskUser on business tasks
        assert!(evaluate_task_transition(
            &t,
            TaskOp::AskUser,
            &TaskOpContext {
                caller_role: Some(ConsoleAgentRole::Implicit),
                ..Default::default()
            }
        )
        .is_err());
        assert!(evaluate_task_transition(
            &t,
            TaskOp::AskUser,
            &TaskOpContext {
                caller_role: Some(ConsoleAgentRole::Explicit),
                ..Default::default()
            }
        )
        .is_ok());

        // Internal Blocked (`requires_human == false`) does NOT enable AcceptHumanReply
        t.status = TaskStatus::Blocked;
        t.pending_approval = Some(PendingApproval {
            approval_id: "ap-int".into(),
            kind: ha_types::ApprovalKind::Feedback,
            reason: "internal".into(),
            requested_by: "proj-a:implicit".into(),
            created_at: "2026-12-09T00:00:00Z".into(),
            blocked_capability: None,
            requires_human: false,
            current_approver: DEFAULT_CEO_AGENT_KEY.into(),
            origin_initiator: "proj-a:explicit".into(),
            escalation_chain: vec![],
        });
        assert!(!is_task_op_enabled(
            &enabled_task_operations(&t, &TaskOpContext::default()),
            TaskOp::AcceptHumanReply
        ));

        // Human Blocked (`requires_human == true`) enables AcceptHumanReply and blocks Enqueue
        t.pending_approval.as_mut().unwrap().requires_human = true;
        t.pending_approval.as_mut().unwrap().current_approver = "human".into();
        assert!(is_task_op_enabled(
            &enabled_task_operations(&t, &TaskOpContext::default()),
            TaskOp::AcceptHumanReply
        ));
        assert!(evaluate_task_transition(&t, TaskOp::Enqueue, &TaskOpContext::default()).is_err());
    }

    #[test]
    fn no_running_tasks_before_restart_wakes_nothing_on_boot() {
        let stopped = mk_task("stopped", "proj-a:implicit", TaskStatus::Stopped);
        let queued_unstarted = mk_task("queued", "proj-a:implicit", TaskStatus::Queued);
        let created_unclaimed = mk_task("created", "proj-a:implicit", TaskStatus::Created);
        let mut ready_child = mk_task("ready", "proj-a:implicit", TaskStatus::ReadyForReview);
        ready_child.creator_id = Some("proj-a:explicit".into());
        let mut internal_ap = mk_task("blocked-int", "proj-a:implicit", TaskStatus::Blocked);
        internal_ap.pending_approval = Some(PendingApproval {
            approval_id: "ap-2".into(),
            kind: ha_types::ApprovalKind::Feedback,
            reason: "check arch".into(),
            requested_by: "proj-a:explicit".into(),
            created_at: "2026-12-09T00:00:00Z".into(),
            blocked_capability: None,
            requires_human: false,
            current_approver: DEFAULT_CEO_AGENT_KEY.into(),
            origin_initiator: "proj-a:explicit".into(),
            escalation_chain: vec![],
        });
        let tickets = [
            mk_ticket("work", TicketStatus::InProgress, "proj-a:implicit", Some("stopped")),
            mk_ticket("open-1", TicketStatus::Open, "proj-a:explicit", None),
            mk_ticket("triaged-2", TicketStatus::Triaged, "proj-a:explicit", None),
        ];
        let plan = resolve_boot_recovery_plan(
            &[stopped, queued_unstarted, created_unclaimed, ready_child, internal_ap],
            &tickets,
            &HashSet::new(),
            &HashSet::new(),
            &HashSet::new(),
        );
        assert!(plan.resume_tasks.is_empty(), "non-running tasks must not wake on boot: {:?}", plan.resume_tasks);
        assert!(plan.wake_holders.is_empty(), "open/un-dispatched tickets or non-running states must not wake on boot");
    }

    #[test]
    fn running_tasks_resume_on_boot_while_idle_tickets_memory_and_design_stay_silent() {
        let mut running_impl = mk_task("t-running", "proj-a:implicit", TaskStatus::Running);
        running_impl.creator_id = Some("proj-a:explicit".into());

        let running_shared_unfinished = mk_task("t-shared-unfinished", "proj-a:explicit", TaskStatus::Running);
        let running_shared_idle = mk_task("t-shared-idle", "proj-a:explicit", TaskStatus::Running);

        let mut mem_task = mk_task("t-mem", "proj-a:memory", TaskStatus::Running);
        mem_task.task_category = TaskCategory::MemoryAudit;

        let mut design_task = mk_task("t-design", "design:d1:a1", TaskStatus::Running);
        design_task.task_category = TaskCategory::DesignMember;

        let mut paused_running = mk_task("t-paused", "proj-b:implicit", TaskStatus::Running);
        paused_running.project_id = Some("proj-b".into());
        let paused_projects = HashSet::from(["proj-b".to_string()]);
        let open_tkt = mk_ticket("tkt-1", TicketStatus::Open, "proj-a:explicit", None);

        let plan = resolve_boot_recovery_plan(
            &[
                running_impl,
                running_shared_unfinished,
                running_shared_idle,
                mem_task,
                design_task,
                paused_running,
            ],
            &[open_tkt],
            &HashSet::from(["t-shared-unfinished".to_string()]),
            &paused_projects,
            &HashSet::new(),
        );

        let resumed_ids: Vec<&str> = plan.resume_tasks.iter().map(|r| r.task_id.as_str()).collect();
        assert_eq!(resumed_ids, vec!["t-running", "t-shared-unfinished"]);
        assert!(plan.wake_holders.is_empty());
    }
}
