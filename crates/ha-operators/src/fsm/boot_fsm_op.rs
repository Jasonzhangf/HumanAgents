// @chip:circuit-pure
//! Pure FSM Boot-Recovery Operator (`ha_operators::fsm::boot_fsm_op`).
//! Boot and live queueing use the same task admission plan.

#[allow(unused_imports)]
use crate::z3k_ops::*;
use super::task_fsm_op::{
    automatic_wake_op, effective_runtime_slot, task_waits_for_approval, AutomaticWake,
};
#[cfg(test)]
use super::task_fsm_op::{evaluate_task_transition, TaskOp, TaskOpContext};
#[cfg(test)]
use ha_types::TicketStatus;
use ha_types::{
    agent_key_for_project, canonical_project_id, is_global_project, ConsoleAgentRole, InboxCategory,
    TaskCategory, TaskSnapshot, TaskStage, TaskStatus, TicketRecord, DEFAULT_CEO_AGENT_KEY,
};
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};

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
    pub prune_orphan_children: Vec<String>,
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
            || !s.agent_key.as_deref().map(ConsoleAgentRole::from_agent_key).is_some_and(crate::stats_op::is_user_facing_role)),
     |s, holder| BootResumeTask {
        task_id: s.task_id.clone(), holder: holder.to_owned(), creator_id: s.creator_id.clone(),
        prev_status: s.status, title: s.title.clone(),
     }),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BootHolderRecoveryAction {
    Skip,
    PruneOrphanChild,
    WakeOwnerForReadyForReview,
    RouteDyingWaitingToExplicit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootHolderRecoveryFacts {
    pub is_paused: bool,
    pub owner_session_stopped_or_settled: bool,
    pub is_child_task: bool,
    pub is_zero_turn_prespawned_dead: bool,
    pub parent_missing_or_archived: bool,
    pub child_is_unsettled_execution: bool,
    pub is_ready_for_review: bool,
    pub is_orphan_waiting: bool,
    pub has_live_parent: bool,
    pub has_user_facing_owner: bool,
    pub has_explicit_hub: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BootHolderRecoveryRule {
    pub is_paused: Option<bool>,
    pub owner_session_stopped_or_settled: Option<bool>,
    pub is_child_task: Option<bool>,
    pub is_zero_turn_prespawned_dead: Option<bool>,
    pub parent_missing_or_archived: Option<bool>,
    pub child_is_unsettled_execution: Option<bool>,
    pub is_ready_for_review: Option<bool>,
    pub is_orphan_waiting: Option<bool>,
    pub has_live_parent: Option<bool>,
    pub has_user_facing_owner: Option<bool>,
    pub has_explicit_hub: Option<bool>,
    pub action: BootHolderRecoveryAction,
}

/// @table:decisions object=BootHolderRecovery module=boot-recovery
/// Prunes unexecuted pre-spawned dead corpses and unsettled/parentless orphan children so boot
/// recovery never resurrects or audits stale child tasks whose parent is gone or already ended.
/// Skips waking paused tasks or holders whose Explicit/CEO main session is already Stopped or
/// Closed after the candidate settled.
pub const BOOT_HOLDER_RECOVERY_TABLE: &[BootHolderRecoveryRule] = &[
    BootHolderRecoveryRule {
        is_paused: None,
        owner_session_stopped_or_settled: None,
        is_child_task: Some(true),
        is_zero_turn_prespawned_dead: Some(true),
        parent_missing_or_archived: None,
        child_is_unsettled_execution: None,
        is_ready_for_review: None,
        is_orphan_waiting: None,
        has_live_parent: None,
        has_user_facing_owner: None,
        has_explicit_hub: None,
        action: BootHolderRecoveryAction::PruneOrphanChild,
    },
    BootHolderRecoveryRule {
        is_paused: None,
        owner_session_stopped_or_settled: None,
        is_child_task: Some(true),
        is_zero_turn_prespawned_dead: None,
        parent_missing_or_archived: Some(true),
        child_is_unsettled_execution: None,
        is_ready_for_review: None,
        is_orphan_waiting: None,
        has_live_parent: None,
        has_user_facing_owner: None,
        has_explicit_hub: None,
        action: BootHolderRecoveryAction::PruneOrphanChild,
    },
    BootHolderRecoveryRule {
        is_paused: None,
        owner_session_stopped_or_settled: None,
        is_child_task: Some(true),
        is_zero_turn_prespawned_dead: None,
        parent_missing_or_archived: None,
        child_is_unsettled_execution: Some(true),
        is_ready_for_review: None,
        is_orphan_waiting: None,
        has_live_parent: Some(false),
        has_user_facing_owner: None,
        has_explicit_hub: None,
        action: BootHolderRecoveryAction::PruneOrphanChild,
    },
    BootHolderRecoveryRule {
        is_paused: Some(true),
        owner_session_stopped_or_settled: None,
        is_child_task: None,
        is_zero_turn_prespawned_dead: None,
        parent_missing_or_archived: None,
        child_is_unsettled_execution: None,
        is_ready_for_review: None,
        is_orphan_waiting: None,
        has_live_parent: None,
        has_user_facing_owner: None,
        has_explicit_hub: None,
        action: BootHolderRecoveryAction::Skip,
    },
    BootHolderRecoveryRule {
        is_paused: None,
        owner_session_stopped_or_settled: Some(true),
        is_child_task: None,
        is_zero_turn_prespawned_dead: None,
        parent_missing_or_archived: None,
        child_is_unsettled_execution: None,
        is_ready_for_review: None,
        is_orphan_waiting: None,
        has_live_parent: None,
        has_user_facing_owner: None,
        has_explicit_hub: None,
        action: BootHolderRecoveryAction::Skip,
    },
    BootHolderRecoveryRule {
        is_paused: Some(false),
        owner_session_stopped_or_settled: Some(false),
        is_child_task: None,
        is_zero_turn_prespawned_dead: None,
        parent_missing_or_archived: None,
        child_is_unsettled_execution: None,
        is_ready_for_review: Some(true),
        is_orphan_waiting: None,
        has_live_parent: None,
        has_user_facing_owner: Some(true),
        has_explicit_hub: None,
        action: BootHolderRecoveryAction::WakeOwnerForReadyForReview,
    },
    BootHolderRecoveryRule {
        is_paused: Some(false),
        owner_session_stopped_or_settled: Some(false),
        is_child_task: Some(false),
        is_zero_turn_prespawned_dead: None,
        parent_missing_or_archived: None,
        child_is_unsettled_execution: None,
        is_ready_for_review: None,
        is_orphan_waiting: Some(true),
        has_live_parent: Some(false),
        has_user_facing_owner: None,
        has_explicit_hub: Some(true),
        action: BootHolderRecoveryAction::RouteDyingWaitingToExplicit,
    },
    BootHolderRecoveryRule {
        is_paused: None,
        owner_session_stopped_or_settled: None,
        is_child_task: None,
        is_zero_turn_prespawned_dead: None,
        parent_missing_or_archived: None,
        child_is_unsettled_execution: None,
        is_ready_for_review: None,
        is_orphan_waiting: None,
        has_live_parent: None,
        has_user_facing_owner: None,
        has_explicit_hub: None,
        action: BootHolderRecoveryAction::Skip,
    },
];

pub fn evaluate_boot_holder_recovery(facts: BootHolderRecoveryFacts) -> BootHolderRecoveryAction {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let matched = appsdk_table_engine::decide(
        BOOT_HOLDER_RECOVERY_TABLE,
        appsdk_table_engine::Mode::Ordered,
        |r| {
            m(r.is_paused, facts.is_paused)
                && m(
                    r.owner_session_stopped_or_settled,
                    facts.owner_session_stopped_or_settled,
                )
                && m(r.is_child_task, facts.is_child_task)
                && m(
                    r.is_zero_turn_prespawned_dead,
                    facts.is_zero_turn_prespawned_dead,
                )
                && m(
                    r.parent_missing_or_archived,
                    facts.parent_missing_or_archived,
                )
                && m(
                    r.child_is_unsettled_execution,
                    facts.child_is_unsettled_execution,
                )
                && m(r.is_ready_for_review, facts.is_ready_for_review)
                && m(r.is_orphan_waiting, facts.is_orphan_waiting)
                && m(r.has_live_parent, facts.has_live_parent)
                && m(r.has_user_facing_owner, facts.has_user_facing_owner)
                && m(r.has_explicit_hub, facts.has_explicit_hub)
        },
        |r| Ok(r.action),
    )
    .expect("complete boot holder recovery table");
    matched
        .into_iter()
        .next()
        .expect("catch-all rule in BOOT_HOLDER_RECOVERY_TABLE")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeupHolderTargetKind {
    KeepOriginal,
    ProjectExplicit,
    GlobalCeo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WakeupHolderRouteRule {
    pub is_implicit_holder: Option<bool>,
    pub has_non_global_project: Option<bool>,
    pub target: WakeupHolderTargetKind,
}

// @table:decisions object=BootWakeHolder module=boot_fsm_op
pub const WAKEUP_HOLDER_ROUTE_TABLE: &[WakeupHolderRouteRule] = &[
    WakeupHolderRouteRule {
        is_implicit_holder: Some(false),
        has_non_global_project: None,
        target: WakeupHolderTargetKind::KeepOriginal,
    },
    WakeupHolderRouteRule {
        is_implicit_holder: Some(true),
        has_non_global_project: Some(true),
        target: WakeupHolderTargetKind::ProjectExplicit,
    },
    WakeupHolderRouteRule {
        is_implicit_holder: Some(true),
        has_non_global_project: Some(false),
        target: WakeupHolderTargetKind::GlobalCeo,
    },
];

/// Routes orphan ticket wakeups from `:implicit` strictly to the project's `:explicit`
/// main session (or global CEO) so execution stays single-ticket, single-clean-context.
pub fn resolve_wakeup_holder_route<'a>(
    holder: &'a str,
    project_id: Option<&str>,
) -> std::borrow::Cow<'a, str> {
    let is_implicit = ConsoleAgentRole::from_agent_key(holder) == ConsoleAgentRole::Implicit;
    let pid = project_id
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| ha_types::project_id_from_agent_key(holder).to_string());
    let has_non_global_project = !pid.is_empty() && !is_global_project(&pid);
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let rule = appsdk_table_engine::find_rule(WAKEUP_HOLDER_ROUTE_TABLE, |r| {
        m(r.is_implicit_holder, is_implicit)
            && m(r.has_non_global_project, has_non_global_project)
    })
    .expect("WAKEUP_HOLDER_ROUTE_TABLE must be mutually exclusive")
    .expect("WAKEUP_HOLDER_ROUTE_TABLE must cover all combinations");
    mux2_lazy(
        matches!(rule.target, WakeupHolderTargetKind::KeepOriginal),
        || std::borrow::Cow::Borrowed(holder),
        || {
            mux2_lazy(
                matches!(rule.target, WakeupHolderTargetKind::ProjectExplicit),
                || std::borrow::Cow::Owned(agent_key_for_project(&pid, ConsoleAgentRole::Explicit)),
                || std::borrow::Cow::Borrowed(DEFAULT_CEO_AGENT_KEY),
            )
        },
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupStormGateDecision {
    TriggerGatePause,
    ProceedNormalBoot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StartupStormGateRule {
    pub is_planned_restart: Option<bool>,
    pub threshold_reached: Option<bool>,
    pub has_boot_work: Option<bool>,
    pub decision: StartupStormGateDecision,
}

// @table:decisions object=StartupStormGate module=boot_fsm_op
pub const STARTUP_STORM_GATE_TABLE: &[StartupStormGateRule] = &[
    StartupStormGateRule {
        is_planned_restart: Some(true),
        threshold_reached: None,
        has_boot_work: None,
        decision: StartupStormGateDecision::ProceedNormalBoot,
    },
    StartupStormGateRule {
        is_planned_restart: Some(false),
        threshold_reached: Some(true),
        has_boot_work: Some(true),
        decision: StartupStormGateDecision::TriggerGatePause,
    },
    StartupStormGateRule {
        is_planned_restart: Some(false),
        threshold_reached: Some(false),
        has_boot_work: None,
        decision: StartupStormGateDecision::ProceedNormalBoot,
    },
    StartupStormGateRule {
        is_planned_restart: Some(false),
        threshold_reached: Some(true),
        has_boot_work: Some(false),
        decision: StartupStormGateDecision::ProceedNormalBoot,
    },
];

pub fn evaluate_startup_storm_gate(
    is_planned_restart: bool,
    recent_restarts: usize,
    threshold: usize,
    has_boot_work: bool,
) -> StartupStormGateDecision {
    let threshold_reached = recent_restarts >= threshold;
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::find_rule(STARTUP_STORM_GATE_TABLE, |r| {
        m(r.is_planned_restart, is_planned_restart)
            && m(r.threshold_reached, threshold_reached)
            && m(r.has_boot_work, has_boot_work)
    })
    .expect("STARTUP_STORM_GATE_TABLE must be mutually exclusive")
    .map(|r| r.decision)
    .expect("STARTUP_STORM_GATE_TABLE must cover all combinations")
}

/// Computes the deterministic, idempotent SESE Boot Recovery Plan:
/// - Phase 1 (`resume_tasks`): resumes tasks whose persisted pre-restart FSM state was
///   `TaskLifecycleState::Running` (and not paused, `MemoryAudit`, `DesignMember`, or idle shared
///   main session without unfinished inbound turn) in-place.
/// - Phase 2 (`wake_holders`): closes restart handoff/waiting gaps via `BOOT_HOLDER_RECOVERY_TABLE`,
///   consolidating unsettled `ReadyForReview` handoffs (for user-facing Explicit/CEO owners) and
///   orphan/dying `Waiting` tasks (0 live children, 0 pending approvals, 0 pending timers) into at
///   most ONE wakeup per Explicit Agent / CEO holder.
pub fn resolve_boot_recovery_plan(
    tasks: &[TaskSnapshot],
    tickets: &[TicketRecord],
    shared_main_with_unfinished_turn: &HashSet<String>,
    pending_timer_task_ids: &HashSet<String>,
    paused_projects: &HashSet<String>,
    paused_agents: &HashSet<String>,
) -> BootRecoveryPlan {
    let empty_paused_tasks = HashSet::new();
    resolve_boot_recovery_plan_with_paused_tasks(
        tasks,
        tickets,
        shared_main_with_unfinished_turn,
        pending_timer_task_ids,
        paused_projects,
        paused_agents,
        &empty_paused_tasks,
    )
}

pub fn resolve_boot_recovery_plan_with_paused_tasks(
    tasks: &[TaskSnapshot],
    _tickets: &[TicketRecord],
    shared_main_with_unfinished_turn: &HashSet<String>,
    pending_timer_task_ids: &HashSet<String>,
    paused_projects: &HashSet<String>,
    paused_agents: &HashSet<String>,
    paused_task_ids: &HashSet<String>,
) -> BootRecoveryPlan {
    let pauses = Pauses { projects: paused_projects, agents: paused_agents };
    let mut parents_with_live_children: HashSet<&str> = HashSet::new();
    let mut live_task_ids: HashSet<&str> = HashSet::new();
    let mut non_archived_task_ids: HashSet<&str> = HashSet::new();
    let mut tasks_by_id: BTreeMap<&str, &TaskSnapshot> = BTreeMap::new();
    let mut latest_main_by_agent: BTreeMap<&str, &TaskSnapshot> = BTreeMap::new();
    for t in tasks {
        tasks_by_id.insert(t.task_id.as_str(), t);
        let Some(()) = (!t.archived).then_some(()) else {
            continue;
        };
        non_archived_task_ids.insert(t.task_id.as_str());
        let is_live = t.stage != Some(TaskStage::Closed) && !t.status.is_terminal();
        when(is_live, || {
            live_task_ids.insert(t.task_id.as_str());
            when(t.parent_task_id.is_some(), || {
                let pid = t.parent_task_id.as_deref().expect("checked parent");
                parents_with_live_children.insert(pid);
            });
        });
        let is_main_candidate = t.parent_task_id.is_none() && t.subagent_role.is_none();
        when(is_main_candidate, || {
            let Some(ak) = t.agent_key.as_deref() else {
                return;
            };
            let is_user_facing =
                crate::stats_op::is_user_facing_role(ConsoleAgentRole::from_agent_key(ak));
            when(is_user_facing, || {
                let replace = latest_main_by_agent
                    .get(ak)
                    .is_none_or(|prev| t.updated_at >= prev.updated_at);
                when(replace, || {
                    latest_main_by_agent.insert(ak, t);
                });
            });
        });
    }

    let resume_tasks: Vec<BootResumeTask> = tasks.iter().filter_map(|snap| {
        let parent_not_live = snap
            .parent_task_id
            .as_deref()
            .is_some_and(|pid| !live_task_ids.contains(pid));
        let Some(()) = (!parent_not_live).then_some(()) else {
            return None;
        };
        let holder = effective_runtime_slot(snap);
        let unfinished_boot_wake = shared_main_with_unfinished_turn.contains(&snap.task_id)
            || parents_with_live_children.contains(snap.task_id.as_str());
        let task_or_parent_paused = paused_task_ids.contains(&snap.task_id)
            || snap
                .parent_task_id
                .as_deref()
                .is_some_and(|pid| paused_task_ids.contains(pid));
        automatic_wake_op(
            snap,
            AutomaticWake::Boot {
                has_unfinished_turn: unfinished_boot_wake,
            },
            pauses.task(snap) || paused_agents.contains(holder) || task_or_parent_paused,
        )?;
        let unfinished = shared_main_with_unfinished_turn.contains(&snap.task_id);
        let rule = appsdk_table_engine::find_rule(BOOT_RESUME, |r| r.0(snap, holder, unfinished)).expect("unique table rule")?;
        Some(rule.1(snap, holder))
    }).collect();
    let resumed_ids: HashSet<&str> = resume_tasks.iter().map(|r| r.task_id.as_str()).collect();

    let mut holder_items: BTreeMap<String, (Option<String>, Vec<(String, HolderWakeupItem)>)> =
        BTreeMap::new();
    let mut prune_orphan_children: Vec<String> = Vec::new();
    for s in tasks {
        let skip_task = s.archived
            || s.is_design_member()
            || s.task_category == TaskCategory::MemoryAudit
            || resumed_ids.contains(s.task_id.as_str());
        let Some(()) = (!skip_task).then_some(()) else {
            continue;
        };
        let is_closed = s.stage == Some(TaskStage::Closed);
        let is_child_task = s.parent_task_id.is_some();
        let is_zero_turn_prespawned_dead = s.turn_count == 0
            && !s.depends_on.is_empty()
            && matches!(s.status, TaskStatus::Failed | TaskStatus::Stopped);
        let parent_missing_or_archived = s
            .parent_task_id
            .as_deref()
            .is_some_and(|pid| !non_archived_task_ids.contains(pid));
        let child_is_unsettled_execution = !is_closed
            && matches!(
                s.status,
                TaskStatus::Created
                    | TaskStatus::Queued
                    | TaskStatus::Running
                    | TaskStatus::Waiting
                    | TaskStatus::Blocked
            );
        let owner = s.current_owner.as_deref().unwrap_or("").trim();
        let has_user_facing_owner =
            crate::stats_op::is_user_facing_role(ConsoleAgentRole::from_agent_key(owner));
        let has_live_children = parents_with_live_children.contains(s.task_id.as_str());
        let has_pending_approval = s.pending_approval.is_some()
            || task_waits_for_approval(s)
            || s.pending_ask.is_some()
            || s.stage == Some(TaskStage::WaitingUser);
        let has_pending_timer = pending_timer_task_ids.contains(&s.task_id);
        let is_orphan_waiting = !is_closed
            && s.status == TaskStatus::Waiting
            && !has_live_children
            && !has_pending_approval
            && !has_pending_timer
            && !shared_main_with_unfinished_turn.contains(&s.task_id);
        let project_opt = s.project_id.as_deref().map(str::trim).filter(|p| !p.is_empty());
        let explicit_hub = mux2_lazy(
            project_opt.is_some_and(|pid| !is_global_project(pid)),
            || {
                agent_key_for_project(
                    project_opt.expect("non-global project checked"),
                    ConsoleAgentRole::Explicit,
                )
            },
            || DEFAULT_CEO_AGENT_KEY.to_string(),
        );
        let is_ready_for_review = !is_closed && s.status == TaskStatus::ReadyForReview;
        let target_candidate = mux2_lazy(
            is_ready_for_review && has_user_facing_owner,
            || owner,
            || explicit_hub.as_str(),
        );
        let has_live_parent = s
            .parent_task_id
            .as_deref()
            .is_some_and(|pid| live_task_ids.contains(pid));
        let is_paused = pauses.task(s)
            || pauses.contains(Some(target_candidate), s.project_id.as_deref());
        let parent_paused_or_closed = s.parent_task_id.as_deref().is_some_and(|pid| {
            paused_task_ids.contains(pid)
                || tasks_by_id.get(pid).is_some_and(|p| {
                    p.status == TaskStatus::Stopped || p.stage == Some(TaskStage::Closed)
                })
        });
        let main_session_stopped_or_settled =
            latest_main_by_agent.get(target_candidate).is_some_and(|m| {
                m.status == TaskStatus::Stopped
                    || ((m.stage == Some(TaskStage::Closed) || m.status.is_terminal())
                        && m.updated_at >= s.updated_at)
            });
        let owner_session_stopped_or_settled = paused_task_ids.contains(&s.task_id)
            || parent_paused_or_closed
            || main_session_stopped_or_settled;
        let action = evaluate_boot_holder_recovery(BootHolderRecoveryFacts {
            is_paused,
            owner_session_stopped_or_settled,
            is_child_task,
            is_zero_turn_prespawned_dead,
            parent_missing_or_archived,
            child_is_unsettled_execution,
            is_ready_for_review,
            is_orphan_waiting,
            has_live_parent,
            has_user_facing_owner,
            has_explicit_hub: !explicit_hub.is_empty(),
        });
        when(
            matches!(action, BootHolderRecoveryAction::PruneOrphanChild),
            || {
                prune_orphan_children.push(s.task_id.clone());
            },
        );
        when(
            matches!(action, BootHolderRecoveryAction::WakeOwnerForReadyForReview),
            || {
                let entry = holder_items
                    .entry(owner.to_string())
                    .or_insert_with(|| (s.project_id.clone(), Vec::new()));
                when(entry.0.is_none(), || {
                    entry.0 = s.project_id.clone();
                });
                entry.1.push((
                    s.task_id.clone(),
                    HolderWakeupItem {
                        project_id: s.project_id.clone(),
                        category: InboxCategory::Task,
                        dedupe_key: format!("boot-rfr:{}:{}", s.task_id, s.owner_epoch),
                        inbox_title: format!("待验收交接恢复：{}", s.title),
                        summary: format!(
                            "任务「{}」（{}，epoch={}）在重启前已处于 ReadyForReview 待你验收，请立即核查结果并调用 task.close 关闭、task.resume 打回或 ask.user 询问用户。",
                            s.title, s.task_id, s.owner_epoch
                        ),
                    },
                ));
            },
        );
        when(
            matches!(action, BootHolderRecoveryAction::RouteDyingWaitingToExplicit),
            || {
                let entry = holder_items
                    .entry(explicit_hub.clone())
                    .or_insert_with(|| (s.project_id.clone(), Vec::new()));
                when(entry.0.is_none(), || {
                    entry.0 = s.project_id.clone();
                });
                entry.1.push((
                    s.task_id.clone(),
                    HolderWakeupItem {
                        project_id: s.project_id.clone(),
                        category: InboxCategory::Watchdog,
                        dedupe_key: format!("boot-dying-waiting:{}:{}", s.task_id, s.owner_epoch),
                        inbox_title: format!("疑似卡死任务待显式核查：{}", s.title),
                        summary: format!(
                            "任务「{}」（{}，当前状态 Waiting）已无活子任务、无待审批、无待触发定时器。请由显式 Agent 核查上下文后决定：调用 task.resume 恢复推进、task.close 正式关闭，或 ask.user 向用户确认。",
                            s.title, s.task_id
                        ),
                    },
                ));
            },
        );
    }

    let wake_holders = holder_items
        .into_iter()
        .map(|(holder, (project_id, mut items))| {
            items.sort_by(|a, b| a.0.cmp(&b.0));
            BootWakeHolder {
                holder,
                project_id,
                items: items.into_iter().map(|(_, item)| item).collect(),
            }
        })
        .collect();

    prune_orphan_children.sort();

    BootRecoveryPlan {
        resume_tasks,
        wake_holders,
        prune_orphan_children,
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
            &HashSet::new(),
            &paused_projects,
            &HashSet::new(),
        );

        let resumed_ids: Vec<&str> = plan.resume_tasks.iter().map(|r| r.task_id.as_str()).collect();
        assert_eq!(resumed_ids, vec!["t-running", "t-shared-unfinished"]);
        assert!(plan.wake_holders.is_empty());
    }

    #[test]
    fn boot_recovery_routes_unsettled_review_and_orphan_waiting_to_explicit_while_respecting_live_guards() {
        let mut rfr_explicit = mk_task("t-rfr", "proj-a:implicit", TaskStatus::ReadyForReview);
        rfr_explicit.current_owner = Some("proj-a:explicit".into());
        rfr_explicit.stage = Some(TaskStage::ReadyForReview);

        let orphan_waiting = mk_task("t-orphan-wait", "proj-a:implicit", TaskStatus::Waiting);

        let waiting_with_child = mk_task("t-wait-parent", "proj-a:implicit", TaskStatus::Waiting);
        let mut live_child = mk_task("t-child-run", "proj-a:implicit", TaskStatus::Running);
        live_child.parent_task_id = Some("t-wait-parent".into());

        let mut waiting_with_approval = mk_task("t-wait-ap", "proj-a:implicit", TaskStatus::Waiting);
        waiting_with_approval.pending_approval = Some(PendingApproval {
            approval_id: "ap-wait".into(),
            kind: ha_types::ApprovalKind::Feedback,
            reason: "waiting".into(),
            requested_by: "proj-a:explicit".into(),
            created_at: "2026-12-09T00:00:00Z".into(),
            blocked_capability: None,
            requires_human: true,
            current_approver: "human".into(),
            origin_initiator: "proj-a:explicit".into(),
            escalation_chain: vec![],
        });

        let waiting_with_timer = mk_task("t-wait-tmr", "proj-a:implicit", TaskStatus::Waiting);
        let pending_timers = HashSet::from(["t-wait-tmr".to_string()]);

        // Child Waiting under a live parent Leader stays scoped to its parent (must NOT route to Explicit).
        let mut child_waiting_with_live_parent =
            mk_task("t-wait-live-parent", "proj-a:implicit", TaskStatus::Waiting);
        child_waiting_with_live_parent.parent_task_id = Some("t-wait-parent".into());

        let plan = resolve_boot_recovery_plan(
            &[
                rfr_explicit,
                orphan_waiting,
                waiting_with_child,
                live_child,
                waiting_with_approval,
                waiting_with_timer,
                child_waiting_with_live_parent,
            ],
            &[],
            &HashSet::new(),
            &pending_timers,
            &HashSet::new(),
            &HashSet::new(),
        );

        let resumed_ids: Vec<&str> = plan.resume_tasks.iter().map(|r| r.task_id.as_str()).collect();
        assert_eq!(resumed_ids, vec!["t-child-run"]);
        assert!(plan.prune_orphan_children.is_empty());
        assert_eq!(plan.wake_holders.len(), 1);
        assert_eq!(plan.wake_holders[0].holder, "proj-a:explicit");
        let keys: Vec<&str> = plan.wake_holders[0]
            .items
            .iter()
            .map(|i| i.dedupe_key.as_str())
            .collect();
        assert_eq!(keys, vec!["boot-dying-waiting:t-orphan-wait:1", "boot-rfr:t-rfr:1"]);
    }

    #[test]
    fn boot_recovery_prunes_orphan_and_prespawned_dead_children_without_resuming_or_routing() {
        let mut missing_parent_child =
            mk_task("c-missing-parent", "proj-a:implicit", TaskStatus::Succeeded);
        missing_parent_child.stage = Some(TaskStage::Closed);
        missing_parent_child.parent_task_id = Some("p-archived-or-gone".into());

        let mut closed_parent = mk_task("p-closed", "proj-a:implicit", TaskStatus::Stopped);
        closed_parent.stage = Some(TaskStage::Closed);

        let mut unsettled_running_under_closed =
            mk_task("c-run-under-closed", "proj-a:implicit", TaskStatus::Running);
        unsettled_running_under_closed.parent_task_id = Some("p-closed".into());

        let mut unsettled_waiting_under_closed =
            mk_task("c-wait-under-closed", "proj-a:implicit", TaskStatus::Waiting);
        unsettled_waiting_under_closed.parent_task_id = Some("p-closed".into());

        let live_parent = mk_task("p-live", "proj-a:implicit", TaskStatus::Waiting);
        let mut zero_turn_prespawned =
            mk_task("c-prespawn-dead", "proj-a:implicit", TaskStatus::Failed);
        zero_turn_prespawned.parent_task_id = Some("p-live".into());
        zero_turn_prespawned.depends_on = vec!["up-1".into()];

        let mut live_child_run = mk_task("c-live-run", "proj-a:implicit", TaskStatus::Running);
        live_child_run.parent_task_id = Some("p-live".into());

        let mut live_child_wait = mk_task("c-live-wait", "proj-a:implicit", TaskStatus::Waiting);
        live_child_wait.parent_task_id = Some("p-live".into());

        let top_orphan_wait = mk_task("t-top-wait", "proj-a:implicit", TaskStatus::Waiting);

        let plan = resolve_boot_recovery_plan(
            &[
                missing_parent_child,
                closed_parent,
                unsettled_running_under_closed,
                unsettled_waiting_under_closed,
                live_parent,
                zero_turn_prespawned,
                live_child_run,
                live_child_wait,
                top_orphan_wait,
            ],
            &[],
            &HashSet::new(),
            &HashSet::new(),
            &HashSet::new(),
            &HashSet::new(),
        );

        let resumed_ids: Vec<&str> = plan.resume_tasks.iter().map(|r| r.task_id.as_str()).collect();
        assert_eq!(resumed_ids, vec!["c-live-run"]);
        assert_eq!(
            plan.prune_orphan_children,
            vec![
                "c-missing-parent",
                "c-prespawn-dead",
                "c-run-under-closed",
                "c-wait-under-closed",
            ]
        );
        assert_eq!(plan.wake_holders.len(), 1);
        let wake_keys: Vec<&str> = plan.wake_holders[0]
            .items
            .iter()
            .map(|i| i.dedupe_key.as_str())
            .collect();
        assert_eq!(wake_keys, vec!["boot-dying-waiting:t-top-wait:1"]);
    }

    #[test]
    fn queued_lead_with_unfinished_turn_or_live_children_resumes_on_boot() {
        let queued_lead_with_input = mk_task("lead-queued-in", "proj-a:implicit", TaskStatus::Queued);
        let queued_lead_with_child = mk_task("lead-queued-kids", "proj-a:implicit", TaskStatus::Queued);
        let mut live_child = mk_task("child-running", "proj-a:implicit", TaskStatus::Running);
        live_child.parent_task_id = Some("lead-queued-kids".into());
        let queued_unstarted = mk_task("queued-idle", "proj-a:implicit", TaskStatus::Queued);

        let plan = resolve_boot_recovery_plan(
            &[
                queued_lead_with_input,
                queued_lead_with_child,
                live_child,
                queued_unstarted,
            ],
            &[],
            &HashSet::from(["lead-queued-in".to_string()]),
            &HashSet::new(),
            &HashSet::new(),
            &HashSet::new(),
        );
        let resumed_ids: Vec<&str> = plan.resume_tasks.iter().map(|r| r.task_id.as_str()).collect();
        assert_eq!(resumed_ids, vec!["lead-queued-in", "lead-queued-kids", "child-running"]);
    }

    #[test]
    fn boot_recovery_never_reopens_settled_or_stopped_explicit_session_on_restart() {
        let mut main_closed = mk_task("t-main", "proj-a:explicit", TaskStatus::Succeeded);
        main_closed.stage = Some(TaskStage::Closed);
        main_closed.updated_at = "2026-12-20T09:31:38Z".into();

        let mut lead_rfr = mk_task("t-lead", "proj-a:implicit", TaskStatus::ReadyForReview);
        lead_rfr.project_id = Some("proj-a".into());
        lead_rfr.current_owner = Some("proj-a:explicit".into());
        lead_rfr.updated_at = "2026-12-20T09:30:05Z".into();

        let mut main_stopped = mk_task("t-stopped-main", "proj-b:explicit", TaskStatus::Stopped);
        main_stopped.project_id = Some("proj-b".into());
        main_stopped.stage = Some(TaskStage::Closed);
        main_stopped.updated_at = "2026-12-18T10:00:00Z".into();

        let mut lead_b_rfr = mk_task("t-lead-b", "proj-b:implicit", TaskStatus::ReadyForReview);
        lead_b_rfr.project_id = Some("proj-b".into());
        lead_b_rfr.current_owner = Some("proj-b:explicit".into());
        lead_b_rfr.updated_at = "2026-12-18T11:00:00Z".into();

        let plan = resolve_boot_recovery_plan(
            &[main_closed, lead_rfr, main_stopped, lead_b_rfr],
            &[],
            &HashSet::new(),
            &HashSet::new(),
            &HashSet::new(),
            &HashSet::new(),
        );
        assert!(
            plan.wake_holders.is_empty(),
            "settled/stopped Explicit sessions must NOT be woken on restart: {:?}",
            plan.wake_holders
        );
    }
}
