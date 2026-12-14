//! Pure FSM Boot-Recovery Operator (`ha_operators::fsm::boot_fsm_op`).
//! Boot and live queueing use the same task admission plan.

use super::task_fsm_op::{
    automatic_wake_op, classify_task_lifecycle_state, effective_runtime_slot,
    AutomaticWake, TaskLifecycleState,
};
#[cfg(test)]
use super::task_fsm_op::{evaluate_task_transition, TaskOp, TaskOpContext};
use crate::table_rows::{matching, ordered, select};
#[cfg(test)]
use ha_types::TaskStage;
use ha_types::{
    canonical_project_id, default_explicit_agent_for_project,
    is_design_agent_key, ConsoleAgentRole, InboxCategory, TaskCategory, TaskSnapshot,
    TaskStatus, TicketRecord, TicketStatus, DEFAULT_CEO_AGENT_KEY,
};
use std::collections::{BTreeMap, HashMap, HashSet};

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

const ACTIVE_TICKETS: &[TicketStatus] = &[
    TicketStatus::Open, TicketStatus::Triaged, TicketStatus::InProgress,
];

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

type TicketRecipient = fn(&str, Option<&str>) -> String;
const TICKET_RECEIVERS: &[(fn(&str, Option<&str>) -> bool, TicketRecipient)] = &[
    (|key, _| !key.is_empty() && !key.eq_ignore_ascii_case("user"), |key, _| key.to_owned()),
    (|_, pid| pid.is_some(), |_, pid| default_explicit_agent_for_project(pid.expect("project"))),
    (|_, _| true, |_, _| DEFAULT_CEO_AGENT_KEY.to_owned()),
];

const TICKET_WAKE: &[(fn(bool, Option<TaskLifecycleState>) -> bool, fn(&TicketRecord) -> HolderWakeupItem)] = &[
    (|resumed, state| !resumed && !matches!(state, Some(TaskLifecycleState::Waiting
        | TaskLifecycleState::Blocked | TaskLifecycleState::ReadyForReview | TaskLifecycleState::Created)),
     |t| HolderWakeupItem {
        project_id: (!t.project_id.trim().is_empty()).then(|| t.project_id.clone()),
        category: InboxCategory::Task,
        dedupe_key: format!("ticket:{}", t.ticket_id),
        inbox_title: format!("重启恢复未结案 Ticket：{}（{}）", t.title, t.ticket_id),
        summary: format!(
            "未结案 Ticket「{}」（{}，状态 {:?}）在重启后仍由你持有，请继续推进直至结案。",
            t.title, t.ticket_id, t.status
        ),
     }),
];

struct TaskNotice {
    queue: usize,
    state: TaskLifecycleState,
    recipient: fn(&TaskSnapshot) -> Option<&str>,
    accepts: fn(&TaskSnapshot, &str) -> bool,
    item: fn(&TaskSnapshot) -> HolderWakeupItem,
}

const TASK_NOTICES: &[TaskNotice] = &[
    TaskNotice {
        queue: 0,
        state: TaskLifecycleState::ReadyForReview,
        recipient: |s| s.creator_id.as_deref(),
        accepts: |s, key| !s.is_design_member() && !key.is_empty() && !key.eq_ignore_ascii_case("user"),
        item: |s| HolderWakeupItem {
            project_id: s.project_id.clone(),
            category: InboxCategory::Approval,
            dedupe_key: format!("review:{}", s.task_id),
            inbox_title: format!("待验收收口子任务：{}", s.title),
            summary: format!("子任务「{}」（{}）处于 ReadyForReview，请复核证据并调用 task.close 收口。", s.title, s.task_id),
        },
    },
    TaskNotice {
        queue: 1,
        state: TaskLifecycleState::Blocked,
        recipient: |s| Some(&s.pending_approval.as_ref()?.current_approver),
        accepts: |s, key| s.pending_approval.as_ref().is_some_and(|ap| !ap.requires_human)
            && !key.is_empty() && !key.eq_ignore_ascii_case("human"),
        item: |s| HolderWakeupItem {
            project_id: s.project_id.clone(),
            category: InboxCategory::Approval,
            dedupe_key: format!("approval:{}", s.task_id),
            inbox_title: format!("待处理内部审批：{}", s.title),
            summary: format!("任务「{}」（{}）正等待你处理内部审批（{}）。",
                s.title, s.task_id, s.pending_approval.as_ref().expect("internal approval").reason),
        },
    },
];

type Deliver = fn(&mut Vec<HolderWakeupItem>, HolderWakeupItem);
const HOLDER_DELIVERY: &[(fn(&str, bool) -> bool, Deliver)] = &[
    (|holder, paused| !paused && !is_design_agent_key(holder)
        && ConsoleAgentRole::from_agent_key(holder) != ConsoleAgentRole::Memory, Vec::push),
];

/// Computes the deterministic, idempotent SESE Boot Recovery Plan backed by `TaskOp::Enqueue`:
/// - Every active non-paused business task (`Queued` | `Running`, or `active_lease`,
///   or `Stopped` linked to an unclosed Ticket) resumes in-place.
/// - Every unclosed Ticket (`Open` | `Triaged` | `InProgress`) without an already-resumed active
///   linked task wakes its holder (`assignee_agent_key`, fallback `<proj>:explicit` / CEO).
/// - Every `ReadyForReview` child task wakes its agent `creator_id`.
/// - Every `Blocked` internal-approval task (`!requires_human`) wakes `pending_approval.current_approver`.
/// - Guarantees at most ONE merged wakeup per `holder` agent, NEVER wakes paused projects/agents,
///   NEVER auto-starts unclaimed `Created` tasks, NEVER wakes `Waiting`/`Blocked(requires_human=true)`,
///   NEVER wakes `DesignMember`, and NEVER auto-wakes background `Memory` tasks on boot.
pub fn resolve_boot_recovery_plan(
    tasks: &[TaskSnapshot],
    tickets: &[TicketRecord],
    shared_main_with_unfinished_turn: &HashSet<String>,
    paused_projects: &HashSet<String>,
    paused_agents: &HashSet<String>,
) -> BootRecoveryPlan {
    let task_by_id: HashMap<&str, &TaskSnapshot> =
        tasks.iter().map(|t| (t.task_id.as_str(), t)).collect();
    let pauses = Pauses { projects: paused_projects, agents: paused_agents };
    let active_tickets: Vec<_> = matching(tickets, |t| {
        select(ACTIVE_TICKETS, |status| *status == t.status).is_some()
    }).collect();
    let linked_ids: HashSet<_> = active_tickets.iter()
        .filter_map(|t| t.linked_task_id.as_deref().map(str::trim))
        .collect();
    let mut resumed_ids = HashSet::new();
    let resume_tasks = tasks.iter().filter_map(|snap| {
        let holder = effective_runtime_slot(snap);
        let wake = AutomaticWake::Boot {
            linked: linked_ids.contains(snap.task_id.as_str()),
            has_lease: snap.active_lease.is_some(),
        };
        automatic_wake_op(snap, wake, pauses.task(snap) || paused_agents.contains(holder))?;
        let unfinished = shared_main_with_unfinished_turn.contains(&snap.task_id);
        let rule = select(BOOT_RESUME, |r| r.0(snap, holder, unfinished))?;
        resumed_ids.insert(snap.task_id.clone()).then(|| rule.1(snap, holder))
    }).collect();

    let tickets = active_tickets.iter().filter_map(|t| {
        let linked = t.linked_task_id.as_deref().map(str::trim).filter(|id| !id.is_empty());
        let resumed = linked.is_some_and(|id| resumed_ids.contains(id));
        let state = linked.and_then(|id| task_by_id.get(id)).map(|s| classify_task_lifecycle_state(s));
        let rule = select(TICKET_WAKE, |r| r.0(resumed, state))?;
        let item = rule.1(t);
        let key = t.assignee_agent_key.trim();
        let pid = item.project_id.as_deref();
        let receiver = ordered(TICKET_RECEIVERS, |r| r.0(key, pid))?;
        Some((receiver.1(key, pid), item))
    });

    // Keep ticket, review, approval order within each holder's inbox.
    let mut notices = [Vec::new(), Vec::new()];
    for (notice, holder, item) in tasks.iter().filter_map(|s| {
        let state = classify_task_lifecycle_state(s);
        let rule = select(TASK_NOTICES, |r| r.state == state && !pauses.task(s)
            && (r.recipient)(s).is_some_and(|key| (r.accepts)(s, key.trim())))?;
        Some((rule, (rule.recipient)(s)?.trim().to_owned(), (rule.item)(s)))
    }) {
        notices[notice.queue].push((holder, item));
    }

    let mut holder_items: BTreeMap<String, (Option<String>, Vec<HolderWakeupItem>)> = BTreeMap::new();
    let mut seen = HashSet::new();
    for (holder, item) in tickets.chain(notices.into_iter().flatten()) {
        let paused = pauses.contains(Some(&holder), item.project_id.as_deref());
        if let Some(deliver) = select(HOLDER_DELIVERY, |r| r.0(&holder, paused)) {
            let entry = holder_items.entry(holder.clone()).or_default();
            entry.0 = entry.0.take().or_else(|| item.project_id.clone());
            if seen.insert((holder, item.dedupe_key.clone())) {
                deliver.1(&mut entry.1, item);
            }
        }
    }

    let wake_holders = holder_items
        .into_iter()
        .map(|(holder, (project_id, items))| BootWakeHolder {
            holder,
            project_id,
            items,
        })
        .collect();

    BootRecoveryPlan {
        resume_tasks,
        wake_holders,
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
    fn linked_ticket_recovers_stopped_work_but_cannot_bypass_shared_turn_anchor() {
        let stopped = mk_task("stopped", "proj-a:implicit", TaskStatus::Stopped);
        let shared = mk_task("shared", "proj-a:explicit", TaskStatus::Running);
        let tickets = [
            mk_ticket("work", TicketStatus::InProgress, "proj-a:implicit", Some("stopped")),
            mk_ticket("chat", TicketStatus::Open, "proj-a:explicit", Some("shared")),
        ];
        let plan = resolve_boot_recovery_plan(
            &[stopped, shared], &tickets, &HashSet::new(), &HashSet::new(), &HashSet::new(),
        );
        assert_eq!(plan.resume_tasks.iter().map(|r| r.task_id.as_str()).collect::<Vec<_>>(), ["stopped"]);
        assert_eq!(plan.wake_holders.len(), 1);
        assert_eq!(plan.wake_holders[0].holder, "proj-a:explicit");
    }

    #[test]
    fn fsm_boot_recovery_enforces_ticket_holder_conservation_and_merges_holder_wakeups() {
        let mut queued_impl = mk_task("t-queued", "proj-a:implicit", TaskStatus::Queued);
        queued_impl.creator_id = Some("proj-a:explicit".into());

        let unclaimed_created = mk_task("t-created-unclaimed", "proj-a:implicit", TaskStatus::Created);

        let mut mem_task = mk_task("t-mem", "proj-a:memory", TaskStatus::Running);
        mem_task.task_category = TaskCategory::MemoryAudit;

        let mut design_task = mk_task("t-design", "design:d1:a1", TaskStatus::Running);
        design_task.task_category = TaskCategory::DesignMember;

        let mut ready_child = mk_task("t-ready", "proj-a:implicit", TaskStatus::ReadyForReview);
        ready_child.creator_id = Some("proj-a:explicit".into());

        let mut internal_ap = mk_task("t-blocked-internal", "proj-a:implicit", TaskStatus::Blocked);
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

        let open_tkt = mk_ticket("tkt-1", TicketStatus::Open, "proj-a:explicit", None);
        let open_tkt2 = mk_ticket("tkt-2", TicketStatus::Triaged, "proj-a:explicit", None);

        let plan = resolve_boot_recovery_plan(
            &[
                queued_impl,
                unclaimed_created,
                mem_task,
                design_task,
                ready_child,
                internal_ap,
            ],
            &[open_tkt, open_tkt2],
            &HashSet::new(),
            &HashSet::new(),
            &HashSet::new(),
        );

        assert_eq!(plan.resume_tasks.len(), 1);
        assert_eq!(plan.resume_tasks[0].task_id, "t-queued");

        let exp_wake = plan.wake_holders.iter().find(|w| w.holder == "proj-a:explicit").unwrap();
        assert_eq!(exp_wake.items.len(), 3);

        let ceo_wake = plan.wake_holders.iter().find(|w| w.holder == DEFAULT_CEO_AGENT_KEY).unwrap();
        assert_eq!(ceo_wake.items.len(), 1);
        assert_eq!(ceo_wake.items[0].dedupe_key, "approval:t-blocked-internal");
    }
}
