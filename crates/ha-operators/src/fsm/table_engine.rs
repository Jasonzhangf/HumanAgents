//! HumanAgent FSM type projection over the shared RouteCodex table engine.
//!
//! The matching and single-result decisions live in `routecodex-v3-fsm`.
//! This module keeps the existing HumanAgent transition-row shape and projects
//! its results into the existing `EnabledOp` contract.

use super::EnabledOp;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransitionRule<S: Copy + Eq, Op: Copy + Eq> {
    pub from: S,
    pub op: Op,
    pub to: S,
}

impl<S: Copy + Eq, Op: Copy + Eq> TransitionRule<S, Op> {
    pub const fn new(from: S, op: Op, to: S) -> Self {
        Self { from, op, to }
    }
}

/// Projects the shared unique-row decision into HumanAgent's enabled-op type.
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
        .map(|&op| {
            if routecodex_v3_fsm::select(rules, |rule| rule.from == state && rule.op == op)
                .is_some()
            {
                EnabledOp::allow(op)
            } else {
                EnabledOp::deny(op, deny_reason(state, op))
            }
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
    if let Some(rule) = routecodex_v3_fsm::select(rules, |rule| rule.from == state && rule.op == op)
    {
        return Ok(rule.to);
    }
    if routecodex_v3_fsm::matching(rules, |rule| rule.from == state && rule.op == op)
        .next()
        .is_some()
    {
        return Err("ambiguous transition key".to_string());
    }
    Err(deny_reason(state, op).to_string())
}

/// Reports enabled only when the shared engine finds one unambiguous row.
pub fn table_is_op_enabled<S: Copy + Eq, Op: Copy + Eq>(
    state: S,
    op: Op,
    rules: &[TransitionRule<S, Op>],
) -> bool {
    routecodex_v3_fsm::select(rules, |rule| rule.from == state && rule.op == op).is_some()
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
            return Err(format!("rule[{idx}]: unregistered from-state {:?}", rule.from));
        }
        if !all_states.contains(&rule.to) {
            return Err(format!("rule[{idx}]: unregistered to-state {:?}", rule.to));
        }
        if !all_ops.contains(&rule.op) {
            return Err(format!("rule[{idx}]: unregistered op {:?}", rule.op));
        }
        if routecodex_v3_fsm::select(&rules[..=idx], |previous| {
            previous.from == rule.from && previous.op == rule.op
        })
        .is_none()
        {
            return Err(format!(
                "rule[{idx}]: duplicate transition key ({:?}, {:?})",
                rule.from, rule.op
            ));
        }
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
    fn validate_transition_table_rejects_duplicate_and_unregistered_entries() {
        let valid = [TransitionRule::new(S::A, O::Go, S::B)];
        assert!(validate_transition_table(&[S::A, S::B, S::Unknown], &[O::Go, O::Reset], &valid).is_ok());

        let duplicate = [
            TransitionRule::new(S::A, O::Go, S::B),
            TransitionRule::new(S::A, O::Go, S::Unknown),
        ];
        assert!(validate_transition_table(&[S::A, S::B, S::Unknown], &[O::Go], &duplicate)
            .unwrap_err()
            .contains("duplicate transition key"));
        assert!(validate_transition_table(&[S::A], &[O::Go], &valid)
            .unwrap_err()
            .contains("unregistered to-state"));
        assert!(validate_transition_table(&[S::A, S::B], &[O::Reset], &valid)
            .unwrap_err()
            .contains("unregistered op"));
    }

    #[test]
    fn table_evaluate_transition_rejects_ambiguous_duplicate_keys() {
        let conflicting = [
            TransitionRule::new(S::A, O::Go, S::B),
            TransitionRule::new(S::A, O::Go, S::Unknown),
        ];
        let result = table_evaluate_transition(S::A, O::Go, &conflicting, |_, _| "denied");
        assert!(result.unwrap_err().contains("ambiguous"));
    }
}
