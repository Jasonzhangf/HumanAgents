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
}
