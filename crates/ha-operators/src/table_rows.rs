//! Borrowed projections for the v1 API. The engine receives the full input
//! and owns cardinality, ordering and conflict detection. No policy lives here.
use appsdk_table_engine::{decide, find_rule, Mode};

pub(crate) fn select<R>(rows: &[R], accepts: impl Fn(&R) -> bool) -> Option<&R> {
    // The projection API has no error channel, so ambiguity rejects selection as no row.
    try_select(rows, accepts).unwrap_or(None)
}

/// Selects one row and preserves the shared engine's ambiguity error for fallible decisions.
pub(crate) fn try_select<R>(
    rows: &[R],
    accepts: impl Fn(&R) -> bool,
) -> Result<Option<&R>, &'static str> {
    find_rule(rows, accepts)
}

// v1's projection lifetime is independent of the input borrow. Passing a
// slice of references lets it return borrowed rows without cloning their data.
pub(crate) fn ordered<R>(rows: &[R], accepts: impl Fn(&R) -> bool) -> Option<&R> {
    let refs: Vec<_> = rows.iter().collect();
    ordered_plan(decide(&refs, Mode::Ordered, |r| accepts(*r), |r| Ok(*r)))
}

fn ordered_plan<T>(result: Result<Vec<T>, &'static str>) -> Option<T> {
    match result {
        Ok(mut plans) => plans.pop(),
        Err("TABLE_NO_MATCH") => None,
        Err(code) => panic!("infallible projection failed: {code}"),
    }
}

pub(crate) fn matching<R>(rows: &[R], accepts: impl Fn(&R) -> bool) -> std::vec::IntoIter<&R> {
    let refs: Vec<_> = rows.iter().collect();
    match decide(&refs, Mode::All, |r| accepts(*r), |r| Ok(*r)) {
        Ok(plans) => plans.into_iter(),
        Err("TABLE_NO_MATCH") => Vec::new().into_iter(),
        Err(code) => panic!("infallible projection failed: {code}"),
    }
}

pub(crate) fn position<R>(rows: &[R], accepts: impl Fn(&R) -> bool) -> Option<usize> {
    let indexed: Vec<_> = rows.iter().enumerate().collect();
    ordered_plan(decide(
        &indexed,
        Mode::Ordered,
        |(_, r)| accepts(r),
        |(i, _)| Ok(*i),
    ))
}
