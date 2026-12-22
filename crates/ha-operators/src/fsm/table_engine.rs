// @chip:circuit-pure
//! HumanAgent transition rows and projections for the shared table engine.

use super::EnabledOp;
use pipeline_runtime::operators::cmp;
/// Single authoritative transition rule row `(from, op, to)` for static FSM declarations.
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
        .map(|&op| {
            table
                .transition(state, op, ctx)
                .map(|_| EnabledOp::allow(op))
                .unwrap_or_else(|code| {
                    let reason = cmp::eq(code, "ONTOLOGY_TRANSITION_MISSING")
                        .then(|| deny_reason(state, op))
                        .unwrap_or(code);
                    EnabledOp::deny(op, reason)
                })
        })
        .collect()
}

/// Evaluates one state transition through an Ontology-bound `Transitions` table via `SharedFsmTransitionChip`.
pub fn ontology_evaluate_transition<S, Op, Ctx, F>(
    table: &'static Transitions<'static, S, Op, Ctx>,
    state: S,
    op: Op,
    ctx: &Ctx,
    deny_reason: F,
) -> Result<S, String>
where
    S: Copy + Eq + Ord + 'static,
    Op: Copy + Eq + Ord + 'static,
    Ctx: 'static,
    F: Fn(S, Op) -> &'static str,
{
    use pipeline_runtime::ontology::CompositeChip;
    let policy = crate::shared_chips::SharedFsmTransitionPolicy {
        table,
        deny_reason: |_, _| "ONTOLOGY_TRANSITION_MISSING",
    };
    crate::shared_chips::shared_fsm_transition_chip::<S, Op, Ctx>()
        .run(
            &policy,
            crate::shared_chips::SharedFsmTransitionRequest { state, op, ctx },
        )
        .map_err(|code| {
            cmp::eq(code.as_str(), "ONTOLOGY_TRANSITION_MISSING")
                .then(|| deny_reason(state, op).to_string())
                .unwrap_or(code)
        })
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
    appsdk_table_engine::find_rule(rules, |r| r.from == state && r.op == op)
        .map(|row| row.map(|r| r.to))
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
        assert!(
            std::mem::size_of_val(
                crate::fsm::tech_master_evolution_fsm_op::tech_master_evolution_transitions()
            ) > 0
        );
        assert!(
            std::mem::size_of_val(crate::fsm::hot_override_fsm_op::hot_override_transitions()) > 0
        );
        let _ = crate::fsm::plan_step_fsm_op::plan_step_transitions();
        let _ = crate::fsm::cluster_lease_fsm_op::cross_machine_ticket_transitions();
        assert!(
            std::mem::size_of_val(
                crate::fsm::connection_route_fsm_op::connection_route_transitions()
            ) > 0
        );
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
