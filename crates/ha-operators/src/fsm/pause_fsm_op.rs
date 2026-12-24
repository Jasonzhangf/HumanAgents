// @chip:circuit-pure
//! Pure Ontology-Bound FSM Operator for Project & Agent Inference Pause/Resume (`Active <-> Paused`).

use super::table_engine::{
    declare_ontology_transitions, ontology_evaluate_transition, TransitionRule,
};
use pipeline_runtime::operators::{cmp, mux};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseStatus {
    Active,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseOp {
    Pause,
    Resume,
}

pub(crate) const PAUSE_TRANSITIONS: &[TransitionRule<PauseStatus, PauseOp>] = &[
    TransitionRule::new(PauseStatus::Active, PauseOp::Pause, PauseStatus::Paused),
    TransitionRule::new(PauseStatus::Paused, PauseOp::Resume, PauseStatus::Active),
];

declare_ontology_transitions!(
    pub(crate) fn pause_transitions("PauseAndGateState", PAUSE_TRANSITIONS: TransitionRule<PauseStatus, PauseOp>)
);

fn pause_deny_reason(_status: PauseStatus, op: PauseOp) -> &'static str {
    mux::mux2(
        cmp::eq(op, PauseOp::Pause),
        "当前已处于暂停态",
        "当前未处于暂停态",
    )
}

pub fn evaluate_pause_transition(status: PauseStatus, op: PauseOp) -> Result<PauseStatus, String> {
    ontology_evaluate_transition(pause_transitions(), status, op, &(), pause_deny_reason)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseScope {
    Global,
    Project,
    Agent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PauseScopeReconcilePlan {
    pub set_global_paused: Option<bool>,
    pub clear_global_frozen_all: bool,
    pub prune_global_frozen_for_scope: bool,
    pub clear_all_projects: bool,
    pub clear_all_agents: bool,
    pub clear_scoped_project: bool,
    pub clear_scoped_project_agents: bool,
    pub clear_scoped_agent: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PauseScopeReconcileRule {
    pub scope: PauseScope,
    pub op: PauseOp,
    pub plan: PauseScopeReconcilePlan,
}

// @table:decisions object=PauseAndGateState module=pause-scope-reconcile
pub const PAUSE_SCOPE_RECONCILE_TABLE: &[PauseScopeReconcileRule] = &[
    PauseScopeReconcileRule {
        scope: PauseScope::Global,
        op: PauseOp::Pause,
        plan: PauseScopeReconcilePlan {
            set_global_paused: Some(true),
            clear_global_frozen_all: false,
            prune_global_frozen_for_scope: false,
            clear_all_projects: false,
            clear_all_agents: false,
            clear_scoped_project: false,
            clear_scoped_project_agents: false,
            clear_scoped_agent: false,
        },
    },
    PauseScopeReconcileRule {
        scope: PauseScope::Global,
        op: PauseOp::Resume,
        plan: PauseScopeReconcilePlan {
            set_global_paused: Some(false),
            clear_global_frozen_all: true,
            prune_global_frozen_for_scope: false,
            clear_all_projects: true,
            clear_all_agents: true,
            clear_scoped_project: false,
            clear_scoped_project_agents: false,
            clear_scoped_agent: false,
        },
    },
    PauseScopeReconcileRule {
        scope: PauseScope::Project,
        op: PauseOp::Pause,
        plan: PauseScopeReconcilePlan {
            set_global_paused: None,
            clear_global_frozen_all: false,
            prune_global_frozen_for_scope: false,
            clear_all_projects: false,
            clear_all_agents: false,
            clear_scoped_project: false,
            clear_scoped_project_agents: false,
            clear_scoped_agent: false,
        },
    },
    PauseScopeReconcileRule {
        scope: PauseScope::Project,
        op: PauseOp::Resume,
        plan: PauseScopeReconcilePlan {
            set_global_paused: None,
            clear_global_frozen_all: false,
            prune_global_frozen_for_scope: true,
            clear_all_projects: false,
            clear_all_agents: false,
            clear_scoped_project: true,
            clear_scoped_project_agents: true,
            clear_scoped_agent: false,
        },
    },
    PauseScopeReconcileRule {
        scope: PauseScope::Agent,
        op: PauseOp::Pause,
        plan: PauseScopeReconcilePlan {
            set_global_paused: None,
            clear_global_frozen_all: false,
            prune_global_frozen_for_scope: false,
            clear_all_projects: false,
            clear_all_agents: false,
            clear_scoped_project: false,
            clear_scoped_project_agents: false,
            clear_scoped_agent: false,
        },
    },
    PauseScopeReconcileRule {
        scope: PauseScope::Agent,
        op: PauseOp::Resume,
        plan: PauseScopeReconcilePlan {
            set_global_paused: None,
            clear_global_frozen_all: false,
            prune_global_frozen_for_scope: true,
            clear_all_projects: false,
            clear_all_agents: false,
            clear_scoped_project: false,
            clear_scoped_project_agents: false,
            clear_scoped_agent: true,
        },
    },
];

pub fn evaluate_pause_scope_reconcile(
    scope: PauseScope,
    op: PauseOp,
) -> Result<PauseScopeReconcilePlan, String> {
    appsdk_table_engine::find_rule(PAUSE_SCOPE_RECONCILE_TABLE, |r| {
        pipeline_runtime::operators::logic::and(cmp::eq(r.scope, scope), cmp::eq(r.op, op))
    })
    .map_err(|code| format!("PAUSE_SCOPE_RECONCILE_TABLE conflict ({code})"))?
    .map(|r| r.plan)
    .ok_or_else(|| format!("PAUSE_SCOPE_RECONCILE_TABLE missing rule for {scope:?}/{op:?}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PauseEntryFacts {
    pub task_exists: bool,
    pub archived_or_closed: bool,
    pub is_terminal_non_stopped: bool,
    pub status_is_waiting: bool,
    pub has_unread_input: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseEntryDisposition {
    PruneStale,
    EnqueueResume,
    WakeWaitingUnread,
    KeepWaitingCleared,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PauseEntryDispositionRule {
    pub task_exists: Option<bool>,
    pub archived_or_closed: Option<bool>,
    pub is_terminal_non_stopped: Option<bool>,
    pub status_is_waiting: Option<bool>,
    pub has_unread_input: Option<bool>,
    pub disposition: PauseEntryDisposition,
}

// @table:decisions object=PauseAndGateState module=pause-entry-disposition
pub const PAUSE_ENTRY_DISPOSITION_TABLE: &[PauseEntryDispositionRule] = &[
    PauseEntryDispositionRule {
        task_exists: Some(false),
        archived_or_closed: None,
        is_terminal_non_stopped: None,
        status_is_waiting: None,
        has_unread_input: None,
        disposition: PauseEntryDisposition::PruneStale,
    },
    PauseEntryDispositionRule {
        task_exists: Some(true),
        archived_or_closed: Some(true),
        is_terminal_non_stopped: None,
        status_is_waiting: None,
        has_unread_input: None,
        disposition: PauseEntryDisposition::PruneStale,
    },
    PauseEntryDispositionRule {
        task_exists: Some(true),
        archived_or_closed: Some(false),
        is_terminal_non_stopped: Some(true),
        status_is_waiting: None,
        has_unread_input: None,
        disposition: PauseEntryDisposition::PruneStale,
    },
    PauseEntryDispositionRule {
        task_exists: Some(true),
        archived_or_closed: Some(false),
        is_terminal_non_stopped: Some(false),
        status_is_waiting: Some(false),
        has_unread_input: None,
        disposition: PauseEntryDisposition::EnqueueResume,
    },
    PauseEntryDispositionRule {
        task_exists: Some(true),
        archived_or_closed: Some(false),
        is_terminal_non_stopped: Some(false),
        status_is_waiting: Some(true),
        has_unread_input: Some(true),
        disposition: PauseEntryDisposition::WakeWaitingUnread,
    },
    PauseEntryDispositionRule {
        task_exists: Some(true),
        archived_or_closed: Some(false),
        is_terminal_non_stopped: Some(false),
        status_is_waiting: Some(true),
        has_unread_input: Some(false),
        disposition: PauseEntryDisposition::KeepWaitingCleared,
    },
];

pub fn evaluate_pause_entry_disposition(
    facts: PauseEntryFacts,
) -> Result<PauseEntryDisposition, String> {
    let matches_opt = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| cmp::eq(v, actual));
    appsdk_table_engine::find_rule(PAUSE_ENTRY_DISPOSITION_TABLE, |r| {
        pipeline_runtime::operators::logic::all(&[
            matches_opt(r.task_exists, facts.task_exists),
            matches_opt(r.archived_or_closed, facts.archived_or_closed),
            matches_opt(r.is_terminal_non_stopped, facts.is_terminal_non_stopped),
            matches_opt(r.status_is_waiting, facts.status_is_waiting),
            matches_opt(r.has_unread_input, facts.has_unread_input),
        ])
    })
    .map_err(|code| format!("PAUSE_ENTRY_DISPOSITION_TABLE conflict ({code})"))?
    .map(|r| r.disposition)
    .ok_or_else(|| format!("PAUSE_ENTRY_DISPOSITION_TABLE missing rule for {facts:?}"))
}

