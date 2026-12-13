//! Compatibility projection from HumanAgent's existing API to RouteCodex Table Engine v1.
//!
//! This crate contains no independent table evaluator. Public compatibility helpers delegate
//! matching and cardinality decisions to the pinned shared engine.

pub use appsdk_table_engine::{
    authorize, decide, decide_json, execute, find_rule, transition, Mode, Step, TableFsmEnabledOp,
    TableFsmOpRule, TableFsmSpec,
};

/// HumanAgent transition rows keep their existing unguarded shape at this migration boundary.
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

/// Compatibility projection for unique decisions. Ambiguity remains a refusal.
pub fn select<R>(rows: &[R], accepts: impl Fn(&R) -> bool) -> Option<&R> {
    appsdk_table_engine::find_rule(rows, accepts).ok().flatten()
}

/// Compatibility projection for declaration-ordered decisions.
pub fn ordered<R>(rows: &[R], accepts: impl Fn(&R) -> bool) -> Option<&R> {
    let index = decide_indices(rows, Mode::Ordered, accepts)
        .ok()?
        .into_iter()
        .next()?;
    rows.get(index)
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
    use super::{matching, ordered, select};

    #[test]
    fn compatibility_modes_keep_shared_engine_cardinality_and_order() {
        let rows = [(1, "first"), (1, "second"), (2, "other")];

        assert_eq!(select(&rows, |row| row.0 == 2), Some(&(2, "other")));
        assert_eq!(select(&rows, |row| row.0 == 1), None);
        assert_eq!(ordered(&rows, |row| row.0 == 1), Some(&(1, "first")));
        assert_eq!(
            matching(&rows, |row| row.0 == 1)
                .copied()
                .collect::<Vec<_>>(),
            vec![(1, "first"), (1, "second")]
        );
    }
}
