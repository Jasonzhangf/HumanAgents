// @chip:circuit-pure
//! Pure Table-Driven Policies for Lossless Storage / Bounded Presentation
//! and Non-Blocking Workflow Advisories (`BUG-global-0009`).
//!
//! Zero I/O, zero hand-written `if`/`else`/`match`/`for`/`while`.

use pipeline_runtime::operators::{cmp, logic};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LosslessBlobSpillAction {
    InlineOnly,
    SpillLosslessBlobAndPreview,
}

// @table:decisions object=LosslessBlobSpillPolicy module=storage_presentation_policy_op
pub const LOSSLESS_BLOB_SPILL_POLICY_TABLE: &[(bool, LosslessBlobSpillAction)] = &[
    (true, LosslessBlobSpillAction::SpillLosslessBlobAndPreview),
    (false, LosslessBlobSpillAction::InlineOnly),
];

pub fn evaluate_lossless_blob_spill_policy(
    payload_chars: usize,
    inline_limit_chars: usize,
) -> LosslessBlobSpillAction {
    let exceeds = cmp::gt(payload_chars, inline_limit_chars);
    appsdk_table_engine::find_rule(LOSSLESS_BLOB_SPILL_POLICY_TABLE, |r| {
        cmp::eq(r.0, exceeds)
    })
    .expect("LOSSLESS_BLOB_SPILL_POLICY_TABLE must stay unique")
    .expect("LOSSLESS_BLOB_SPILL_POLICY_TABLE is total")
    .1
}

pub const CHECKPOINT_SAVE_ADVISORY_MIN_TOOL_CALLS: usize = 5;
pub const CHECKPOINT_SAVE_ADVISORY_MIN_DETAIL_CHARS: usize = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointSaveAdvisoryAction {
    AcceptClean,
    AcceptWithEnrichAdvisory,
}

// @table:decisions object=CheckpointSaveAdvisoryPolicy module=storage_presentation_policy_op
pub const CHECKPOINT_SAVE_ADVISORY_POLICY_TABLE: &[(bool, CheckpointSaveAdvisoryAction)] = &[
    (true, CheckpointSaveAdvisoryAction::AcceptWithEnrichAdvisory),
    (false, CheckpointSaveAdvisoryAction::AcceptClean),
];

pub fn evaluate_checkpoint_save_advisory(
    span_tool_calls: usize,
    has_verified_facts: bool,
    detail_chars: usize,
) -> CheckpointSaveAdvisoryAction {
    let sparse_after_tools = logic::and(
        logic::and(
            cmp::ge(span_tool_calls, CHECKPOINT_SAVE_ADVISORY_MIN_TOOL_CALLS),
            logic::not(has_verified_facts),
        ),
        cmp::lt(detail_chars, CHECKPOINT_SAVE_ADVISORY_MIN_DETAIL_CHARS),
    );
    appsdk_table_engine::find_rule(CHECKPOINT_SAVE_ADVISORY_POLICY_TABLE, |r| {
        cmp::eq(r.0, sparse_after_tools)
    })
    .expect("CHECKPOINT_SAVE_ADVISORY_POLICY_TABLE must stay unique")
    .expect("CHECKPOINT_SAVE_ADVISORY_POLICY_TABLE is total")
    .1
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SilentExecReminderDecision {
    pub next_unanswered_steps: Option<u8>,
    pub emit_non_blocking_reminder: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SilentExecReminderRule {
    pub role_can_chat: Option<bool>,
    pub batch_has_user_reply: Option<bool>,
    pub has_unanswered_zero: Option<bool>,
    pub has_unanswered_positive: Option<bool>,
    pub next_unanswered_steps: Option<u8>,
    pub preserve_unanswered_steps: bool,
    pub emit_non_blocking_reminder: bool,
}

// @table:decisions object=SilentExecReminderPolicy module=storage_presentation_policy_op
pub const SILENT_EXEC_REMINDER_POLICY_TABLE: &[SilentExecReminderRule] = &[
    SilentExecReminderRule {
        role_can_chat: Some(true),
        batch_has_user_reply: Some(true),
        has_unanswered_zero: None,
        has_unanswered_positive: None,
        next_unanswered_steps: None,
        preserve_unanswered_steps: false,
        emit_non_blocking_reminder: false,
    },
    SilentExecReminderRule {
        role_can_chat: Some(true),
        batch_has_user_reply: Some(false),
        has_unanswered_zero: Some(true),
        has_unanswered_positive: Some(false),
        next_unanswered_steps: Some(1),
        preserve_unanswered_steps: false,
        emit_non_blocking_reminder: true,
    },
    SilentExecReminderRule {
        role_can_chat: Some(true),
        batch_has_user_reply: Some(false),
        has_unanswered_zero: Some(false),
        has_unanswered_positive: Some(true),
        next_unanswered_steps: Some(2),
        preserve_unanswered_steps: false,
        emit_non_blocking_reminder: true,
    },
    SilentExecReminderRule {
        role_can_chat: None,
        batch_has_user_reply: None,
        has_unanswered_zero: None,
        has_unanswered_positive: None,
        next_unanswered_steps: None,
        preserve_unanswered_steps: true,
        emit_non_blocking_reminder: false,
    },
];

pub fn evaluate_silent_exec_reminder(
    role_can_chat: bool,
    batch_has_user_reply: bool,
    unanswered_steps: Option<u8>,
) -> SilentExecReminderDecision {
    let has_zero = cmp::eq(unanswered_steps, Some(0));
    let has_pos = unanswered_steps.is_some_and(|n| cmp::ge(n, 1));
    let rows: Vec<&SilentExecReminderRule> = SILENT_EXEC_REMINDER_POLICY_TABLE.iter().collect();
    let row = appsdk_table_engine::decide(
        &rows,
        appsdk_table_engine::Mode::Ordered,
        |r| {
            logic::and(
                logic::and(
                    r.role_can_chat.is_none_or(|v| cmp::eq(v, role_can_chat)),
                    r.batch_has_user_reply
                        .is_none_or(|v| cmp::eq(v, batch_has_user_reply)),
                ),
                logic::and(
                    r.has_unanswered_zero.is_none_or(|v| cmp::eq(v, has_zero)),
                    r.has_unanswered_positive
                        .is_none_or(|v| cmp::eq(v, has_pos)),
                ),
            )
        },
        |r| Ok(*r),
    )
    .ok()
    .and_then(|v| v.into_iter().next())
    .expect("SILENT_EXEC_REMINDER_POLICY_TABLE is total");

    let next_unanswered_steps = pipeline_runtime::operators::mux::mux2(
        row.preserve_unanswered_steps,
        unanswered_steps,
        row.next_unanswered_steps,
    );
    SilentExecReminderDecision {
        next_unanswered_steps,
        emit_non_blocking_reminder: row.emit_non_blocking_reminder,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnresolvedApprovalTurnEndAction {
    Proceed,
    ProceedWithReminder,
}

// @table:decisions object=UnresolvedApprovalTurnEndPolicy module=storage_presentation_policy_op
pub const UNRESOLVED_APPROVAL_TURN_END_POLICY_TABLE: &[(bool, UnresolvedApprovalTurnEndAction)] = &[
    (true, UnresolvedApprovalTurnEndAction::ProceedWithReminder),
    (false, UnresolvedApprovalTurnEndAction::Proceed),
];

pub fn evaluate_unresolved_approval_turn_end(
    has_unresolved_approvals: bool,
) -> UnresolvedApprovalTurnEndAction {
    appsdk_table_engine::find_rule(UNRESOLVED_APPROVAL_TURN_END_POLICY_TABLE, |r| {
        cmp::eq(r.0, has_unresolved_approvals)
    })
    .expect("UNRESOLVED_APPROVAL_TURN_END_POLICY_TABLE must stay unique")
    .expect("UNRESOLVED_APPROVAL_TURN_END_POLICY_TABLE is total")
    .1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lossless_blob_spill_policy_decides_cleanly() {
        assert_eq!(
            evaluate_lossless_blob_spill_policy(65_536, 65_536),
            LosslessBlobSpillAction::InlineOnly
        );
        assert_eq!(
            evaluate_lossless_blob_spill_policy(65_537, 65_536),
            LosslessBlobSpillAction::SpillLosslessBlobAndPreview
        );
    }

    #[test]
    fn checkpoint_save_advisory_never_rejects() {
        assert_eq!(
            evaluate_checkpoint_save_advisory(5, false, 40),
            CheckpointSaveAdvisoryAction::AcceptWithEnrichAdvisory
        );
        assert_eq!(
            evaluate_checkpoint_save_advisory(5, true, 10),
            CheckpointSaveAdvisoryAction::AcceptClean
        );
        assert_eq!(
            evaluate_checkpoint_save_advisory(5, false, 80),
            CheckpointSaveAdvisoryAction::AcceptClean
        );
        assert_eq!(
            evaluate_checkpoint_save_advisory(4, false, 10),
            CheckpointSaveAdvisoryAction::AcceptClean
        );
    }

    #[test]
    fn silent_exec_reminder_never_blocks_and_tracks_streak() {
        assert_eq!(
            evaluate_silent_exec_reminder(true, true, Some(1)),
            SilentExecReminderDecision {
                next_unanswered_steps: None,
                emit_non_blocking_reminder: false,
            }
        );
        assert_eq!(
            evaluate_silent_exec_reminder(true, false, Some(0)),
            SilentExecReminderDecision {
                next_unanswered_steps: Some(1),
                emit_non_blocking_reminder: true,
            }
        );
        assert_eq!(
            evaluate_silent_exec_reminder(true, false, Some(1)),
            SilentExecReminderDecision {
                next_unanswered_steps: Some(2),
                emit_non_blocking_reminder: true,
            }
        );
        assert_eq!(
            evaluate_silent_exec_reminder(false, false, Some(0)),
            SilentExecReminderDecision {
                next_unanswered_steps: Some(0),
                emit_non_blocking_reminder: false,
            }
        );
    }

    #[test]
    fn unresolved_approval_turn_end_proceeds_with_reminder() {
        assert_eq!(
            evaluate_unresolved_approval_turn_end(true),
            UnresolvedApprovalTurnEndAction::ProceedWithReminder
        );
        assert_eq!(
            evaluate_unresolved_approval_turn_end(false),
            UnresolvedApprovalTurnEndAction::Proceed
        );
    }
}
