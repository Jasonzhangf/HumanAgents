// @chip:circuit-pure
//! Pure goal-update mode parsing and execution planning tables (`task.update_goal`).
//!
//! Zero I/O, zero hand-written discrete control flow: every decision resolves through
//! unique declarative tables (`find_alias_ci` and `FlagRowPolicy`).

use ha_types::GoalPatchMode;
use pipeline_runtime::operators::cmp;
use pipeline_runtime::operators::flag_lut::{FlagRow, FlagRowPolicy, ANY, IS, NOT};

/// Parsed wire mode specification: `(GoalPatchMode, is_reopen_append)`.
pub type GoalUpdateModeSpec = (GoalPatchMode, bool);

// @table:decisions module=goal_update_plan_op object=GoalUpdateModeWire hit=unique
pub const GOAL_UPDATE_MODE_WIRE_TABLE: &[(&str, GoalUpdateModeSpec)] = &[
    ("reopen_append", (GoalPatchMode::Append, true)),
    ("reopen", (GoalPatchMode::Append, true)),
    ("replace", (GoalPatchMode::Replace, false)),
    ("append", (GoalPatchMode::Append, false)),
];

/// Parses the wire `mode` string for `task.update_goal`, falling back to
/// `GoalPatchMode::parse_loose` for legacy aliases (`reset`/`rewrite`/`override`).
pub fn parse_goal_update_mode(raw: &str) -> GoalUpdateModeSpec {
    ha_types::table_match::find_alias_ci(
        GOAL_UPDATE_MODE_WIRE_TABLE,
        raw,
        "GOAL_UPDATE_MODE_WIRE_TABLE must have unique aliases",
    )
    .unwrap_or_else(|| (GoalPatchMode::parse_loose(raw), false))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GoalUpdateExecutionInput {
    pub requested_mode: GoalPatchMode,
    pub has_goal_id: bool,
    pub confirm_full_pivot: bool,
    pub is_reopen_append: bool,
    pub title_is_placeholder: bool,
    pub in_live_turn_same_task: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GoalUpdateExecutionPlan {
    pub effective_mode: GoalPatchMode,
    pub demoted_unconfirmed_replace: bool,
    pub should_apply_title: bool,
    pub schedule_atomic_compaction: bool,
    pub default_active_status: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GoalUpdateExecutionOutcome {
    pub effective_mode: GoalPatchMode,
    pub demoted_unconfirmed_replace: bool,
    pub should_apply_title: bool,
}

// @table:decisions module=goal_update_plan_op object=GoalUpdateExecutionPlan hit=unique
// Inputs: [requested_is_replace, has_goal_id, confirm_full_pivot, title_is_placeholder]
pub const GOAL_UPDATE_EXECUTION_PLAN_TABLE: &[FlagRow<GoalUpdateExecutionOutcome, 4>] = &[
    FlagRow {
        when: [IS, NOT, NOT, NOT],
        out: GoalUpdateExecutionOutcome {
            effective_mode: GoalPatchMode::Append,
            demoted_unconfirmed_replace: true,
            should_apply_title: false,
        },
    },
    FlagRow {
        when: [IS, NOT, NOT, IS],
        out: GoalUpdateExecutionOutcome {
            effective_mode: GoalPatchMode::Append,
            demoted_unconfirmed_replace: true,
            should_apply_title: true,
        },
    },
    FlagRow {
        when: [IS, NOT, IS, ANY],
        out: GoalUpdateExecutionOutcome {
            effective_mode: GoalPatchMode::Replace,
            demoted_unconfirmed_replace: false,
            should_apply_title: true,
        },
    },
    FlagRow {
        when: [IS, IS, ANY, NOT],
        out: GoalUpdateExecutionOutcome {
            effective_mode: GoalPatchMode::Replace,
            demoted_unconfirmed_replace: false,
            should_apply_title: false,
        },
    },
    FlagRow {
        when: [IS, IS, ANY, IS],
        out: GoalUpdateExecutionOutcome {
            effective_mode: GoalPatchMode::Replace,
            demoted_unconfirmed_replace: false,
            should_apply_title: true,
        },
    },
    FlagRow {
        when: [NOT, ANY, ANY, NOT],
        out: GoalUpdateExecutionOutcome {
            effective_mode: GoalPatchMode::Append,
            demoted_unconfirmed_replace: false,
            should_apply_title: false,
        },
    },
    FlagRow {
        when: [NOT, ANY, ANY, IS],
        out: GoalUpdateExecutionOutcome {
            effective_mode: GoalPatchMode::Append,
            demoted_unconfirmed_replace: false,
            should_apply_title: true,
        },
    },
];

/// Evaluates the pure execution plan for `task.update_goal` without hand-written branches.
pub fn evaluate_goal_update_execution_plan(
    input: GoalUpdateExecutionInput,
) -> GoalUpdateExecutionPlan {
    let outcome = FlagRowPolicy {
        rules: GOAL_UPDATE_EXECUTION_PLAN_TABLE,
    }
    .decide([
        cmp::eq(input.requested_mode, GoalPatchMode::Replace),
        input.has_goal_id,
        input.confirm_full_pivot,
        input.title_is_placeholder,
    ])
    .expect("exhaustive unique GOAL_UPDATE_EXECUTION_PLAN_TABLE");
    GoalUpdateExecutionPlan {
        effective_mode: outcome.effective_mode,
        demoted_unconfirmed_replace: outcome.demoted_unconfirmed_replace,
        should_apply_title: outcome.should_apply_title,
        schedule_atomic_compaction: input.in_live_turn_same_task,
        default_active_status: input.is_reopen_append,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_goal_update_mode_handles_canonical_case_insensitive_and_legacy_aliases() {
        assert_eq!(parse_goal_update_mode("reopen_append"), (GoalPatchMode::Append, true));
        assert_eq!(parse_goal_update_mode("REOPEN"), (GoalPatchMode::Append, true));
        assert_eq!(parse_goal_update_mode(" replace "), (GoalPatchMode::Replace, false));
        assert_eq!(parse_goal_update_mode("append"), (GoalPatchMode::Append, false));
        assert_eq!(parse_goal_update_mode("rewrite"), (GoalPatchMode::Replace, false));
        assert_eq!(parse_goal_update_mode("reset"), (GoalPatchMode::Replace, false));
        assert_eq!(parse_goal_update_mode("override"), (GoalPatchMode::Replace, false));
        assert_eq!(parse_goal_update_mode("unknown"), (GoalPatchMode::Append, false));
    }

    #[test]
    fn execution_plan_table_is_disjoint_exhaustive_and_matches_reference_semantics() {
        for requested_mode in [GoalPatchMode::Append, GoalPatchMode::Replace] {
            for has_goal_id in [false, true] {
                for confirm_full_pivot in [false, true] {
                    for is_reopen_append in [false, true] {
                        for title_is_placeholder in [false, true] {
                            for in_live_turn_same_task in [false, true] {
                                let plan = evaluate_goal_update_execution_plan(
                                    GoalUpdateExecutionInput {
                                        requested_mode,
                                        has_goal_id,
                                        confirm_full_pivot,
                                        is_reopen_append,
                                        title_is_placeholder,
                                        in_live_turn_same_task,
                                    },
                                );
                                let expected_demoted = requested_mode == GoalPatchMode::Replace
                                    && !has_goal_id
                                    && !confirm_full_pivot;
                                let expected_mode = if expected_demoted {
                                    GoalPatchMode::Append
                                } else {
                                    requested_mode
                                };
                                let expected_title = (expected_mode == GoalPatchMode::Replace
                                    && !has_goal_id)
                                    || title_is_placeholder;
                                assert_eq!(plan.demoted_unconfirmed_replace, expected_demoted);
                                assert_eq!(plan.effective_mode, expected_mode);
                                assert_eq!(plan.should_apply_title, expected_title);
                                assert_eq!(plan.schedule_atomic_compaction, in_live_turn_same_task);
                                assert_eq!(plan.default_active_status, is_reopen_append);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn unconfirmed_root_replace_demotes_to_append_and_preserves_non_placeholder_title() {
        let plan = evaluate_goal_update_execution_plan(GoalUpdateExecutionInput {
            requested_mode: GoalPatchMode::Replace,
            has_goal_id: false,
            confirm_full_pivot: false,
            is_reopen_append: false,
            title_is_placeholder: false,
            in_live_turn_same_task: true,
        });
        assert_eq!(
            plan,
            GoalUpdateExecutionPlan {
                effective_mode: GoalPatchMode::Append,
                demoted_unconfirmed_replace: true,
                should_apply_title: false,
                schedule_atomic_compaction: true,
                default_active_status: false,
            }
        );
    }

    #[test]
    fn confirmed_root_replace_and_reopen_append_preserve_expected_flags() {
        let confirmed = evaluate_goal_update_execution_plan(GoalUpdateExecutionInput {
            requested_mode: GoalPatchMode::Replace,
            has_goal_id: false,
            confirm_full_pivot: true,
            is_reopen_append: false,
            title_is_placeholder: false,
            in_live_turn_same_task: false,
        });
        assert_eq!(confirmed.effective_mode, GoalPatchMode::Replace);
        assert!(!confirmed.demoted_unconfirmed_replace);
        assert!(confirmed.should_apply_title);
        assert!(!confirmed.schedule_atomic_compaction);
        assert!(!confirmed.default_active_status);

        let reopen = evaluate_goal_update_execution_plan(GoalUpdateExecutionInput {
            requested_mode: GoalPatchMode::Append,
            has_goal_id: true,
            confirm_full_pivot: false,
            is_reopen_append: true,
            title_is_placeholder: false,
            in_live_turn_same_task: true,
        });
        assert_eq!(reopen.effective_mode, GoalPatchMode::Append);
        assert!(!reopen.demoted_unconfirmed_replace);
        assert!(!reopen.should_apply_title);
        assert!(reopen.schedule_atomic_compaction);
        assert!(reopen.default_active_status);
    }
}
