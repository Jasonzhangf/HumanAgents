// @chip:circuit-pure
//! L0 BP1-BP4 static prefix pinning, context-pressure checkpoint rotation, and output cap chip.
//!
//! Uses `pipeline_runtime::operators::{budget, lut, arith, cmp, logic, mux}`.

use mini_config::{ContextPressureBand, CONTEXT_PRESSURE_BUCKETS};
use pipeline_runtime::operators::{
    arith::{clamp_u64, max_u64, min_u64, safe_percent_u64},
    budget::{select_tier, TierRow},
    cmp::{eq, ge, gt, le},
    logic::{and, not, or},
    lut::{range_bucket_lut, RangeBucketRow},
    mux::mux2,
};

/// Default BP1-BP4 output reserve tiers derived from context window size.
pub const DEFAULT_OUTPUT_RESERVE_TIERS: &[TierRow<u32>] = &[
    TierRow { min_metric: 0, max_metric: Some(32_000), tier: 2_048 },
    TierRow { min_metric: 32_001, max_metric: Some(128_000), tier: 4_096 },
    TierRow { min_metric: 128_001, max_metric: None, tier: 8_192 },
];

/// Cold policy governing BP1-BP4 KV-cache prefix pinning and context-pressure rotation.
#[derive(Debug, Clone, Copy)]
pub struct BudgetPolicy {
    pub pressure_buckets: &'static [RangeBucketRow<u8, ContextPressureBand>],
    pub output_reserve_tiers: &'static [TierRow<u32>],
    pub compact_threshold_percent: u8,
    pub max_output_tokens: u32,
    pub min_fitted_output_tokens: u32,
    pub safety_margin_tokens: u32,
}

pub const DEFAULT_BUDGET_POLICY: BudgetPolicy = BudgetPolicy {
    pressure_buckets: CONTEXT_PRESSURE_BUCKETS,
    output_reserve_tiers: DEFAULT_OUTPUT_RESERVE_TIERS,
    compact_threshold_percent: 80,
    max_output_tokens: 8_192,
    min_fitted_output_tokens: 1_024,
    safety_margin_tokens: 1_024,
};

/// Compact `Copy` wire for L0 context budget adjudication (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BudgetWire {
    pub context_window_tokens: u64,
    pub used_tokens: u64,
    pub requested_output_tokens: u32,
    pub prev_prefix_bytes: u32,
    pub curr_prefix_bytes: u32,
    pub dynamic_tail_only: bool,
    pub bp_prefix_pinned: bool,
    pub rotate_checkpoint: bool,
    pub usage_percent: u8,
    pub pressure_band: ContextPressureBand,
    pub fitted_output_tokens: u32,
    pub available_tokens: u64,
}

const _: () = assert!(std::mem::size_of::<BudgetWire>() <= 64);

impl BudgetWire {
    pub const fn new(
        context_window_tokens: u64,
        used_tokens: u64,
        requested_output_tokens: u32,
        prev_prefix_bytes: u32,
        curr_prefix_bytes: u32,
        dynamic_tail_only: bool,
    ) -> Self {
        Self {
            context_window_tokens,
            used_tokens,
            requested_output_tokens,
            prev_prefix_bytes,
            curr_prefix_bytes,
            dynamic_tail_only,
            bp_prefix_pinned: true,
            rotate_checkpoint: false,
            usage_percent: 0,
            pressure_band: ContextPressureBand::Normal,
            fitted_output_tokens: 0,
            available_tokens: 0,
        }
    }
}

/// Step 1: Verify BP1-BP4 static prefix pinning (monotonic immutable prefix, dynamic tail only).
pub fn budget_check_prefix_pin(mut wire: BudgetWire) -> BudgetWire {
    let first_turn = eq(wire.prev_prefix_bytes, 0);
    let prefix_stable = eq(wire.prev_prefix_bytes, wire.curr_prefix_bytes);
    let bp_ok = and(or(first_turn, prefix_stable), wire.dynamic_tail_only);
    wire.bp_prefix_pinned = bp_ok;
    wire
}

/// Step 2: Classify context window pressure and compute checkpoint rotation decision.
pub fn budget_eval_pressure(policy: &BudgetPolicy, mut wire: BudgetWire) -> Result<BudgetWire, String> {
    let pct_u64 = safe_percent_u64(wire.used_tokens, wire.context_window_tokens);
    let pct = pct_u64.min(100) as u8;
    let band = range_bucket_lut(policy.pressure_buckets, pct).map_err(str::to_string)?;
    let hits_threshold = ge(pct, policy.compact_threshold_percent);
    let band_rotates = eq(band, ContextPressureBand::RotateCheckpoint);
    wire.usage_percent = pct;
    wire.pressure_band = band;
    wire.rotate_checkpoint = or(hits_threshold, band_rotates);
    Ok(wire)
}

/// Step 3: Fit `max_tokens` output cap strictly within remaining physical context window.
pub fn budget_fit_output_cap(policy: &BudgetPolicy, mut wire: BudgetWire) -> Result<BudgetWire, String> {
    let reserve_tier = select_tier(policy.output_reserve_tiers, wire.context_window_tokens)
        .map_err(str::to_string)?;
    let remaining = wire.context_window_tokens.saturating_sub(wire.used_tokens);
    let margin = u64::from(policy.safety_margin_tokens);
    let usable = remaining.saturating_sub(margin);
    let requested = mux2(
        gt(wire.requested_output_tokens, 0),
        u64::from(wire.requested_output_tokens),
        u64::from(reserve_tier),
    );
    let ceiling = min_u64(u64::from(policy.max_output_tokens), usable);
    let min_floor = min_u64(u64::from(policy.min_fitted_output_tokens), ceiling);
    let fitted = clamp_u64(min_u64(requested, ceiling), min_floor, max_u64(ceiling, min_floor));
    let no_room = le(wire.context_window_tokens, wire.used_tokens);
    wire.available_tokens = remaining;
    wire.fitted_output_tokens = mux2(no_room, 0, fitted as u32);
    wire.rotate_checkpoint = or(wire.rotate_checkpoint, not(gt(usable, u64::from(policy.min_fitted_output_tokens))));
    Ok(wire)
}

/// Full single-call L0 context budget adjudication.
pub fn eval_context_budget(policy: &BudgetPolicy, wire: BudgetWire) -> Result<BudgetWire, String> {
    let pinned = budget_check_prefix_pin(wire);
    budget_eval_pressure(policy, pinned).and_then(|w| budget_fit_output_cap(policy, w))
}
