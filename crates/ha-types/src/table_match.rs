//! Shared typed matching for declarative decision tables.
//!
//! Rule evaluators implement [`RuleMatch`] through `impl_rule_match!` and call
//! [`unique`] / [`expected`] instead of repeating the same `find_rule` wrapper.

use appsdk_table_engine::find_rule;
use core::fmt::Debug;

/// Matches one typed fact value against a table row.
pub trait RuleMatch<F: ?Sized> {
    fn rule_matches(&self, facts: &F) -> bool;
}

/// Generates a `RuleMatch` impl from the table row's optional and exact fields.
#[macro_export]
macro_rules! impl_rule_match {
    ($rule:ty as $facts:ty { opt: [$($opt:ident),* $(,)?]; eq: [$($eq:ident),* $(,)?]; }) => {
        impl $crate::table_match::RuleMatch<$facts> for $rule {
            fn rule_matches(&self, facts: &$facts) -> bool {
                true $(&& self.$opt.as_ref().is_none_or(|v| *v == facts.$opt))*
                     $(&& self.$eq == facts.$eq)*
            }
        }
    };
    ($rule:ty as $facts:ty { opt: [$($opt:ident),* $(,)?]; }) => {
        impl $crate::table_match::RuleMatch<$facts> for $rule {
            fn rule_matches(&self, facts: &$facts) -> bool {
                true $(&& self.$opt.as_ref().is_none_or(|v| *v == facts.$opt))*
            }
        }
    };
    ($rule:ty as $facts:ty { eq: [$($eq:ident),* $(,)?]; }) => {
        impl $crate::table_match::RuleMatch<$facts> for $rule {
            fn rule_matches(&self, facts: &$facts) -> bool {
                true $(&& self.$eq == facts.$eq)*
            }
        }
    };
}

/// Like [`impl_rule_match!`](crate::impl_rule_match) with derived boolean predicates.
#[macro_export]
macro_rules! impl_rule_match_expr {
    ($rule:ty as $facts:ty { $f:ident; opt: [$($opt:ident),* $(,)?]; expr: [$($field:ident => $expr:expr),* $(,)?]; }) => {
        impl $crate::table_match::RuleMatch<$facts> for $rule {
            fn rule_matches(&self, $f: &$facts) -> bool {
                true $(&& self.$opt.as_ref().is_none_or(|v| *v == $f.$opt))*
                     $(&& self.$field.as_ref().is_none_or(|v| *v == $expr))*
            }
        }
    };
}

/// Evaluates a unique-match decision table and maps the matched row.
pub fn unique<F, R, O>(
    table: &[R],
    facts: &F,
    table_name: &'static str,
    pick: impl Fn(&R) -> O,
) -> Result<O, String>
where
    F: Debug + ?Sized,
    R: RuleMatch<F>,
{
    unique_row(table, facts, table_name).map(|row| pick(row))
}

/// Evaluates a unique-match decision table and returns the matched row.
pub fn unique_row<'a, F, R>(
    table: &'a [R],
    facts: &F,
    table_name: &'static str,
) -> Result<&'a R, String>
where
    F: Debug + ?Sized,
    R: RuleMatch<F>,
{
    find_rule(table, |r| r.rule_matches(facts))
        .map_err(|code| format!("{table_name} conflict ({code})"))?
        .ok_or_else(|| format!("{table_name} missing rule for {facts:?}"))
}

/// Evaluates a total unique-match decision table, panicking on contract drift.
pub fn expected<F, R, O>(
    table: &[R],
    facts: &F,
    table_name: &'static str,
    pick: impl Fn(&R) -> O,
) -> O
where
    F: Debug + ?Sized,
    R: RuleMatch<F>,
{
    unique(table, facts, table_name, pick).unwrap_or_else(|message| std::panic::panic_any(message))
}

/// Looks up a trimmed, ASCII-case-insensitive wire alias in a unique `(alias, value)` table.
pub fn find_alias_ci<T: Copy>(
    table: &[(&str, T)],
    raw: &str,
    table_name: &'static str,
) -> Option<T> {
    let trimmed = raw.trim();
    find_rule(table, |(alias, _)| alias.eq_ignore_ascii_case(trimmed))
        .expect(table_name)
        .map(|&(_, value)| value)
}

/// Looks up a trimmed, exact-case wire alias in a unique `(alias, value)` table.
pub fn find_alias_exact<T: Copy>(
    table: &[(&str, T)],
    raw: &str,
    table_name: &'static str,
) -> Option<T> {
    let trimmed = raw.trim();
    find_rule(table, |(alias, _)| *alias == trimmed)
        .expect(table_name)
        .map(|&(_, value)| value)
}

/// Reverse-looks up the unique canonical label for a typed value in a `(label, value)` table.
pub fn find_label_by_value<T: Copy + PartialEq>(
    table: &[(&'static str, T)],
    value: T,
    table_name: &'static str,
) -> &'static str {
    let mut matched = None;
    for &(label, entry) in table {
        if entry == value {
            assert!(matched.is_none(), "{table_name} must have unique values");
            matched = Some(label);
        }
    }
    matched.expect(table_name)
}

/// Trimmed exact lookup for a `(key, value)` alias table; optional ASCII case folding
/// keeps built-in namespace hints and provider aliases on one shared implementation.
pub fn lookup_trimmed_key<T: Copy>(
    table: &[(&'static str, T)],
    raw: &str,
    ascii_lowercase: bool,
) -> Option<T> {
    let key = if ascii_lowercase {
        raw.trim().to_ascii_lowercase()
    } else {
        raw.trim().to_string()
    };
    find_rule(table, |(candidate, _)| *candidate == key.as_str())
        .expect("alias table keys must be unique")
        .map(|row| row.1)
}
