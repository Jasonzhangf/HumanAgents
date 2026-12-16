//! HumanAgent transition rows and projections for the shared table engine.

use super::EnabledOp;
pub use ha_types::table_select::{
    select_unique, try_ordered, try_select, TableSelectError, TransitionRule,
};

/// Projects the shared unique-row decision into HumanAgent's enabled-op type.
/// Preserves table conflict errors distinctly from normal no-match denials.
pub fn table_enabled_operations<S, Op, F>(
    state: S,
    all_ops: &[Op],
    rules: &[TransitionRule<S, Op>],
    deny_reason: F,
) -> Vec<EnabledOp<Op>>
where
    S: Copy + Eq,
    Op: Copy + Eq,
    F: Fn(S, Op) -> &'static str,
{
    all_ops
        .iter()
        .map(|&op| match transition(state, op, rules) {
            Ok(Some(_)) => EnabledOp::allow(op),
            Ok(None) => EnabledOp::deny(op, deny_reason(state, op)),
            Err(conflict_code) => EnabledOp::deny(op, conflict_code),
        })
        .collect()
}

/// Evaluates one transition through the shared engine's unique-row selector.
pub fn table_evaluate_transition<S, Op, F>(
    state: S,
    op: Op,
    rules: &[TransitionRule<S, Op>],
    deny_reason: F,
) -> Result<S, String>
where
    S: Copy + Eq,
    Op: Copy + Eq,
    F: Fn(S, Op) -> &'static str,
{
    transition(state, op, rules)?.ok_or_else(|| deny_reason(state, op).to_string())
}

fn transition<S: Copy + Eq, Op: Copy + Eq>(
    state: S,
    op: Op,
    rules: &[TransitionRule<S, Op>],
) -> Result<Option<S>, &'static str> {
    appsdk_table_engine::find_rule(rules, |r| r.from == state && r.op == op).map(|row| row.map(|r| r.to))
}

/// Reports enabled only when the shared engine finds one unambiguous row.
pub fn table_is_op_enabled<S: Copy + Eq, Op: Copy + Eq>(
    state: S,
    op: Op,
    rules: &[TransitionRule<S, Op>],
) -> bool {
    matches!(transition(state, op, rules), Ok(Some(_)))
}

/// Checks registration and uses the shared selector to reject duplicate keys.
pub fn validate_transition_table<S, Op>(
    all_states: &[S],
    all_ops: &[Op],
    rules: &[TransitionRule<S, Op>],
) -> Result<(), String>
where
    S: Copy + Eq + std::fmt::Debug,
    Op: Copy + Eq + std::fmt::Debug,
{
    for (idx, rule) in rules.iter().enumerate() {
        if !all_states.contains(&rule.from) {
            return Err(format!(
                "rule[{idx}]: unregistered from-state {:?}",
                rule.from
            ));
        }
        if !all_states.contains(&rule.to) {
            return Err(format!("rule[{idx}]: unregistered to-state {:?}", rule.to));
        }
        if !all_ops.contains(&rule.op) {
            return Err(format!("rule[{idx}]: unregistered op {:?}", rule.op));
        }
        appsdk_table_engine::find_rule(&rules[..=idx], |previous| {
            previous.from == rule.from && previous.op == rule.op
        })
        .map_err(str::to_owned)?;
    }
    Ok(())
}

/// Exhaustively checks enabled-op projections against the declared transitions.
#[cfg(test)]
pub fn verify_fsm_table_matrix<S, Op, FEnabled>(
    name: &str,
    all_states: &[S],
    all_ops: &[Op],
    rules: &[TransitionRule<S, Op>],
    enabled_fn: FEnabled,
) where
    S: Copy + Eq + std::fmt::Debug,
    Op: Copy + Eq + std::fmt::Debug,
    FEnabled: Fn(S) -> Vec<EnabledOp<Op>>,
{
    validate_transition_table(all_states, all_ops, rules)
        .unwrap_or_else(|error| panic!("[{name}] table integrity failed: {error}"));
    for &state in all_states {
        let ops = enabled_fn(state);
        assert_eq!(ops.len(), all_ops.len());
        for &op in all_ops {
            let expected = table_is_op_enabled(state, op, rules);
            let entry = ops
                .iter()
                .find(|enabled| enabled.op == op)
                .unwrap_or_else(|| panic!("[{name}] state {state:?} missing op {op:?}"));
            assert_eq!(entry.enabled, expected, "[{name}] cell ({state:?}, {op:?})");
            if !expected {
                assert!(
                    !entry.reason.as_deref().unwrap_or("").trim().is_empty(),
                    "[{name}] denied cell ({state:?}, {op:?}) must have a reason"
                );
            }
        }
    }
}

/// Checks that an explicit unknown state enables only its declared recovery ops.
#[cfg(test)]
pub fn verify_unknown_state_fail_closed<S, Op, FEnabled>(
    name: &str,
    unknown_state: S,
    allowed_recovery_ops: &[Op],
    all_ops: &[Op],
    enabled_fn: FEnabled,
) where
    S: Copy + Eq + std::fmt::Debug,
    Op: Copy + Eq + std::fmt::Debug,
    FEnabled: Fn(S) -> Vec<EnabledOp<Op>>,
{
    let ops = enabled_fn(unknown_state);
    for &op in all_ops {
        let expected = allowed_recovery_ops.contains(&op);
        let entry = ops
            .iter()
            .find(|enabled| enabled.op == op)
            .unwrap_or_else(|| panic!("[{name}] unknown state missing op {op:?}"));
        assert_eq!(entry.enabled, expected, "[{name}] unknown state op {op:?}");
        if !expected {
            assert!(
                !entry.reason.as_deref().unwrap_or("").trim().is_empty(),
                "[{name}] denied unknown-state op {op:?} must have a reason"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum S {
        A,
        B,
        Unknown,
    }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum O {
        Go,
        Reset,
    }

    #[test]
    fn ambiguous_transition_is_neither_advertised_nor_executable() {
        let rows: [ha_types::table_select::TransitionRule<S, O>; 2] = [
            TransitionRule::new(S::A, O::Go, S::B),
            TransitionRule::new(S::A, O::Go, S::Unknown),
        ];
        assert!(!table_is_op_enabled(S::A, O::Go, &rows));
        let ops = table_enabled_operations(S::A, &[O::Go, O::Reset], &rows, |_, _| "denied");
        assert!(!ops[0].enabled);
        assert_eq!(ops[0].reason.as_deref(), Some("TABLE_RULE_AMBIGUOUS"));
        assert!(!ops[1].enabled);
        assert_eq!(ops[1].reason.as_deref(), Some("denied"));
        assert_eq!(
            table_evaluate_transition(S::A, O::Go, &rows, |_, _| "denied").unwrap_err(),
            "TABLE_RULE_AMBIGUOUS"
        );
    }

    #[test]
    fn validate_transition_table_rejects_duplicate_and_unregistered_entries() {
        let valid = [TransitionRule::new(S::A, O::Go, S::B)];
        assert!(
            validate_transition_table(&[S::A, S::B, S::Unknown], &[O::Go, O::Reset], &valid)
                .is_ok()
        );

        let duplicate = [
            TransitionRule::new(S::A, O::Go, S::B),
            TransitionRule::new(S::A, O::Go, S::Unknown),
        ];
        assert_eq!(
            validate_transition_table(&[S::A, S::B, S::Unknown], &[O::Go], &duplicate).unwrap_err(),
            "TABLE_RULE_AMBIGUOUS"
        );
        assert!(validate_transition_table(&[S::A], &[O::Go], &valid)
            .unwrap_err()
            .contains("unregistered to-state"));
        assert!(
            validate_transition_table(&[S::A, S::B], &[O::Reset], &valid)
                .unwrap_err()
                .contains("unregistered op")
        );
    }

    #[test]
    fn table_evaluate_transition_rejects_ambiguous_duplicate_keys() {
        let conflicting = [
            TransitionRule::new(S::A, O::Go, S::B),
            TransitionRule::new(S::A, O::Go, S::Unknown),
        ];
        let result = table_evaluate_transition(S::A, O::Go, &conflicting, |_, _| "denied");
        assert_eq!(result.unwrap_err(), "TABLE_RULE_AMBIGUOUS");
    }

    #[test]
    fn table_evaluate_transition_preserves_declared_denial_for_no_match() {
        let rules = [TransitionRule::new(S::A, O::Go, S::B)];
        let result = table_evaluate_transition(S::A, O::Reset, &rules, |_, _| "denied by table");
        assert_eq!(result.unwrap_err(), "denied by table");
    }
}
