//! Generic Zero-IO Declarative Table-Driven FSM Engine.
//!
//! Replaces repetitive hand-written `match` / `if` boilerplate across FSM operators with
//! pure static `const TRANSITIONS: &[TransitionRule<State, Op>]` data tables.

use super::EnabledOp;

/// The first matching declaration wins. An absent row is never a default
/// transition. Domain operators own the meaning of a missing decision.
pub fn table_select<R>(rows: &[R], matches: impl Fn(&R) -> bool) -> Option<&R> {
    rows.iter().find(|row| matches(row))
}

/// Exact-key decisions can have a different result type from the input.
pub fn table_lookup<K: PartialEq, V: Copy>(rows: &[(K, V)], key: K) -> Option<V> {
    table_select(rows, |row| row.0 == key).map(|row| row.1)
}

/// A guard is a pure predicate over the caller's typed facts. Function
/// pointers keep the policy static and prevent capturing a runtime instance.
pub type DecisionRule<F, A> = (fn(&F) -> bool, A);

pub fn table_decide<F, A: Copy>(facts: &F, rows: &[DecisionRule<F, A>]) -> Option<A> {
    table_select(rows, |row| row.0(facts)).map(|row| row.1)
}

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
            if table_is_op_enabled(state, op, rules) {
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
    transition_target(state, op, rules).ok_or_else(|| deny_reason(state, op).to_string())
}

fn transition_target<S: Copy + Eq, Op: Copy + Eq>(
    state: S,
    op: Op,
    rules: &[TransitionRule<S, Op>],
) -> Option<S> {
    table_select(rules, |r| r.from == state && r.op == op).map(|rule| rule.to)
}

/// Zero-allocation check whether `(state, op)` is allowed by a declarative rule table.
pub fn table_is_op_enabled<S: Copy + Eq, Op: Copy + Eq>(
    state: S,
    op: Op,
    rules: &[TransitionRule<S, Op>],
) -> bool {
    transition_target(state, op, rules).is_some()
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

/// Exhaustive whitebox matrix verifier for any table-driven FSM:
/// 1. Validates table integrity (`validate_transition_table`: zero duplicate `(from, op)` keys, all states/ops registered).
/// 2. Verifies EVERY `(state, op)` cell in the Cartesian product `all_states × all_ops`:
///    - Legal cells (`table_is_op_enabled == true`) MUST report `enabled == true`.
///    - Illegal cells (`table_is_op_enabled == false`) MUST report `enabled == false` with a non-empty refusal reason.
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
        .unwrap_or_else(|e| panic!("[{name}] table integrity failed: {e}"));
    for &state in all_states {
        let ops = enabled_fn(state);
        assert_eq!(
            ops.len(),
            all_ops.len(),
            "[{name}] state {:?} returned {} ops, expected {}",
            state,
            ops.len(),
            all_ops.len()
        );
        for &op in all_ops {
            let expected_enabled = table_is_op_enabled(state, op, rules);
            let entry = ops
                .iter()
                .find(|o| o.op == op)
                .unwrap_or_else(|| panic!("[{name}] state {:?} missing op {:?}", state, op));
            assert_eq!(
                entry.enabled, expected_enabled,
                "[{name}] cell ({:?}, {:?}) enabled mismatch",
                state, op
            );
            if !expected_enabled {
                let reason = entry.reason.as_deref().unwrap_or("").trim();
                assert!(
                    !reason.is_empty(),
                    "[{name}] denied cell ({:?}, {:?}) must provide an explicit refusal reason",
                    state,
                    op
                );
            }
        }
    }
}

/// Verifies that an explicit `Unknown` state is strictly Fail-Closed:
/// ONLY `allowed_recovery_ops` are enabled; every other op is disabled with a non-empty refusal reason.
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
        let expect_allowed = allowed_recovery_ops.contains(&op);
        let entry = ops
            .iter()
            .find(|o| o.op == op)
            .unwrap_or_else(|| panic!("[{name}] Unknown state missing op {:?}", op));
        assert_eq!(
            entry.enabled, expect_allowed,
            "[{name}] Unknown state op {:?} expected enabled={}",
            op, expect_allowed
        );
        if !expect_allowed {
            assert!(
                !entry.reason.as_deref().unwrap_or("").trim().is_empty(),
                "[{name}] Unknown state denied op {:?} must have explicit refusal reason",
                op
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum S { A, B, Unknown }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum O { Go, Reset }

    #[test]
    fn shared_decisions_keep_priority_and_do_not_invent_missing_rows() {
        const RULES: &[DecisionRule<u8, S>] = &[
            (|value| *value >= 9, S::B),
            (|value| *value >= 4, S::A),
        ];
        assert_eq!(table_decide(&9, RULES), Some(S::B));
        assert_eq!(table_decide(&4, RULES), Some(S::A));
        assert_eq!(table_decide(&3, RULES), None);
        let keys = [(O::Go, S::B)];
        assert_eq!(table_lookup(&keys, O::Go), Some(S::B));
        assert_eq!(table_lookup(&keys, O::Reset), None);
    }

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
