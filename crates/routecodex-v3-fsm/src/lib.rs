//! HumanAgent's local use of the RouteCodex V3 FSM public API.
//!
//! API and semantics are based on the unpublished development implementation in
//! `Jasonzhangf/routecodex`, `v3/crates/routecodex-v3-fsm/src/lib.rs`, using
//! `82174c8acab3d83c34f19aa4c32a25cedced8b24` as its baseline and including the
//! development-tree changes observed on 2026-12-13. This does not describe a
//! released RouteCodex version. HumanAgent uses this crate as its single
//! table-engine implementation.
//!
//! Generic zero-IO table-driven FSM engine shared across V3 pipeline and policy state machines.
//!
//! Single source of truth for:
//! - Operation enablement (`TableFsmSpec::enabled_operations`)
//! - Zero-side-effect transition evaluation (`TableFsmSpec::evaluate`)
//! - Deterministic state folding (`TableFsmSpec::apply`)
//! - Declarative guard-list evaluation (`eval_guards`)
//! - Thin stateful driver (`TableFsmDriver`).

use serde::{Deserialize, Serialize};
use std::fmt::Debug;

/// Const registries cannot use a closure in a const fn. Apply the same
/// single-valued contract to their enum discriminants.
pub const fn select_id<T: Copy>(rows: &[(usize, T)], id: usize) -> Option<T> {
    let mut selected = None;
    let mut i = 0;
    while i < rows.len() {
        if rows[i].0 == id {
            if selected.is_some() {
                return None;
            }
            selected = Some(rows[i].1);
        }
        i += 1;
    }
    selected
}

/// All table consumers declare the cardinality of a decision. Multi-row
/// projections preserve declaration order without materializing a new table.
pub fn matching<'a, R>(
    rows: &'a [R],
    mut accepts: impl FnMut(&R) -> bool + 'a,
) -> impl DoubleEndedIterator<Item = &'a R> + 'a {
    rows.iter().filter(move |row| accepts(row))
}

pub fn matching_map<'a, R, T: 'a>(
    rows: &'a [R],
    project: impl FnMut(&'a R) -> Option<T> + 'a,
) -> impl DoubleEndedIterator<Item = T> + 'a {
    rows.iter().filter_map(project)
}

/// Only priority tables may resolve overlapping rows by declaration order.
pub fn ordered<R>(rows: &[R], mut accepts: impl FnMut(&R) -> bool) -> Option<&R> {
    rows.iter().find(|row| accepts(row))
}

pub fn position<R>(rows: &[R], accepts: impl FnMut(&R) -> bool) -> Option<usize> {
    rows.iter().position(accepts)
}

/// Indexed membership for compiled policy sets. Preserve logarithmic access.
pub fn member<T, Q: ?Sized + Ord>(rows: &std::collections::BTreeSet<T>, key: &Q) -> bool
where
    T: std::borrow::Borrow<Q> + Ord,
{
    rows.contains(key)
}

/// Compiled key-to-rule tables keep their existing index.
pub fn indexed<'a, K, Q: ?Sized + Ord, V>(
    rows: &'a std::collections::BTreeMap<K, V>,
    key: &Q,
) -> Option<&'a V>
where
    K: std::borrow::Borrow<Q> + Ord,
{
    rows.get(key)
}

/// A single-valued table cannot authorize an ambiguous result.
pub fn select<R>(rows: &[R], mut accepts: impl FnMut(&R) -> bool) -> Option<&R> {
    let mut hits = rows.iter().filter(|row| accepts(row));
    let row = hits.next()?;
    hits.next().is_none().then_some(row)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TableFsmEnabledOp<O> {
    pub op: O,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl<O> TableFsmEnabledOp<O> {
    pub fn allow(op: O) -> Self {
        Self {
            op,
            enabled: true,
            reason: None,
        }
    }

    pub fn deny(op: O, reason: impl Into<String>) -> Self {
        Self {
            op,
            enabled: false,
            reason: Some(reason.into()),
        }
    }
}

/// Evaluate a declarative ordered list of `(disallow_predicate, reason)` guards.
pub fn eval_deny_guards<C>(
    ctx: &C,
    guards: &[(fn(&C) -> bool, &'static str)],
) -> Result<(), String> {
    for &(deny_if, reason) in guards {
        if deny_if(ctx) {
            return Err(reason.to_string());
        }
    }
    Ok(())
}

pub struct TableFsmOpRule<S, O, C, P> {
    pub op: O,
    pub guard: fn(S, &C) -> Result<(), String>,
    pub plan: fn(S, &C) -> P,
}

pub struct TableFsmSpec<S: 'static, O: 'static, C: 'static, P: 'static> {
    pub is_terminal: fn(S) -> bool,
    pub terminal_reason: &'static str,
    pub rules: &'static [TableFsmOpRule<S, O, C, P>],
    pub apply: fn(S, &P) -> S,
}

impl<S: Copy, O: Copy + PartialEq + Debug, C, P> TableFsmSpec<S, O, C, P> {
    pub fn enabled_operations(&self, state: S, ctx: &C) -> Vec<TableFsmEnabledOp<O>> {
        if (self.is_terminal)(state) {
            return self
                .rules
                .iter()
                .map(|r| TableFsmEnabledOp::deny(r.op, self.terminal_reason))
                .collect();
        }
        self.rules
            .iter()
            .map(|r| match (r.guard)(state, ctx) {
                Ok(()) => TableFsmEnabledOp::allow(r.op),
                Err(reason) => TableFsmEnabledOp::deny(r.op, reason),
            })
            .collect()
    }

    pub fn evaluate(&self, state: S, op: O, ctx: &C) -> Result<P, String> {
        if (self.is_terminal)(state) {
            return Err(self.terminal_reason.to_string());
        }
        let rule = select(self.rules, |r| r.op == op).ok_or_else(|| {
            format!("operation {op:?} is not declared in FSM table or is ambiguous")
        })?;
        (rule.guard)(state, ctx)?;
        Ok((rule.plan)(state, ctx))
    }

    pub fn apply(&self, state: S, plan: &P) -> S {
        (self.apply)(state, plan)
    }

    pub fn first_enabled_plan(&self, state: S, ctx: &C) -> Option<P> {
        if (self.is_terminal)(state) {
            return None;
        }
        ordered(self.rules, |rule| (rule.guard)(state, ctx).is_ok())
            .map(|rule| (rule.plan)(state, ctx))
    }
}

pub struct TableFsmDriver<S: 'static, O: 'static, C: 'static, P: 'static> {
    spec: &'static TableFsmSpec<S, O, C, P>,
    ctx: C,
    state: S,
    trace: Vec<&'static str>,
    trace_label: Option<fn(O) -> Option<&'static str>>,
}

impl<
        S: Copy + Debug + 'static,
        O: Copy + PartialEq + Debug + 'static,
        C: Clone + Debug + 'static,
        P: 'static,
    > Debug for TableFsmDriver<S, O, C, P>
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TableFsmDriver")
            .field("ctx", &self.ctx)
            .field("state", &self.state)
            .field("trace", &self.trace)
            .finish()
    }
}

impl<S: Copy + 'static, O: Copy + PartialEq + Debug + 'static, C: Clone + 'static, P: 'static> Clone
    for TableFsmDriver<S, O, C, P>
{
    fn clone(&self) -> Self {
        Self {
            spec: self.spec,
            ctx: self.ctx.clone(),
            state: self.state,
            trace: self.trace.clone(),
            trace_label: self.trace_label,
        }
    }
}

impl<S: Copy + 'static, O: Copy + PartialEq + Debug + 'static, C: 'static, P: 'static>
    TableFsmDriver<S, O, C, P>
{
    pub fn new(
        spec: &'static TableFsmSpec<S, O, C, P>,
        initial_state: S,
        ctx: C,
        trace_label: Option<fn(O) -> Option<&'static str>>,
    ) -> Self {
        Self {
            spec,
            ctx,
            state: initial_state,
            trace: Vec::new(),
            trace_label,
        }
    }

    pub fn ctx(&self) -> &C {
        &self.ctx
    }

    pub fn state(&self) -> S {
        self.state
    }

    pub fn trace(&self) -> &[&'static str] {
        &self.trace
    }

    pub fn advance(&mut self, op: O) -> Result<S, String> {
        let plan = self.spec.evaluate(self.state, op, &self.ctx)?;
        self.state = self.spec.apply(self.state, &plan);
        if let Some(label_fn) = self.trace_label {
            if let Some(stage) = label_fn(op) {
                self.trace.push(stage);
            }
        }
        Ok(self.state)
    }

    pub fn mark_terminal(&mut self, terminal_op: O) {
        if !(self.spec.is_terminal)(self.state) {
            if let Ok(plan) = self.spec.evaluate(self.state, terminal_op, &self.ctx) {
                self.state = self.spec.apply(self.state, &plan);
            }
        }
    }
}

/// Return the unique eligible row with the lowest numeric rank. A missing
/// rank excludes the row. Report every tied winner in declaration order.
pub fn precedence<R>(
    rows: impl IntoIterator<Item = R>,
    mut rank: impl FnMut(&R) -> Option<i32>,
) -> Result<Option<R>, Vec<R>> {
    let mut winner = None;
    let mut ties = Vec::new();
    for row in rows {
        let Some(value) = rank(&row) else { continue };
        match winner {
            Some((best, _)) if value > best => {}
            Some((best, _)) if value == best => ties.push(row),
            _ => {
                winner = Some((value, row));
                ties.clear();
            }
        }
    }
    let Some((_, first)) = winner else {
        return Ok(None);
    };
    if ties.is_empty() {
        Ok(Some(first))
    } else {
        ties.insert(0, first);
        Err(ties)
    }
}

#[cfg(test)]
#[test]
fn precedence_reports_only_the_final_tied_minimum_in_input_order() {
    let rows = [('a', 4), ('b', 4), ('c', -1), ('d', 0), ('e', -1)];
    assert_eq!(precedence(rows, |_| None), Ok(None));
    assert_eq!(
        precedence(&rows[..3], |row| Some(row.1)),
        Ok(Some(&rows[2]))
    );
    assert_eq!(
        precedence(rows, |row| Some(row.1)),
        Err(vec![rows[2], rows[4]])
    );
}
