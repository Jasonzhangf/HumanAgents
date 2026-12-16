//! HumanAgent transition rows and projections for the shared table engine.

use super::EnabledOp;
pub use ha_types::table_select::{
    select_unique, try_ordered, try_select, TableSelectError, TransitionRule,
};
use pipeline_runtime::ontology::Transitions;

/// Default unconditional guard for unguarded `Ontology::transitions` tables.
pub fn ontology_guard_allow<C>(_: &C) -> Result<(), &'static str> {
    Ok(())
}

/// Projects an Ontology-bound `Transitions` table into HumanAgent's `EnabledOp` list.
pub fn ontology_enabled_operations<S, Op, Ctx, F>(
    table: &Transitions<'_, S, Op, Ctx>,
    state: S,
    all_ops: &[Op],
    ctx: &Ctx,
    deny_reason: F,
) -> Vec<EnabledOp<Op>>
where
    S: Copy + Eq + Ord,
    Op: Copy + Eq + Ord,
    F: Fn(S, Op) -> &'static str,
{
    all_ops
        .iter()
        .map(|&op| match table.transition(state, op, ctx) {
            Ok(_) => EnabledOp::allow(op),
            Err("ONTOLOGY_TRANSITION_MISSING") => EnabledOp::deny(op, deny_reason(state, op)),
            Err(code) => EnabledOp::deny(op, code),
        })
        .collect()
}

/// Evaluates one state transition through an Ontology-bound `Transitions` table.
pub fn ontology_evaluate_transition<S, Op, Ctx, F>(
    table: &Transitions<'_, S, Op, Ctx>,
    state: S,
    op: Op,
    ctx: &Ctx,
    deny_reason: F,
) -> Result<S, String>
where
    S: Copy + Eq + Ord,
    Op: Copy + Eq + Ord,
    F: Fn(S, Op) -> &'static str,
{
    match table.transition(state, op, ctx) {
        Ok(next) => Ok(next),
        Err("ONTOLOGY_TRANSITION_MISSING") => Err(deny_reason(state, op).to_string()),
        Err(code) => Err(code.to_string()),
    }
}

/// Reports enabled only when the Ontology-bound `Transitions` table admits `(state, op)`.
pub fn ontology_is_op_enabled<S, Op, Ctx>(
    table: &Transitions<'_, S, Op, Ctx>,
    state: S,
    op: Op,
    ctx: &Ctx,
) -> bool
where
    S: Copy + Eq + Ord,
    Op: Copy + Eq + Ord,
{
    table.transition(state, op, ctx).is_ok()
}

/// Compiles a static `&[TransitionRule<S, Op>]` table at `const` time and binds it once
/// against `ha_config::ha_ontology().transitions($object, &BUF)`.
macro_rules! declare_ontology_transitions {
    ($fn_vis:vis fn $fn_name:ident($object:literal, $rules:ident : TransitionRule<$state:ty, $op:ty>)) => {
        $fn_vis fn $fn_name() -> &'static ::pipeline_runtime::ontology::Transitions<'static, $state, $op, ()> {
            const BUF: [::pipeline_runtime::ontology::TransitionRule<$state, $op, ()>; $rules.len()] = {
                let mut out = [const {
                    ::pipeline_runtime::ontology::TransitionRule {
                        from: $rules[0].from,
                        op: $rules[0].op,
                        to: $rules[0].to,
                        guard: $crate::fsm::table_engine::ontology_guard_allow,
                    }
                }; $rules.len()];
                let mut i = 0;
                while i < $rules.len() {
                    out[i] = ::pipeline_runtime::ontology::TransitionRule {
                        from: $rules[i].from,
                        op: $rules[i].op,
                        to: $rules[i].to,
                        guard: $crate::fsm::table_engine::ontology_guard_allow,
                    };
                    i += 1;
                }
                out
            };
            static TRANSITIONS: ::std::sync::OnceLock<
                ::pipeline_runtime::ontology::Transitions<'static, $state, $op, ()>,
            > = ::std::sync::OnceLock::new();
            TRANSITIONS.get_or_init(|| {
                ::ha_config::ha_ontology()
                    .transitions($object, &BUF)
                    .expect(concat!(
                        $object,
                        " transition table must bind cleanly against ha_ontology()"
                    ))
            })
        }
    };
}
pub(crate) use declare_ontology_transitions;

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

    #[test]
    fn all_runtime_fsm_tables_bind_cleanly_against_ha_ontology() {
        let _ = crate::fsm::pause_fsm_op::pause_transitions();
        let _ = crate::fsm::plan_step_fsm_op::plan_step_transitions();
        let _ = crate::fsm::cluster_lease_fsm_op::cross_machine_ticket_transitions();
        let _ = crate::fsm::memory_reconcile_fsm_op::memory_reconcile_run_transitions();
        let _ = crate::fsm::memory_reconcile_fsm_op::memory_conflict_transitions();
        let _ = crate::fsm::edge_state_fsm_op::patrol_event_transitions();
        let _ = crate::fsm::edge_state_fsm_op::browser_arbitrator_transitions();
        let _ = crate::fsm::edge_state_fsm_op::gateway_lifecycle_transitions();
        let _ = crate::fsm::turn_fsm_op::turn_transitions();
        let _ = crate::fsm::design_fsm_op::design_round_transitions();
        let _ = crate::fsm::error_fsm_op::error_transitions();
        let _ = crate::fsm::ticket_holder_watchdog_op::ticket_holder_watchdog_transitions();
        let _ = crate::fsm::circuit_fsm_op::circuit_transitions();
    }
}
