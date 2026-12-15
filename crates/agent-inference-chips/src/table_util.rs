//! Thin adapters over public `appsdk_table_engine` decision and selection APIs.

use appsdk_table_engine::{decide, find_rule, Mode};

pub(crate) fn select<R>(rows: &[R], accepts: impl Fn(&R) -> bool) -> Option<&R> {
    find_rule(rows, accepts).unwrap_or(None)
}

pub(crate) fn ordered<R>(rows: &[R], accepts: impl Fn(&R) -> bool) -> Option<&R> {
    let refs: Vec<_> = rows.iter().collect();
    match decide(&refs, Mode::Ordered, |r| accepts(*r), |r| Ok(*r)) {
        Ok(mut plans) => plans.pop(),
        Err("TABLE_NO_MATCH") => None,
        Err(code) => panic!("infallible ordered rule selection failed: {code}"),
    }
}

pub(crate) fn matching<R>(rows: &[R], accepts: impl Fn(&R) -> bool) -> std::vec::IntoIter<&R> {
    let refs: Vec<_> = rows.iter().collect();
    match decide(&refs, Mode::All, |r| accepts(*r), |r| Ok(*r)) {
        Ok(plans) => plans.into_iter(),
        Err("TABLE_NO_MATCH") => Vec::new().into_iter(),
        Err(code) => panic!("infallible matching rule selection failed: {code}"),
    }
}
