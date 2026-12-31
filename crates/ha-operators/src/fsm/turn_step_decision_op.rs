// @chip:circuit-pure
//! Pure table-driven turn-step preparation and budget disposition policies.
//! Zero I/O, zero hand-written `if`/`else`/`match`/`for`/`while`.

use pipeline_runtime::operators::flag_lut::{FlagRow, FlagRowPolicy, ANY, IS, NOT};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnStepBudgetAction {
    NormalSend,
    PausedAutoSummaryRestore,
    ExecuteRotation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnStepBudgetDisposition {
    pub action: TurnStepBudgetAction,
    pub clear_active_atomic_save: bool,
}

// @table:decisions id=turn_step_decision_op.two_flag_and object=TurnStepTwoFlagAndPolicy hit=unique
// Shared 2-flag conjunctive policy table used by both server-usage calibration
// (`[allow_fallback_usage_calibration, has_live_messages]`) and human-input counter reset
// (`[role_can_chat, saw_human_input]`).
pub const TURN_STEP_TWO_FLAG_AND_POLICY_TABLE: &[FlagRow<bool, 2>] = &[
    FlagRow {
        when: [IS, IS],
        out: true,
    },
    FlagRow {
        when: [IS, NOT],
        out: false,
    },
    FlagRow {
        when: [NOT, ANY],
        out: false,
    },
];

// @table:decisions id=turn_step_decision_op.budget_outcome object=TurnStepBudgetOutcome hit=unique
// Fact vector: [is_normal_plan, pause_auto_summary, force_rotate, force_rotate_next_step]
pub const TURN_STEP_BUDGET_OUTCOME_TABLE: &[FlagRow<TurnStepBudgetDisposition, 4>] = &[
    FlagRow {
        when: [IS, ANY, ANY, NOT],
        out: TurnStepBudgetDisposition {
            action: TurnStepBudgetAction::NormalSend,
            clear_active_atomic_save: true,
        },
    },
    FlagRow {
        when: [IS, ANY, ANY, IS],
        out: TurnStepBudgetDisposition {
            action: TurnStepBudgetAction::NormalSend,
            clear_active_atomic_save: false,
        },
    },
    FlagRow {
        when: [NOT, IS, NOT, ANY],
        out: TurnStepBudgetDisposition {
            action: TurnStepBudgetAction::PausedAutoSummaryRestore,
            clear_active_atomic_save: false,
        },
    },
    FlagRow {
        when: [NOT, IS, IS, ANY],
        out: TurnStepBudgetDisposition {
            action: TurnStepBudgetAction::ExecuteRotation,
            clear_active_atomic_save: false,
        },
    },
    FlagRow {
        when: [NOT, NOT, ANY, ANY],
        out: TurnStepBudgetDisposition {
            action: TurnStepBudgetAction::ExecuteRotation,
            clear_active_atomic_save: false,
        },
    },
];

pub fn evaluate_should_read_server_usage_tokens(
    allow_fallback_usage_calibration: bool,
    has_live_messages: bool,
) -> bool {
    FlagRowPolicy {
        rules: TURN_STEP_TWO_FLAG_AND_POLICY_TABLE,
    }
    .decide([allow_fallback_usage_calibration, has_live_messages])
    .expect("exhaustive unique TurnStepTwoFlagAndPolicy table")
}

pub fn evaluate_should_reset_unanswered_human_steps(
    role_can_chat: bool,
    saw_human_input: bool,
) -> bool {
    FlagRowPolicy {
        rules: TURN_STEP_TWO_FLAG_AND_POLICY_TABLE,
    }
    .decide([role_can_chat, saw_human_input])
    .expect("exhaustive unique TurnStepTwoFlagAndPolicy table")
}

pub fn evaluate_turn_step_budget_outcome(
    is_normal_plan: bool,
    pause_auto_summary: bool,
    force_rotate: bool,
    force_rotate_next_step: bool,
) -> TurnStepBudgetDisposition {
    FlagRowPolicy {
        rules: TURN_STEP_BUDGET_OUTCOME_TABLE,
    }
    .decide([
        is_normal_plan,
        pause_auto_summary,
        force_rotate,
        force_rotate_next_step,
    ])
    .expect("exhaustive unique TurnStepBudgetOutcome table")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calibration_policy_covers_all_4_combinations() {
        assert!(evaluate_should_read_server_usage_tokens(true, true));
        assert!(!evaluate_should_read_server_usage_tokens(true, false));
        assert!(!evaluate_should_read_server_usage_tokens(false, true));
        assert!(!evaluate_should_read_server_usage_tokens(false, false));
    }

    #[test]
    fn human_input_reset_covers_all_4_combinations() {
        assert!(evaluate_should_reset_unanswered_human_steps(true, true));
        assert!(!evaluate_should_reset_unanswered_human_steps(true, false));
        assert!(!evaluate_should_reset_unanswered_human_steps(false, true));
        assert!(!evaluate_should_reset_unanswered_human_steps(false, false));
    }

    #[test]
    fn budget_outcome_covers_all_16_combinations() {
        for pause in [false, true] {
            for force in [false, true] {
                for force_next in [false, true] {
                    assert_eq!(
                        evaluate_turn_step_budget_outcome(true, pause, force, force_next),
                        TurnStepBudgetDisposition {
                            action: TurnStepBudgetAction::NormalSend,
                            clear_active_atomic_save: !force_next,
                        }
                    );
                }
            }
        }
        for force_next in [false, true] {
            assert_eq!(
                evaluate_turn_step_budget_outcome(false, true, false, force_next),
                TurnStepBudgetDisposition {
                    action: TurnStepBudgetAction::PausedAutoSummaryRestore,
                    clear_active_atomic_save: false,
                }
            );
            assert_eq!(
                evaluate_turn_step_budget_outcome(false, true, true, force_next),
                TurnStepBudgetDisposition {
                    action: TurnStepBudgetAction::ExecuteRotation,
                    clear_active_atomic_save: false,
                }
            );
            assert_eq!(
                evaluate_turn_step_budget_outcome(false, false, false, force_next),
                TurnStepBudgetDisposition {
                    action: TurnStepBudgetAction::ExecuteRotation,
                    clear_active_atomic_save: false,
                }
            );
            assert_eq!(
                evaluate_turn_step_budget_outcome(false, false, true, force_next),
                TurnStepBudgetDisposition {
                    action: TurnStepBudgetAction::ExecuteRotation,
                    clear_active_atomic_save: false,
                }
            );
        }
    }
}
