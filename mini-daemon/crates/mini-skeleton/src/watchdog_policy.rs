//! Pure table-driven Swarm stall watchdog diagnosis and explicit paused-freeze helpers.

use mini_config::{TaskSnapshot, TaskStage, TaskStatus};
use serde_json::Value;

/// Root cause classified when waking a `Waiting` parent with non-terminal descendants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwarmStallCause {
    UnconsumedHandoff,
    AllIdleUnfinished,
    ChildStalledCheck,
    PeriodicCheck,
}

impl SwarmStallCause {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::UnconsumedHandoff => "unconsumed_handoff",
            Self::AllIdleUnfinished => "all_idle_unfinished",
            Self::ChildStalledCheck => "child_stalled_check",
            Self::PeriodicCheck => "periodic_check",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SwarmStallInput {
    pub has_ready_for_review: bool,
    pub all_children_inactive: bool,
    pub waiting_age_secs: i64,
    pub max_child_idle_secs: i64,
    pub since_last_check_secs: i64,
}

pub struct SwarmStallRule {
    pub cause: SwarmStallCause,
    pub ready_for_review: bool,
    pub all_children_inactive: Option<bool>,
    pub min_waiting_age_secs: i64,
    pub min_child_idle_secs: Option<i64>,
    pub max_child_idle_secs_exclusive: Option<i64>,
    pub min_since_last_check_secs: i64,
}

impl SwarmStallRule {
    pub fn matches(&self, i: SwarmStallInput) -> bool {
        i.has_ready_for_review == self.ready_for_review
            && self
                .all_children_inactive
                .is_none_or(|req| i.all_children_inactive == req)
            && i.waiting_age_secs >= self.min_waiting_age_secs
            && self
                .min_child_idle_secs
                .is_none_or(|min| i.max_child_idle_secs >= min)
            && self
                .max_child_idle_secs_exclusive
                .is_none_or(|max| i.max_child_idle_secs < max)
            && i.since_last_check_secs >= self.min_since_last_check_secs
    }
}

// @table:decisions object=SwarmStallRule module=watchdog_policy
pub const SWARM_STALL_CAUSE_TABLE: &[SwarmStallRule] = &[
    SwarmStallRule {
        cause: SwarmStallCause::UnconsumedHandoff,
        ready_for_review: true,
        all_children_inactive: None,
        min_waiting_age_secs: 15,
        min_child_idle_secs: None,
        max_child_idle_secs_exclusive: None,
        min_since_last_check_secs: 15,
    },
    SwarmStallRule {
        cause: SwarmStallCause::AllIdleUnfinished,
        ready_for_review: false,
        all_children_inactive: Some(true),
        min_waiting_age_secs: 60,
        min_child_idle_secs: None,
        max_child_idle_secs_exclusive: None,
        min_since_last_check_secs: 60,
    },
    SwarmStallRule {
        cause: SwarmStallCause::ChildStalledCheck,
        ready_for_review: false,
        all_children_inactive: Some(false),
        min_waiting_age_secs: 0,
        min_child_idle_secs: Some(180),
        max_child_idle_secs_exclusive: None,
        min_since_last_check_secs: 180,
    },
    SwarmStallRule {
        cause: SwarmStallCause::PeriodicCheck,
        ready_for_review: false,
        all_children_inactive: Some(false),
        min_waiting_age_secs: 300,
        min_child_idle_secs: None,
        max_child_idle_secs_exclusive: Some(180),
        min_since_last_check_secs: 300,
    },
];

pub fn evaluate_swarm_stall_cause(input: SwarmStallInput) -> Option<SwarmStallCause> {
    appsdk_table_engine::find_rule(SWARM_STALL_CAUSE_TABLE, |r| r.matches(input))
        .ok()
        .flatten()
        .map(|r| r.cause)
}

/// Returns `true` when a task was stopped strictly as a pause freeze—either tagged
/// explicitly via `extra.pausedFreeze == true` or via legacy `Stopped` + `Dispatching`.
pub fn is_paused_freeze_task(task: &TaskSnapshot) -> bool {
    task.extra.get("pausedFreeze").and_then(Value::as_bool) == Some(true)
        || (task.status == TaskStatus::Stopped && task.stage == TaskStage::Dispatching)
}
