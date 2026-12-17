//! Pure Ontology-Bound FSM Operator for Background Patrol (`PatrolJob` enablement, silence-window gating, and trigger decisions).

use super::table_engine::{
    declare_ontology_transitions, ontology_enabled_operations, TransitionRule,
};
use super::EnabledOp;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatrolOp {
    Enable,
    Disable,
    Trigger,
    Silence,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PatrolStatus {
    Disabled,
    Enabled,
}

pub(crate) const ALL_PATROL_OPS: &[PatrolOp] = &[
    PatrolOp::Enable,
    PatrolOp::Disable,
    PatrolOp::Trigger,
    PatrolOp::Silence,
    PatrolOp::Delete,
];

pub(crate) const PATROL_TRANSITIONS: &[TransitionRule<PatrolStatus, PatrolOp>] = &[
    TransitionRule::new(PatrolStatus::Disabled, PatrolOp::Enable, PatrolStatus::Enabled),
    TransitionRule::new(PatrolStatus::Enabled, PatrolOp::Disable, PatrolStatus::Disabled),
    TransitionRule::new(PatrolStatus::Enabled, PatrolOp::Trigger, PatrolStatus::Enabled),
    TransitionRule::new(PatrolStatus::Enabled, PatrolOp::Silence, PatrolStatus::Enabled),
    TransitionRule::new(PatrolStatus::Disabled, PatrolOp::Delete, PatrolStatus::Disabled),
    TransitionRule::new(PatrolStatus::Enabled, PatrolOp::Delete, PatrolStatus::Enabled),
];

declare_ontology_transitions!(
    pub(crate) fn patrol_transitions("PatrolJob", PATROL_TRANSITIONS: TransitionRule<PatrolStatus, PatrolOp>)
);

fn patrol_deny_reason(_state: PatrolStatus, op: PatrolOp) -> &'static str {
    match op {
        PatrolOp::Enable => "巡检任务已处于启用态",
        PatrolOp::Disable => "巡检任务已处于停用态",
        PatrolOp::Trigger => "已停用的巡检任务不可触发",
        PatrolOp::Silence => "已停用的巡检任务无需静默",
        PatrolOp::Delete => "不可删除",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PatrolStateView {
    pub enabled: bool,
    pub silenced_until_epoch: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatrolTriggerDecision {
    SkipDisabled,
    SkipSilenced { remaining_secs: i64 },
    SkipNoNewEvents,
    Wake { next_silenced_until_epoch: i64 },
}

/// Pure ontology-bound operation-enablement query for a `PatrolJob`.
pub fn enabled_patrol_operations(
    state: &PatrolStateView,
    _now_epoch: i64,
) -> Vec<EnabledOp<PatrolOp>> {
    let status = if state.enabled {
        PatrolStatus::Enabled
    } else {
        PatrolStatus::Disabled
    };
    ontology_enabled_operations(
        patrol_transitions(),
        status,
        ALL_PATROL_OPS,
        &(),
        patrol_deny_reason,
    )
}

/// Pure scheduled-comparator trigger decision enforcing the persistent silence window
/// (prevents patrol wakeup storms while preserving immediate manual trigger override).
pub fn evaluate_patrol_trigger(
    state: &PatrolStateView,
    now_epoch: i64,
    has_unseen_pool_events: bool,
    silence_window_secs: i64,
) -> PatrolTriggerDecision {
    if !state.enabled {
        return PatrolTriggerDecision::SkipDisabled;
    }
    if !has_unseen_pool_events {
        return PatrolTriggerDecision::SkipNoNewEvents;
    }
    if let Some(until) = state.silenced_until_epoch {
        if until > now_epoch {
            return PatrolTriggerDecision::SkipSilenced {
                remaining_secs: until - now_epoch,
            };
        }
    }
    PatrolTriggerDecision::Wake {
        next_silenced_until_epoch: now_epoch + silence_window_secs.max(60),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PatrolScheduleGateFacts {
    pub enabled: bool,
    pub manual: bool,
    pub is_external_event: bool,
    pub silenced: bool,
    pub previous_task_active: bool,
    pub previous_task_stale: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatrolScheduleGateDecision {
    SkipDisabled,
    SkipSilenced,
    SkipAlreadyRunning,
    RecoverStaleAndRun,
    RunNow,
}

#[derive(Clone, Copy)]
struct PatrolScheduleGateRule {
    id: &'static str,
    enabled: Option<bool>,
    manual: Option<bool>,
    is_external_event: Option<bool>,
    silenced: Option<bool>,
    previous_task_active: Option<bool>,
    previous_task_stale: Option<bool>,
    decision: PatrolScheduleGateDecision,
}

// @table:decisions object=PatrolScheduleGate module=patrol_fsm_op
// Mutually-exclusive partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
const PATROL_SCHEDULE_GATE_TABLE: &[PatrolScheduleGateRule] = &[
    PatrolScheduleGateRule {
        id: "skip_disabled_auto",
        enabled: Some(false),
        manual: Some(false),
        is_external_event: None,
        silenced: None,
        previous_task_active: None,
        previous_task_stale: None,
        decision: PatrolScheduleGateDecision::SkipDisabled,
    },
    PatrolScheduleGateRule {
        id: "skip_external_silenced",
        enabled: Some(true),
        manual: Some(false),
        is_external_event: Some(true),
        silenced: Some(true),
        previous_task_active: None,
        previous_task_stale: None,
        decision: PatrolScheduleGateDecision::SkipSilenced,
    },
    // External event unsilenced, or scheduled tick regardless of silence window, when prev active & stale
    PatrolScheduleGateRule {
        id: "recover_stale_external",
        enabled: Some(true),
        manual: Some(false),
        is_external_event: Some(true),
        silenced: Some(false),
        previous_task_active: Some(true),
        previous_task_stale: Some(true),
        decision: PatrolScheduleGateDecision::RecoverStaleAndRun,
    },
    PatrolScheduleGateRule {
        id: "recover_stale_scheduled",
        enabled: Some(true),
        manual: Some(false),
        is_external_event: Some(false),
        silenced: None,
        previous_task_active: Some(true),
        previous_task_stale: Some(true),
        decision: PatrolScheduleGateDecision::RecoverStaleAndRun,
    },
    // Prev active & not stale -> skip duplicate run
    PatrolScheduleGateRule {
        id: "skip_running_external",
        enabled: Some(true),
        manual: Some(false),
        is_external_event: Some(true),
        silenced: Some(false),
        previous_task_active: Some(true),
        previous_task_stale: Some(false),
        decision: PatrolScheduleGateDecision::SkipAlreadyRunning,
    },
    PatrolScheduleGateRule {
        id: "skip_running_scheduled",
        enabled: Some(true),
        manual: Some(false),
        is_external_event: Some(false),
        silenced: None,
        previous_task_active: Some(true),
        previous_task_stale: Some(false),
        decision: PatrolScheduleGateDecision::SkipAlreadyRunning,
    },
    // Prev inactive -> run now (external unsilenced or scheduled)
    PatrolScheduleGateRule {
        id: "run_external_unsilenced",
        enabled: Some(true),
        manual: Some(false),
        is_external_event: Some(true),
        silenced: Some(false),
        previous_task_active: Some(false),
        previous_task_stale: None,
        decision: PatrolScheduleGateDecision::RunNow,
    },
    PatrolScheduleGateRule {
        id: "run_scheduled_idle",
        enabled: Some(true),
        manual: Some(false),
        is_external_event: Some(false),
        silenced: None,
        previous_task_active: Some(false),
        previous_task_stale: None,
        decision: PatrolScheduleGateDecision::RunNow,
    },
    // Manual triggers always override disabled/silence; if prev active -> recover stale slot cleanly
    PatrolScheduleGateRule {
        id: "manual_recover_active",
        enabled: None,
        manual: Some(true),
        is_external_event: None,
        silenced: None,
        previous_task_active: Some(true),
        previous_task_stale: None,
        decision: PatrolScheduleGateDecision::RecoverStaleAndRun,
    },
    PatrolScheduleGateRule {
        id: "manual_run_idle",
        enabled: None,
        manual: Some(true),
        is_external_event: None,
        silenced: None,
        previous_task_active: Some(false),
        previous_task_stale: None,
        decision: PatrolScheduleGateDecision::RunNow,
    },
];

pub fn evaluate_patrol_schedule_gate(facts: PatrolScheduleGateFacts) -> PatrolScheduleGateDecision {
    let opt_eq = |rule_val: Option<bool>, fact_val: bool| rule_val.is_none_or(|v| v == fact_val);
    let rule = appsdk_table_engine::find_rule(PATROL_SCHEDULE_GATE_TABLE, |r| {
        opt_eq(r.enabled, facts.enabled)
            && opt_eq(r.manual, facts.manual)
            && opt_eq(r.is_external_event, facts.is_external_event)
            && opt_eq(r.silenced, facts.silenced)
            && opt_eq(r.previous_task_active, facts.previous_task_active)
            && opt_eq(r.previous_task_stale, facts.previous_task_stale)
    })
    .expect("PATROL_SCHEDULE_GATE_TABLE unique")
    .expect("PATROL_SCHEDULE_GATE_TABLE total");
    let _ = rule.id;
    rule.decision
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatrolRunOutcomeClass {
    Succeeded,
    Failed,
    Stopped,
    NonTerminal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PatrolRunFinalizationFacts {
    pub outcome: PatrolRunOutcomeClass,
    pub has_change: bool,
    pub is_degraded: bool,
    pub memory_already_committed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PatrolRunFinalizationPlan {
    pub next_last_status: &'static str,
    pub changed: bool,
    pub retain_task_evidence: bool,
    pub auto_commit_delta_memory: bool,
}

#[derive(Clone, Copy)]
struct PatrolRunFinalizationRule {
    id: &'static str,
    outcome: PatrolRunOutcomeClass,
    has_change: Option<bool>,
    is_degraded: Option<bool>,
    memory_already_committed: Option<bool>,
    plan: PatrolRunFinalizationPlan,
}

// @table:decisions object=PatrolRunFinalization module=patrol_fsm_op
// Mutually-exclusive partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
const PATROL_RUN_FINALIZATION_TABLE: &[PatrolRunFinalizationRule] = &[
    PatrolRunFinalizationRule {
        id: "non_terminal_still_running",
        outcome: PatrolRunOutcomeClass::NonTerminal,
        has_change: None,
        is_degraded: None,
        memory_already_committed: None,
        plan: PatrolRunFinalizationPlan {
            next_last_status: "running",
            changed: false,
            retain_task_evidence: true,
            auto_commit_delta_memory: false,
        },
    },
    PatrolRunFinalizationRule {
        id: "succeeded_no_change_healthy",
        outcome: PatrolRunOutcomeClass::Succeeded,
        has_change: Some(false),
        is_degraded: Some(false),
        memory_already_committed: None,
        plan: PatrolRunFinalizationPlan {
            next_last_status: "ok",
            changed: false,
            retain_task_evidence: false,
            auto_commit_delta_memory: false,
        },
    },
    PatrolRunFinalizationRule {
        id: "succeeded_degraded_auto_memory",
        outcome: PatrolRunOutcomeClass::Succeeded,
        has_change: None,
        is_degraded: Some(true),
        memory_already_committed: Some(false),
        plan: PatrolRunFinalizationPlan {
            next_last_status: "degraded",
            changed: true,
            retain_task_evidence: true,
            auto_commit_delta_memory: true,
        },
    },
    PatrolRunFinalizationRule {
        id: "succeeded_degraded_memory_done",
        outcome: PatrolRunOutcomeClass::Succeeded,
        has_change: None,
        is_degraded: Some(true),
        memory_already_committed: Some(true),
        plan: PatrolRunFinalizationPlan {
            next_last_status: "degraded",
            changed: true,
            retain_task_evidence: true,
            auto_commit_delta_memory: false,
        },
    },
    PatrolRunFinalizationRule {
        id: "succeeded_changed_auto_memory",
        outcome: PatrolRunOutcomeClass::Succeeded,
        has_change: Some(true),
        is_degraded: Some(false),
        memory_already_committed: Some(false),
        plan: PatrolRunFinalizationPlan {
            next_last_status: "changed",
            changed: true,
            retain_task_evidence: true,
            auto_commit_delta_memory: true,
        },
    },
    PatrolRunFinalizationRule {
        id: "succeeded_changed_memory_done",
        outcome: PatrolRunOutcomeClass::Succeeded,
        has_change: Some(true),
        is_degraded: Some(false),
        memory_already_committed: Some(true),
        plan: PatrolRunFinalizationPlan {
            next_last_status: "changed",
            changed: true,
            retain_task_evidence: true,
            auto_commit_delta_memory: false,
        },
    },
    PatrolRunFinalizationRule {
        id: "failed_auto_memory",
        outcome: PatrolRunOutcomeClass::Failed,
        has_change: None,
        is_degraded: None,
        memory_already_committed: Some(false),
        plan: PatrolRunFinalizationPlan {
            next_last_status: "failed",
            changed: true,
            retain_task_evidence: true,
            auto_commit_delta_memory: true,
        },
    },
    PatrolRunFinalizationRule {
        id: "failed_memory_done",
        outcome: PatrolRunOutcomeClass::Failed,
        has_change: None,
        is_degraded: None,
        memory_already_committed: Some(true),
        plan: PatrolRunFinalizationPlan {
            next_last_status: "failed",
            changed: true,
            retain_task_evidence: true,
            auto_commit_delta_memory: false,
        },
    },
    PatrolRunFinalizationRule {
        id: "stopped_with_change",
        outcome: PatrolRunOutcomeClass::Stopped,
        has_change: Some(true),
        is_degraded: None,
        memory_already_committed: None,
        plan: PatrolRunFinalizationPlan {
            next_last_status: "stopped",
            changed: true,
            retain_task_evidence: true,
            auto_commit_delta_memory: false,
        },
    },
    PatrolRunFinalizationRule {
        id: "stopped_no_change",
        outcome: PatrolRunOutcomeClass::Stopped,
        has_change: Some(false),
        is_degraded: None,
        memory_already_committed: None,
        plan: PatrolRunFinalizationPlan {
            next_last_status: "stopped",
            changed: false,
            retain_task_evidence: true,
            auto_commit_delta_memory: false,
        },
    },
];

pub fn evaluate_patrol_run_finalization(
    facts: PatrolRunFinalizationFacts,
) -> PatrolRunFinalizationPlan {
    let opt_eq = |rule_val: Option<bool>, fact_val: bool| rule_val.is_none_or(|v| v == fact_val);
    let rule = appsdk_table_engine::find_rule(PATROL_RUN_FINALIZATION_TABLE, |r| {
        r.outcome == facts.outcome
            && opt_eq(r.has_change, facts.has_change)
            && opt_eq(r.is_degraded, facts.is_degraded)
            && opt_eq(r.memory_already_committed, facts.memory_already_committed)
    })
    .expect("PATROL_RUN_FINALIZATION_TABLE unique")
    .expect("PATROL_RUN_FINALIZATION_TABLE total");
    let _ = rule.id;
    rule.plan
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PatrolOverviewCardFacts {
    pub enabled: bool,
    pub is_live_running: bool,
    pub check_status_alert: bool,
    pub last_status_failed: bool,
    pub has_recent_change: bool,
    pub has_open_action_items: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PatrolOverviewCardProjection {
    pub runtime_state: &'static str,
    pub runtime_label: &'static str,
    pub tone: &'static str,
    pub attention_rank: u8,
    pub highlight_in_global: bool,
}

#[derive(Clone, Copy)]
struct PatrolOverviewCardRule {
    id: &'static str,
    is_live_running: Option<bool>,
    has_alert: Option<bool>,
    has_change_or_action: Option<bool>,
    enabled: Option<bool>,
    projection: PatrolOverviewCardProjection,
}

// @table:decisions object=PatrolOverviewCard module=patrol_fsm_op
// Mutually-exclusive partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
const PATROL_OVERVIEW_CARD_TABLE: &[PatrolOverviewCardRule] = &[
    PatrolOverviewCardRule {
        id: "live_running",
        is_live_running: Some(true),
        has_alert: None,
        has_change_or_action: None,
        enabled: None,
        projection: PatrolOverviewCardProjection {
            runtime_state: "running",
            runtime_label: "巡检中",
            tone: "live",
            attention_rank: 5,
            highlight_in_global: true,
        },
    },
    PatrolOverviewCardRule {
        id: "alert_attention",
        is_live_running: Some(false),
        has_alert: Some(true),
        has_change_or_action: None,
        enabled: None,
        projection: PatrolOverviewCardProjection {
            runtime_state: "alert",
            runtime_label: "需关注/告警",
            tone: "danger",
            attention_rank: 4,
            highlight_in_global: true,
        },
    },
    PatrolOverviewCardRule {
        id: "recent_change_or_action",
        is_live_running: Some(false),
        has_alert: Some(false),
        has_change_or_action: Some(true),
        enabled: Some(true),
        projection: PatrolOverviewCardProjection {
            runtime_state: "changed",
            runtime_label: "近期有变更",
            tone: "warn",
            attention_rank: 3,
            highlight_in_global: true,
        },
    },
    PatrolOverviewCardRule {
        id: "enabled_idle",
        is_live_running: Some(false),
        has_alert: Some(false),
        has_change_or_action: Some(false),
        enabled: Some(true),
        projection: PatrolOverviewCardProjection {
            runtime_state: "idle",
            runtime_label: "空闲待下次",
            tone: "ok",
            attention_rank: 2,
            highlight_in_global: false,
        },
    },
    PatrolOverviewCardRule {
        id: "disabled_with_change",
        is_live_running: Some(false),
        has_alert: Some(false),
        has_change_or_action: Some(true),
        enabled: Some(false),
        projection: PatrolOverviewCardProjection {
            runtime_state: "paused",
            runtime_label: "已暂停",
            tone: "muted",
            attention_rank: 1,
            highlight_in_global: false,
        },
    },
    PatrolOverviewCardRule {
        id: "disabled_quiet",
        is_live_running: Some(false),
        has_alert: Some(false),
        has_change_or_action: Some(false),
        enabled: Some(false),
        projection: PatrolOverviewCardProjection {
            runtime_state: "paused",
            runtime_label: "已暂停",
            tone: "muted",
            attention_rank: 0,
            highlight_in_global: false,
        },
    },
];

pub fn classify_patrol_overview_card(
    facts: PatrolOverviewCardFacts,
) -> PatrolOverviewCardProjection {
    let has_alert = facts.check_status_alert || facts.last_status_failed;
    let has_change_or_action = facts.has_recent_change || facts.has_open_action_items;
    let opt_eq = |rule_val: Option<bool>, fact_val: bool| rule_val.is_none_or(|v| v == fact_val);
    let rule = appsdk_table_engine::find_rule(PATROL_OVERVIEW_CARD_TABLE, |r| {
        opt_eq(r.is_live_running, facts.is_live_running)
            && opt_eq(r.has_alert, has_alert)
            && opt_eq(r.has_change_or_action, has_change_or_action)
            && opt_eq(r.enabled, facts.enabled)
    })
    .expect("PATROL_OVERVIEW_CARD_TABLE unique")
    .expect("PATROL_OVERVIEW_CARD_TABLE total");
    let _ = rule.id;
    rule.projection
}

#[derive(Clone, Copy)]
struct PatrolRunnerRoleRule {
    role: ha_types::ConsoleAgentRole,
}

// @table:decisions object=PatrolRunnerRole module=patrol_fsm_op
const PATROL_RUNNER_ROLE_WHITELIST_TABLE: &[PatrolRunnerRoleRule] = &[
    PatrolRunnerRoleRule {
        role: ha_types::ConsoleAgentRole::Patrol,
    },
    PatrolRunnerRoleRule {
        role: ha_types::ConsoleAgentRole::Explicit,
    },
    PatrolRunnerRoleRule {
        role: ha_types::ConsoleAgentRole::Ceo,
    },
];

pub fn is_allowed_patrol_runner_role(role: ha_types::ConsoleAgentRole) -> bool {
    appsdk_table_engine::find_rule(PATROL_RUNNER_ROLE_WHITELIST_TABLE, |r| r.role == role)
        .expect("PATROL_RUNNER_ROLE_WHITELIST_TABLE unique")
        .is_some()
}

#[derive(Clone, Copy)]
struct PatrolTaskStatusActivityRule {
    status: ha_types::TaskStatus,
    active_for_slot: bool,
    live_running: bool,
}

// @table:decisions object=PatrolTaskActivity module=patrol_fsm_op
const PATROL_TASK_STATUS_ACTIVITY_TABLE: &[PatrolTaskStatusActivityRule] = &[
    PatrolTaskStatusActivityRule {
        status: ha_types::TaskStatus::Created,
        active_for_slot: true,
        live_running: false,
    },
    PatrolTaskStatusActivityRule {
        status: ha_types::TaskStatus::Queued,
        active_for_slot: true,
        live_running: true,
    },
    PatrolTaskStatusActivityRule {
        status: ha_types::TaskStatus::Running,
        active_for_slot: true,
        live_running: true,
    },
    PatrolTaskStatusActivityRule {
        status: ha_types::TaskStatus::Waiting,
        active_for_slot: true,
        live_running: false,
    },
    PatrolTaskStatusActivityRule {
        status: ha_types::TaskStatus::Blocked,
        active_for_slot: true,
        live_running: false,
    },
];

pub fn is_patrol_task_active_status(
    archived: bool,
    stage: Option<ha_types::TaskStage>,
    status: ha_types::TaskStatus,
) -> bool {
    if archived || stage == Some(ha_types::TaskStage::Closed) {
        return false;
    }
    appsdk_table_engine::find_rule(PATROL_TASK_STATUS_ACTIVITY_TABLE, |r| r.status == status)
        .expect("PATROL_TASK_STATUS_ACTIVITY_TABLE unique")
        .is_some_and(|r| r.active_for_slot)
}

pub fn is_patrol_task_live_running(
    archived: bool,
    stage: Option<ha_types::TaskStage>,
    status: ha_types::TaskStatus,
) -> bool {
    if archived || stage == Some(ha_types::TaskStage::Closed) {
        return false;
    }
    appsdk_table_engine::find_rule(PATROL_TASK_STATUS_ACTIVITY_TABLE, |r| r.status == status)
        .expect("PATROL_TASK_STATUS_ACTIVITY_TABLE unique")
        .is_some_and(|r| r.live_running)
}

#[derive(Clone, Copy)]
struct PatrolTaskOutcomeClassRule {
    stage_is_closed: Option<bool>,
    status: ha_types::TaskStatus,
    outcome: PatrolRunOutcomeClass,
}

// @table:decisions object=PatrolTaskOutcome module=patrol_fsm_op
const PATROL_TASK_OUTCOME_CLASS_TABLE: &[PatrolTaskOutcomeClassRule] = &[
    PatrolTaskOutcomeClassRule {
        stage_is_closed: None,
        status: ha_types::TaskStatus::Failed,
        outcome: PatrolRunOutcomeClass::Failed,
    },
    PatrolTaskOutcomeClassRule {
        stage_is_closed: None,
        status: ha_types::TaskStatus::Stopped,
        outcome: PatrolRunOutcomeClass::Stopped,
    },
    PatrolTaskOutcomeClassRule {
        stage_is_closed: None,
        status: ha_types::TaskStatus::Succeeded,
        outcome: PatrolRunOutcomeClass::Succeeded,
    },
    PatrolTaskOutcomeClassRule {
        stage_is_closed: Some(true),
        status: ha_types::TaskStatus::Created,
        outcome: PatrolRunOutcomeClass::Succeeded,
    },
    PatrolTaskOutcomeClassRule {
        stage_is_closed: Some(true),
        status: ha_types::TaskStatus::Queued,
        outcome: PatrolRunOutcomeClass::Succeeded,
    },
    PatrolTaskOutcomeClassRule {
        stage_is_closed: Some(true),
        status: ha_types::TaskStatus::Running,
        outcome: PatrolRunOutcomeClass::Succeeded,
    },
    PatrolTaskOutcomeClassRule {
        stage_is_closed: Some(true),
        status: ha_types::TaskStatus::Waiting,
        outcome: PatrolRunOutcomeClass::Succeeded,
    },
    PatrolTaskOutcomeClassRule {
        stage_is_closed: Some(true),
        status: ha_types::TaskStatus::Blocked,
        outcome: PatrolRunOutcomeClass::Succeeded,
    },
    PatrolTaskOutcomeClassRule {
        stage_is_closed: Some(false),
        status: ha_types::TaskStatus::Created,
        outcome: PatrolRunOutcomeClass::NonTerminal,
    },
    PatrolTaskOutcomeClassRule {
        stage_is_closed: Some(false),
        status: ha_types::TaskStatus::Queued,
        outcome: PatrolRunOutcomeClass::NonTerminal,
    },
    PatrolTaskOutcomeClassRule {
        stage_is_closed: Some(false),
        status: ha_types::TaskStatus::Running,
        outcome: PatrolRunOutcomeClass::NonTerminal,
    },
    PatrolTaskOutcomeClassRule {
        stage_is_closed: Some(false),
        status: ha_types::TaskStatus::Waiting,
        outcome: PatrolRunOutcomeClass::NonTerminal,
    },
    PatrolTaskOutcomeClassRule {
        stage_is_closed: Some(false),
        status: ha_types::TaskStatus::Blocked,
        outcome: PatrolRunOutcomeClass::NonTerminal,
    },
];

pub fn classify_patrol_task_outcome(
    stage: Option<ha_types::TaskStage>,
    status: ha_types::TaskStatus,
) -> PatrolRunOutcomeClass {
    let stage_is_closed = stage == Some(ha_types::TaskStage::Closed);
    let rule = appsdk_table_engine::find_rule(PATROL_TASK_OUTCOME_CLASS_TABLE, |r| {
        r.status == status && r.stage_is_closed.is_none_or(|c| c == stage_is_closed)
    })
    .expect("PATROL_TASK_OUTCOME_CLASS_TABLE unique")
    .expect("PATROL_TASK_OUTCOME_CLASS_TABLE total");
    rule.outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patrol_fsm_enforces_disabled_silence_window_and_event_diff_gate() {
        let disabled = PatrolStateView {
            enabled: false,
            silenced_until_epoch: None,
        };
        assert_eq!(
            evaluate_patrol_trigger(&disabled, 1_000, true, 3600),
            PatrolTriggerDecision::SkipDisabled
        );
        let silenced = PatrolStateView {
            enabled: true,
            silenced_until_epoch: Some(2_000),
        };
        assert_eq!(
            evaluate_patrol_trigger(&silenced, 1_500, true, 3600),
            PatrolTriggerDecision::SkipSilenced {
                remaining_secs: 500
            }
        );
        let ready = PatrolStateView {
            enabled: true,
            silenced_until_epoch: Some(1_000),
        };
        assert_eq!(
            evaluate_patrol_trigger(&ready, 1_500, false, 3600),
            PatrolTriggerDecision::SkipNoNewEvents
        );
        assert_eq!(
            evaluate_patrol_trigger(&ready, 1_500, true, 3600),
            PatrolTriggerDecision::Wake {
                next_silenced_until_epoch: 5_100
            }
        );
    }

    #[test]
    fn patrol_schedule_gate_recovers_stale_and_never_silences_periodic_ticks() {
        assert_eq!(
            evaluate_patrol_schedule_gate(PatrolScheduleGateFacts {
                enabled: true,
                manual: false,
                is_external_event: false,
                silenced: true,
                previous_task_active: false,
                previous_task_stale: false,
            }),
            PatrolScheduleGateDecision::RunNow
        );
        assert_eq!(
            evaluate_patrol_schedule_gate(PatrolScheduleGateFacts {
                enabled: true,
                manual: false,
                is_external_event: true,
                silenced: true,
                previous_task_active: false,
                previous_task_stale: false,
            }),
            PatrolScheduleGateDecision::SkipSilenced
        );
        assert_eq!(
            evaluate_patrol_schedule_gate(PatrolScheduleGateFacts {
                enabled: true,
                manual: false,
                is_external_event: false,
                silenced: false,
                previous_task_active: true,
                previous_task_stale: true,
            }),
            PatrolScheduleGateDecision::RecoverStaleAndRun
        );
        assert_eq!(
            evaluate_patrol_schedule_gate(PatrolScheduleGateFacts {
                enabled: true,
                manual: false,
                is_external_event: false,
                silenced: false,
                previous_task_active: true,
                previous_task_stale: false,
            }),
            PatrolScheduleGateDecision::SkipAlreadyRunning
        );
    }

    #[test]
    fn patrol_run_finalization_retains_evidence_and_auto_commits_only_on_change() {
        let no_change = evaluate_patrol_run_finalization(PatrolRunFinalizationFacts {
            outcome: PatrolRunOutcomeClass::Succeeded,
            has_change: false,
            is_degraded: false,
            memory_already_committed: false,
        });
        assert_eq!(no_change.next_last_status, "ok");
        assert!(!no_change.changed);
        assert!(!no_change.retain_task_evidence);
        assert!(!no_change.auto_commit_delta_memory);

        let degraded = evaluate_patrol_run_finalization(PatrolRunFinalizationFacts {
            outcome: PatrolRunOutcomeClass::Succeeded,
            has_change: false,
            is_degraded: true,
            memory_already_committed: false,
        });
        assert_eq!(degraded.next_last_status, "degraded");
        assert!(degraded.changed);
        assert!(degraded.retain_task_evidence);
        assert!(degraded.auto_commit_delta_memory);

        let changed_committed = evaluate_patrol_run_finalization(PatrolRunFinalizationFacts {
            outcome: PatrolRunOutcomeClass::Succeeded,
            has_change: true,
            is_degraded: false,
            memory_already_committed: true,
        });
        assert_eq!(changed_committed.next_last_status, "changed");
        assert!(changed_committed.changed);
        assert!(changed_committed.retain_task_evidence);
        assert!(!changed_committed.auto_commit_delta_memory);
    }

    #[test]
    fn patrol_overview_card_classification_prioritizes_running_then_alert_then_changed() {
        let live = classify_patrol_overview_card(PatrolOverviewCardFacts {
            enabled: true,
            is_live_running: true,
            check_status_alert: false,
            last_status_failed: false,
            has_recent_change: false,
            has_open_action_items: false,
        });
        assert_eq!(live.runtime_state, "running");
        assert!(live.highlight_in_global);

        let idle = classify_patrol_overview_card(PatrolOverviewCardFacts {
            enabled: true,
            is_live_running: false,
            check_status_alert: false,
            last_status_failed: false,
            has_recent_change: false,
            has_open_action_items: false,
        });
        assert_eq!(idle.runtime_state, "idle");
        assert!(!idle.highlight_in_global);
    }
}
