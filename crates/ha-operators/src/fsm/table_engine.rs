//! Generic Zero-IO Declarative Table-Driven FSM Engine.
//!
//! Replaces repetitive hand-written `match` / `if` boilerplate across FSM operators with
//! pure static `const TRANSITIONS: &[TransitionRule<State, Op>]` data tables.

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

/// Computes `enabled_operations` strictly by looking up `(state, op)` in a declarative rule table.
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
            if rules.iter().any(|r| r.from == state && r.op == op) {
                EnabledOp::allow(op)
            } else {
                EnabledOp::deny(op, deny_reason(state, op))
            }
        })
        .collect()
}

/// Evaluates a state transition strictly by looking up `(state, op)` in a declarative rule table.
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
    if let Some(rule) = rules.iter().find(|r| r.from == state && r.op == op) {
        Ok(rule.to)
    } else {
        Err(deny_reason(state, op).to_string())
    }
}

/// Zero-allocation check whether `(state, op)` is allowed by a declarative rule table.
pub fn table_is_op_enabled<S: Copy + Eq, Op: Copy + Eq>(
    state: S,
    op: Op,
    rules: &[TransitionRule<S, Op>],
) -> bool {
    rules.iter().any(|r| r.from == state && r.op == op)
}

/// Static table integrity validator (used by unit tests across all FSM operators):
/// - Rejects duplicate `(from, op)` keys (prevents silent rule shadowing).
/// - Rejects any `from`/`to` state missing from `all_states` or any `op` missing from `all_ops`.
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
        if rules[..idx].iter().any(|prev| prev.from == rule.from && prev.op == rule.op) {
            return Err(format!(
                "rule[{idx}]: duplicate transition key ({:?}, {:?})",
                rule.from, rule.op
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum S { A, B, Unknown }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum O { Go, Reset }

    #[test]
    fn validate_transition_table_rejects_duplicate_and_unregistered_entries() {
        let valid = [TransitionRule::new(S::A, O::Go, S::B)];
        assert!(validate_transition_table(&[S::A, S::B, S::Unknown], &[O::Go, O::Reset], &valid).is_ok());

        let dup = [
            TransitionRule::new(S::A, O::Go, S::B),
            TransitionRule::new(S::A, O::Go, S::Unknown),
        ];
        assert!(validate_transition_table(&[S::A, S::B, S::Unknown], &[O::Go], &dup)
            .unwrap_err()
            .contains("duplicate transition key"));

        assert!(validate_transition_table(&[S::A], &[O::Go], &valid)
            .unwrap_err()
            .contains("unregistered to-state"));
        assert!(validate_transition_table(&[S::A, S::B], &[O::Reset], &valid)
            .unwrap_err()
            .contains("unregistered op"));
    }
}
