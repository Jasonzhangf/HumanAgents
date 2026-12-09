//! Pure Single-Entry Single-Exit (SESE) Task/Ticket State-Machine & Boot Authority Operator.
//! Zero filesystem or runtime side effects:
//! 1. `check_queue_admission`: single admission guard preventing dead/archived/closed/paused tasks
//!    from ever entering the execution queue.
//! 2. `resolve_boot_recovery_plan`: single deterministic Execution-Authority Conservation Law
//!    computing (a) which interrupted/active tasks resume in-place and (b) which Ticket/Review/
//!    Internal-Approval holders receive at most ONE merged wakeup per agent on boot.

use ha_types::{
    canonical_project_id, default_explicit_agent_for_project, default_implicit_agent_for_project,
    is_design_agent_key, ConsoleAgentRole, InboxCategory, TaskCategory, TaskSnapshot, TaskStage,
    TaskStatus, TicketRecord, TicketStatus, DEFAULT_CEO_AGENT_KEY,
};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueAdmissionError {
    Archived,
    Closed,
    Terminal,
    Paused,
    WaitingHuman,
}

/// Single authoritative queue admission gate for `enqueue_without_drain`.
/// Prevents any caller from resurrecting an archived, closed, terminal, or paused task,
/// or waking a task that is explicitly waiting on human input.
pub fn check_queue_admission(
    snap: &TaskSnapshot,
    is_paused: bool,
) -> Result<(), QueueAdmissionError> {
    if snap.archived {
        return Err(QueueAdmissionError::Archived);
    }
    if snap.stage == Some(TaskStage::Closed) {
        return Err(QueueAdmissionError::Closed);
    }
    if snap.status.is_terminal() && snap.status != TaskStatus::Stopped {
        return Err(QueueAdmissionError::Terminal);
    }
    if is_paused {
        return Err(QueueAdmissionError::Paused);
    }
    if matches!(snap.status, TaskStatus::Waiting | TaskStatus::Blocked)
        && snap
            .pending_approval
            .as_ref()
            .is_some_and(|ap| ap.requires_human)
    {
        return Err(QueueAdmissionError::WaitingHuman);
    }
    Ok(())
}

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

/// Computes the deterministic, idempotent SESE Boot Recovery Plan:
/// - Every active non-paused business task (`Created` | `Queued` | `Running`, or `active_lease`,
///   or `Stopped` linked to an unclosed Ticket) resumes in-place.
/// - Every unclosed Ticket (`Open` | `Triaged` | `InProgress`) without an already-resumed active
///   linked task wakes its holder (`assignee_agent_key`, fallback `<proj>:explicit` / CEO).
/// - Every `ReadyForReview` child task wakes its agent `creator_id`.
/// - Every `Blocked` internal-approval task (`!requires_human`) wakes `pending_approval.current_approver`.
/// - Guarantees at most ONE merged wakeup per `holder` agent, NEVER wakes paused projects/agents,
///   NEVER wakes `Waiting`/`Blocked(requires_human=true)`, NEVER wakes `DesignMember`, and NEVER
///   auto-wakes background `Memory` tasks on boot.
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

    // 1) Interrupted or newly-dispatched (`Created` | `Queued` | `Running` | `active_lease`) tasks.
    for snap in tasks {
        if snap.archived || snap.stage == Some(TaskStage::Closed) || snap.status.is_terminal() {
            continue;
        }
        if matches!(snap.status, TaskStatus::Waiting | TaskStatus::ReadyForReview | TaskStatus::Blocked) {
            continue;
        }
        let was_active = snap.active_lease.is_some()
            || matches!(snap.status, TaskStatus::Queued | TaskStatus::Running);
        if !was_active {
            continue;
        }
        let holder = snap
            .current_owner
            .clone()
            .filter(|o| o != "user")
            .or_else(|| snap.agent_key.clone())
            .unwrap_or_else(|| DEFAULT_CEO_AGENT_KEY.to_string());
        if is_task_paused(snap, paused_projects, paused_agents)
            || snap.is_design_member()
            || is_memory_background(snap, &holder)
        {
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
                if !snap.archived && snap.stage != Some(TaskStage::Closed) && !snap.status.is_terminal() {
                    let holder = snap
                        .current_owner
                        .clone()
                        .filter(|o| o != "user")
                        .or_else(|| snap.agent_key.clone())
                        .unwrap_or_else(|| default_implicit_agent_for_project(&tkt.project_id));
                    if !is_task_paused(snap, paused_projects, paused_agents)
                        && !snap.is_design_member()
                        && !is_memory_background(snap, &holder)
                    {
                        if matches!(
                            snap.status,
                            TaskStatus::Stopped | TaskStatus::Queued | TaskStatus::Running
                        ) {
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
    use ha_types::PendingApproval;

    fn mk_task(id: &str, agent_key: &str, status: TaskStatus) -> TaskSnapshot {
        TaskSnapshot {
            task_id: id.into(),
            title: id.into(),
            directive: "do work".into(),
            project_id: Some("proj-a".into()),
            parent_task_id: None,
            ticket_id: None,
            creator_id: Some("user".into()),
            manager_id: None,
            current_owner: Some(agent_key.into()),
            proxy_agent: None,
            owner_epoch: 1,
            stage: Some(TaskStage::Executing),
            resume_checkpoint_id: None,
            active_lease: None,
            participants: vec![],
            progress_note: None,
            closed_by: None,
            closed_at: None,
            requires_creator_close: false,
            subagent_role: None,
            task_kind: None,
            task_category: TaskCategory::Standard,
            provider_id: None,
            model_override: None,
            depends_on: vec![],
            write_scope: vec![],
            images: vec![],
            agent_key: Some(agent_key.into()),
            workspace_cwd: None,
            status,
            output: String::new(),
            turn_count: 0,
            retry_count: 0,
            created_at: "2026-12-09T00:00:00Z".into(),
            updated_at: "2026-12-09T00:00:00Z".into(),
            checkpoint: None,
            checkpoints: vec![],
            failed_attempts: vec![],
            error: None,
            waiting_question: None,
            executor_notice: None,
            pending_ask: None,
            pending_approval: None,
            archived: false,
            plan_steps: vec![],
            review_receipts: vec![],
            approved_extra_paths: vec![],
        }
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
            created_at: "2026-12-09T00:00:00Z".into(),
            updated_at: "2026-12-09T00:00:00Z".into(),
        }
    }

    #[test]
    fn queue_admission_blocks_archived_closed_terminal_paused_and_human_wait() {
        let mut t = mk_task("t1", "proj-a:implicit", TaskStatus::Queued);
        assert_eq!(check_queue_admission(&t, false), Ok(()));
        assert_eq!(check_queue_admission(&t, true), Err(QueueAdmissionError::Paused));
        t.archived = true;
        assert_eq!(check_queue_admission(&t, false), Err(QueueAdmissionError::Archived));
        t.archived = false;
        t.stage = Some(TaskStage::Closed);
        assert_eq!(check_queue_admission(&t, false), Err(QueueAdmissionError::Closed));
        t.stage = Some(TaskStage::Executing);
        t.status = TaskStatus::Succeeded;
        assert_eq!(check_queue_admission(&t, false), Err(QueueAdmissionError::Terminal));
        t.status = TaskStatus::Blocked;
        t.pending_approval = Some(PendingApproval {
            approval_id: "ap-1".into(),
            kind: ha_types::ApprovalKind::Feedback,
            reason: "need human".into(),
            requested_by: "proj-a:explicit".into(),
            created_at: "2026-12-09T00:00:00Z".into(),
            blocked_capability: None,
            requires_human: true,
            current_approver: "human".into(),
            origin_initiator: "user".into(),
            escalation_chain: vec![],
        });
        assert_eq!(check_queue_admission(&t, false), Err(QueueAdmissionError::WaitingHuman));
    }

    #[test]
    fn boot_recovery_enforces_ticket_holder_conservation_and_merges_holder_wakeups() {
        let mut queued_impl = mk_task("t-queued", "proj-a:implicit", TaskStatus::Queued);
        queued_impl.creator_id = Some("proj-a:explicit".into());

        // Unclaimed deferred `Created` task stays untouched until explicitly claimed from Inbox.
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

        // Only `t-queued` resumes directly (`t-created-unclaimed`, `mem_task`, `design_task` excluded!).
        assert_eq!(plan.resume_tasks.len(), 1);
        assert_eq!(plan.resume_tasks[0].task_id, "t-queued");

        // `proj-a:explicit` gets ONE merged wakeup containing tkt-1 + tkt-2 + ready_child!
        let exp_wake = plan.wake_holders.iter().find(|w| w.holder == "proj-a:explicit").unwrap();
        assert_eq!(exp_wake.items.len(), 3);

        // CEO gets ONE wakeup for the internal approval!
        let ceo_wake = plan.wake_holders.iter().find(|w| w.holder == DEFAULT_CEO_AGENT_KEY).unwrap();
        assert_eq!(ceo_wake.items.len(), 1);
        assert_eq!(ceo_wake.items[0].dedupe_key, "approval:t-blocked-internal");
    }
}
