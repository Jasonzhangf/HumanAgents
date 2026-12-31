//! Pure Zero-IO transition table for learned soft-confirmation permissions
//! (`~/.humanagent/security/learned-permissions.json`).
//!
//! Keeps status transitions declarative in `ha-operators` (reusing the shared
//! `TransitionRule` row type) so `ha-runtime` stays free of raw status-string
//! mutations and private decision tables (G2).

use super::table_engine::TransitionRule;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LearnedPermissionStatus {
    #[default]
    Candidate,
    Active,
    Revoked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LearnedPermissionEvent {
    ApprovePromote,
    HumanRejectTargetMatch,
    OneStrikeRevoke,
}

// @table:transitions object=LearnedPermission module=learned_permission_fsm_op initial=Candidate
pub const LEARNED_PERMISSION_TRANSITION_TABLE: &[TransitionRule<
    LearnedPermissionStatus,
    LearnedPermissionEvent,
>] = &[
    TransitionRule::new(
        LearnedPermissionStatus::Candidate,
        LearnedPermissionEvent::ApprovePromote,
        LearnedPermissionStatus::Active,
    ),
    TransitionRule::new(
        LearnedPermissionStatus::Active,
        LearnedPermissionEvent::ApprovePromote,
        LearnedPermissionStatus::Active,
    ),
    TransitionRule::new(
        LearnedPermissionStatus::Revoked,
        LearnedPermissionEvent::ApprovePromote,
        LearnedPermissionStatus::Active,
    ),
    TransitionRule::new(
        LearnedPermissionStatus::Active,
        LearnedPermissionEvent::HumanRejectTargetMatch,
        LearnedPermissionStatus::Revoked,
    ),
    TransitionRule::new(
        LearnedPermissionStatus::Active,
        LearnedPermissionEvent::OneStrikeRevoke,
        LearnedPermissionStatus::Revoked,
    ),
    TransitionRule::new(
        LearnedPermissionStatus::Candidate,
        LearnedPermissionEvent::OneStrikeRevoke,
        LearnedPermissionStatus::Revoked,
    ),
];

pub fn evaluate_learned_permission_transition(
    current: LearnedPermissionStatus,
    event: LearnedPermissionEvent,
) -> Option<LearnedPermissionStatus> {
    appsdk_table_engine::find_rule(LEARNED_PERMISSION_TRANSITION_TABLE, |row| {
        row.from == current && row.op == event
    })
    .expect("LEARNED_PERMISSION_TRANSITION_TABLE must be conflict-free")
    .map(|row| row.to)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approve_promote_transitions_all_states_to_active() {
        for status in [
            LearnedPermissionStatus::Candidate,
            LearnedPermissionStatus::Active,
            LearnedPermissionStatus::Revoked,
        ] {
            assert_eq!(
                evaluate_learned_permission_transition(
                    status,
                    LearnedPermissionEvent::ApprovePromote
                ),
                Some(LearnedPermissionStatus::Active)
            );
        }
    }

    #[test]
    fn human_reject_only_revokes_active_entries() {
        assert_eq!(
            evaluate_learned_permission_transition(
                LearnedPermissionStatus::Active,
                LearnedPermissionEvent::HumanRejectTargetMatch
            ),
            Some(LearnedPermissionStatus::Revoked)
        );
        assert_eq!(
            evaluate_learned_permission_transition(
                LearnedPermissionStatus::Candidate,
                LearnedPermissionEvent::HumanRejectTargetMatch
            ),
            None
        );
        assert_eq!(
            evaluate_learned_permission_transition(
                LearnedPermissionStatus::Revoked,
                LearnedPermissionEvent::HumanRejectTargetMatch
            ),
            None
        );
    }

    #[test]
    fn one_strike_revoke_moves_active_and_candidate_to_revoked() {
        assert_eq!(
            evaluate_learned_permission_transition(
                LearnedPermissionStatus::Active,
                LearnedPermissionEvent::OneStrikeRevoke
            ),
            Some(LearnedPermissionStatus::Revoked)
        );
        assert_eq!(
            evaluate_learned_permission_transition(
                LearnedPermissionStatus::Candidate,
                LearnedPermissionEvent::OneStrikeRevoke
            ),
            Some(LearnedPermissionStatus::Revoked)
        );
        assert_eq!(
            evaluate_learned_permission_transition(
                LearnedPermissionStatus::Revoked,
                LearnedPermissionEvent::OneStrikeRevoke
            ),
            None
        );
    }

    #[test]
    fn status_serde_preserves_wire_strings() {
        assert_eq!(
            serde_json::to_string(&LearnedPermissionStatus::Candidate).unwrap(),
            "\"candidate\""
        );
        assert_eq!(
            serde_json::to_string(&LearnedPermissionStatus::Active).unwrap(),
            "\"active\""
        );
        assert_eq!(
            serde_json::to_string(&LearnedPermissionStatus::Revoked).unwrap(),
            "\"revoked\""
        );
    }
}
