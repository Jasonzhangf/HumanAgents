//! Cross-subject shared classifier / walker primitives (pure, zero IO).
//! Consolidated from duplicated Subject-local loops (SharedMainSessionClassifierChip,
//! TaskAncestryWalkerChip, ActorProjectAttributionChip).

use ha_types::TaskSnapshot;
use std::collections::{HashMap, HashSet};

/// SharedMainSessionClassifierChip: root control-plane task (no parent, control-plane runtime slot).
pub fn shared_main_session_classifier(snap: &TaskSnapshot) -> bool {
    snap.parent_task_id.is_none()
        && shared_actor_role_identity(
            crate::fsm::effective_runtime_slot(snap),
            snap.subagent_role,
            snap.is_design_member(),
        )
        .is_control_plane
}

/// TaskAncestryWalkerChip: walk `parent_task_id` chain up to `max_hops` (cycle-safe).
pub fn task_ancestry_root(
    tasks: &HashMap<String, TaskSnapshot>,
    task_id: &str,
    max_hops: usize,
) -> String {
    let mut cur = task_id.to_string();
    for _ in 0..max_hops {
        let Some(parent) = tasks
            .get(&cur)
            .and_then(|t| t.parent_task_id.as_deref())
            .filter(|p| !p.trim().is_empty() && *p != cur.as_str())
        else {
            break;
        };
        cur = parent.to_string();
    }
    cur
}

/// TaskAncestryWalkerChip: whether snapshot and all ancestors are Closed, with depth walked.
pub fn task_ancestry_all_closed_with_depth(
    tasks: &HashMap<String, TaskSnapshot>,
    snap: &TaskSnapshot,
    closed: impl Fn(&TaskSnapshot) -> bool,
) -> (bool, usize) {
    if !closed(snap) {
        return (false, 0);
    }
    let mut depth = 0usize;
    let mut cursor = snap.parent_task_id.as_deref();
    let mut seen = HashSet::new();
    seen.insert(snap.task_id.as_str());
    while let Some(pid) = cursor {
        if !seen.insert(pid) {
            return (false, depth);
        }
        depth += 1;
        match tasks.get(pid) {
            Some(parent) if closed(parent) => cursor = parent.parent_task_id.as_deref(),
            Some(_) => return (false, depth),
            None => return (true, depth),
        }
    }
    (true, depth)
}

/// ActorProjectAttributionChip: first non-global project id from an actor key list.
pub fn actor_project_attribution<'a>(
    keys: impl IntoIterator<Item = Option<&'a str>>,
    is_global: impl Fn(&str) -> bool,
) -> Option<&'a str> {
    keys.into_iter().flatten().find_map(|key| {
        let trimmed = key.trim();
        let (proj, _) = trimmed.split_once(':')?;
        (!proj.is_empty() && !is_global(proj)).then_some(proj)
    })
}

// ---- Formal chip circuits for shared primitives (real pure functions, not passthrough) ----

use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SharedChipPolicyTable;

#[derive(Debug, Clone, Copy)]
pub struct SharedMainSessionClassifierRequest<'a> {
    pub snapshot: &'a TaskSnapshot,
}
fn shared_main_validate<'a>(_c: &SharedChipPolicyTable, r: SharedMainSessionClassifierRequest<'a>) -> Result<SharedMainSessionClassifierRequest<'a>, String> { Ok(r) }
fn shared_main_classify(_c: &SharedChipPolicyTable, r: SharedMainSessionClassifierRequest<'_>) -> Result<bool, String> { Ok(shared_main_session_classifier(r.snapshot)) }
#[compile_chips(typed)]
pub fn shared_main_session_classifier_chip<'a>() -> impl CompositeChip<SharedChipPolicyTable, SharedMainSessionClassifierRequest<'a>, bool> {
    StaticChain::bind_chips("SharedMainSessionClassifierChip", "task_snapshot_ref", "shared_main_session_bool", [
        Chip::new("ValidateSharedMainSessionClassifierChip", "task_snapshot_ref", "validated_main_session", Effect::Pure, shared_main_validate),
        Chip::new("SharedMainSessionClassifierChip", "validated_main_session", "shared_main_session_bool", Effect::Pure, shared_main_classify),
    ])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AncestryCloseMode {
    ClosedOnly,
    #[default]
    Terminal,
}

#[derive(Debug, Clone, Copy)]
pub struct TaskAncestryWalkerRequest<'a> {
    pub tasks: &'a HashMap<String, TaskSnapshot>,
    pub task_id: &'a str,
    pub snapshot: Option<&'a TaskSnapshot>,
    pub max_hops: usize,
    pub close_mode: AncestryCloseMode,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskAncestryWalkerOutput { pub root_id: String, pub all_closed: bool, pub depth: usize }
fn ancestry_validate<'a>(_c: &SharedChipPolicyTable, r: TaskAncestryWalkerRequest<'a>) -> Result<TaskAncestryWalkerRequest<'a>, String> { Ok(r) }
fn ancestry_walk(_c: &SharedChipPolicyTable, r: TaskAncestryWalkerRequest<'_>) -> Result<TaskAncestryWalkerOutput, String> {
    let root_id = task_ancestry_root(r.tasks, r.task_id, r.max_hops);
    let snap_opt = r.snapshot.or_else(|| r.tasks.get(r.task_id));
    let (all_closed, depth) = match snap_opt {
        Some(snap) => task_ancestry_all_closed_with_depth(r.tasks, snap, |t| match r.close_mode {
            AncestryCloseMode::ClosedOnly => t.stage == Some(ha_types::TaskStage::Closed),
            AncestryCloseMode::Terminal => t.status.is_terminal(),
        }),
        None => (false, 0),
    };
    Ok(TaskAncestryWalkerOutput { root_id, all_closed, depth })
}
#[compile_chips(typed)]
pub fn task_ancestry_walker_chip<'a>() -> impl CompositeChip<SharedChipPolicyTable, TaskAncestryWalkerRequest<'a>, TaskAncestryWalkerOutput> {
    StaticChain::bind_chips("TaskAncestryWalkerChip", "task_map_and_start_id", "ancestor_walk_result", [
        Chip::new("ValidateTaskAncestryWalkerChip", "task_map_and_start_id", "validated_ancestry_walk", Effect::Pure, ancestry_validate),
        Chip::new("TaskAncestryWalkerChip", "validated_ancestry_walk", "ancestor_walk_result", Effect::Pure, ancestry_walk),
    ])
}

#[derive(Debug, Clone, Default)]
pub struct ActorProjectAttributionRequest<'a> { pub keys: Vec<Option<&'a str>> }
fn actor_validate<'a>(_c: &SharedChipPolicyTable, r: ActorProjectAttributionRequest<'a>) -> Result<ActorProjectAttributionRequest<'a>, String> { Ok(r) }
fn actor_attr(_c: &SharedChipPolicyTable, r: ActorProjectAttributionRequest<'_>) -> Result<Option<String>, String> {
    Ok(actor_project_attribution(r.keys.iter().copied(), ha_types::is_global_project).map(str::to_string))
}
#[compile_chips(typed)]
pub fn actor_project_attribution_chip<'a>() -> impl CompositeChip<SharedChipPolicyTable, ActorProjectAttributionRequest<'a>, Option<String>> {
    StaticChain::bind_chips("ActorProjectAttributionChip", "actor_keys", "attributed_project_id", [
        Chip::new("ValidateActorProjectAttributionChip", "actor_keys", "validated_actor_attribution", Effect::Pure, actor_validate),
        Chip::new("ActorProjectAttributionChip", "validated_actor_attribution", "attributed_project_id", Effect::Pure, actor_attr),
    ])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct S5ToolBatchPolicyTable { pub enforcement_hard: bool, pub max_tool_calls: usize, pub max_changed_files: usize, pub max_changes: usize, pub with_diff: usize, pub max_diff_chars: usize }

#[derive(Debug, Clone, Default)]
pub struct S5ToolBatchBudgetRequest { pub used_calls: usize, pub existing_paths: Vec<String>, pub call_write_paths: Vec<Option<String>> }
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct S5ToolBatchBudgetOutput { pub consumed_calls: usize, pub denials: Vec<(usize, String)> }
fn s5_budget_validate(_c: &S5ToolBatchPolicyTable, r: S5ToolBatchBudgetRequest) -> Result<S5ToolBatchBudgetRequest, String> { Ok(r) }
fn s5_budget_decide(c: &S5ToolBatchPolicyTable, r: S5ToolBatchBudgetRequest) -> Result<S5ToolBatchBudgetOutput, String> {
    if !c.enforcement_hard {
        return Ok(S5ToolBatchBudgetOutput {
            consumed_calls: r.call_write_paths.len(),
            denials: Vec::new(),
        });
    }
    let remaining = c.max_tool_calls.saturating_sub(r.used_calls);
    let consumed_calls = r.call_write_paths.len().min(remaining);
    let mut changed: std::collections::BTreeSet<String> = r.existing_paths.into_iter().collect();
    let mut denials = Vec::new();
    for (idx, path_opt) in r.call_write_paths.iter().enumerate() {
        if idx >= remaining {
            denials.push((
                idx,
                format!(
                    "[role turn budget denied: max_tool_calls={} already consumed={}]",
                    c.max_tool_calls, r.used_calls
                ),
            ));
            continue;
        }
        if let Some(path) = path_opt {
            if !changed.contains(path) && changed.len() >= c.max_changed_files {
                denials.push((
                    idx,
                    format!(
                        "[role turn budget denied: max_changed_files={} reached for `{}`]",
                        c.max_changed_files, path
                    ),
                ));
                continue;
            }
            changed.insert(path.clone());
        }
    }
    Ok(S5ToolBatchBudgetOutput { consumed_calls, denials })
}

fn clip_chars_pure(text: &str, max_chars: usize, suffix: &str) -> (String, bool) {
    if text.chars().count() <= max_chars {
        return (text.to_string(), false);
    }
    let mut cut: String = text.chars().take(max_chars).collect();
    cut.push_str(suffix);
    (cut, true)
}

/// Single owner for bounded/deduped turn file-change persistence.
pub fn shared_bound_file_changes_for_persistence(
    changes: &[ha_types::FileChangeRecord],
    max_changes: usize,
    with_diff: usize,
    max_diff_chars: usize,
) -> Vec<ha_types::FileChangeRecord> {
    if changes.is_empty() {
        return Vec::new();
    }
    let mut by_path: std::collections::BTreeMap<String, ha_types::FileChangeRecord> =
        std::collections::BTreeMap::new();
    let mut order = Vec::new();
    for rec in changes {
        if let Some(existing) = by_path.get_mut(&rec.path) {
            let proved_before = existing.byte_evidence.as_ref().is_some_and(|e| e.proves_change());
            let mut next = rec.clone();
            if proved_before && !next.byte_evidence.as_ref().is_some_and(|e| e.proves_change()) {
                next.byte_evidence = existing.byte_evidence.clone();
            }
            *existing = next;
        } else {
            order.push(rec.path.clone());
            by_path.insert(rec.path.clone(), rec.clone());
        }
    }
    let mut proving = Vec::new();
    let mut others = Vec::new();
    for path in order {
        if let Some(rec) = by_path.remove(&path) {
            if ha_types::file_changes_prove_delivery(
                std::slice::from_ref(&rec),
                ha_types::DeliveryPolicyVersion::Current,
            ) {
                proving.push(rec);
            } else {
                others.push(rec);
            }
        }
    }
    let mut out = Vec::with_capacity((proving.len() + others.len()).min(max_changes));
    for (idx, mut rec) in proving.into_iter().chain(others).take(max_changes).enumerate() {
        rec.diff = if idx < with_diff {
            rec.diff
                .as_deref()
                .map(|d| clip_chars_pure(d, max_diff_chars, "\n... (diff truncated)").0)
        } else {
            None
        };
        out.push(rec);
    }
    out
}
#[compile_chips(typed)]
pub fn s5_tool_batch_budget_and_file_change_chip() -> impl CompositeChip<S5ToolBatchPolicyTable, S5ToolBatchBudgetRequest, S5ToolBatchBudgetOutput> {
    StaticChain::bind_chips("S5ToolBatchBudgetAndFileChangeChip", "tool_batch_and_edits", "budget_denials_and_bound_changes", [
        Chip::new("ValidateS5ToolBatchBudgetAndFileChangeChip", "tool_batch_and_edits", "validated_tool_batch", Effect::Pure, s5_budget_validate),
        Chip::new("S5ToolBatchBudgetAndFileChangeChip", "validated_tool_batch", "budget_denials_and_bound_changes", Effect::Pure, s5_budget_decide),
    ])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct S4WakePolicyTable { pub idle_debounce_ms: u64 }
pub const S4_WAKE_POLICY_TABLE: S4WakePolicyTable = S4WakePolicyTable { idle_debounce_ms: 25 };

#[derive(Debug, Clone, Copy, Default)]
pub struct S4TimerWakeRequest { pub timer_present: bool, pub target_inactive_or_delivered: bool, pub agent_paused: bool, pub agent_busy: bool, pub idle_debounce_satisfied: bool }
fn s4_wake_validate(_c: &S4WakePolicyTable, r: S4TimerWakeRequest) -> Result<S4TimerWakeRequest, String> { Ok(r) }
fn s4_wake_decide(_c: &S4WakePolicyTable, r: S4TimerWakeRequest) -> Result<crate::fsm::TimerFireAdmissionAction, String> {
    crate::subjects::s4_execution::timer_wake_settlement_action(r.timer_present, r.target_inactive_or_delivered, r.agent_paused, r.agent_busy, r.idle_debounce_satisfied)
}
#[compile_chips(typed)]
pub fn s4_timer_wake_settlement_chip() -> impl CompositeChip<S4WakePolicyTable, S4TimerWakeRequest, crate::fsm::TimerFireAdmissionAction> {
    StaticChain::bind_chips("S4TimerWakeSettlementChip", "timer_wake_request", "timer_wake_settlement", [
        Chip::new("ValidateS4TimerWakeSettlementChip", "timer_wake_request", "validated_timer_wake", Effect::Pure, s4_wake_validate),
        Chip::new("S4TimerWakeSettlementChip", "validated_timer_wake", "timer_wake_settlement", Effect::Pure, s4_wake_decide),
    ])
}

#[derive(Debug, Clone, Copy)]
pub struct S4DependencySelectorRequest { pub archived: bool, pub status: ha_types::TaskStatus, pub paused: bool, pub depends_on_task_id: bool, pub active: bool, pub queued: bool }
fn s4_dep_validate(_c: &S4WakePolicyTable, r: S4DependencySelectorRequest) -> Result<S4DependencySelectorRequest, String> { Ok(r) }
fn s4_dep_select(_c: &S4WakePolicyTable, r: S4DependencySelectorRequest) -> Result<bool, String> {
    Ok(crate::subjects::s4_execution::dependency_dependent_candidate(r.archived, r.status, r.paused, r.depends_on_task_id, r.active, r.queued))
}
#[compile_chips(typed)]
pub fn s4_dependency_dependents_selector_chip() -> impl CompositeChip<S4WakePolicyTable, S4DependencySelectorRequest, bool> {
    StaticChain::bind_chips("S4DependencyDependentsSelectorChip", "completed_task_and_graph", "dependent_tasks", [
        Chip::new("ValidateS4DependencyDependentsSelectorChip", "completed_task_and_graph", "validated_dependents", Effect::Pure, s4_dep_validate),
        Chip::new("S4DependencyDependentsSelectorChip", "validated_dependents", "dependent_tasks", Effect::Pure, s4_dep_select),
    ])
}

// ============================================================================
// Phase 1 Solid Shared L0 / L1 Micro-Chips
// ============================================================================

/// L0-1: Universal ontology-bound FSM transition evaluation chip shared by all FSMs.
pub struct SharedFsmTransitionPolicy<S: Copy + Eq + Ord + 'static, Op: Copy + Eq + Ord + 'static, Ctx: 'static> {
    pub table: &'static pipeline_runtime::ontology::Transitions<'static, S, Op, Ctx>,
    pub deny_reason: fn(S, Op) -> &'static str,
}

pub struct SharedFsmTransitionRequest<'a, S: Copy + Eq + Ord, Op: Copy + Eq + Ord, Ctx> {
    pub state: S,
    pub op: Op,
    pub ctx: &'a Ctx,
}

fn shared_fsm_validate<'a, S: Copy + Eq + Ord + 'static, Op: Copy + Eq + Ord + 'static, Ctx: 'static>(
    _c: &SharedFsmTransitionPolicy<S, Op, Ctx>,
    r: SharedFsmTransitionRequest<'a, S, Op, Ctx>,
) -> Result<SharedFsmTransitionRequest<'a, S, Op, Ctx>, String> {
    Ok(r)
}

fn shared_fsm_eval<S: Copy + Eq + Ord + 'static, Op: Copy + Eq + Ord + 'static, Ctx: 'static>(
    c: &SharedFsmTransitionPolicy<S, Op, Ctx>,
    r: SharedFsmTransitionRequest<'_, S, Op, Ctx>,
) -> Result<S, String> {
    match c.table.transition(r.state, r.op, r.ctx) {
        Ok(next) => Ok(next),
        Err("ONTOLOGY_TRANSITION_MISSING") => Err((c.deny_reason)(r.state, r.op).to_string()),
        Err(code) => Err(code.to_string()),
    }
}

#[compile_chips(typed)]
pub fn shared_fsm_transition_chip<
    'a,
    S: Copy + Eq + Ord + 'static,
    Op: Copy + Eq + Ord + 'static,
    Ctx: 'static,
>() -> impl CompositeChip<SharedFsmTransitionPolicy<S, Op, Ctx>, SharedFsmTransitionRequest<'a, S, Op, Ctx>, S> {
    StaticChain::bind_chips(
        "SharedFsmTransitionChip",
        "fsm_transition_request",
        "fsm_next_state",
        [
            Chip::new(
                "ValidateSharedFsmTransitionChip",
                "fsm_transition_request",
                "validated_fsm_transition",
                Effect::Pure,
                shared_fsm_validate,
            ),
            Chip::new(
                "SharedFsmTransitionChip",
                "validated_fsm_transition",
                "fsm_next_state",
                Effect::Pure,
                shared_fsm_eval,
            ),
        ],
    )
}

/// L0-2: Universal clock-skew-safe time window / timeout / cooldown / stall chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharedTimeWindowPolicyTable {
    pub zero_window_expires_immediately: bool,
}

pub const SHARED_TIME_WINDOW_POLICY_TABLE: SharedTimeWindowPolicyTable =
    SharedTimeWindowPolicyTable {
        zero_window_expires_immediately: true,
    };

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SharedTimeWindowRequest {
    pub now_ms: u64,
    pub anchor_ms: u64,
    pub window_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SharedTimeWindowOutcome {
    pub elapsed_ms: u64,
    pub remaining_ms: u64,
    pub expired: bool,
}

pub fn eval_shared_time_window(now_ms: u64, anchor_ms: u64, window_ms: u64) -> SharedTimeWindowOutcome {
    shared_time_window_chip()
        .run(
            &SHARED_TIME_WINDOW_POLICY_TABLE,
            SharedTimeWindowRequest {
                now_ms,
                anchor_ms,
                window_ms,
            },
        )
        .expect("SharedTimeWindowChip is infallible for valid u64 timestamps")
}

fn shared_time_window_validate(
    _c: &SharedTimeWindowPolicyTable,
    r: SharedTimeWindowRequest,
) -> Result<SharedTimeWindowRequest, String> {
    Ok(r)
}

fn shared_time_window_eval(
    c: &SharedTimeWindowPolicyTable,
    r: SharedTimeWindowRequest,
) -> Result<SharedTimeWindowOutcome, String> {
    let elapsed_ms = r.now_ms.saturating_sub(r.anchor_ms);
    if r.window_ms == 0 {
        return Ok(SharedTimeWindowOutcome {
            elapsed_ms,
            remaining_ms: 0,
            expired: c.zero_window_expires_immediately,
        });
    }
    let remaining_ms = r.window_ms.saturating_sub(elapsed_ms);
    Ok(SharedTimeWindowOutcome {
        elapsed_ms,
        remaining_ms,
        expired: elapsed_ms >= r.window_ms,
    })
}

#[compile_chips(typed)]
pub fn shared_time_window_chip(
) -> impl CompositeChip<SharedTimeWindowPolicyTable, SharedTimeWindowRequest, SharedTimeWindowOutcome>
{
    StaticChain::bind_chips(
        "SharedTimeWindowChip",
        "time_window_request",
        "time_window_outcome",
        [
            Chip::new(
                "ValidateSharedTimeWindowChip",
                "time_window_request",
                "validated_time_window",
                Effect::Pure,
                shared_time_window_validate,
            ),
            Chip::new(
                "SharedTimeWindowChip",
                "validated_time_window",
                "time_window_outcome",
                Effect::Pure,
                shared_time_window_eval,
            ),
        ],
    )
}

/// L1-1: Shared actor role identity & control-plane classifier chip.
#[derive(Debug, Clone, Copy)]
pub struct SharedActorRoleRequest<'a> {
    pub actor_key: &'a str,
    pub subagent_role: Option<ha_types::SubagentRole>,
    pub is_design_member: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharedActorRoleIdentity {
    pub is_ceo: bool,
    pub is_explicit: bool,
    pub is_implicit: bool,
    pub is_reviewer: bool,
    pub is_worker: bool,
    pub is_control_plane: bool,
}

pub fn shared_actor_role_identity(
    actor_key: &str,
    subagent_role: Option<ha_types::SubagentRole>,
    is_design_member: bool,
) -> SharedActorRoleIdentity {
    shared_actor_role_chip()
        .run(
            &SharedChipPolicyTable,
            SharedActorRoleRequest {
                actor_key,
                subagent_role,
                is_design_member,
            },
        )
        .expect("SharedActorRoleChip is infallible")
}

fn shared_actor_role_validate<'a>(
    _c: &SharedChipPolicyTable,
    r: SharedActorRoleRequest<'a>,
) -> Result<SharedActorRoleRequest<'a>, String> {
    Ok(r)
}

fn shared_actor_role_eval(
    _c: &SharedChipPolicyTable,
    r: SharedActorRoleRequest<'_>,
) -> Result<SharedActorRoleIdentity, String> {
    let policy =
        crate::fsm::lookup_role_policy_for_key(r.actor_key, r.subagent_role, r.is_design_member);
    let slot = r.actor_key.trim().rsplit(':').next().unwrap_or("").trim();
    let is_ceo = slot.eq_ignore_ascii_case("ceo");
    let is_explicit = slot.eq_ignore_ascii_case("explicit");
    let is_implicit = slot.eq_ignore_ascii_case("implicit") && r.subagent_role.is_none();
    let is_reviewer = matches!(r.subagent_role, Some(ha_types::SubagentRole::Reviewer));
    let is_worker = matches!(r.subagent_role, Some(ha_types::SubagentRole::Worker));
    Ok(SharedActorRoleIdentity {
        is_ceo,
        is_explicit,
        is_implicit,
        is_reviewer,
        is_worker,
        is_control_plane: policy.is_control_plane_slot,
    })
}

#[compile_chips(typed)]
pub fn shared_actor_role_chip<'a>(
) -> impl CompositeChip<SharedChipPolicyTable, SharedActorRoleRequest<'a>, SharedActorRoleIdentity>
{
    StaticChain::bind_chips(
        "SharedActorRoleChip",
        "actor_role_request",
        "actor_role_identity",
        [
            Chip::new(
                "ValidateSharedActorRoleChip",
                "actor_role_request",
                "validated_actor_role",
                Effect::Pure,
                shared_actor_role_validate,
            ),
            Chip::new(
                "SharedActorRoleChip",
                "validated_actor_role",
                "actor_role_identity",
                Effect::Pure,
                shared_actor_role_eval,
            ),
        ],
    )
}

/// L1-2: Declarative table-driven task lifecycle predicate chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskLifecyclePredicateRow {
    pub status: ha_types::TaskStatus,
    pub flags: SharedTaskLifecycleFlags,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SharedTaskLifecycleFlags {
    pub is_terminal: bool,
    pub is_live: bool,
    pub is_waiting_or_paused: bool,
    pub is_closed_success: bool,
    pub is_failed_or_cancelled: bool,
}

pub const TASK_LIFECYCLE_PREDICATE_TABLE: &[TaskLifecyclePredicateRow] = &[
    TaskLifecyclePredicateRow {
        status: ha_types::TaskStatus::Created,
        flags: SharedTaskLifecycleFlags {
            is_terminal: false,
            is_live: true,
            is_waiting_or_paused: false,
            is_closed_success: false,
            is_failed_or_cancelled: false,
        },
    },
    TaskLifecyclePredicateRow {
        status: ha_types::TaskStatus::Queued,
        flags: SharedTaskLifecycleFlags {
            is_terminal: false,
            is_live: true,
            is_waiting_or_paused: false,
            is_closed_success: false,
            is_failed_or_cancelled: false,
        },
    },
    TaskLifecyclePredicateRow {
        status: ha_types::TaskStatus::Running,
        flags: SharedTaskLifecycleFlags {
            is_terminal: false,
            is_live: true,
            is_waiting_or_paused: false,
            is_closed_success: false,
            is_failed_or_cancelled: false,
        },
    },
    TaskLifecyclePredicateRow {
        status: ha_types::TaskStatus::Waiting,
        flags: SharedTaskLifecycleFlags {
            is_terminal: false,
            is_live: true,
            is_waiting_or_paused: true,
            is_closed_success: false,
            is_failed_or_cancelled: false,
        },
    },
    TaskLifecyclePredicateRow {
        status: ha_types::TaskStatus::Blocked,
        flags: SharedTaskLifecycleFlags {
            is_terminal: false,
            is_live: true,
            is_waiting_or_paused: true,
            is_closed_success: false,
            is_failed_or_cancelled: false,
        },
    },
    TaskLifecyclePredicateRow {
        status: ha_types::TaskStatus::ReadyForReview,
        flags: SharedTaskLifecycleFlags {
            is_terminal: false,
            is_live: true,
            is_waiting_or_paused: false,
            is_closed_success: false,
            is_failed_or_cancelled: false,
        },
    },
    TaskLifecyclePredicateRow {
        status: ha_types::TaskStatus::Succeeded,
        flags: SharedTaskLifecycleFlags {
            is_terminal: true,
            is_live: false,
            is_waiting_or_paused: false,
            is_closed_success: true,
            is_failed_or_cancelled: false,
        },
    },
    TaskLifecyclePredicateRow {
        status: ha_types::TaskStatus::Stopped,
        flags: SharedTaskLifecycleFlags {
            is_terminal: true,
            is_live: false,
            is_waiting_or_paused: false,
            is_closed_success: false,
            is_failed_or_cancelled: true,
        },
    },
    TaskLifecyclePredicateRow {
        status: ha_types::TaskStatus::Failed,
        flags: SharedTaskLifecycleFlags {
            is_terminal: true,
            is_live: false,
            is_waiting_or_paused: false,
            is_closed_success: false,
            is_failed_or_cancelled: true,
        },
    },
];

#[derive(Debug, Clone, Copy)]
pub struct TaskLifecyclePredicatePolicy {
    pub table: &'static [TaskLifecyclePredicateRow],
}

pub const TASK_LIFECYCLE_PREDICATE_POLICY: TaskLifecyclePredicatePolicy =
    TaskLifecyclePredicatePolicy {
        table: TASK_LIFECYCLE_PREDICATE_TABLE,
    };

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharedTaskLifecycleRequest {
    pub status: ha_types::TaskStatus,
}

pub fn shared_task_lifecycle_flags(status: ha_types::TaskStatus) -> SharedTaskLifecycleFlags {
    shared_task_lifecycle_chip()
        .run(
            &TASK_LIFECYCLE_PREDICATE_POLICY,
            SharedTaskLifecycleRequest { status },
        )
        .expect("TASK_LIFECYCLE_PREDICATE_TABLE covers every TaskStatus variant")
}

fn shared_task_lifecycle_validate(
    _c: &TaskLifecyclePredicatePolicy,
    r: SharedTaskLifecycleRequest,
) -> Result<SharedTaskLifecycleRequest, String> {
    Ok(r)
}

fn shared_task_lifecycle_eval(
    c: &TaskLifecyclePredicatePolicy,
    r: SharedTaskLifecycleRequest,
) -> Result<SharedTaskLifecycleFlags, String> {
    appsdk_table_engine::find_rule(c.table, |row| row.status == r.status)
        .map_err(|e| format!("TASK_LIFECYCLE_PREDICATE_TABLE conflict: {e}"))?
        .map(|row| row.flags)
        .ok_or_else(|| format!("TASK_LIFECYCLE_PREDICATE_TABLE missing status {:?}", r.status))
}

#[compile_chips(typed)]
pub fn shared_task_lifecycle_chip(
) -> impl CompositeChip<TaskLifecyclePredicatePolicy, SharedTaskLifecycleRequest, SharedTaskLifecycleFlags>
{
    StaticChain::bind_chips(
        "SharedTaskLifecycleChip",
        "task_lifecycle_request",
        "task_lifecycle_flags",
        [
            Chip::new(
                "ValidateSharedTaskLifecycleChip",
                "task_lifecycle_request",
                "validated_task_lifecycle",
                Effect::Pure,
                shared_task_lifecycle_validate,
            ),
            Chip::new(
                "SharedTaskLifecycleChip",
                "validated_task_lifecycle",
                "task_lifecycle_flags",
                Effect::Pure,
                shared_task_lifecycle_eval,
            ),
        ],
    )
}

// ============================================================================
// Phase 2 Solid Shared L1 Micro-Chips (ProjectScope & ReviewReceipt)
// ============================================================================

/// L1-3: Unified project-scope attribution & target matching chip.
#[derive(Debug, Clone, Default)]
pub struct SharedProjectScopeRequest<'a> {
    pub target_project_id: &'a str,
    pub task_project_id: Option<&'a str>,
    pub actor_keys: Vec<Option<&'a str>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SharedProjectScopeOutcome {
    pub effective_project_id: Option<String>,
    pub matches_target: bool,
    pub is_global_only: bool,
}

pub fn shared_task_in_project_scope(task: &TaskSnapshot, target_project_id: &str) -> bool {
    shared_project_scope_chip()
        .run(
            &SharedChipPolicyTable,
            SharedProjectScopeRequest {
                target_project_id,
                task_project_id: task.project_id.as_deref(),
                actor_keys: vec![
                    task.agent_key.as_deref(),
                    task.current_owner.as_deref(),
                    task.creator_id.as_deref(),
                ],
            },
        )
        .map(|out| out.matches_target)
        .unwrap_or(false)
}

fn shared_project_scope_validate<'a>(
    _c: &SharedChipPolicyTable,
    r: SharedProjectScopeRequest<'a>,
) -> Result<SharedProjectScopeRequest<'a>, String> {
    Ok(r)
}

fn shared_project_scope_eval(
    _c: &SharedChipPolicyTable,
    r: SharedProjectScopeRequest<'_>,
) -> Result<SharedProjectScopeOutcome, String> {
    let explicit = r
        .task_project_id
        .map(str::trim)
        .filter(|p| !p.is_empty());
    let explicit_global = explicit.is_some_and(ha_types::is_global_project);
    let attributed = if let Some(project_id) = explicit.filter(|p| !ha_types::is_global_project(p)) {
        Some(ha_types::canonical_project_id(project_id))
    } else if explicit_global {
        // An explicit `global` task project is authoritative and must never silently fall
        // back to actor/creator project attribution.
        None
    } else {
        actor_project_attribution(r.actor_keys.iter().copied(), ha_types::is_global_project)
            .map(ha_types::canonical_project_id)
    };
    let target_raw = r.target_project_id.trim();
    let target = ha_types::canonical_project_id(target_raw);
    let actor_has_global = r.actor_keys.iter().flatten().any(|key| {
        key.trim().split_once(':').is_some_and(|(project_id, _)| {
            !project_id.is_empty() && ha_types::is_global_project(project_id)
        })
    });
    let matches_target = if target_raw.is_empty() {
        false
    } else if let Some(project_id) = attributed {
        project_id.eq_ignore_ascii_case(target)
    } else {
        target == ha_types::DEFAULT_GLOBAL_PROJECT_ID && (explicit_global || actor_has_global)
    };
    Ok(SharedProjectScopeOutcome {
        effective_project_id: attributed.map(str::to_string),
        matches_target,
        is_global_only: attributed.is_none(),
    })
}

#[compile_chips(typed)]
pub fn shared_project_scope_chip<'a>(
) -> impl CompositeChip<SharedChipPolicyTable, SharedProjectScopeRequest<'a>, SharedProjectScopeOutcome>
{
    StaticChain::bind_chips(
        "SharedProjectScopeChip",
        "project_scope_request",
        "project_scope_outcome",
        [
            Chip::new(
                "ValidateSharedProjectScopeChip",
                "project_scope_request",
                "validated_project_scope",
                Effect::Pure,
                shared_project_scope_validate,
            ),
            Chip::new(
                "SharedProjectScopeChip",
                "validated_project_scope",
                "project_scope_outcome",
                Effect::Pure,
                shared_project_scope_eval,
            ),
        ],
    )
}

/// L1-4: Unified independent review receipt & delivery-version verification chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharedReviewReceiptPolicyTable {
    pub require_independent_reviewer: bool,
    pub require_matching_delivery_version: bool,
    pub require_report_path: bool,
}

pub const SHARED_REVIEW_RECEIPT_POLICY_TABLE: SharedReviewReceiptPolicyTable =
    SharedReviewReceiptPolicyTable {
        require_independent_reviewer: true,
        require_matching_delivery_version: true,
        require_report_path: true,
    };

/// Delivery-version freshness policy for a review receipt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharedReviewVersionPolicy {
    /// Strict remote/UI surface: the receipt must bind the exact current delivery version.
    StrictCurrent,
    /// Closeout settlement: an approved (`ok`) receipt may bind any earlier non-zero version
    /// (never a future or zero version) because a completed review may be settled after wrap-up edits;
    /// non-ok verdicts still require the exact current version.
    CloseoutAllowPriorOk,
}

#[derive(Debug, Clone, Copy)]
pub struct SharedReviewReceiptRequest<'a> {
    pub receipt: &'a ha_types::ReviewReceipt,
    pub expected_task_id: &'a str,
    pub current_delivery_version: u64,
    pub version_policy: SharedReviewVersionPolicy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SharedReviewReceiptOutcome {
    pub is_approved_verdict: bool,
    pub target_matches: bool,
    pub is_self_signed: bool,
    pub is_stale_version: bool,
    pub has_report_path: bool,
    pub is_valid_approval: bool,
}

pub fn shared_evaluate_review_receipt(
    receipt: &ha_types::ReviewReceipt,
    expected_task_id: &str,
    current_delivery_version: u64,
) -> SharedReviewReceiptOutcome {
    shared_evaluate_review_receipt_with_policy(
        receipt,
        expected_task_id,
        current_delivery_version,
        SharedReviewVersionPolicy::StrictCurrent,
    )
}

pub fn shared_evaluate_review_receipt_with_policy(
    receipt: &ha_types::ReviewReceipt,
    expected_task_id: &str,
    current_delivery_version: u64,
    version_policy: SharedReviewVersionPolicy,
) -> SharedReviewReceiptOutcome {
    shared_review_receipt_chip()
        .run(
            &SHARED_REVIEW_RECEIPT_POLICY_TABLE,
            SharedReviewReceiptRequest {
                receipt,
                expected_task_id,
                current_delivery_version,
                version_policy,
            },
        )
        .expect("SharedReviewReceiptChip is infallible")
}

fn shared_review_receipt_validate<'a>(
    _c: &SharedReviewReceiptPolicyTable,
    r: SharedReviewReceiptRequest<'a>,
) -> Result<SharedReviewReceiptRequest<'a>, String> {
    Ok(r)
}

fn shared_review_receipt_eval(
    c: &SharedReviewReceiptPolicyTable,
    r: SharedReviewReceiptRequest<'_>,
) -> Result<SharedReviewReceiptOutcome, String> {
    let expected = r.expected_task_id.trim();
    let reviewer = r.receipt.reviewer_task_id.trim();
    let reviewed = r.receipt.reviewed_task_id.as_deref().map(str::trim);
    let is_approved_verdict = r.receipt.verdict.trim().eq_ignore_ascii_case("ok");
    let is_self_signed = !expected.is_empty() && reviewer == expected;
    let target_matches = !expected.is_empty() && reviewed == Some(expected);
    let is_stale_version = if !c.require_matching_delivery_version {
        false
    } else {
        match (r.version_policy, r.receipt.reviewed_delivery_version) {
            (SharedReviewVersionPolicy::StrictCurrent, Some(v)) => v != r.current_delivery_version,
            // A receipt that fails to bind any delivery version can never prove freshness.
            (SharedReviewVersionPolicy::StrictCurrent, None) => true,
            (SharedReviewVersionPolicy::CloseoutAllowPriorOk, _) if !is_approved_verdict => {
                r.receipt.reviewed_delivery_version != Some(r.current_delivery_version)
            }
            (SharedReviewVersionPolicy::CloseoutAllowPriorOk, Some(v)) => {
                v > r.current_delivery_version || (r.current_delivery_version > 0 && v == 0)
            }
            (SharedReviewVersionPolicy::CloseoutAllowPriorOk, None) => true,
        }
    };
    let has_report_path = r
        .receipt
        .report_path
        .as_deref()
        .map(|p| !p.trim().is_empty())
        .unwrap_or(false);
    let is_valid_approval = is_approved_verdict
        && target_matches
        && (!c.require_independent_reviewer || !is_self_signed)
        && (!c.require_matching_delivery_version || !is_stale_version)
        && (!c.require_report_path || has_report_path);
    Ok(SharedReviewReceiptOutcome {
        is_approved_verdict,
        target_matches,
        is_self_signed,
        is_stale_version,
        has_report_path,
        is_valid_approval,
    })
}

#[compile_chips(typed)]
pub fn shared_review_receipt_chip<'a>() -> impl CompositeChip<SharedReviewReceiptPolicyTable, SharedReviewReceiptRequest<'a>, SharedReviewReceiptOutcome> {
    StaticChain::bind_chips(
        "SharedReviewReceiptChip",
        "review_receipt_request",
        "review_receipt_outcome",
        [
            Chip::new(
                "ValidateSharedReviewReceiptChip",
                "review_receipt_request",
                "validated_review_receipt",
                Effect::Pure,
                shared_review_receipt_validate,
            ),
            Chip::new(
                "SharedReviewReceiptChip",
                "validated_review_receipt",
                "review_receipt_outcome",
                Effect::Pure,
                shared_review_receipt_eval,
            ),
        ],
    )
}

// ============================================================================
// Phase 3 Composite L1 Projection Micro-Chip (TaskCardProjection)
// ============================================================================

/// L1-5: Composed task-card projection summary chip (reuses TaskLifecycle, ActorRole, ReviewReceipt).
#[derive(Debug, Clone, Copy)]
pub struct SharedTaskCardProjectionRequest<'a> {
    pub snapshot: &'a TaskSnapshot,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedTaskCardSummary {
    pub task_id: String,
    pub display_title: String,
    pub role_label: &'static str,
    pub lifecycle: SharedTaskLifecycleFlags,
    pub is_control_plane: bool,
    pub is_awaiting_review: bool,
    pub has_valid_approved_review: bool,
}

pub fn shared_task_card_summary(snapshot: &TaskSnapshot) -> SharedTaskCardSummary {
    shared_task_card_projection_chip()
        .run(
            &SharedChipPolicyTable,
            SharedTaskCardProjectionRequest { snapshot },
        )
        .expect("SharedTaskCardProjectionChip is infallible")
}

fn shared_task_card_validate<'a>(
    _c: &SharedChipPolicyTable,
    r: SharedTaskCardProjectionRequest<'a>,
) -> Result<SharedTaskCardProjectionRequest<'a>, String> {
    Ok(r)
}

fn shared_task_card_project(
    _c: &SharedChipPolicyTable,
    r: SharedTaskCardProjectionRequest<'_>,
) -> Result<SharedTaskCardSummary, String> {
    let snap = r.snapshot;
    let lifecycle = shared_task_lifecycle_flags(snap.status);
    let actor_key = snap
        .current_owner
        .as_deref()
        .or(snap.agent_key.as_deref())
        .unwrap_or("");
    let role_id = shared_actor_role_identity(actor_key, snap.subagent_role, snap.is_design_member());
    let role_label = if role_id.is_worker {
        "worker"
    } else if role_id.is_reviewer {
        "reviewer"
    } else if matches!(snap.subagent_role, Some(ha_types::SubagentRole::Auditor)) {
        "auditor"
    } else if matches!(snap.subagent_role, Some(ha_types::SubagentRole::TechMaster)) {
        "tech_master"
    } else if role_id.is_ceo {
        "ceo"
    } else if role_id.is_explicit {
        "explicit"
    } else if role_id.is_implicit {
        "implicit"
    } else {
        match ha_types::ConsoleAgentRole::from_agent_key(actor_key) {
            ha_types::ConsoleAgentRole::Ceo => "ceo",
            ha_types::ConsoleAgentRole::Explicit => "explicit",
            ha_types::ConsoleAgentRole::Implicit => "implicit",
            ha_types::ConsoleAgentRole::Patrol => "patrol",
            ha_types::ConsoleAgentRole::Memory => "memory",
            ha_types::ConsoleAgentRole::Auditor => "auditor",
            ha_types::ConsoleAgentRole::TechMaster => "tech_master",
        }
    };
    let has_valid_approved_review = snap.review_receipts.iter().any(|rcpt| {
        shared_evaluate_review_receipt(rcpt, &snap.task_id, snap.delivery_version).is_valid_approval
    });
    let is_awaiting_review = snap.status == ha_types::TaskStatus::ReadyForReview;
    Ok(SharedTaskCardSummary {
        task_id: snap.task_id.clone(),
        display_title: snap.title.trim().to_string(),
        role_label,
        lifecycle,
        is_control_plane: role_id.is_control_plane,
        is_awaiting_review,
        has_valid_approved_review,
    })
}

#[compile_chips(typed)]
pub fn shared_task_card_projection_chip<'a>() -> impl CompositeChip<SharedChipPolicyTable, SharedTaskCardProjectionRequest<'a>, SharedTaskCardSummary> {
    StaticChain::bind_chips(
        "SharedTaskCardProjectionChip",
        "task_card_projection_request",
        "task_card_summary",
        [
            Chip::new(
                "ValidateSharedTaskCardProjectionChip",
                "task_card_projection_request",
                "validated_task_card_projection",
                Effect::Pure,
                shared_task_card_validate,
            ),
            Chip::new(
                "SharedTaskCardProjectionChip",
                "validated_task_card_projection",
                "task_card_summary",
                Effect::Pure,
                shared_task_card_project,
            ),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn actor_attribution_skips_global_and_missing() {
        let keys = vec![Some("global:ceo".to_string()), None, Some("proj-1:explicit".to_string())];
        assert_eq!(actor_project_attribution(keys.iter().map(|k| k.as_deref()), |p| p == "global"), Some("proj-1"));
    }
    #[test]
    fn budget_denies_over_call_limit() {
        let c = S5ToolBatchPolicyTable { enforcement_hard: true, max_tool_calls: 2, max_changed_files: 10, max_changes: 10, with_diff: 1, max_diff_chars: 100 };
        let req = S5ToolBatchBudgetRequest { used_calls: 1, existing_paths: vec![], call_write_paths: vec![Some("a".into()), Some("b".into())] };
        let out = s5_budget_decide(&c, req).unwrap();
        assert_eq!(out.consumed_calls, 1);
        assert_eq!(out.denials.len(), 1);
        assert_eq!(out.denials[0].0, 1);
    }
    #[test]
    fn timer_wake_and_dependency_selector_real_decisions() {
        let c = S4_WAKE_POLICY_TABLE;
        let fire = s4_wake_decide(&c, S4TimerWakeRequest { timer_present: true, target_inactive_or_delivered: true, agent_paused: false, agent_busy: false, idle_debounce_satisfied: true });
        assert!(fire.is_ok());
        let sel = s4_dep_select(&c, S4DependencySelectorRequest { archived: false, status: ha_types::TaskStatus::Queued, paused: false, depends_on_task_id: true, active: false, queued: false }).unwrap();
        assert!(sel);
        let sel_archived = s4_dep_select(&c, S4DependencySelectorRequest { archived: true, status: ha_types::TaskStatus::Queued, paused: false, depends_on_task_id: true, active: false, queued: false }).unwrap();
        assert!(!sel_archived);
    }
}
