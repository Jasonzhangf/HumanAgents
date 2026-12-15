//! Zero-allocation adapters over public `appsdk_table_engine::find_rule`.
//!
//! Every rule table evaluated through this module must form a mutually-exclusive partition
//! so `appsdk_table_engine::find_rule` unambiguously selects at most one matching row
//! with zero heap allocation.

use appsdk_table_engine::find_rule;

/// Selects the unique matching row in a mutually-exclusive slice, or `None` when uncovered.
#[inline]
pub(crate) fn select<R>(rows: &[R], accepts: impl FnMut(&R) -> bool) -> Option<&R> {
    find_rule(rows, accepts).expect("mutually-exclusive rule table must not contain ambiguity")
}

/// Strictly selects the unique matching row in a mutually-exclusive slice, surfacing engine errors.
#[inline]
pub(crate) fn select_strict<R>(
    rows: &[R],
    accepts: impl FnMut(&R) -> bool,
) -> Result<&R, &'static str> {
    find_rule(rows, accepts)?.ok_or("TABLE_NO_MATCH")
}
