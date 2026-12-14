//! Compatibility projection from HumanAgent's existing API to RouteCodex Table Engine v1.
//!
//! This crate contains no independent table evaluator. Public compatibility helpers delegate
//! matching and cardinality decisions to the pinned shared engine.

use std::fmt;

pub use appsdk_table_engine::{
    authorize, decide, decide_json, execute, find_rule, transition, Mode, Step, TableFsmEnabledOp,
    TableFsmOpRule, TableFsmSpec,
};

/// Explicit error taxonomy for unique table selection so callers never conflate
/// "no rule matched" with a duplicate/ambiguous table conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableSelectError {
    NoMatch,
    Conflict(&'static str),
}

impl TableSelectError {
    pub const fn code(self) -> &'static str {
        match self {
            Self::NoMatch => "TABLE_NO_MATCH",
            Self::Conflict(code) => code,
        }
    }
}

impl fmt::Display for TableSelectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for TableSelectError {}

/// Single authoritative HumanAgent transition rule row shared across all crates.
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

/// Fallible unique-row decision preserving the shared engine's conflict error (`Err`)
/// distinctly from no-match (`Ok(None)`).
pub fn try_select<R>(rows: &[R], accepts: impl Fn(&R) -> bool) -> Result<Option<&R>, &'static str> {
    appsdk_table_engine::find_rule(rows, accepts)
}

/// Fallible unique-row decision returning distinct `TableSelectError::NoMatch` vs
/// `TableSelectError::Conflict` errors.
pub fn select_unique<R>(
    rows: &[R],
    accepts: impl Fn(&R) -> bool,
) -> Result<&R, TableSelectError> {
    match appsdk_table_engine::find_rule(rows, accepts) {
        Ok(Some(row)) => Ok(row),
        Ok(None) => Err(TableSelectError::NoMatch),
        Err(code) => Err(TableSelectError::Conflict(code)),
    }
}

/// Compatibility projection for unique decisions on statically validated tables.
/// Never folds a table conflict into `None`: conflict fails explicitly so callers
/// cannot turn a conflict into a default fallback via `unwrap_or`.
pub fn select<R>(rows: &[R], accepts: impl Fn(&R) -> bool) -> Option<&R> {
    match try_select(rows, accepts) {
        Ok(row) => row,
        Err(error) => panic!("AppSDK Table Engine conflict in unique select: {error}"),
    }
}

/// Fallible declaration-ordered decision preserving engine errors distinctly from no-match.
pub fn try_ordered<R>(rows: &[R], accepts: impl Fn(&R) -> bool) -> Result<Option<&R>, &'static str> {
    match decide_indices(rows, Mode::Ordered, accepts) {
        Ok(indices) => Ok(indices.into_iter().next().and_then(|index| rows.get(index))),
        Err("TABLE_NO_MATCH") => Ok(None),
        Err(error) => Err(error),
    }
}

/// Compatibility projection for declaration-ordered decisions.
pub fn ordered<R>(rows: &[R], accepts: impl Fn(&R) -> bool) -> Option<&R> {
    match try_ordered(rows, accepts) {
        Ok(row) => row,
        Err(error) => panic!("AppSDK Table Engine failed ordered projection: {error}"),
    }
}

/// Compatibility projection for multi-row decisions, preserving declaration order.
pub fn matching<'a, R>(
    rows: &'a [R],
    accepts: impl Fn(&R) -> bool + 'a,
) -> impl DoubleEndedIterator<Item = &'a R> + 'a {
    let indices = match decide_indices(rows, Mode::All, accepts) {
        Ok(indices) => indices,
        Err("TABLE_NO_MATCH") => Vec::new(),
        Err(error) => panic!("AppSDK Table Engine failed a projection: {error}"),
    };
    indices.into_iter().filter_map(move |index| rows.get(index))
}

fn decide_indices<R>(
    rows: &[R],
    mode: Mode,
    accepts: impl Fn(&R) -> bool,
) -> Result<Vec<usize>, &'static str> {
    let indexed = rows.iter().enumerate().collect::<Vec<_>>();
    decide(
        &indexed,
        mode,
        |(_, row)| accepts(row),
        |(index, _)| Ok(*index),
    )
}

#[cfg(test)]
mod tests {
    use super::{matching, ordered, select, select_unique, try_ordered, try_select, TableSelectError};

    #[test]
    fn compatibility_modes_keep_shared_engine_cardinality_and_order() {
        let rows = [(1, "first"), (1, "second"), (2, "other")];

        assert_eq!(select(&rows, |row| row.0 == 2), Some(&(2, "other")));
        assert_eq!(select(&rows, |row| row.0 == 99), None);
        assert_eq!(try_select(&rows, |row| row.0 == 2), Ok(Some(&(2, "other"))));
        assert_eq!(try_select(&rows, |row| row.0 == 99), Ok(None));
        assert_eq!(
            try_select(&rows, |row| row.0 == 1),
            Err("TABLE_RULE_AMBIGUOUS")
        );
        assert_eq!(select_unique(&rows, |row| row.0 == 2), Ok(&(2, "other")));
        assert_eq!(
            select_unique(&rows, |row| row.0 == 99),
            Err(TableSelectError::NoMatch)
        );
        assert_eq!(
            select_unique(&rows, |row| row.0 == 1),
            Err(TableSelectError::Conflict("TABLE_RULE_AMBIGUOUS"))
        );
        assert_eq!(ordered(&rows, |row| row.0 == 1), Some(&(1, "first")));
        assert_eq!(try_ordered(&rows, |row| row.0 == 1), Ok(Some(&(1, "first"))));
        assert_eq!(try_ordered(&rows, |row| row.0 == 99), Ok(None));
        assert_eq!(
            matching(&rows, |row| row.0 == 1)
                .copied()
                .collect::<Vec<_>>(),
            vec![(1, "first"), (1, "second")]
        );
    }

    #[test]
    #[should_panic(expected = "TABLE_RULE_AMBIGUOUS")]
    fn select_refuses_to_fold_table_conflict_into_none() {
        let rows = [(1, "first"), (1, "second")];
        let _ = select(&rows, |row| row.0 == 1);
    }
}
