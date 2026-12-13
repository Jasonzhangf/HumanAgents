//! Local, replaceable implementation of the RouteCodex V3 table API.
//! No HumanAgent policy, side effects or runtime dependencies belong here.
use serde::{Deserialize, Serialize};
use std::{
    borrow::Borrow,
    collections::{BTreeMap, BTreeSet},
    fmt::Debug,
};

pub const fn select_id<T: Copy>(rows: &[(usize, T)], id: usize) -> Option<T> {
    let mut found = None;
    let mut n = rows.len();
    while n > 0 {
        n -= 1;
        if rows[n].0 == id {
            if found.is_some() {
                return None;
            }
            found = Some(rows[n].1);
        }
    }
    found
}

pub fn matching<'a, R>(
    rows: &'a [R],
    mut accepts: impl FnMut(&R) -> bool + 'a,
) -> impl DoubleEndedIterator<Item = &'a R> + 'a {
    rows.iter().filter(move |r| accepts(r))
}

pub fn matching_map<'a, R, T: 'a>(
    rows: &'a [R],
    project: impl FnMut(&'a R) -> Option<T> + 'a,
) -> impl DoubleEndedIterator<Item = T> + 'a {
    rows.iter().filter_map(project)
}

pub fn ordered<R>(rows: &[R], mut accepts: impl FnMut(&R) -> bool) -> Option<&R> {
    rows.iter().find(|r| accepts(r))
}

pub fn position<R>(rows: &[R], accepts: impl FnMut(&R) -> bool) -> Option<usize> {
    rows.iter().position(accepts)
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum DecisionError {
    NoMatch,
    Ambiguous,
}

pub fn decide<'a, R, P>(
    rows: &'a [R],
    mut accepts: impl FnMut(&R) -> bool,
    plan: impl FnOnce(&'a R) -> P,
) -> Result<P, DecisionError> {
    let mut result = None;
    for row in rows {
        if accepts(row) && result.replace(row).is_some() {
            return Err(DecisionError::Ambiguous);
        }
    }
    result.map(plan).ok_or(DecisionError::NoMatch)
}

pub fn select<R>(rows: &[R], accepts: impl FnMut(&R) -> bool) -> Option<&R> {
    decide(rows, accepts, std::convert::identity).ok()
}

pub fn member<T: Borrow<Q> + Ord, Q: ?Sized + Ord>(rows: &BTreeSet<T>, key: &Q) -> bool {
    rows.contains(key)
}

pub fn indexed<'a, K: Borrow<Q> + Ord, Q: ?Sized + Ord, V>(
    rows: &'a BTreeMap<K, V>,
    key: &Q,
) -> Option<&'a V> {
    rows.get(key)
}

pub fn precedence<R>(
    rows: impl IntoIterator<Item = R>,
    mut rank: impl FnMut(&R) -> Option<i32>,
) -> Result<Option<R>, Vec<R>> {
    use std::cmp::Ordering;
    let mut best = None;
    let mut ties = Vec::new();
    for row in rows {
        let Some(priority) = rank(&row) else { continue };
        match best.as_ref().map(|(v, _)| priority.cmp(v)) {
            Some(Ordering::Greater) => continue,
            Some(Ordering::Equal) => ties.push(row),
            _ => {
                ties.clear();
                best = Some((priority, row));
            }
        }
    }
    match best {
        None => Ok(None),
        Some((_, row)) if ties.is_empty() => Ok(Some(row)),
        Some((_, row)) => {
            ties.insert(0, row);
            Err(ties)
        }
    }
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

pub fn eval_deny_guards<C>(
    ctx: &C,
    guards: &[(fn(&C) -> bool, &'static str)],
) -> Result<(), String> {
    match ordered(guards, |g| g.0(ctx)) {
        None => Ok(()),
        Some(g) => Err(g.1.to_owned()),
    }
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
        let terminal = (self.is_terminal)(state);
        self.rules
            .iter()
            .map(|r| {
                if terminal {
                    return TableFsmEnabledOp::deny(r.op, self.terminal_reason);
                }
                match (r.guard)(state, ctx) {
                    Ok(()) => TableFsmEnabledOp::allow(r.op),
                    Err(reason) => TableFsmEnabledOp::deny(r.op, reason),
                }
            })
            .collect()
    }
    pub fn evaluate(&self, state: S, op: O, ctx: &C) -> Result<P, String> {
        if (self.is_terminal)(state) {
            return Err(self.terminal_reason.to_owned());
        }
        let row = select(self.rules, |rule| rule.op == op).ok_or_else(|| {
            format!("operation {op:?} is not declared in FSM table or is ambiguous")
        })?;
        (row.guard)(state, ctx)?;
        Ok((row.plan)(state, ctx))
    }
    pub fn apply(&self, state: S, plan: &P) -> S {
        (self.apply)(state, plan)
    }
    pub fn first_enabled_plan(&self, state: S, ctx: &C) -> Option<P> {
        if (self.is_terminal)(state) {
            return None;
        }
        let row = ordered(self.rules, |rule| (rule.guard)(state, ctx).is_ok())?;
        Some((row.plan)(state, ctx))
    }
}

pub struct TableFsmDriver<S: 'static, O: 'static, C: 'static, P: 'static> {
    spec: &'static TableFsmSpec<S, O, C, P>,
    ctx: C,
    state: S,
    trace: Vec<&'static str>,
    trace_label: Option<fn(O) -> Option<&'static str>>,
}
impl<S: Copy + Debug, O: Copy + PartialEq + Debug, C: Clone + Debug, P> Debug
    for TableFsmDriver<S, O, C, P>
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TableFsmDriver")
            .field("ctx", &self.ctx)
            .field("state", &self.state)
            .field("trace", &self.trace)
            .finish()
    }
}
impl<S: Copy, O: Copy + PartialEq + Debug, C: Clone, P> Clone for TableFsmDriver<S, O, C, P> {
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
impl<S: Copy, O: Copy + PartialEq + Debug, C, P> TableFsmDriver<S, O, C, P> {
    pub fn new(
        spec: &'static TableFsmSpec<S, O, C, P>,
        initial_state: S,
        ctx: C,
        trace_label: Option<fn(O) -> Option<&'static str>>,
    ) -> Self {
        Self {
            spec,
            state: initial_state,
            ctx,
            trace_label,
            trace: Vec::new(),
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
        self.trace
            .extend(self.trace_label.and_then(|label| label(op)));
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
