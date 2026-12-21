// @chip:circuit-pure
//! Cross-subject shared classifier / walker / policy micro-chips (pure, zero IO, zero handwritten branch).
//! Consolidated from duplicated Subject-local loops and governed under `@chip:circuit-pure`
//! using `pipeline_runtime::operators` + `ha_types::sdk_ops` + `@table:decisions`.

use appsdk_chip_compiler::compile_chips;
use ha_types::sdk_ops;
use ha_types::TaskSnapshot;
pub use ha_types::{
    actor_project_attribution, evaluate_task_project_scope, lookup_task_lifecycle_flags,
    shared_task_in_project_scope, task_ancestry_all_closed_with_depth, task_ancestry_root,
    task_ancestry_root_ref, task_has_ancestor, SharedProjectScopeOutcome,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::{cmp, logic, lut, mux};
use std::collections::{BTreeSet, HashMap};

/// SharedMainSessionClassifierChip: root control-plane task (no parent, control-plane runtime slot).
pub fn shared_main_session_classifier(snap: &TaskSnapshot) -> bool {
    ha_types::task_projection_core::is_main_session_task(snap)
}

// ---- Formal chip circuits for shared primitives (real pure functions, not passthrough) ----

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SharedChipPolicyTable;

#[derive(Debug, Clone, Copy)]
pub struct SharedMainSessionClassifierRequest<'a> {
    pub snapshot: &'a TaskSnapshot,
}
fn shared_main_validate<'a>(
    _c: &SharedChipPolicyTable,
    r: SharedMainSessionClassifierRequest<'a>,
) -> Result<SharedMainSessionClassifierRequest<'a>, String> {
    Ok(r)
}
fn shared_main_classify(
    _c: &SharedChipPolicyTable,
    r: SharedMainSessionClassifierRequest<'_>,
) -> Result<bool, String> {
    Ok(shared_main_session_classifier(r.snapshot))
}
#[compile_chips(typed)]
pub fn shared_main_session_classifier_chip<'a>(
) -> impl CompositeChip<SharedChipPolicyTable, SharedMainSessionClassifierRequest<'a>, bool> {
    StaticChain::bind_chips(
        "SharedMainSessionClassifierChip",
        "task_snapshot_ref",
        "shared_main_session_bool",
        [
            Chip::new(
                "ValidateSharedMainSessionClassifierChip",
                "task_snapshot_ref",
                "validated_main_session",
                Effect::Pure,
                shared_main_validate,
            ),
            Chip::new(
                "SharedMainSessionClassifierChip",
                "validated_main_session",
                "shared_main_session_bool",
                Effect::Pure,
                shared_main_classify,
            ),
        ],
    )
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
pub struct TaskAncestryWalkerOutput {
    pub root_id: String,
    pub all_closed: bool,
    pub depth: usize,
}
fn ancestry_validate<'a>(
    _c: &SharedChipPolicyTable,
    r: TaskAncestryWalkerRequest<'a>,
) -> Result<TaskAncestryWalkerRequest<'a>, String> {
    Ok(r)
}
fn ancestry_walk(
    _c: &SharedChipPolicyTable,
    r: TaskAncestryWalkerRequest<'_>,
) -> Result<TaskAncestryWalkerOutput, String> {
    let root_id = task_ancestry_root(r.tasks, r.task_id, r.max_hops);
    let snap_opt = r.snapshot.or_else(|| r.tasks.get(r.task_id));
    let (all_closed, depth) = snap_opt.map_or((false, 0), |snap| {
        task_ancestry_all_closed_with_depth(r.tasks, snap, |t| {
            mux::mux2(
                cmp::eq(r.close_mode, AncestryCloseMode::ClosedOnly),
                cmp::eq(t.stage, Some(ha_types::TaskStage::Closed)),
                t.status.is_terminal(),
            )
        })
    });
    Ok(TaskAncestryWalkerOutput {
        root_id,
        all_closed,
        depth,
    })
}
#[compile_chips(typed)]
pub fn task_ancestry_walker_chip<'a>(
) -> impl CompositeChip<SharedChipPolicyTable, TaskAncestryWalkerRequest<'a>, TaskAncestryWalkerOutput>
{
    StaticChain::bind_chips(
        "TaskAncestryWalkerChip",
        "task_map_and_start_id",
        "ancestor_walk_result",
        [
            Chip::new(
                "ValidateTaskAncestryWalkerChip",
                "task_map_and_start_id",
                "validated_ancestry_walk",
                Effect::Pure,
                ancestry_validate,
            ),
            Chip::new(
                "TaskAncestryWalkerChip",
                "validated_ancestry_walk",
                "ancestor_walk_result",
                Effect::Pure,
                ancestry_walk,
            ),
        ],
    )
}

#[derive(Debug, Clone, Default)]
pub struct ActorProjectAttributionRequest<'a> {
    pub keys: Vec<Option<&'a str>>,
}
fn actor_validate<'a>(
    _c: &SharedChipPolicyTable,
    r: ActorProjectAttributionRequest<'a>,
) -> Result<ActorProjectAttributionRequest<'a>, String> {
    Ok(r)
}
fn actor_attr(
    _c: &SharedChipPolicyTable,
    r: ActorProjectAttributionRequest<'_>,
) -> Result<Option<String>, String> {
    Ok(
        actor_project_attribution(r.keys.iter().copied(), ha_types::is_global_project)
            .map(str::to_string),
    )
}
#[compile_chips(typed)]
pub fn actor_project_attribution_chip<'a>(
) -> impl CompositeChip<SharedChipPolicyTable, ActorProjectAttributionRequest<'a>, Option<String>> {
    StaticChain::bind_chips(
        "ActorProjectAttributionChip",
        "actor_keys",
        "attributed_project_id",
        [
            Chip::new(
                "ValidateActorProjectAttributionChip",
                "actor_keys",
                "validated_actor_attribution",
                Effect::Pure,
                actor_validate,
            ),
            Chip::new(
                "ActorProjectAttributionChip",
                "validated_actor_attribution",
                "attributed_project_id",
                Effect::Pure,
                actor_attr,
            ),
        ],
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct S5ToolBatchPolicyTable {
    pub enforcement_hard: bool,
    pub max_tool_calls: usize,
    pub max_changed_files: usize,
    pub max_changes: usize,
    pub with_diff: usize,
    pub max_diff_chars: usize,
}

#[derive(Debug, Clone, Default)]
pub struct S5ToolBatchBudgetRequest {
    pub used_calls: usize,
    pub existing_paths: Vec<String>,
    pub call_write_paths: Vec<Option<String>>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct S5ToolBatchBudgetOutput {
    pub consumed_calls: usize,
    pub denials: Vec<(usize, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum S5CallBudgetAction {
    DenyMaxToolCalls,
    DenyMaxChangedFiles,
    AdmitAndTrackWrite,
    AdmitReadOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct S5CallBudgetRule {
    over_call_limit: bool,
    has_write_path: Option<bool>,
    exceeds_changed_files: Option<bool>,
    action: S5CallBudgetAction,
}

// @table:decisions object=S5ToolBatchBudget module=shared_chips
const S5_CALL_BUDGET_DECISION_TABLE: &[S5CallBudgetRule] = &[
    S5CallBudgetRule {
        over_call_limit: true,
        has_write_path: None,
        exceeds_changed_files: None,
        action: S5CallBudgetAction::DenyMaxToolCalls,
    },
    S5CallBudgetRule {
        over_call_limit: false,
        has_write_path: Some(true),
        exceeds_changed_files: Some(true),
        action: S5CallBudgetAction::DenyMaxChangedFiles,
    },
    S5CallBudgetRule {
        over_call_limit: false,
        has_write_path: Some(true),
        exceeds_changed_files: Some(false),
        action: S5CallBudgetAction::AdmitAndTrackWrite,
    },
    S5CallBudgetRule {
        over_call_limit: false,
        has_write_path: Some(false),
        exceeds_changed_files: None,
        action: S5CallBudgetAction::AdmitReadOnly,
    },
];

fn s5_budget_validate(
    _c: &S5ToolBatchPolicyTable,
    r: S5ToolBatchBudgetRequest,
) -> Result<S5ToolBatchBudgetRequest, String> {
    Ok(r)
}
fn s5_budget_decide(
    c: &S5ToolBatchPolicyTable,
    r: S5ToolBatchBudgetRequest,
) -> Result<S5ToolBatchBudgetOutput, String> {
    mux::mux2_lazy(
        c.enforcement_hard,
        r,
        |req| {
            let remaining = c.max_tool_calls.saturating_sub(req.used_calls);
            let consumed_calls = req.call_write_paths.len().min(remaining);
            let mut changed: BTreeSet<String> = req.existing_paths.into_iter().collect();
            let mut denials = Vec::new();
            for (idx, path_opt) in req.call_write_paths.iter().enumerate() {
                let over_call_limit = cmp::ge(idx, remaining);
                let has_write_path = cmp::is_some(path_opt);
                let path_str = path_opt.as_deref().unwrap_or("");
                let exceeds_changed_files = logic::and3(
                    has_write_path,
                    logic::not(changed.contains(path_str)),
                    cmp::ge(changed.len(), c.max_changed_files),
                );
                let action = lut::pla_unique(
                    S5_CALL_BUDGET_DECISION_TABLE,
                    |row| {
                        logic::and3(
                            cmp::eq(row.over_call_limit, over_call_limit),
                            sdk_ops::lut::cell_eq(row.has_write_path, has_write_path),
                            sdk_ops::lut::cell_eq(row.exceeds_changed_files, exceeds_changed_files),
                        )
                    },
                    |row| Ok(row.action),
                )
                .map_err(str::to_string)?;

                let track_write = cmp::eq(action, S5CallBudgetAction::AdmitAndTrackWrite);
                mux::mux2_lazy(
                    track_write,
                    &mut changed,
                    |set| {
                        set.insert(path_str.to_string());
                    },
                    |_| {},
                );

                let deny_calls = cmp::eq(action, S5CallBudgetAction::DenyMaxToolCalls);
                let deny_files = cmp::eq(action, S5CallBudgetAction::DenyMaxChangedFiles);
                let is_denied = logic::or(deny_calls, deny_files);
                mux::mux2_lazy(
                    is_denied,
                    &mut denials,
                    |out| {
                        let msg = mux::mux2_lazy(
                            deny_calls,
                            (),
                            |()| {
                                format!(
                                    "[role turn budget denied: max_tool_calls={} already consumed={}]",
                                    c.max_tool_calls, req.used_calls
                                )
                            },
                            |()| {
                                format!(
                                    "[role turn budget denied: max_changed_files={} reached for `{}`]",
                                    c.max_changed_files, path_str
                                )
                            },
                        );
                        out.push((idx, msg));
                    },
                    |_| {},
                );
            }
            Ok(S5ToolBatchBudgetOutput {
                consumed_calls,
                denials,
            })
        },
        |req| {
            Ok(S5ToolBatchBudgetOutput {
                consumed_calls: req.call_write_paths.len(),
                denials: Vec::new(),
            })
        },
    )
}

/// Single owner for bounded/deduped turn file-change persistence.
pub fn shared_bound_file_changes_for_persistence(
    changes: &[ha_types::FileChangeRecord],
    max_changes: usize,
    with_diff: usize,
    max_diff_chars: usize,
) -> Vec<ha_types::FileChangeRecord> {
    let coalesced = sdk_ops::fold::coalesce_by_key(
        changes.iter().cloned(),
        |rec| rec.path.clone(),
        |existing, mut next| {
            let proved_before = existing
                .byte_evidence
                .as_ref()
                .is_some_and(|e| e.proves_change());
            let proved_next = next
                .byte_evidence
                .as_ref()
                .is_some_and(|e| e.proves_change());
            let carry_prior_proof = logic::and(proved_before, logic::not(proved_next));
            next.byte_evidence = mux::mux2(
                carry_prior_proof,
                existing.byte_evidence,
                next.byte_evidence,
            );
            next
        },
    );
    let selected = sdk_ops::fold::prioritize_and_take(
        coalesced,
        |rec| {
            ha_types::file_changes_prove_delivery(
                std::slice::from_ref(rec),
                ha_types::DeliveryPolicyVersion::Current,
            )
        },
        max_changes,
    );
    selected
        .into_iter()
        .enumerate()
        .map(|(idx, mut rec)| {
            rec.diff = mux::mux2_lazy(
                cmp::lt(idx, with_diff),
                rec.diff,
                |diff_opt| {
                    diff_opt.map(|d| {
                        sdk_ops::parse_gate::truncate_chars(
                            &d,
                            max_diff_chars,
                            "\n... (diff truncated)",
                        )
                        .0
                    })
                },
                |_| None,
            );
            rec
        })
        .collect()
}
#[compile_chips(typed)]
pub fn s5_tool_batch_budget_and_file_change_chip(
) -> impl CompositeChip<S5ToolBatchPolicyTable, S5ToolBatchBudgetRequest, S5ToolBatchBudgetOutput> {
    StaticChain::bind_chips(
        "S5ToolBatchBudgetAndFileChangeChip",
        "tool_batch_and_edits",
        "budget_denials_and_bound_changes",
        [
            Chip::new(
                "ValidateS5ToolBatchBudgetAndFileChangeChip",
                "tool_batch_and_edits",
                "validated_tool_batch",
                Effect::Pure,
                s5_budget_validate,
            ),
            Chip::new(
                "S5ToolBatchBudgetAndFileChangeChip",
                "validated_tool_batch",
                "budget_denials_and_bound_changes",
                Effect::Pure,
                s5_budget_decide,
            ),
        ],
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct S4WakePolicyTable {
    pub idle_debounce_ms: u64,
}
pub const S4_WAKE_POLICY_TABLE: S4WakePolicyTable = S4WakePolicyTable {
    idle_debounce_ms: 25,
};

#[derive(Debug, Clone, Copy, Default)]
pub struct S4TimerWakeRequest {
    pub timer_present: bool,
    pub target_inactive_or_delivered: bool,
    pub agent_paused: bool,
    pub agent_busy: bool,
    pub idle_debounce_satisfied: bool,
}
fn s4_wake_validate(
    _c: &S4WakePolicyTable,
    r: S4TimerWakeRequest,
) -> Result<S4TimerWakeRequest, String> {
    Ok(r)
}
fn s4_wake_decide(
    _c: &S4WakePolicyTable,
    r: S4TimerWakeRequest,
) -> Result<crate::fsm::TimerFireAdmissionAction, String> {
    crate::fsm::evaluate_timer_fire_admission(crate::fsm::TimerFireAdmissionFacts {
        timer_present: r.timer_present,
        target_inactive_or_delivered: r.target_inactive_or_delivered,
        agent_paused: r.agent_paused,
        agent_busy: r.agent_busy,
        idle_debounce_satisfied: r.idle_debounce_satisfied,
    })
}

pub fn evaluate_timer_fire_admission_via_chip(
    req: S4TimerWakeRequest,
) -> Result<crate::fsm::TimerFireAdmissionAction, String> {
    s4_timer_wake_settlement_chip().run(&S4_WAKE_POLICY_TABLE, req)
}
#[compile_chips(typed)]
pub fn s4_timer_wake_settlement_chip(
) -> impl CompositeChip<S4WakePolicyTable, S4TimerWakeRequest, crate::fsm::TimerFireAdmissionAction>
{
    StaticChain::bind_chips(
        "S4TimerWakeSettlementChip",
        "timer_wake_request",
        "timer_wake_settlement",
        [
            Chip::new(
                "ValidateS4TimerWakeSettlementChip",
                "timer_wake_request",
                "validated_timer_wake",
                Effect::Pure,
                s4_wake_validate,
            ),
            Chip::new(
                "S4TimerWakeSettlementChip",
                "validated_timer_wake",
                "timer_wake_settlement",
                Effect::Pure,
                s4_wake_decide,
            ),
        ],
    )
}

#[derive(Debug, Clone, Copy)]
pub struct S4DependencySelectorRequest {
    pub archived: bool,
    pub status: ha_types::TaskStatus,
    pub paused: bool,
    pub depends_on_task_id: bool,
    pub active: bool,
    pub queued: bool,
}
fn s4_dep_validate(
    _c: &S4WakePolicyTable,
    r: S4DependencySelectorRequest,
) -> Result<S4DependencySelectorRequest, String> {
    Ok(r)
}
fn s4_dep_select(_c: &S4WakePolicyTable, r: S4DependencySelectorRequest) -> Result<bool, String> {
    let status_ready = logic::or(
        cmp::eq(r.status, ha_types::TaskStatus::Queued),
        cmp::eq(r.status, ha_types::TaskStatus::Created),
    );
    Ok(logic::all(&[
        logic::not(r.archived),
        status_ready,
        logic::not(r.paused),
        r.depends_on_task_id,
        logic::not(r.active),
        logic::not(r.queued),
    ]))
}

pub fn is_ready_dependency_dependent_candidate(req: S4DependencySelectorRequest) -> bool {
    s4_dependency_dependents_selector_chip()
        .run(&S4_WAKE_POLICY_TABLE, req)
        .unwrap_or(false)
}
#[compile_chips(typed)]
pub fn s4_dependency_dependents_selector_chip(
) -> impl CompositeChip<S4WakePolicyTable, S4DependencySelectorRequest, bool> {
    StaticChain::bind_chips(
        "S4DependencyDependentsSelectorChip",
        "completed_task_and_graph",
        "dependent_tasks",
        [
            Chip::new(
                "ValidateS4DependencyDependentsSelectorChip",
                "completed_task_and_graph",
                "validated_dependents",
                Effect::Pure,
                s4_dep_validate,
            ),
            Chip::new(
                "S4DependencyDependentsSelectorChip",
                "validated_dependents",
                "dependent_tasks",
                Effect::Pure,
                s4_dep_select,
            ),
        ],
    )
}

// ============================================================================
// Phase 1 Solid Shared L0 / L1 Micro-Chips
// ============================================================================

/// L0-1: Universal ontology-bound FSM transition evaluation chip shared by all FSMs.
pub struct SharedFsmTransitionPolicy<
    S: Copy + Eq + Ord + 'static,
    Op: Copy + Eq + Ord + 'static,
    Ctx: 'static,
> {
    pub table: &'static pipeline_runtime::ontology::Transitions<'static, S, Op, Ctx>,
    pub deny_reason: fn(S, Op) -> &'static str,
}

pub struct SharedFsmTransitionRequest<'a, S: Copy + Eq + Ord, Op: Copy + Eq + Ord, Ctx> {
    pub state: S,
    pub op: Op,
    pub ctx: &'a Ctx,
}

fn shared_fsm_validate<
    'a,
    S: Copy + Eq + Ord + 'static,
    Op: Copy + Eq + Ord + 'static,
    Ctx: 'static,
>(
    _c: &SharedFsmTransitionPolicy<S, Op, Ctx>,
    r: SharedFsmTransitionRequest<'a, S, Op, Ctx>,
) -> Result<SharedFsmTransitionRequest<'a, S, Op, Ctx>, String> {
    Ok(r)
}

fn shared_fsm_eval<S: Copy + Eq + Ord + 'static, Op: Copy + Eq + Ord + 'static, Ctx: 'static>(
    c: &SharedFsmTransitionPolicy<S, Op, Ctx>,
    r: SharedFsmTransitionRequest<'_, S, Op, Ctx>,
) -> Result<S, String> {
    c.table.transition(r.state, r.op, r.ctx).map_err(|code| {
        mux::mux2_lazy(
            cmp::eq(code, "ONTOLOGY_TRANSITION_MISSING"),
            code,
            |_| (c.deny_reason)(r.state, r.op).to_string(),
            str::to_string,
        )
    })
}

#[compile_chips(typed)]
pub fn shared_fsm_transition_chip<
    'a,
    S: Copy + Eq + Ord + 'static,
    Op: Copy + Eq + Ord + 'static,
    Ctx: 'static,
>(
) -> impl CompositeChip<SharedFsmTransitionPolicy<S, Op, Ctx>, SharedFsmTransitionRequest<'a, S, Op, Ctx>, S>
{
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

pub fn eval_shared_time_window(
    now_ms: u64,
    anchor_ms: u64,
    window_ms: u64,
) -> SharedTimeWindowOutcome {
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
    let remaining_ms = r.window_ms.saturating_sub(elapsed_ms);
    let expired = mux::mux2(
        cmp::eq(r.window_ms, 0),
        c.zero_window_expires_immediately,
        cmp::ge(elapsed_ms, r.window_ms),
    );
    Ok(SharedTimeWindowOutcome {
        elapsed_ms,
        remaining_ms,
        expired,
    })
}

#[compile_chips(typed)]
pub fn shared_time_window_chip() -> impl CompositeChip<
    SharedTimeWindowPolicyTable,
    SharedTimeWindowRequest,
    SharedTimeWindowOutcome,
> {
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

pub type SharedActorRoleIdentity = ha_types::task_projection_core::ActorRoleIdentity;

pub use ha_types::task_projection_core::{
    TaskLifecycleFlags as SharedTaskLifecycleFlags, TaskLifecyclePredicatePolicy,
    TaskLifecyclePredicateRow, TASK_LIFECYCLE_PREDICATE_POLICY, TASK_LIFECYCLE_PREDICATE_TABLE,
};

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
    Ok(ha_types::task_projection_core::actor_role_identity(
        r.actor_key,
        r.subagent_role,
        r.is_design_member,
    ))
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
    ha_types::task_projection_core::task_lifecycle_flags_with_table(c.table, r.status)
}

#[compile_chips(typed)]
pub fn shared_task_lifecycle_chip() -> impl CompositeChip<
    TaskLifecyclePredicatePolicy,
    SharedTaskLifecycleRequest,
    SharedTaskLifecycleFlags,
> {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharedTaskLifecycleRequest {
    pub status: ha_types::TaskStatus,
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
    Ok(ha_types::evaluate_task_project_scope(
        r.target_project_id,
        r.task_project_id,
        &r.actor_keys,
    ))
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReviewVersionFreshnessEval {
    NotRequiredFresh,
    MissingVersionStale,
    RequireExactMatch,
    RequirePriorNonZeroOrZeroAtZero,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SharedReviewVersionFreshnessRule {
    require_matching: bool,
    policy: Option<SharedReviewVersionPolicy>,
    is_approved_verdict: Option<bool>,
    has_version: Option<bool>,
    eval: ReviewVersionFreshnessEval,
}

// @table:decisions object=SharedReviewReceiptVersionPolicy module=shared_chips
const SHARED_REVIEW_VERSION_FRESHNESS_TABLE: &[SharedReviewVersionFreshnessRule] = &[
    SharedReviewVersionFreshnessRule {
        require_matching: false,
        policy: None,
        is_approved_verdict: None,
        has_version: None,
        eval: ReviewVersionFreshnessEval::NotRequiredFresh,
    },
    SharedReviewVersionFreshnessRule {
        require_matching: true,
        policy: None,
        is_approved_verdict: None,
        has_version: Some(false),
        eval: ReviewVersionFreshnessEval::MissingVersionStale,
    },
    SharedReviewVersionFreshnessRule {
        require_matching: true,
        policy: Some(SharedReviewVersionPolicy::StrictCurrent),
        is_approved_verdict: None,
        has_version: Some(true),
        eval: ReviewVersionFreshnessEval::RequireExactMatch,
    },
    SharedReviewVersionFreshnessRule {
        require_matching: true,
        policy: Some(SharedReviewVersionPolicy::CloseoutAllowPriorOk),
        is_approved_verdict: Some(false),
        has_version: Some(true),
        eval: ReviewVersionFreshnessEval::RequireExactMatch,
    },
    SharedReviewVersionFreshnessRule {
        require_matching: true,
        policy: Some(SharedReviewVersionPolicy::CloseoutAllowPriorOk),
        is_approved_verdict: Some(true),
        has_version: Some(true),
        eval: ReviewVersionFreshnessEval::RequirePriorNonZeroOrZeroAtZero,
    },
];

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
    let expected_non_empty = logic::not(expected.is_empty());
    let is_self_signed = logic::and(expected_non_empty, cmp::eq(reviewer, expected));
    let target_matches = logic::and(expected_non_empty, cmp::eq(reviewed, Some(expected)));

    let v_opt = r.receipt.reviewed_delivery_version;
    let has_version = cmp::is_some(&v_opt);
    let freshness_eval = lut::pla_unique(
        SHARED_REVIEW_VERSION_FRESHNESS_TABLE,
        |row| {
            logic::and4(
                cmp::eq(row.require_matching, c.require_matching_delivery_version),
                sdk_ops::lut::cell_eq(row.policy, r.version_policy),
                sdk_ops::lut::cell_eq(row.is_approved_verdict, is_approved_verdict),
                sdk_ops::lut::cell_eq(row.has_version, has_version),
            )
        },
        |row| Ok(row.eval),
    )
    .map_err(str::to_string)?;

    let exact_mismatch = v_opt.map_or(true, |v| cmp::ne(v, r.current_delivery_version));
    let prior_invalid = v_opt.map_or(true, |v| {
        logic::or(
            cmp::gt(v, r.current_delivery_version),
            logic::and(cmp::gt(r.current_delivery_version, 0), cmp::eq(v, 0)),
        )
    });
    let is_stale_version = mux::priority_mux(
        [
            (
                cmp::eq(freshness_eval, ReviewVersionFreshnessEval::NotRequiredFresh),
                false,
            ),
            (
                cmp::eq(freshness_eval, ReviewVersionFreshnessEval::MissingVersionStale),
                true,
            ),
            (
                cmp::eq(freshness_eval, ReviewVersionFreshnessEval::RequireExactMatch),
                exact_mismatch,
            ),
        ],
        prior_invalid,
    );

    let has_report_path = cmp::is_some(&sdk_ops::parse_gate::first_non_empty(&[r
        .receipt
        .report_path
        .as_deref()]));
    let is_valid_approval = logic::all(&[
        is_approved_verdict,
        target_matches,
        logic::implies(c.require_independent_reviewer, logic::not(is_self_signed)),
        logic::implies(
            c.require_matching_delivery_version,
            logic::not(is_stale_version),
        ),
        logic::implies(c.require_report_path, has_report_path),
    ]);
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
pub fn shared_review_receipt_chip<'a>() -> impl CompositeChip<
    SharedReviewReceiptPolicyTable,
    SharedReviewReceiptRequest<'a>,
    SharedReviewReceiptOutcome,
> {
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
    let role_id =
        shared_actor_role_identity(actor_key, snap.subagent_role, snap.is_design_member());
    let fallback_role = ha_types::ConsoleAgentRole::from_agent_key(actor_key).as_str();
    let role_label = mux::priority_mux(
        [
            (role_id.is_worker, "worker"),
            (role_id.is_reviewer, "reviewer"),
            (
                cmp::eq(snap.subagent_role, Some(ha_types::SubagentRole::Auditor)),
                "auditor",
            ),
            (
                cmp::eq(snap.subagent_role, Some(ha_types::SubagentRole::TechMaster)),
                "tech_master",
            ),
            (role_id.is_ceo, "ceo"),
            (role_id.is_explicit, "explicit"),
            (role_id.is_implicit, "implicit"),
        ],
        fallback_role,
    );
    let has_valid_approved_review = snap.review_receipts.iter().any(|rcpt| {
        shared_evaluate_review_receipt(rcpt, &snap.task_id, snap.delivery_version)
            .is_valid_approval
    });
    let is_awaiting_review = cmp::eq(snap.status, ha_types::TaskStatus::ReadyForReview);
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
pub fn shared_task_card_projection_chip<'a>() -> impl CompositeChip<
    SharedChipPolicyTable,
    SharedTaskCardProjectionRequest<'a>,
    SharedTaskCardSummary,
> {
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
        let keys = vec![
            Some("global:ceo".to_string()),
            None,
            Some("proj-1:explicit".to_string()),
        ];
        assert_eq!(
            actor_project_attribution(keys.iter().map(|k| k.as_deref()), |p| p == "global"),
            Some("proj-1")
        );
    }
    #[test]
    fn budget_denies_over_call_limit() {
        let c = S5ToolBatchPolicyTable {
            enforcement_hard: true,
            max_tool_calls: 2,
            max_changed_files: 10,
            max_changes: 10,
            with_diff: 1,
            max_diff_chars: 100,
        };
        let req = S5ToolBatchBudgetRequest {
            used_calls: 1,
            existing_paths: vec![],
            call_write_paths: vec![Some("a".into()), Some("b".into())],
        };
        let out = s5_budget_decide(&c, req).unwrap();
        assert_eq!(out.consumed_calls, 1);
        assert_eq!(out.denials.len(), 1);
        assert_eq!(out.denials[0].0, 1);
    }
    #[test]
    fn timer_wake_and_dependency_selector_real_decisions() {
        let c = S4_WAKE_POLICY_TABLE;
        let fire = s4_wake_decide(
            &c,
            S4TimerWakeRequest {
                timer_present: true,
                target_inactive_or_delivered: true,
                agent_paused: false,
                agent_busy: false,
                idle_debounce_satisfied: true,
            },
        );
        assert!(fire.is_ok());
        let sel = s4_dep_select(
            &c,
            S4DependencySelectorRequest {
                archived: false,
                status: ha_types::TaskStatus::Queued,
                paused: false,
                depends_on_task_id: true,
                active: false,
                queued: false,
            },
        )
        .unwrap();
        assert!(sel);
        let sel_archived = s4_dep_select(
            &c,
            S4DependencySelectorRequest {
                archived: true,
                status: ha_types::TaskStatus::Queued,
                paused: false,
                depends_on_task_id: true,
                active: false,
                queued: false,
            },
        )
        .unwrap();
        assert!(!sel_archived);
    }
}
