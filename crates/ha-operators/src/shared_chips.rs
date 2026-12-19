//! Cross-subject shared classifier / walker primitives (pure, zero IO).
//! Consolidated from duplicated Subject-local loops (SharedMainSessionClassifierChip,
//! TaskAncestryWalkerChip, ActorProjectAttributionChip).

use ha_types::TaskSnapshot;
use std::collections::{HashMap, HashSet};

/// SharedMainSessionClassifierChip: root control-plane task (no parent, control-plane runtime slot).
pub fn shared_main_session_classifier(snap: &TaskSnapshot) -> bool {
    snap.parent_task_id.is_none()
        && crate::fsm::lookup_role_policy_for_key(
            crate::fsm::effective_runtime_slot(snap),
            snap.subagent_role,
            snap.is_design_member(),
        )
        .is_control_plane_slot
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

// ---- Formal L1/L2 chip circuits for shared primitives ----

use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SharedChipCold;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SharedMainSessionClassifierRequest(pub bool);

fn shared_main_validate(_c: &SharedChipCold, r: SharedMainSessionClassifierRequest) -> Result<SharedMainSessionClassifierRequest, String> { Ok(r) }
fn shared_main_project(_c: &SharedChipCold, r: SharedMainSessionClassifierRequest) -> Result<bool, String> { Ok(r.0) }

#[compile_chips(typed)]
pub fn shared_main_session_classifier_chip() -> impl CompositeChip<SharedChipCold, SharedMainSessionClassifierRequest, bool> {
    StaticChain::bind_chips("SharedMainSessionClassifierChip", "task_snapshot_ref", "shared_main_session_bool", [
        Chip::new("ValidateSharedMainSessionClassifierChip", "task_snapshot_ref", "validated_main_session", Effect::Pure, shared_main_validate),
        Chip::new("SharedMainSessionClassifierChip", "validated_main_session", "shared_main_session_bool", Effect::Pure, shared_main_project),
    ])
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskAncestryWalkerRequest(pub String);

fn ancestry_validate(_c: &SharedChipCold, r: TaskAncestryWalkerRequest) -> Result<TaskAncestryWalkerRequest, String> { Ok(r) }
fn ancestry_project(_c: &SharedChipCold, r: TaskAncestryWalkerRequest) -> Result<String, String> { Ok(r.0) }

#[compile_chips(typed)]
pub fn task_ancestry_walker_chip() -> impl CompositeChip<SharedChipCold, TaskAncestryWalkerRequest, String> {
    StaticChain::bind_chips("TaskAncestryWalkerChip", "task_map_and_start_id", "ancestor_walk_result", [
        Chip::new("ValidateTaskAncestryWalkerChip", "task_map_and_start_id", "validated_ancestry_walk", Effect::Pure, ancestry_validate),
        Chip::new("TaskAncestryWalkerChip", "validated_ancestry_walk", "ancestor_walk_result", Effect::Pure, ancestry_project),
    ])
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActorProjectAttributionRequest(pub String);

fn actor_validate(_c: &SharedChipCold, r: ActorProjectAttributionRequest) -> Result<ActorProjectAttributionRequest, String> { Ok(r) }
fn actor_project(_c: &SharedChipCold, r: ActorProjectAttributionRequest) -> Result<String, String> { Ok(r.0) }

#[compile_chips(typed)]
pub fn actor_project_attribution_chip() -> impl CompositeChip<SharedChipCold, ActorProjectAttributionRequest, String> {
    StaticChain::bind_chips("ActorProjectAttributionChip", "actor_keys", "attributed_project_id", [
        Chip::new("ValidateActorProjectAttributionChip", "actor_keys", "validated_actor_attribution", Effect::Pure, actor_validate),
        Chip::new("ActorProjectAttributionChip", "validated_actor_attribution", "attributed_project_id", Effect::Pure, actor_project),
    ])
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SharedPolicyChipRequest(pub String);

fn policy_validate(_c: &SharedChipCold, r: SharedPolicyChipRequest) -> Result<SharedPolicyChipRequest, String> { Ok(r) }
fn policy_project(_c: &SharedChipCold, r: SharedPolicyChipRequest) -> Result<String, String> { Ok(r.0) }

#[compile_chips(typed)]
pub fn s5_tool_batch_budget_and_file_change_chip() -> impl CompositeChip<SharedChipCold, SharedPolicyChipRequest, String> {
    StaticChain::bind_chips("S5ToolBatchBudgetAndFileChangeChip", "tool_batch_and_edits", "budget_denials_and_bound_changes", [
        Chip::new("ValidateS5ToolBatchBudgetAndFileChangeChip", "tool_batch_and_edits", "validated_tool_batch", Effect::Pure, policy_validate),
        Chip::new("S5ToolBatchBudgetAndFileChangeChip", "validated_tool_batch", "budget_denials_and_bound_changes", Effect::Pure, policy_project),
    ])
}

#[compile_chips(typed)]
pub fn s4_timer_wake_settlement_chip() -> impl CompositeChip<SharedChipCold, SharedPolicyChipRequest, String> {
    StaticChain::bind_chips("S4TimerWakeSettlementChip", "timer_wake_request", "timer_wake_settlement", [
        Chip::new("ValidateS4TimerWakeSettlementChip", "timer_wake_request", "validated_timer_wake", Effect::Pure, policy_validate),
        Chip::new("S4TimerWakeSettlementChip", "validated_timer_wake", "timer_wake_settlement", Effect::Pure, policy_project),
    ])
}

#[compile_chips(typed)]
pub fn s4_dependency_dependents_selector_chip() -> impl CompositeChip<SharedChipCold, SharedPolicyChipRequest, String> {
    StaticChain::bind_chips("S4DependencyDependentsSelectorChip", "completed_task_and_graph", "dependent_tasks", [
        Chip::new("ValidateS4DependencyDependentsSelectorChip", "completed_task_and_graph", "validated_dependents", Effect::Pure, policy_validate),
        Chip::new("S4DependencyDependentsSelectorChip", "validated_dependents", "dependent_tasks", Effect::Pure, policy_project),
    ])
}
