//! Bottom-up shared L0 atomic chips (zero IO, typed `&C` cold slot).
//!
//! Each L0 chip is a domain-agnostic adapter-free function that accepts a typed
//! cold policy/context `&C` and a compact hot request `R` (<=64B) implementing
//! the matching L0 trait. Business-specific data stays behind the trait impl in
//! the subject module; shared control flow and port identity live here so the
//! same step function and chip id are wired into >=2 circuits.

pub trait L0ScopeGuard<C>: Sized {
    type Output;
    fn guard(cold: &C, req: Self) -> Result<Self::Output, String>;
}

/// L0.1 Scope / identity / non-global project guard.
pub fn l0_scope_guard<C, R: L0ScopeGuard<C>>(cold: &C, req: R) -> Result<R::Output, String> {
    R::guard(cold, req)
}

pub trait L0FsmGuard<C>: Sized {
    type Output;
    fn guard(cold: &C, req: Self) -> Result<Self::Output, String>;
}

/// L0.2 FSM guard and transition adjudication.
pub fn l0_fsm_guard<C, R: L0FsmGuard<C>>(cold: &C, req: R) -> Result<R::Output, String> {
    R::guard(cold, req)
}

pub trait L0IdempotencyGate<C>: Sized {
    type Output;
    fn decide(cold: &C, req: Self) -> Result<Self::Output, String>;
}

/// L0.3 Dispatch dedupe / active commitment reuse / idempotency.
pub fn l0_idempotency_gate<C, R: L0IdempotencyGate<C>>(cold: &C, req: R) -> Result<R::Output, String> {
    R::decide(cold, req)
}

pub trait L0DagCascade<C>: Sized {
    type Output;
    fn order(cold: &C, req: Self) -> Result<Self::Output, String>;
}

/// L0.4 DAG topological ordering / critical path / bottom-up cascade closure.
pub fn l0_dag_cascade<C, R: L0DagCascade<C>>(cold: &C, req: R) -> Result<R::Output, String> {
    R::order(cold, req)
}

pub trait L0ThresholdFold<C>: Sized {
    type Output;
    fn fold(cold: &C, req: Self) -> Result<Self::Output, String>;
}

/// L0.5 Window threshold / stall detection / anomaly folding.
pub fn l0_threshold_fold<C, R: L0ThresholdFold<C>>(cold: &C, req: R) -> Result<R::Output, String> {
    R::fold(cold, req)
}

pub trait L0FilterProjection<C>: Sized {
    type Output;
    fn project(cold: &C, req: Self) -> Result<Self::Output, String>;
}

/// L0.6 List filtering / sorting / state projection.
pub fn l0_filter_projection<C, R: L0FilterProjection<C>>(cold: &C, req: R) -> Result<R::Output, String> {
    R::project(cold, req)
}


/// Shared filter+stable-rank kernel used by L0.6 projection chips.
pub fn l0_filter_sort_indices<T, K: Ord>(
    items: &[T],
    mut keep: impl FnMut(&T) -> bool,
    key: impl Fn(&T) -> K,
) -> Vec<usize> {
    let mut indices: Vec<usize> = items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| keep(item).then_some(i))
        .collect();
    indices.sort_by_key(|&i| key(&items[i]));
    indices
}

/// Shared order-preserving filter kernel used by L0.6 projection chips.
pub fn l0_filter_indices<T>(items: &[T], mut keep: impl FnMut(&T) -> bool) -> Vec<usize> {
    items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| keep(item).then_some(i))
        .collect()
}
