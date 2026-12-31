use ha_operators::fsm::{
    evaluate_learned_permission_transition, LearnedPermissionEvent, LearnedPermissionStatus,
    LEARNED_PERMISSION_TRANSITION_TABLE,
};

#[test]
fn learned_permission_transition_table_covers_all_required_edges() {
    assert_eq!(LEARNED_PERMISSION_TRANSITION_TABLE.len(), 6);

    for status in [
        LearnedPermissionStatus::Candidate,
        LearnedPermissionStatus::Active,
        LearnedPermissionStatus::Revoked,
    ] {
        assert_eq!(
            evaluate_learned_permission_transition(status, LearnedPermissionEvent::ApprovePromote),
            Some(LearnedPermissionStatus::Active)
        );
    }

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
