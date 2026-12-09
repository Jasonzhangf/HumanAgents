//! Pure FSM Operator for Background Patrol (`PatrolJob` enablement, silence-window gating, and trigger decisions).

use super::EnabledOp;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatrolOp {
    Enable,
    Disable,
    Trigger,
    Silence,
    Delete,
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

/// Pure isolated operation-enablement table for a `PatrolJob`.
pub fn enabled_patrol_operations(
    state: &PatrolStateView,
    now_epoch: i64,
) -> Vec<EnabledOp<PatrolOp>> {
    let is_silenced = state
        .silenced_until_epoch
        .map(|u| u > now_epoch)
        .unwrap_or(false);
    let enable = if !state.enabled {
        EnabledOp::allow(PatrolOp::Enable)
    } else {
        EnabledOp::deny(PatrolOp::Enable, "巡检任务已处于启用态")
    };
    let disable = if state.enabled {
        EnabledOp::allow(PatrolOp::Disable)
    } else {
        EnabledOp::deny(PatrolOp::Disable, "巡检任务已处于停用态")
    };
    let trigger = if !state.enabled {
        EnabledOp::deny(PatrolOp::Trigger, "已停用的巡检任务不可触发")
    } else {
        EnabledOp::allow(PatrolOp::Trigger)
    };
    let silence = if !state.enabled {
        EnabledOp::deny(PatrolOp::Silence, "已停用的巡检任务无需静默")
    } else if is_silenced {
        EnabledOp::allow(PatrolOp::Silence)
    } else {
        EnabledOp::allow(PatrolOp::Silence)
    };
    let delete = EnabledOp::allow(PatrolOp::Delete);
    vec![enable, disable, trigger, silence, delete]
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
