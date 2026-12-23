// @chip:circuit-pure
//! HumanAgent transition rows and projections for the shared table engine.

use super::EnabledOp;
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
    pipeline_runtime::operators::fsm::ontology_enabled_ops(
        table,
        state,
        all_ops,
        ctx,
        deny_reason,
    )
    .into_iter()
    .map(|row| EnabledOp {
        op: row.op,
        enabled: row.enabled,
        reason: row.disabled_reason.map(str::to_string),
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
    pipeline_runtime::operators::fsm::ontology_transition_eval(
        table,
        state,
        op,
        ctx,
        deny_reason,
    )
    .map_err(str::to_string)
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

