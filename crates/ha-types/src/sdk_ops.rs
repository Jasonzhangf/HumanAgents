// @chip:circuit-pure
//! Upstream-ready, domain-agnostic L0 base operator extensions (`sdk_ops`).
//!
//! Designed with zero IO, zero domain coupling, and zero handwritten `if` / `match`
//! branches so every module here can be upstreamed directly into AppSDK
//! `dagpipe/src/ontology/operators.rs` (`arith`, `fold`, `lut`, `parse_gate`)
//! and subsequently removed as a local transition layer.

/// Saturating, division-by-zero-safe rational scaling operators (`arith` extension).
pub mod arith {
    use pipeline_runtime::operators::{arith as base_arith, cmp, mux};

    /// Compute `(num * scale) / den` using widening `u128` math, returning `0` when `den == 0`
    /// and saturating at `u64::MAX` on overflow.
    #[inline(always)]
    pub fn safe_ratio_u64(num: u64, den: u64, scale: u64) -> u64 {
        let safe_den = u128::from(base_arith::max_u64(den, 1));
        let product = u128::from(num).saturating_mul(u128::from(scale));
        let quotient = (product / safe_den).min(u128::from(u64::MAX)) as u64;
        mux::mux2(cmp::eq(den, 0), 0, quotient)
    }

    /// Compute a clamped integer percentage in `[0..=100]`, returning `0` when `den == 0`.
    #[inline(always)]
    pub fn safe_percent_u64(num: u64, den: u64) -> u64 {
        base_arith::clamp_u64(safe_ratio_u64(num, den, 100), 0, 100)
    }

    /// Compute clamped basis points in `[0..=10_000]`, returning `0` when `den == 0`.
    #[inline(always)]
    pub fn safe_bps_u64(num: u64, den: u64) -> u64 {
        base_arith::clamp_u64(safe_ratio_u64(num, den, 10_000), 0, 10_000)
    }
}

/// Collection folding, deterministic key coalescing, and two-tier bounded selection (`fold` extension).
pub mod fold {
    use pipeline_runtime::operators::{cmp, mux};
    use std::collections::BTreeMap;

    /// Deduplicate items by key while preserving first-seen key order, folding duplicate
    /// keys deterministically with `merge_fn(existing, incoming) -> merged`.
    pub fn coalesce_by_key<T, K, KeyFn, MergeFn>(
        items: impl IntoIterator<Item = T>,
        mut key_fn: KeyFn,
        mut merge_fn: MergeFn,
    ) -> Vec<T>
    where
        K: Ord,
        KeyFn: FnMut(&T) -> K,
        MergeFn: FnMut(&T, T) -> T,
    {
        let mut index_by_key: BTreeMap<K, usize> = BTreeMap::new();
        let mut out: Vec<T> = Vec::new();
        for item in items {
            let key = key_fn(&item);
            let existing_idx = index_by_key.get(&key).copied();
            mux::mux2_lazy(
                cmp::is_some(&existing_idx),
                (
                    existing_idx,
                    key,
                    item,
                    &mut index_by_key,
                    &mut out,
                    &mut merge_fn,
                ),
                |(idx_opt, _key, incoming, _map, vec, merge)| {
                    let idx = idx_opt.unwrap_or(0);
                    let merged = merge(&vec[idx], incoming);
                    vec[idx] = merged;
                },
                |(_idx_opt, key, incoming, map, vec, _merge)| {
                    let next_idx = vec.len();
                    vec.push(incoming);
                    map.insert(key, next_idx);
                },
            );
        }
        out
    }

    /// Stable two-tier priority partition followed by bounded truncation to `limit`:
    /// primary items (`is_primary(&item) == true`) appear first in original order,
    /// followed by secondary items in original order.
    pub fn prioritize_and_take<T, PredFn>(
        items: impl IntoIterator<Item = T>,
        mut is_primary: PredFn,
        limit: usize,
    ) -> Vec<T>
    where
        PredFn: FnMut(&T) -> bool,
    {
        let (primary, secondary): (Vec<T>, Vec<T>) =
            items.into_iter().partition(|item| is_primary(item));
        primary.into_iter().chain(secondary).take(limit).collect()
    }
}

/// Wildcard PLA cell matching helpers (`lut` extension).
pub mod lut {
    use pipeline_runtime::operators::cmp;

    /// Match an optional PLA rule cell (`None` = wildcard, `Some(expected)` = exact match).
    #[inline(always)]
    pub fn cell_eq<T: PartialEq>(rule_cell: Option<T>, actual: T) -> bool {
        rule_cell.is_none_or(|expected| cmp::eq(expected, actual))
    }
}

/// Text fallback selection, single-pass UTF-8 char truncation, and pattern membership (`parse_gate` extension).
pub mod parse_gate {
    use pipeline_runtime::operators::{logic, mux};

    /// Return the first trimmed non-empty string slice from an ordered fallback chain.
    #[inline(always)]
    pub fn first_non_empty<'a>(candidates: &[Option<&'a str>]) -> Option<&'a str> {
        candidates
            .iter()
            .copied()
            .flatten()
            .map(str::trim)
            .find(|s| logic::not(s.is_empty()))
    }

    /// Return the first trimmed non-empty string slice from `candidates`, or `fallback`.
    #[inline(always)]
    pub fn first_non_empty_or<'a>(candidates: &[Option<&'a str>], fallback: &'a str) -> &'a str {
        mux::mux_opt(first_non_empty(candidates), fallback)
    }

    /// Truncate `text` at `max_chars` Unicode scalar values in a single char-boundary pass,
    /// appending `suffix` only when truncation occurred. Returns `(output, was_truncated)`.
    #[inline(always)]
    pub fn truncate_chars(text: &str, max_chars: usize, suffix: &str) -> (String, bool) {
        text.char_indices()
            .nth(max_chars)
            .map(|(byte_idx, _)| {
                let mut out = String::with_capacity(byte_idx.saturating_add(suffix.len()));
                out.push_str(&text[..byte_idx]);
                out.push_str(suffix);
                (out, true)
            })
            .unwrap_or_else(|| (text.to_string(), false))
    }

    /// Return true when `haystack` contains at least one non-empty needle from `needles`.
    #[inline(always)]
    pub fn contains_any(haystack: &str, needles: &[&str]) -> bool {
        needles
            .iter()
            .copied()
            .any(|needle| logic::and(logic::not(needle.is_empty()), haystack.contains(needle)))
    }
}
