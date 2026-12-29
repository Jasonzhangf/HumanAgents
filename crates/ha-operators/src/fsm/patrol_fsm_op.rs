//! Pure Ontology-Bound FSM Operator for Background Patrol (`PatrolJob` enablement, silence-window gating, and trigger decisions).

use ha_types::table_rule;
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

table_rule! {
    #[derive(Clone, Copy)]
    struct PatrolScheduleGateRule {
        id: &'static str,
        enabled: Option<bool>,
        manual: Option<bool>,
        is_external_event: Option<bool>,
        silenced: Option<bool>,
        previous_task_active: Option<bool>,
        previous_task_stale: Option<bool>,
        decision: PatrolScheduleGateDecision = PatrolScheduleGateDecision::SkipDisabled,
    }
}

// @table:decisions object=PatrolScheduleGate module=patrol_fsm_op
// Mutually-exclusive partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
const PATROL_SCHEDULE_GATE_TABLE: &[PatrolScheduleGateRule] = &[
    PatrolScheduleGateRule {
        id: "skip_disabled_auto",
        enabled: Some(false),
        manual: Some(false),
        decision: PatrolScheduleGateDecision::SkipDisabled,
            ..PatrolScheduleGateRule::dflt()
        },
    PatrolScheduleGateRule {
        id: "skip_external_silenced",
        enabled: Some(true),
        manual: Some(false),
        is_external_event: Some(true),
        silenced: Some(true),
        decision: PatrolScheduleGateDecision::SkipSilenced,
            ..PatrolScheduleGateRule::dflt()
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
            ..PatrolScheduleGateRule::dflt()
        },
    PatrolScheduleGateRule {
        id: "recover_stale_scheduled",
        enabled: Some(true),
        manual: Some(false),
        is_external_event: Some(false),
        previous_task_active: Some(true),
        previous_task_stale: Some(true),
        decision: PatrolScheduleGateDecision::RecoverStaleAndRun,
            ..PatrolScheduleGateRule::dflt()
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
            ..PatrolScheduleGateRule::dflt()
        },
    PatrolScheduleGateRule {
        id: "skip_running_scheduled",
        enabled: Some(true),
        manual: Some(false),
        is_external_event: Some(false),
        previous_task_active: Some(true),
        previous_task_stale: Some(false),
        decision: PatrolScheduleGateDecision::SkipAlreadyRunning,
            ..PatrolScheduleGateRule::dflt()
        },
    // Prev inactive -> run now (external unsilenced or scheduled)
    PatrolScheduleGateRule {
        id: "run_external_unsilenced",
        enabled: Some(true),
        manual: Some(false),
        is_external_event: Some(true),
        silenced: Some(false),
        previous_task_active: Some(false),
        decision: PatrolScheduleGateDecision::RunNow,
            ..PatrolScheduleGateRule::dflt()
        },
    PatrolScheduleGateRule {
        id: "run_scheduled_idle",
        enabled: Some(true),
        manual: Some(false),
        is_external_event: Some(false),
        previous_task_active: Some(false),
        decision: PatrolScheduleGateDecision::RunNow,
            ..PatrolScheduleGateRule::dflt()
        },
    // Manual triggers always override disabled/silence; if prev active -> recover stale slot cleanly
    PatrolScheduleGateRule {
        id: "manual_recover_active",
        manual: Some(true),
        previous_task_active: Some(true),
        decision: PatrolScheduleGateDecision::RecoverStaleAndRun,
            ..PatrolScheduleGateRule::dflt()
        },
    PatrolScheduleGateRule {
        id: "manual_run_idle",
        manual: Some(true),
        previous_task_active: Some(false),
        decision: PatrolScheduleGateDecision::RunNow,
            ..PatrolScheduleGateRule::dflt()
        },
];

ha_types::impl_rule_match! {
    PatrolScheduleGateRule as PatrolScheduleGateFacts { opt: [enabled, manual, is_external_event, silenced, previous_task_active, previous_task_stale]; }
}

pub fn evaluate_patrol_schedule_gate(facts: PatrolScheduleGateFacts) -> PatrolScheduleGateDecision {
    ha_types::table_match::expected(PATROL_SCHEDULE_GATE_TABLE, &facts, "PATROL_SCHEDULE_GATE_TABLE", |r| r.decision)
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

ha_types::impl_rule_match! {
    PatrolRunFinalizationRule as PatrolRunFinalizationFacts { opt: [has_change, is_degraded, memory_already_committed]; eq: [outcome]; }
}

pub fn evaluate_patrol_run_finalization(
    facts: PatrolRunFinalizationFacts,
) -> PatrolRunFinalizationPlan {
    ha_types::table_match::expected(PATROL_RUN_FINALIZATION_TABLE, &facts, "PATROL_RUN_FINALIZATION_TABLE", |r| r.plan)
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

impl ha_types::table_match::RuleMatch<PatrolOverviewCardFacts> for PatrolOverviewCardRule {
    fn rule_matches(&self, facts: &PatrolOverviewCardFacts) -> bool {
        let has_alert = facts.check_status_alert || facts.last_status_failed;
        let has_change_or_action = facts.has_recent_change || facts.has_open_action_items;
        self.is_live_running.is_none_or(|v| v == facts.is_live_running)
            && self.has_alert.is_none_or(|v| v == has_alert)
            && self.has_change_or_action.is_none_or(|v| v == has_change_or_action)
            && self.enabled.is_none_or(|v| v == facts.enabled)
    }
}

pub fn classify_patrol_overview_card(
    facts: PatrolOverviewCardFacts,
) -> PatrolOverviewCardProjection {
    ha_types::table_match::expected(
        PATROL_OVERVIEW_CARD_TABLE,
        &facts,
        "PATROL_OVERVIEW_CARD_TABLE",
        |r| r.projection,
    )
}

// Patrol runner role whitelist (constant list, not a decision table).
const PATROL_RUNNER_ROLE_WHITELIST_TABLE: &[ha_types::ConsoleAgentRole] = &[
    ha_types::ConsoleAgentRole::Patrol,
    ha_types::ConsoleAgentRole::Explicit,
    ha_types::ConsoleAgentRole::Ceo,
];

pub fn is_allowed_patrol_runner_role(role: ha_types::ConsoleAgentRole) -> bool {
    PATROL_RUNNER_ROLE_WHITELIST_TABLE.contains(&role)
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
    PatrolTaskStatusActivityRule {
        status: ha_types::TaskStatus::ReadyForReview,
        active_for_slot: true,
        live_running: false,
    },
    PatrolTaskStatusActivityRule {
        status: ha_types::TaskStatus::Succeeded,
        active_for_slot: false,
        live_running: false,
    },
    PatrolTaskStatusActivityRule {
        status: ha_types::TaskStatus::Stopped,
        active_for_slot: false,
        live_running: false,
    },
    PatrolTaskStatusActivityRule {
        status: ha_types::TaskStatus::Failed,
        active_for_slot: false,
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
    PatrolTaskOutcomeClassRule {
        stage_is_closed: Some(true),
        status: ha_types::TaskStatus::ReadyForReview,
        outcome: PatrolRunOutcomeClass::Succeeded,
    },
    PatrolTaskOutcomeClassRule {
        stage_is_closed: Some(false),
        status: ha_types::TaskStatus::ReadyForReview,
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

/// Default active `global:patrol` sweep cadence (every 12 rounds) when a zero-token script is configured.
pub const DEFAULT_PATROL_ACTIVE_SWEEP_EVERY_N_ROUNDS: u32 = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PatrolExecutionTrackFacts {
    pub is_external_alert: bool,
    pub manual: bool,
    pub has_script_command: bool,
    pub is_active_sweep_round: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatrolExecutionTrackDecision {
    /// External webhook or script anomaly push -> wake `global:patrol` directly with alert payload.
    WakeGlobalPatrolAlert,
    /// Track 1: High-frequency zero-token consolidated script run (wakes `global:patrol` ONLY on failure/alert).
    RunScriptSentinelZeroToken,
    /// Track 2 (with script): Run consolidated script first to collect fresh metrics, then wake `global:patrol` sweep.
    RunScriptThenWakeGlobalPatrolSweep,
    /// Track 2 (unscripted): Wake `global:patrol` to sweep target projects sequentially under `<= 2` background cap.
    WakeGlobalPatrolActiveSweep,
}

table_rule! {
    #[derive(Clone, Copy)]
    struct PatrolExecutionTrackRule {
        id: &'static str,
        is_external_alert: Option<bool>,
        has_script_command: Option<bool>,
        manual: Option<bool>,
        is_active_sweep_round: Option<bool>,
        decision: PatrolExecutionTrackDecision = PatrolExecutionTrackDecision::WakeGlobalPatrolAlert,
    }
}

// @table:decisions object=PatrolExecutionTrack module=patrol_fsm_op
const PATROL_EXECUTION_TRACK_TABLE: &[PatrolExecutionTrackRule] = &[
    PatrolExecutionTrackRule {
        id: "external_alert_direct_wake",
        is_external_alert: Some(true),
        decision: PatrolExecutionTrackDecision::WakeGlobalPatrolAlert,
            ..PatrolExecutionTrackRule::dflt()
        },
    PatrolExecutionTrackRule {
        id: "unscripted_active_sweep",
        is_external_alert: Some(false),
        has_script_command: Some(false),
        decision: PatrolExecutionTrackDecision::WakeGlobalPatrolActiveSweep,
            ..PatrolExecutionTrackRule::dflt()
        },
    PatrolExecutionTrackRule {
        id: "script_routine_zero_token",
        is_external_alert: Some(false),
        has_script_command: Some(true),
        manual: Some(false),
        is_active_sweep_round: Some(false),
        decision: PatrolExecutionTrackDecision::RunScriptSentinelZeroToken,
            ..PatrolExecutionTrackRule::dflt()
        },
    PatrolExecutionTrackRule {
        id: "script_periodic_active_sweep",
        is_external_alert: Some(false),
        has_script_command: Some(true),
        manual: Some(false),
        is_active_sweep_round: Some(true),
        decision: PatrolExecutionTrackDecision::RunScriptThenWakeGlobalPatrolSweep,
            ..PatrolExecutionTrackRule::dflt()
        },
    PatrolExecutionTrackRule {
        id: "script_manual_active_sweep",
        is_external_alert: Some(false),
        has_script_command: Some(true),
        manual: Some(true),
        decision: PatrolExecutionTrackDecision::RunScriptThenWakeGlobalPatrolSweep,
            ..PatrolExecutionTrackRule::dflt()
        },
];

pub fn is_patrol_active_sweep_round(
    round_cursor: u32,
    active_sweep_every_n_rounds: Option<u32>,
) -> bool {
    let n = active_sweep_every_n_rounds
        .unwrap_or(DEFAULT_PATROL_ACTIVE_SWEEP_EVERY_N_ROUNDS)
        .max(1);
    if n <= 1 {
        return true;
    }
    // Run zero-token script for (n - 1) rounds, then run active global:patrol sweep on the Nth round.
    round_cursor.saturating_add(1).is_multiple_of(n)
}

ha_types::impl_rule_match! {
    PatrolExecutionTrackRule as PatrolExecutionTrackFacts { opt: [is_external_alert, has_script_command, manual, is_active_sweep_round]; }
}

pub fn evaluate_patrol_execution_track(
    facts: PatrolExecutionTrackFacts,
) -> PatrolExecutionTrackDecision {
    ha_types::table_match::expected(PATROL_EXECUTION_TRACK_TABLE, &facts, "PATROL_EXECUTION_TRACK_TABLE", |r| r.decision)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PatrolScriptOutcomeFacts {
    pub timed_out: bool,
    pub exit_ok: bool,
    pub reported_alert_status: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatrolScriptOutcomeDecision {
    /// Script succeeded cleanly (`exit == 0` and no alert status): record silently with zero LLM tokens.
    RecordSilentHealthyZeroToken,
    /// Script exited non-zero, timed out, or emitted `"status": "alert"`: deliver anomaly to `global:patrol`.
    EscalateToGlobalPatrol {
        default_severity: &'static str,
        reason_tag: &'static str,
    },
}

#[derive(Clone, Copy)]
struct PatrolScriptOutcomeRule {
    timed_out: Option<bool>,
    exit_ok: Option<bool>,
    reported_alert_status: Option<bool>,
    decision: PatrolScriptOutcomeDecision,
}

// @table:decisions object=PatrolScriptOutcome module=patrol_fsm_op
const PATROL_SCRIPT_OUTCOME_TABLE: &[PatrolScriptOutcomeRule] = &[
    PatrolScriptOutcomeRule {
        timed_out: Some(true),
        exit_ok: None,
        reported_alert_status: None,
        decision: PatrolScriptOutcomeDecision::EscalateToGlobalPatrol {
            default_severity: "P1",
            reason_tag: "script_timeout",
        },
    },
    PatrolScriptOutcomeRule {
        timed_out: Some(false),
        exit_ok: Some(false),
        reported_alert_status: None,
        decision: PatrolScriptOutcomeDecision::EscalateToGlobalPatrol {
            default_severity: "P1",
            reason_tag: "script_nonzero_exit",
        },
    },
    PatrolScriptOutcomeRule {
        timed_out: Some(false),
        exit_ok: Some(true),
        reported_alert_status: Some(true),
        decision: PatrolScriptOutcomeDecision::EscalateToGlobalPatrol {
            default_severity: "P1",
            reason_tag: "script_reported_alert",
        },
    },
    PatrolScriptOutcomeRule {
        timed_out: Some(false),
        exit_ok: Some(true),
        reported_alert_status: Some(false),
        decision: PatrolScriptOutcomeDecision::RecordSilentHealthyZeroToken,
    },
];

ha_types::impl_rule_match! {
    PatrolScriptOutcomeRule as PatrolScriptOutcomeFacts { opt: [timed_out, exit_ok, reported_alert_status]; }
}

pub fn evaluate_patrol_script_outcome(
    facts: PatrolScriptOutcomeFacts,
) -> PatrolScriptOutcomeDecision {
    ha_types::table_match::expected(PATROL_SCRIPT_OUTCOME_TABLE, &facts, "PATROL_SCRIPT_OUTCOME_TABLE", |r| r.decision)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatrolReclassifyAction {
    /// Convert legacy project-level `PatrolJob` into a recurring project-level `TimerScheduleRecord`.
    ConvertToProjectRecurringTimer,
    /// Adopt legacy project-level `PatrolJob` into the Global Patrol (`global:patrol`) suite.
    AdoptIntoGlobalPatrol,
}

// @table:protocols object=PatrolReclassifyMode module=patrol_fsm_op dir=alias protocol=patrol-reclassify
const PATROL_RECLASSIFY_MODE_TABLE: &[(&'static str, PatrolReclassifyAction)] = &[
    ("project_timer", PatrolReclassifyAction::ConvertToProjectRecurringTimer),
    ("timer", PatrolReclassifyAction::ConvertToProjectRecurringTimer),
    ("global_patrol", PatrolReclassifyAction::AdoptIntoGlobalPatrol),
    ("global", PatrolReclassifyAction::AdoptIntoGlobalPatrol),
];

pub fn evaluate_patrol_reclassify_mode(raw: &str) -> Result<PatrolReclassifyAction, String> {
    let norm = raw.trim().to_ascii_lowercase();
    appsdk_table_engine::find_rule(PATROL_RECLASSIFY_MODE_TABLE, |r| r.0 == norm)
        .expect("PATROL_RECLASSIFY_MODE_TABLE unique")
        .map(|r| r.1)
        .ok_or_else(|| {
            format!(
                "无效的巡检归口类型 `{raw}`：仅支持 `project_timer`（转为单项目周期定时任务）或 `global_patrol`（收编入全局巡检）"
            )
        })
}

#[cfg(test)]
mod patrol_status_table_coverage_tests {
    use super::*;
    use ha_types::{TaskStage, TaskStatus};

    const ALL_STATUSES: [TaskStatus; 9] = [
        TaskStatus::Created,
        TaskStatus::Queued,
        TaskStatus::Running,
        TaskStatus::Waiting,
        TaskStatus::Blocked,
        TaskStatus::ReadyForReview,
        TaskStatus::Succeeded,
        TaskStatus::Stopped,
        TaskStatus::Failed,
    ];

    #[test]
    fn patrol_activity_and_outcome_tables_cover_every_task_status() {
        for status in ALL_STATUSES {
            let _ = is_patrol_task_active_status(false, None, status);
            let _ = is_patrol_task_live_running(false, None, status);
            for stage in [None, Some(TaskStage::Executing), Some(TaskStage::Closed)] {
                let _ = classify_patrol_task_outcome(stage, status);
            }
            assert!(
                matches!(
                    classify_patrol_task_outcome(Some(TaskStage::Closed), status),
                    PatrolRunOutcomeClass::Succeeded
                        | PatrolRunOutcomeClass::Failed
                        | PatrolRunOutcomeClass::Stopped
                ),
                "closed tasks must classify to a terminal outcome for {status:?}"
            );
        }
    }

    #[test]
    fn ready_for_review_non_closed_is_non_terminal_not_panic() {
        assert_eq!(
            classify_patrol_task_outcome(None, TaskStatus::ReadyForReview),
            PatrolRunOutcomeClass::NonTerminal
        );
        assert_eq!(
            classify_patrol_task_outcome(Some(TaskStage::Closed), TaskStatus::ReadyForReview),
            PatrolRunOutcomeClass::Succeeded
        );
    }
}

