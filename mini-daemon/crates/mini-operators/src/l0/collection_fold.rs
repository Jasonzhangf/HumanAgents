// @chip:circuit-pure
//! L0 collection dedup, ranking, filtering, pagination, and snapshot diff chip.
//!
//! Uses `pipeline_runtime::operators::{fold, ring_dedup, arith}`.

use pipeline_runtime::operators::{
    arith::clamp_u64,
    fold::{
        coalesce_by_key, diff_keyed_snapshots, filter_rank_indices, fold_bools, paginate_slice,
        prioritize_and_take, topk_indices_by, KeyedDiffEntry, LaneFold, PageSlice,
    },
    ring_dedup::{idempotent_marker_classify, idempotent_seen_check, ring_slot_next, MarkerClass},
};

/// Cold policy controlling collection query limits and ring capacity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CollectionPolicy {
    pub default_limit: u32,
    pub max_limit: u32,
    pub dedup_ring_capacity: u32,
}

pub const DEFAULT_COLLECTION_POLICY: CollectionPolicy = CollectionPolicy {
    default_limit: 50,
    max_limit: 500,
    dedup_ring_capacity: 256,
};

/// Compact `Copy` wire for pagination & query cursor clamping (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageQueryWire {
    pub total_items: u64,
    pub requested_offset: u64,
    pub requested_limit: u32,
    pub clamped_offset: u64,
    pub clamped_limit: u32,
    pub has_more: bool,
    pub next_offset: Option<u64>,
}

const _: () = assert!(std::mem::size_of::<PageQueryWire>() <= 64);

impl PageQueryWire {
    pub const fn new(total_items: u64, requested_offset: u64, requested_limit: u32) -> Self {
        Self {
            total_items,
            requested_offset,
            requested_limit,
            clamped_offset: 0,
            clamped_limit: 0,
            has_more: false,
            next_offset: None,
        }
    }
}

/// Clamp pagination offset/limit against cold `CollectionPolicy`.
pub fn fold_clamp_page(policy: &CollectionPolicy, mut wire: PageQueryWire) -> PageQueryWire {
    let raw_limit = u64::from(wire.requested_limit);
    let fallback_limit = u64::from(policy.default_limit.max(1));
    let effective = pipeline_runtime::operators::mux::mux2(
        raw_limit == 0,
        fallback_limit,
        raw_limit,
    );
    let limit = clamp_u64(effective, 1, u64::from(policy.max_limit.max(1)));
    let offset = wire.requested_offset.min(wire.total_items);
    let end = offset.saturating_add(limit).min(wire.total_items);
    let has_more = end < wire.total_items;
    wire.clamped_offset = offset;
    wire.clamped_limit = limit as u32;
    wire.has_more = has_more;
    wire.next_offset = has_more.then_some(end);
    wire
}

/// Slice a collection deterministically with clamped policy limits.
pub fn fold_paginate<'a, T>(
    policy: &CollectionPolicy,
    items: &'a [T],
    offset: usize,
    limit: usize,
) -> PageSlice<'a, T> {
    let clamped = fold_clamp_page(
        policy,
        PageQueryWire::new(items.len() as u64, offset as u64, limit as u32),
    );
    paginate_slice(items, clamped.clamped_offset as usize, clamped.clamped_limit as usize)
}

/// Deduplicate items by key keeping first-seen order and merging duplicates.
pub fn fold_dedup_by_key<T, K, KeyFn, MergeFn>(
    items: impl IntoIterator<Item = T>,
    key_fn: KeyFn,
    merge_fn: MergeFn,
) -> Vec<T>
where
    K: Ord,
    KeyFn: FnMut(&T) -> K,
    MergeFn: FnMut(&T, T) -> T,
{
    coalesce_by_key(items, key_fn, merge_fn)
}

/// Filter indices by predicate and stably sort ascending by key.
pub fn fold_filter_and_rank<T, P, K, F>(items: &[T], keep: P, key: F) -> Vec<usize>
where
    P: FnMut(&T) -> bool,
    K: Ord,
    F: FnMut(&T) -> K,
{
    filter_rank_indices(items, keep, key)
}

/// Select Top-K descending indices ignoring non-finite scores.
pub fn fold_topk_indices<T, F>(items: &[T], k: usize, score: F) -> Vec<usize>
where
    F: Fn(&T) -> f64,
{
    topk_indices_by(items, k, score)
}

/// Two-tier stable partition (primary items first) capped at `limit`.
pub fn fold_prioritize_take<T, PredFn>(
    items: impl IntoIterator<Item = T>,
    is_primary: PredFn,
    limit: usize,
) -> Vec<T>
where
    PredFn: FnMut(&T) -> bool,
{
    prioritize_and_take(items, is_primary, limit)
}

/// Compute sorted Added/Modified/Removed diff across two keyed snapshots.
pub fn fold_diff_snapshots<K: Clone + Ord, V: PartialEq>(
    before: &[(K, V)],
    after: &[(K, V)],
) -> Vec<KeyedDiffEntry<K>> {
    diff_keyed_snapshots(before, after)
}

/// Reduce boolean wires (`CountTrue`, `AnyTrue`, `AllTrue`, etc.).
pub fn fold_reduce_bools(wires: &[bool], op: LaneFold) -> u32 {
    fold_bools(wires, op)
}

/// Check idempotent duplicate marker inside a ring slice.
pub fn fold_ring_seen<T: PartialEq>(ring: &[Option<T>], candidate: &T) -> bool {
    idempotent_seen_check(ring, candidate)
}

/// Advance ring cursor modulo capacity.
pub fn fold_ring_next(cursor: usize, capacity: usize) -> usize {
    ring_slot_next(cursor, capacity)
}

/// Classify a content marker against echo/duplicate history.
pub fn fold_classify_marker(
    content: &str,
    last_applied_from_hub: Option<&str>,
    last_synced: Option<&str>,
) -> MarkerClass {
    idempotent_marker_classify(content, last_applied_from_hub, last_synced)
}
