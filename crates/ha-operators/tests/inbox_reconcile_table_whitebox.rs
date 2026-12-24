use std::fs;
use std::path::Path;

#[test]
fn inbox_fsm_declares_reconcile_consumable_and_finalize_tables() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let src = fs::read_to_string(manifest_dir.join("src/fsm/inbox_fsm_op.rs"))
        .expect("inbox_fsm_op.rs must exist");

    for needle in [
        "@table:decisions object=InboxItemReconcile module=inbox_fsm_op",
        "@table:decisions object=InboxConsumableRole module=inbox_fsm_op",
        "@table:decisions object=InboxFinalizeSettle module=inbox_fsm_op",
        "pub fn evaluate_inbox_reconcile(",
        "pub fn is_inbox_target_slot_consumable(",
        "pub fn should_complete_claimed_inbox_on_turn_finalize(",
        "pub fn extract_inbox_ref_ids_from_dedupe_key(",
    ] {
        assert!(
            src.contains(needle),
            "inbox_fsm_op.rs must declare `{needle}`"
        );
    }
}

#[test]
fn inbox_reconcile_consumable_finalize_and_dedupe_tables_exhaustive() {
    use ha_operators::fsm::{
        evaluate_inbox_reconcile, extract_inbox_ref_ids_from_dedupe_key,
        is_inbox_target_slot_consumable, should_complete_claimed_inbox_on_turn_finalize,
        InboxReconcileAction, InboxReconcileFacts, INBOX_CONSUMABLE_ROLE_TABLE,
        INBOX_FINALIZE_SETTLE_TABLE, INBOX_RECONCILE_TABLE,
    };
    use ha_types::TaskStatus;

    assert_eq!(INBOX_CONSUMABLE_ROLE_TABLE.len(), 6);
    for row in INBOX_CONSUMABLE_ROLE_TABLE {
        assert!(is_inbox_target_slot_consumable(row.role_suffix));
        assert!(is_inbox_target_slot_consumable(&format!(
            "proj-1:{}",
            row.role_suffix
        )));
    }
    assert!(!is_inbox_target_slot_consumable("proj-93fbbb9c:reviewer"));
    assert!(!is_inbox_target_slot_consumable("proj-1:worker"));
    assert!(!is_inbox_target_slot_consumable("proj-1:auditor"));
    assert!(!is_inbox_target_slot_consumable(""));

    assert_eq!(INBOX_RECONCILE_TABLE.len(), 6);
    for is_active in [false, true] {
        for is_claimed in [false, true] {
            for target_is_consumable_slot in [false, true] {
                for ref_entity_terminal_or_missing in [false, true] {
                    for claimer_is_alive in [false, true] {
                        for item_exceeded_ttl in [false, true] {
                            let got = evaluate_inbox_reconcile(InboxReconcileFacts {
                                is_active,
                                is_claimed,
                                target_is_consumable_slot,
                                ref_entity_terminal_or_missing,
                                claimer_is_alive,
                                item_exceeded_ttl,
                            });
                            let expected = if !is_active {
                                InboxReconcileAction::Keep
                            } else if ref_entity_terminal_or_missing {
                                InboxReconcileAction::Complete
                            } else if !target_is_consumable_slot {
                                InboxReconcileAction::Dismiss
                            } else if !claimer_is_alive && item_exceeded_ttl {
                                InboxReconcileAction::Dismiss
                            } else if is_claimed && !claimer_is_alive {
                                InboxReconcileAction::ReleaseToQueued
                            } else {
                                InboxReconcileAction::Keep
                            };
                            assert_eq!(
                                got, expected,
                                "mismatch for active={is_active} claimed={is_claimed} consumable={target_is_consumable_slot} ref_gone={ref_entity_terminal_or_missing} alive={claimer_is_alive} ttl={item_exceeded_ttl}"
                            );
                        }
                    }
                }
            }
        }
    }

    assert_eq!(INBOX_FINALIZE_SETTLE_TABLE.len(), 5);
    for status in [
        TaskStatus::Created,
        TaskStatus::Queued,
        TaskStatus::Running,
        TaskStatus::Waiting,
        TaskStatus::Blocked,
        TaskStatus::ReadyForReview,
        TaskStatus::Succeeded,
        TaskStatus::Stopped,
        TaskStatus::Failed,
    ] {
        for is_closed in [false, true] {
            let expected = is_closed
                || matches!(
                    status,
                    TaskStatus::Succeeded | TaskStatus::ReadyForReview | TaskStatus::Waiting
                );
            assert_eq!(
                should_complete_claimed_inbox_on_turn_finalize(status, is_closed),
                expected,
                "finalize settle mismatch for status={status:?} is_closed={is_closed}"
            );
        }
    }

    assert_eq!(
        extract_inbox_ref_ids_from_dedupe_key(Some("boot-rfr:task-0643be5e:4")),
        (Some("task-0643be5e"), None)
    );
    assert_eq!(
        extract_inbox_ref_ids_from_dedupe_key(Some("boot-rfr:task-abc")),
        (Some("task-abc"), None)
    );
    assert_eq!(
        extract_inbox_ref_ids_from_dedupe_key(Some("approval:task-a8204069")),
        (Some("task-a8204069"), None)
    );
    assert_eq!(
        extract_inbox_ref_ids_from_dedupe_key(Some("ticket:tkt-proj-93fbbb9c-0028")),
        (None, Some("tkt-proj-93fbbb9c-0028"))
    );
    assert_eq!(extract_inbox_ref_ids_from_dedupe_key(Some("custom:foo")), (None, None));
    assert_eq!(extract_inbox_ref_ids_from_dedupe_key(None), (None, None));
}
