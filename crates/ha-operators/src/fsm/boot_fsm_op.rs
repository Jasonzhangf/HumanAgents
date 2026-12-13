//! Pure FSM Boot-Recovery Operator (`ha_operators::fsm::boot_fsm_op`).
//! Uses `task_fsm_op::evaluate_task_transition(..., TaskOp::Enqueue, ...)` as the single
//! admission source of truth so boot recovery and live queueing can never drift apart.

use super::task_fsm_op::{evaluate_task_transition, TaskOp, TaskOpContext};
use ha_types::{
    canonical_project_id, default_explicit_agent_for_project, default_implicit_agent_for_project,
    is_design_agent_key, ConsoleAgentRole, InboxCategory, TaskCategory, TaskSnapshot, TaskStage,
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

fn is_memory_background(snap: &TaskSnapshot, holder: &str) -> bool {
    snap.task_category == TaskCategory::MemoryAudit
        || ConsoleAgentRole::from_agent_key(holder) == ConsoleAgentRole::Memory
}

fn is_shared_main_session_task(snap: &TaskSnapshot) -> bool {
    if snap.parent_task_id.is_some() || snap.subagent_role.is_some() {
        return false;
    }
    if snap.is_design_member() {
        return false;
    }
    snap.agent_key.as_deref().is_some_and(|ak| {
        matches!(
            ConsoleAgentRole::from_agent_key(ak),
            ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit
        )
    })
}

fn is_task_paused(
    snap: &TaskSnapshot,
    paused_projects: &HashSet<String>,
    paused_agents: &HashSet<String>,
) -> bool {
    if let Some(ak) = snap.agent_key.as_deref() {
        if paused_agents.contains(ak) {
            return true;
        }
    }
    if let Some(pid) = snap.project_id.as_deref() {
        let canon = canonical_project_id(pid);
        if paused_projects.contains(pid) || paused_projects.contains(canon) {
            return true;
        }
    }
    false
}

fn is_holder_paused(
    holder: &str,
    project_id: Option<&str>,
    paused_projects: &HashSet<String>,
    paused_agents: &HashSet<String>,
) -> bool {
    if paused_agents.contains(holder) {
        return true;
    }
    if let Some(pid) = project_id {
        let canon = canonical_project_id(pid);
        if paused_projects.contains(pid) || paused_projects.contains(canon) {
            return true;
        }
    }
    false
}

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
    let mut resumed_ids: HashSet<String> = HashSet::new();
    let mut resume_tasks: Vec<BootResumeTask> = Vec::new();
    let mut holder_items: BTreeMap<String, (Option<String>, Vec<HolderWakeupItem>)> = BTreeMap::new();

    let mut push_holder_item = |holder: String, proj_id: Option<String>, item: HolderWakeupItem| {
        if is_holder_paused(&holder, proj_id.as_deref(), paused_projects, paused_agents) {
            return;
        }
        if is_design_agent_key(&holder)
            || ConsoleAgentRole::from_agent_key(&holder) == ConsoleAgentRole::Memory
        {
            return;
        }
        let entry = holder_items.entry(holder).or_insert_with(|| (proj_id.clone(), Vec::new()));
        if entry.0.is_none() && proj_id.is_some() {
            entry.0 = proj_id;
        }
        if !entry.1.iter().any(|existing| existing.dedupe_key == item.dedupe_key) {
            entry.1.push(item);
        }
    };

    // 1) Interrupted (`Queued` | `Running` | `active_lease`) tasks admitted via `TaskOp::Enqueue`.
    for snap in tasks {
        if matches!(
            snap.status,
            TaskStatus::Waiting | TaskStatus::ReadyForReview | TaskStatus::Blocked
        ) {
            continue;
        }
        let was_active = snap.active_lease.is_some()
            || matches!(snap.status, TaskStatus::Queued | TaskStatus::Running);
        if !was_active {
            continue;
        }
        let paused = is_task_paused(snap, paused_projects, paused_agents);
        if evaluate_task_transition(
            snap,
            TaskOp::Enqueue,
            &TaskOpContext {
                is_paused: paused,
                ..Default::default()
            },
        )
        .is_err()
        {
            continue;
        }
        let holder = snap
            .current_owner
            .clone()
            .filter(|o| o != "user")
            .or_else(|| snap.agent_key.clone())
            .unwrap_or_else(|| DEFAULT_CEO_AGENT_KEY.to_string());
        if snap.is_design_member() || is_memory_background(snap, &holder) {
            continue;
        }
        let is_shared = is_shared_main_session_task(snap);
        if is_shared && !shared_main_with_unfinished_turn.contains(&snap.task_id) {
            continue;
        }
        if resumed_ids.insert(snap.task_id.clone()) {
            resume_tasks.push(BootResumeTask {
                task_id: snap.task_id.clone(),
                holder,
                creator_id: snap.creator_id.clone(),
                prev_status: snap.status,
                title: snap.title.clone(),
            });
        }
    }

    // 2) Ticket-Holder Conservation: every unclosed Ticket (`Open` | `Triaged` | `InProgress`).
    for tkt in tickets {
        if !matches!(
            tkt.status,
            TicketStatus::Open | TicketStatus::Triaged | TicketStatus::InProgress
        ) {
            continue;
        }
        let pid_opt = (!tkt.project_id.trim().is_empty()).then(|| tkt.project_id.clone());
        if let Some(ref pid) = pid_opt {
            let canon = canonical_project_id(pid);
            if paused_projects.contains(pid) || paused_projects.contains(canon) {
                continue;
            }
        }

        let linked = tkt
            .linked_task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let mut handled_by_linked = false;
        if let Some(ltid) = linked {
            if resumed_ids.contains(ltid) {
                handled_by_linked = true;
            } else if let Some(snap) = task_by_id.get(ltid).copied() {
                let paused = is_task_paused(snap, paused_projects, paused_agents);
                let enqueue_allowed = evaluate_task_transition(
                    snap,
                    TaskOp::Enqueue,
                    &TaskOpContext {
                        is_paused: paused,
                        ..Default::default()
                    },
                )
                .is_ok();
                if !snap.archived && snap.stage != Some(TaskStage::Closed) && !snap.status.is_terminal() {
                    let holder = snap
                        .current_owner
                        .clone()
                        .filter(|o| o != "user")
                        .or_else(|| snap.agent_key.clone())
                        .unwrap_or_else(|| default_implicit_agent_for_project(&tkt.project_id));
                    if !paused && !snap.is_design_member() && !is_memory_background(snap, &holder) {
                        if enqueue_allowed
                            && matches!(
                                snap.status,
                                TaskStatus::Stopped | TaskStatus::Queued | TaskStatus::Running
                            )
                        {
                            resumed_ids.insert(ltid.to_string());
                            resume_tasks.push(BootResumeTask {
                                task_id: ltid.to_string(),
                                holder,
                                creator_id: snap.creator_id.clone(),
                                prev_status: snap.status,
                                title: snap.title.clone(),
                            });
                        }
                        handled_by_linked = true;
                    }
                }
            }
        }
        if handled_by_linked {
            continue;
        }

        let raw_assignee = tkt.assignee_agent_key.trim();
        let holder = if !raw_assignee.is_empty() && !raw_assignee.eq_ignore_ascii_case("user") {
            raw_assignee.to_string()
        } else if let Some(ref pid) = pid_opt {
            default_explicit_agent_for_project(pid)
        } else {
            DEFAULT_CEO_AGENT_KEY.to_string()
        };
        push_holder_item(
            holder,
            pid_opt.clone(),
            HolderWakeupItem {
                project_id: pid_opt,
                category: InboxCategory::Task,
                dedupe_key: format!("ticket:{}", tkt.ticket_id),
                inbox_title: format!("重启恢复未结案 Ticket：{}（{}）", tkt.title, tkt.ticket_id),
                summary: format!(
                    "未结案 Ticket「{}」（{}，状态 {:?}）在重启后仍由你持有，请继续推进直至结案。",
                    tkt.title, tkt.ticket_id, tkt.status
                ),
            },
        );
    }

    // 3) ReadyForReview child tasks wake their agent creator to accept & close.
    for snap in tasks {
        if snap.archived
            || snap.stage == Some(TaskStage::Closed)
            || snap.status != TaskStatus::ReadyForReview
            || is_task_paused(snap, paused_projects, paused_agents)
            || snap.is_design_member()
        {
            continue;
        }
        let Some(creator) = snap.creator_id.as_deref().map(str::trim) else {
            continue;
        };
        if creator.is_empty() || creator.eq_ignore_ascii_case("user") {
            continue;
        }
        push_holder_item(
            creator.to_string(),
            snap.project_id.clone(),
            HolderWakeupItem {
                project_id: snap.project_id.clone(),
                category: InboxCategory::Approval,
                dedupe_key: format!("review:{}", snap.task_id),
                inbox_title: format!("待验收收口子任务：{}", snap.title),
                summary: format!(
                    "子任务「{}」（{}）处于 ReadyForReview，请复核证据并调用 task.close 收口。",
                    snap.title, snap.task_id
                ),
            },
        );
    }

    // 4) Blocked internal-approval tasks (`!requires_human`) wake `current_approver`.
    for snap in tasks {
        if snap.archived
            || snap.stage == Some(TaskStage::Closed)
            || snap.status != TaskStatus::Blocked
            || is_task_paused(snap, paused_projects, paused_agents)
        {
            continue;
        }
        let Some(ap) = snap.pending_approval.as_ref() else {
            continue;
        };
        if ap.requires_human {
            continue;
        }
        let approver = ap.current_approver.trim();
        if approver.is_empty() || approver.eq_ignore_ascii_case("human") {
            continue;
        }
        push_holder_item(
            approver.to_string(),
            snap.project_id.clone(),
            HolderWakeupItem {
                project_id: snap.project_id.clone(),
                category: InboxCategory::Approval,
                dedupe_key: format!("approval:{}", snap.task_id),
                inbox_title: format!("待处理内部审批：{}", snap.title),
                summary: format!(
                    "任务「{}」（{}）正等待你处理内部审批（{}）。",
                    snap.title, snap.task_id, ap.reason
                ),
            },
        );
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
