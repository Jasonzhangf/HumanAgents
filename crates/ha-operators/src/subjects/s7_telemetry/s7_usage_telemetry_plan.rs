// @chip:circuit-pure
//! S7 Multi-Dimensional Usage Telemetry & Prompt-Cache Anomaly Planner
//! (`S7_USAGE_TELEMETRY_AGGREGATION`):
//! pure, zero-IO, zero-wall-clock `#[appsdk_chip_compiler::compile_chips(typed)]`
//! `CompositeChip` circuit and cold policy table separating usage bucket aggregation,
//! 14-day baseline cache anomaly detection, and root-cause drop attribution from
//! `crates/ha-operators/src/subjects/s7_telemetry/stats_op.rs`.
//!
//! Compiled `Effect::Pure` circuit:
//! - `S7UsageTelemetryAggregation`:
//!   `FoldDimensionalUsageBuckets -> DetectCacheBaselineAndBucketAnomalies -> AttributeCacheDropRootCauses`

use crate::stats_op::{
    agent_category_label, evaluate_cache_drop_cause_row, work_role_label, CacheAnomalyItem,
    CacheAnomalyReport, CacheDropAttribution, CacheDropStepFacts, CategoryStatsRow,
    KnownCachePattern, MetricTotals, ModelStatsRow, ProjectAgentRoleRow, ProjectStatsRow,
    ProviderKeyModelStatsRow, StatsFilter, TaskUsageMeta, TaskUsageStatsRow, TimeBucketPoint,
    UsageLedgerRecord, UsageStatsReport, CACHE_DROP_CAUSE_SPEC_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use chrono::{DateTime, FixedOffset, Utc};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::{cmp, logic, mux, timer};
use std::collections::{BTreeMap, BTreeSet};

/// Cold tunable policy parameters for usage aggregation & cache anomaly detection (replaceable in tests).
/// Percentages / percentage-point thresholds are stored in tenths (`120 == 12.0%`) for exact `Eq`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsageTelemetryPolicyTable {
    pub cache_baseline_days: u32,
    pub min_cur_calls_drop: u64,
    pub min_cur_input_drop: u64,
    pub min_base_calls_drop: u64,
    pub min_base_input_drop: u64,
    pub min_base_hit_rate_tenths: u32,
    pub drop_warn_tenths: u32,
    pub drop_crit_tenths: u32,
    pub min_cur_calls_low: u64,
    pub min_cur_input_low: u64,
    pub min_avg_input_for_low: u64,
    pub sustained_low_warn_tenths: u32,
    pub sustained_low_crit_tenths: u32,
    pub sustained_low_target_tenths: u32,
    pub min_bucket_calls: u64,
    pub min_bucket_input: u64,
    pub bucket_drop_warn_tenths: u32,
    pub bucket_drop_crit_tenths: u32,
    pub no_cache_auto_suppress_calls: u64,
    pub no_cache_auto_suppress_input: u64,
    pub idle_ttl_expiry_ms: i64,
    pub attribution_min_uncached_tokens: u64,
    pub attribution_max_top_causes: usize,
}

// Policy defaults for UsageTelemetryPolicy (single constant struct; not a row table).
pub const DEFAULT_USAGE_TELEMETRY_POLICY_TABLE: UsageTelemetryPolicyTable =
    UsageTelemetryPolicyTable {
        cache_baseline_days: 14,
        min_cur_calls_drop: 15,
        min_cur_input_drop: 100_000,
        min_base_calls_drop: 20,
        min_base_input_drop: 200_000,
        min_base_hit_rate_tenths: 400,
        drop_warn_tenths: 120,
        drop_crit_tenths: 250,
        min_cur_calls_low: 20,
        min_cur_input_low: 200_000,
        min_avg_input_for_low: 4_000,
        sustained_low_warn_tenths: 450,
        sustained_low_crit_tenths: 250,
        sustained_low_target_tenths: 750,
        min_bucket_calls: 15,
        min_bucket_input: 200_000,
        bucket_drop_warn_tenths: 200,
        bucket_drop_crit_tenths: 300,
        no_cache_auto_suppress_calls: 50,
        no_cache_auto_suppress_input: 500_000,
        idle_ttl_expiry_ms: 300_000,
        attribution_min_uncached_tokens: 2_000,
        attribution_max_top_causes: 3,
    };

#[inline]
fn tenths_to_pct(tenths: u32) -> f64 {
    f64::from(tenths) / 10.0
}

#[derive(Default)]
struct Accum {
    calls: u64,
    success_calls: u64,
    error_calls: u64,
    input_tokens: u64,
    output_tokens: u64,
    cached_input_tokens: u64,
    total_tokens: u64,
    total_latency_ms: u64,
}

impl Accum {
    fn add(&mut self, r: &UsageLedgerRecord) {
        self.calls += 1;
        self.success_calls += u64::from(r.ok);
        self.error_calls += u64::from(logic::not(r.ok));
        self.input_tokens += r.input_tokens;
        self.output_tokens += r.output_tokens;
        self.cached_input_tokens += r.cached_input_tokens;
        let eff_total = mux::mux2(
            r.total_tokens > 0,
            r.total_tokens,
            r.input_tokens + r.output_tokens,
        );
        self.total_tokens += eff_total;
        self.total_latency_ms += r.latency_ms;
    }

    fn finalize(&self, grand_total_tokens: u64) -> MetricTotals {
        let round1 = |v: f64| (v * 10.0).round() / 10.0;
        let calls_den = self.calls.max(1);
        let input_den = self.input_tokens.max(1);
        let grand_den = grand_total_tokens.max(1);
        let error_rate = mux::mux2(
            self.calls > 0,
            round1((self.error_calls as f64 / calls_den as f64) * 100.0),
            0.0,
        );
        let avg_tokens_per_call =
            mux::mux2(self.calls > 0, self.total_tokens / calls_den, 0);
        let cache_hit_rate = mux::mux2(
            self.input_tokens > 0,
            round1(((self.cached_input_tokens as f64 / input_den as f64) * 100.0).min(100.0)),
            0.0,
        );
        let avg_latency_ms =
            mux::mux2(self.calls > 0, self.total_latency_ms / calls_den, 0);
        let share_percent = mux::mux2(
            grand_total_tokens > 0,
            round1((self.total_tokens as f64 / grand_den as f64) * 100.0),
            0.0,
        );
        MetricTotals {
            calls: self.calls,
            success_calls: self.success_calls,
            error_calls: self.error_calls,
            error_rate,
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            cached_input_tokens: self.cached_input_tokens,
            total_tokens: self.total_tokens,
            avg_tokens_per_call,
            cache_hit_rate,
            total_latency_ms: self.total_latency_ms,
            avg_latency_ms,
            share_percent,
        }
    }
}

#[derive(Default, Clone, Copy)]
struct CacheAcc {
    calls: u64,
    input_tokens: u64,
    cached_input_tokens: u64,
}

impl CacheAcc {
    fn add(&mut self, r: &UsageLedgerRecord) {
        self.calls += 1;
        self.input_tokens += r.input_tokens;
        self.cached_input_tokens += r.cached_input_tokens;
    }

    fn hit_rate(&self) -> f64 {
        let den = self.input_tokens.max(1);
        let raw = ((self.cached_input_tokens as f64 / den as f64) * 100.0).min(100.0);
        mux::mux2(
            self.input_tokens == 0,
            0.0,
            (raw * 10.0).round() / 10.0,
        )
    }

    fn avg_input(&self) -> u64 {
        mux::mux2(self.calls == 0, 0, self.input_tokens / self.calls.max(1))
    }
}

fn bucket_start_and_label_pure(
    ts_ms: i64,
    hourly: bool,
    tz_offset_secs: i32,
) -> Result<(i64, String), String> {
    let bucket_ms = mux::mux2(hourly, 3_600_000u64, 86_400_000u64);
    let offset_ms = i64::from(tz_offset_secs) * 1000;
    let start = timer::bucket_start_ms(ts_ms, bucket_ms, offset_ms).map_err(str::to_string)?;
    let offset = FixedOffset::east_opt(tz_offset_secs)
        .unwrap_or_else(|| FixedOffset::east_opt(8 * 3600).expect("UTC+8"));
    let dt = DateTime::<Utc>::from_timestamp_millis(start)
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
        .with_timezone(&offset);
    let label = mux::mux2_owned(
        hourly,
        dt.format("%m-%d %H:00").to_string(),
        dt.format("%Y-%m-%d").to_string(),
    );
    Ok((start, label))
}

fn format_compact_tokens(tokens: u64) -> String {
    mux::mux2_owned(
        tokens >= 1_000_000,
        format!("{:.1}M", tokens as f64 / 1_000_000.0),
        mux::mux2_owned(
            tokens >= 1_000,
            format!("{:.1}K", tokens as f64 / 1_000.0),
            tokens.to_string(),
        ),
    )
}

fn match_known_pattern<'a>(
    known_patterns: &'a [KnownCachePattern],
    scope: &str,
    target_key: &str,
) -> Option<&'a KnownCachePattern> {
    known_patterns.iter().find(|p| {
        (p.scope == scope || p.scope == "*") && (p.target_key == target_key || p.target_key == "*")
    })
}

fn dimensional_value_matches(want: &Option<String>, actual: &str) -> bool {
    want.as_deref()
        .is_none_or(|expected| expected.is_empty() || actual == expected)
}

pub fn matches_dimensional_filters_pure(r: &UsageLedgerRecord, filter: &StatsFilter) -> bool {
    logic::and4(
        dimensional_value_matches(&filter.provider_id, &r.provider_id),
        dimensional_value_matches(&filter.model, &r.model),
        dimensional_value_matches(&filter.project_id, &r.project_id),
        dimensional_value_matches(&filter.agent_category, &r.agent_category),
    ) && dimensional_value_matches(&filter.work_role, &r.work_role)
}

fn hit_rate_pct(r: &UsageLedgerRecord) -> f64 {
    let den = r.input_tokens.max(1);
    mux::mux2(
        r.input_tokens == 0,
        0.0,
        ((r.cached_input_tokens as f64 / den as f64) * 100.0).min(100.0),
    )
}

/// Pure table-driven root-cause classifier (`CACHE_DROP_CAUSE_SPEC_TABLE`) parameterized by
/// `&UsageTelemetryPolicyTable`.
pub fn attribute_cache_drop_causes_with_policy(
    policy: &UsageTelemetryPolicyTable,
    records: &[&UsageLedgerRecord],
) -> Vec<CacheDropAttribution> {
    mux::mux2_lazy(
        records.is_empty(),
        (),
        |_| Vec::new(),
        |_| attribute_cache_drop_causes_nonempty(policy, records),
    )
}

fn attribute_cache_drop_causes_nonempty(
    policy: &UsageTelemetryPolicyTable,
    records: &[&UsageLedgerRecord],
) -> Vec<CacheDropAttribution> {
    let mut by_task: BTreeMap<String, Vec<&UsageLedgerRecord>> = BTreeMap::new();
    for (idx, r) in records.iter().enumerate() {
        let key = r
            .task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("__unscoped_{idx}"));
        by_task.entry(key).or_default().push(*r);
    }

    #[derive(Default)]
    struct CauseAcc {
        uncached_tokens: u64,
        occurrences: u64,
        task_uncached: BTreeMap<String, u64>,
    }

    let mut buckets: BTreeMap<&'static str, CauseAcc> = BTreeMap::new();
    let mut total_attributed_uncached: u64 = 0;

    for (task_key, mut seq) in by_task {
        seq.sort_by_key(|r| r.ts_ms);
        let is_real_task = !task_key.starts_with("__unscoped_");
        let mut had_high_hit_recently = false;

        for i in 0..seq.len() {
            let cur = seq[i];
            let uncached = cur.input_tokens.saturating_sub(cur.cached_input_tokens);
            let cur_rate = hit_rate_pct(cur);
            let prev = i.checked_sub(1).map(|prev_idx| seq[prev_idx]);
            let reset_recent = prev.is_some_and(|prev| {
                let dt_ms = cur.ts_ms.saturating_sub(prev.ts_ms);
                let is_compaction = prev.input_tokens >= 20_000
                    && cur.input_tokens.saturating_mul(100)
                        < prev.input_tokens.saturating_mul(70);
                logic::or4(
                    cur.provider_id != prev.provider_id,
                    cur.model != prev.model,
                    is_compaction,
                    dt_ms >= policy.idle_ttl_expiry_ms,
                )
            });
            had_high_hit_recently = logic::or(
                logic::and(logic::not(reset_recent), had_high_hit_recently),
                cur_rate >= 55.0,
            );
            let skip = logic::or(
                uncached < policy.attribution_min_uncached_tokens,
                cur_rate >= 80.0,
            );
            logic::not(skip).then(|| {
                let facts = mux::mux2_lazy(
                    prev.is_none(),
                    prev,
                    |_| CacheDropStepFacts {
                        is_first_step: true,
                        provider_or_model_changed: false,
                        is_compaction: false,
                        is_idle_ttl_expiry: false,
                        is_route_bounce: false,
                        is_prefix_floor_stuck: false,
                    },
                    |prev| {
                        let prev = prev.expect("checked previous record");
                        let prev_rate = hit_rate_pct(prev);
                        let dt_ms = cur.ts_ms.saturating_sub(prev.ts_ms);
                        let next_rate = seq.get(i + 1).map(|n| hit_rate_pct(n));
                        let is_compaction = prev.input_tokens >= 20_000
                            && cur.input_tokens.saturating_mul(100)
                                < prev.input_tokens.saturating_mul(70);
                        let route_bounce_first = logic::and4(
                            cur.input_tokens >= prev.input_tokens,
                            prev_rate >= 55.0,
                            cur_rate + 35.0 <= prev_rate,
                            logic::or(
                                next_rate.is_some_and(|nr| nr >= 55.0),
                                dt_ms <= 120_000 && cur_rate <= 15.0 && prev_rate >= 70.0,
                            ),
                        );
                        let route_bounce_second = logic::and4(
                            had_high_hit_recently,
                            dt_ms < policy.idle_ttl_expiry_ms,
                            cur.input_tokens >= prev.input_tokens,
                            cur.cached_input_tokens == 0 && prev_rate <= 15.0,
                        );
                        CacheDropStepFacts {
                            is_first_step: false,
                            provider_or_model_changed: cur.provider_id != prev.provider_id
                                || cur.model != prev.model,
                            is_compaction,
                            is_idle_ttl_expiry: dt_ms >= policy.idle_ttl_expiry_ms
                                && prev_rate >= 55.0
                                && cur_rate + 25.0 <= prev_rate,
                            is_route_bounce: logic::or(
                                route_bounce_first,
                                route_bounce_second,
                            ),
                            is_prefix_floor_stuck: cur.input_tokens > prev.input_tokens
                                && cur.cached_input_tokens > 0
                                && cur.cached_input_tokens.abs_diff(prev.cached_input_tokens) <= 256,
                        }
                    },
                );
                let code = evaluate_cache_drop_cause_row(facts).code;

                let acc = buckets.entry(code).or_default();
                acc.uncached_tokens = acc.uncached_tokens.saturating_add(uncached);
                acc.occurrences = acc.occurrences.saturating_add(1);
                is_real_task.then(|| {
                    *acc.task_uncached.entry(task_key.clone()).or_insert(0) += uncached;
                });
                total_attributed_uncached =
                    total_attributed_uncached.saturating_add(uncached);
            });
        }
    }

    logic::not(total_attributed_uncached == 0)
        .then(|| -> Vec<CacheDropAttribution> {
            let meta_for = |code: &str| -> (&'static str, &'static str) {
                appsdk_table_engine::find_rule(CACHE_DROP_CAUSE_SPEC_TABLE, |r| r.code == code)
                    .expect("CACHE_DROP_CAUSE_SPEC_TABLE must have unique codes")
                    .map(|r| (r.label, r.detail))
                    .unwrap_or((
                        "新增上下文 / 其他前缀未命中",
                        "单步新增大块文件读取或未归类的上游缓存淘汰",
                    ))
            };

            let mut out: Vec<CacheDropAttribution> = buckets
                .into_iter()
                .filter_map(|(code, acc)| {
                    let share =
                        (((acc.uncached_tokens as f64 / total_attributed_uncached as f64) * 100.0)
                            * 10.0)
                            .round()
                            / 10.0;
                    logic::and(share >= 5.0, acc.occurrences > 0).then(|| {
                        let mut tasks: Vec<(String, u64)> = acc.task_uncached.into_iter().collect();
                        tasks.sort_by(|a, b| b.1.cmp(&a.1));
                        let sample_task_ids: Vec<String> =
                            tasks.into_iter().take(3).map(|(t, _)| t).collect();
                        let (label, detail) = meta_for(code);
                        CacheDropAttribution {
                            code: code.to_string(),
                            label: label.to_string(),
                            uncached_tokens: acc.uncached_tokens,
                            share_percent: share,
                            occurrences: acc.occurrences,
                            sample_task_ids,
                            detail: detail.to_string(),
                        }
                    })
                })
                .collect();

            out.sort_by(|a, b| b.uncached_tokens.cmp(&a.uncached_tokens));
            out.truncate(policy.attribution_max_top_causes);
            out
        })
        .unwrap_or_default()
}

fn emit_cache_anomaly(
    item: CacheAnomalyItem,
    is_suppressed: bool,
    active: &mut Vec<CacheAnomalyItem>,
    suppressed: &mut Vec<CacheAnomalyItem>,
) {
    mux::mux2_lazy(
        is_suppressed,
        (item, active, suppressed),
        |(item, _, suppressed)| suppressed.push(item),
        |(item, active, _)| active.push(item),
    );
}

fn detect_unattributed_cache_anomalies(
    policy: &UsageTelemetryPolicyTable,
    records: &[UsageLedgerRecord],
    filter: &StatsFilter,
    project_names: &BTreeMap<String, String>,
    time_series: &[TimeBucketPoint],
    known_patterns: &[KnownCachePattern],
) -> (Vec<CacheAnomalyItem>, Vec<CacheAnomalyItem>, Vec<usize>) {
    let baseline_window_ms = i64::from(policy.cache_baseline_days) * 86_400_000;
    let baseline_start_ms = filter.start_ms.saturating_sub(baseline_window_ms);

    let mut cur_global = CacheAcc::default();
    let mut base_global = CacheAcc::default();
    let mut cur_pm = BTreeMap::<(String, String), CacheAcc>::new();
    let mut base_pm = BTreeMap::<(String, String), CacheAcc>::new();
    let mut cur_proj = BTreeMap::<String, CacheAcc>::new();
    let mut base_proj = BTreeMap::<String, CacheAcc>::new();
    let mut cur_role = BTreeMap::<(String, String), CacheAcc>::new();
    let mut base_role = BTreeMap::<(String, String), CacheAcc>::new();
    let mut cur_indices = Vec::<usize>::new();

    for (idx, r) in records.iter().enumerate() {
        let usable = logic::and3(
            r.ok,
            r.input_tokens > 0,
            matches_dimensional_filters_pure(r, filter),
        );
        usable.then(|| {
            let pm_key = (r.provider_id.clone(), r.model.clone());
            let role_key = (r.agent_category.clone(), r.work_role.clone());
            let in_current = cmp::in_range_incl(r.ts_ms, filter.start_ms, filter.end_ms);
            in_current.then(|| {
                cur_indices.push(idx);
                cur_global.add(r);
                cur_pm.entry(pm_key.clone()).or_default().add(r);
                cur_proj.entry(r.project_id.clone()).or_default().add(r);
                cur_role.entry(role_key.clone()).or_default().add(r);
            });
            logic::and(
                logic::not(in_current),
                cmp::in_range_half_open(r.ts_ms, baseline_start_ms, filter.start_ms),
            )
            .then(|| {
                base_global.add(r);
                base_pm.entry(pm_key).or_default().add(r);
                base_proj.entry(r.project_id.clone()).or_default().add(r);
                base_role.entry(role_key).or_default().add(r);
            });
        });
    }

    let mut active_alerts = Vec::<CacheAnomalyItem>::new();
    let mut suppressed_items = Vec::<CacheAnomalyItem>::new();

    let min_base_hit_rate = tenths_to_pct(policy.min_base_hit_rate_tenths);
    let drop_warn_points = tenths_to_pct(policy.drop_warn_tenths);
    let drop_crit_points = tenths_to_pct(policy.drop_crit_tenths);
    let sustained_low_warn = tenths_to_pct(policy.sustained_low_warn_tenths);
    let sustained_low_crit = tenths_to_pct(policy.sustained_low_crit_tenths);
    let sustained_low_target = tenths_to_pct(policy.sustained_low_target_tenths);
    let bucket_drop_warn = tenths_to_pct(policy.bucket_drop_warn_tenths);
    let bucket_drop_crit = tenths_to_pct(policy.bucket_drop_crit_tenths);

    let mut push_item = |mut item: CacheAnomalyItem, auto_known_reason: Option<&str>| {
        let pat = match_known_pattern(known_patterns, &item.scope, &item.target_key);
        let known_reason = pat
            .map(|p| p.reason.clone())
            .or_else(|| auto_known_reason.map(ToString::to_string));
        item.known_pattern_id = pat.map(|p| p.id.clone());
        item.known_pattern_reason = known_reason;
        let is_suppressed = item.known_pattern_reason.is_some();
        emit_cache_anomaly(
            item,
            is_suppressed,
            &mut active_alerts,
            &mut suppressed_items,
        );
    };

    let mut evaluate_group = |scope: &str,
                              target_key: String,
                              target_label: String,
                              cur: CacheAcc,
                              base: CacheAcc,
                              check_no_cache_reporting: bool| {
        let auto_no_cache = logic::and4(
            check_no_cache_reporting,
            cur.cached_input_tokens == 0,
            base.cached_input_tokens == 0,
            cur.calls + base.calls >= policy.no_cache_auto_suppress_calls,
        ) && cur.input_tokens + base.input_tokens >= policy.no_cache_auto_suppress_input;
        let auto_reason = auto_no_cache
            .then_some("该 Provider/Model 历史未上报缓存命中字段，已自动归类为已知规律");

        let cur_rate = cur.hit_rate();
        let base_rate = base.hit_rate();
        let drop_eligible = logic::and(
            logic::and4(
                cur.calls >= policy.min_cur_calls_drop,
                cur.input_tokens >= policy.min_cur_input_drop,
                base.calls >= policy.min_base_calls_drop,
                base.input_tokens >= policy.min_base_input_drop,
            ),
            base_rate >= min_base_hit_rate,
        );
        let drop = ((base_rate - cur_rate) * 10.0).round() / 10.0;
        let flagged_drop = logic::and(drop_eligible, drop >= drop_warn_points);
        flagged_drop.then(|| {
            let severity = mux::mux2(drop >= drop_crit_points, "critical", "warning");
            let extra_uncached =
                ((cur.input_tokens as f64) * (drop / 100.0)).round().max(0.0) as u64;
            let summary = format!(
                "{target_label} 缓存命中率较近{}天历史基线异常下降 {drop:.1} 个百分点（{base_rate:.1}% -> {cur_rate:.1}%），{} 次调用额外未命中约 {} Token",
                policy.cache_baseline_days,
                cur.calls,
                format_compact_tokens(extra_uncached)
            );
            push_item(
                CacheAnomalyItem {
                    id: format!("historical_drop:{scope}:{target_key}"),
                    kind: "historical_drop".to_string(),
                    severity: severity.to_string(),
                    scope: scope.to_string(),
                    target_key: target_key.clone(),
                    target_label: target_label.clone(),
                    current_hit_rate: cur_rate,
                    baseline_hit_rate: Some(base_rate),
                    drop_points: Some(drop),
                    calls: cur.calls,
                    input_tokens: cur.input_tokens,
                    extra_uncached_tokens: extra_uncached,
                    summary,
                    attributions: Vec::new(),
                    known_pattern_id: None,
                    known_pattern_reason: None,
                },
                auto_reason,
            );
        });

        let sustained_low = logic::and(
            logic::and4(
                logic::not(flagged_drop),
                cur.calls >= policy.min_cur_calls_low,
                cur.input_tokens >= policy.min_cur_input_low,
                cur.avg_input() >= policy.min_avg_input_for_low,
            ),
            cur_rate < sustained_low_warn,
        );
        sustained_low.then(|| {
            let severity = mux::mux2(cur_rate < sustained_low_crit, "critical", "warning");
            let target_ref = mux::mux2(
                base.calls >= policy.min_base_calls_drop && base_rate >= sustained_low_warn,
                base_rate,
                sustained_low_target,
            );
            let gap = ((target_ref - cur_rate).max(0.0) * 10.0).round() / 10.0;
            let extra_uncached =
                ((cur.input_tokens as f64) * (gap / 100.0)).round().max(0.0) as u64;
            let summary = format!(
                "{target_label} 缓存命中率持续偏低（当前 {cur_rate:.1}%，平均单次输入 {} Token，{} 次调用），低于常规目标约 {gap:.1} 个百分点",
                format_compact_tokens(cur.avg_input()),
                cur.calls
            );
            push_item(
                CacheAnomalyItem {
                    id: format!("sustained_low:{scope}:{target_key}"),
                    kind: "sustained_low".to_string(),
                    severity: severity.to_string(),
                    scope: scope.to_string(),
                    target_key,
                    target_label,
                    current_hit_rate: cur_rate,
                    baseline_hit_rate: (base.calls >= policy.min_base_calls_drop)
                        .then_some(base_rate),
                    drop_points: None,
                    calls: cur.calls,
                    input_tokens: cur.input_tokens,
                    extra_uncached_tokens: extra_uncached,
                    summary,
                    attributions: Vec::new(),
                    known_pattern_id: None,
                    known_pattern_reason: None,
                },
                auto_reason,
            );
        });
    };

    evaluate_group(
        "global",
        "global".to_string(),
        "全局总缓存".to_string(),
        cur_global,
        base_global,
        false,
    );
    for ((pid, model), cur) in &cur_pm {
        let base = base_pm
            .get(&(pid.clone(), model.clone()))
            .copied()
            .unwrap_or_default();
        evaluate_group(
            "provider_model",
            format!("{pid}::{model}"),
            format!("{pid} / {model}"),
            *cur,
            base,
            true,
        );
    }
    for (proj_id, cur) in &cur_proj {
        let base = base_proj.get(proj_id).copied().unwrap_or_default();
        let label = project_names
            .get(proj_id)
            .cloned()
            .unwrap_or_else(|| {
                mux::mux2_owned(
                    proj_id.is_empty(),
                    "未归属项目".to_string(),
                    proj_id.clone(),
                )
            });
        evaluate_group(
            "project",
            proj_id.clone(),
            format!("项目 {label}"),
            *cur,
            base,
            false,
        );
    }
    for ((cat, role), cur) in &cur_role {
        let base = base_role
            .get(&(cat.clone(), role.clone()))
            .copied()
            .unwrap_or_default();
        let label = format!("{} / {}", agent_category_label(cat), work_role_label(role));
        evaluate_group(
            "agent_role",
            format!("{cat}::{role}"),
            label,
            *cur,
            base,
            false,
        );
    }

    let mut bucket_rates: Vec<f64> = time_series
        .iter()
        .filter(|b| b.calls >= policy.min_bucket_calls && b.input_tokens >= policy.min_bucket_input)
        .map(|b| {
            let r = ((b.cached_input_tokens as f64 / b.input_tokens.max(1) as f64) * 100.0)
                .min(100.0);
            (r * 10.0).round() / 10.0
        })
        .collect();
    let base_ref = logic::and4(
        base_global.calls >= policy.min_base_calls_drop,
        base_global.input_tokens >= policy.min_base_input_drop,
        base_global.hit_rate() >= min_base_hit_rate,
        true,
    );
    let ref_bucket_rate = mux::mux2_lazy(
        base_ref,
        (),
        |_| Some(base_global.hit_rate()),
        |_| {
            mux::mux2_lazy(
                bucket_rates.len() >= 3,
                &mut bucket_rates,
                |rates| {
                    rates.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                    let med = rates[rates.len() / 2];
                    (med >= min_base_hit_rate).then_some(med)
                },
                |_| None,
            )
        },
    );

    ref_bucket_rate.map(|ref_rate| {
        for b in time_series {
            let eligible =
                b.calls >= policy.min_bucket_calls && b.input_tokens >= policy.min_bucket_input;
            eligible.then(|| {
                let b_rate = (((b.cached_input_tokens as f64 / b.input_tokens.max(1) as f64)
                    * 100.0)
                    .min(100.0)
                    * 10.0)
                    .round()
                    / 10.0;
                let drop = ((ref_rate - b_rate) * 10.0).round() / 10.0;
                (drop >= bucket_drop_warn).then(|| {
                    let severity = mux::mux2(drop >= bucket_drop_crit, "critical", "warning");
                    let extra_uncached =
                        ((b.input_tokens as f64) * (drop / 100.0)).round().max(0.0) as u64;
                    let summary = format!(
                        "时段 {} 缓存命中率骤降 {drop:.1} 个百分点（基线 {ref_rate:.1}% -> {b_rate:.1}%），{} 次调用额外未命中约 {} Token",
                        b.label,
                        b.calls,
                        format_compact_tokens(extra_uncached)
                    );
                    push_item(
                        CacheAnomalyItem {
                            id: format!("bucket_drop:time_bucket:{}", b.label),
                            kind: "bucket_drop".to_string(),
                            severity: severity.to_string(),
                            scope: "time_bucket".to_string(),
                            target_key: b.label.clone(),
                            target_label: format!("时段 {}", b.label),
                            current_hit_rate: b_rate,
                            baseline_hit_rate: Some(ref_rate),
                            drop_points: Some(drop),
                            calls: b.calls,
                            input_tokens: b.input_tokens,
                            extra_uncached_tokens: extra_uncached,
                            summary,
                            attributions: Vec::new(),
                            known_pattern_id: None,
                            known_pattern_reason: None,
                        },
                        None,
                    );
                });
            });
        }
    });

    (active_alerts, suppressed_items, cur_indices)
}

fn populate_and_sort_cache_anomalies(
    policy: &UsageTelemetryPolicyTable,
    records: &[UsageLedgerRecord],
    cur_indices: &[usize],
    filter: &StatsFilter,
    time_series: &[TimeBucketPoint],
    known_patterns: &[KnownCachePattern],
    bundle: &mut UnattributedAnomalyBundle,
) -> CacheAnomalyReport {
    let bucket_ranges: BTreeMap<&str, (i64, i64)> = time_series
        .iter()
        .enumerate()
        .map(|(idx, b)| {
            let end_ms = time_series
                .get(idx + 1)
                .map(|n| n.bucket_start_ms)
                .unwrap_or(filter.end_ms.saturating_add(1));
            (b.label.as_str(), (b.bucket_start_ms, end_ms))
        })
        .collect();

    const CACHE_ALERT_SCOPE_MATCH_TABLE: &[(
        &str,
        fn(&UsageLedgerRecord, &str, Option<(i64, i64)>) -> bool,
    )] = &[
        ("global", |_, _, _| true),
        ("provider_model", |r, key, _| {
            let (pid, model) = key.split_once("::").unwrap_or(("", ""));
            r.provider_id == pid && r.model == model
        }),
        ("project", |r, key, _| r.project_id == key),
        ("agent_role", |r, key, _| {
            let (cat, role) = key.split_once("::").unwrap_or(("", ""));
            r.agent_category == cat && r.work_role == role
        }),
        ("time_bucket", |r, _, range_opt| {
            range_opt.is_some_and(|(bs, be)| r.ts_ms >= bs && r.ts_ms < be)
        }),
    ];

    for item in bundle.active_alerts.iter_mut() {
        let range_opt = bucket_ranges.get(item.target_key.as_str()).copied();
        let matched: Vec<&UsageLedgerRecord> = appsdk_table_engine::find_rule(
            CACHE_ALERT_SCOPE_MATCH_TABLE,
            |(scope, _)| *scope == item.scope.as_str(),
        )
        .expect("CACHE_ALERT_SCOPE_MATCH_TABLE must have unique scopes")
        .map(|(_, pred)| {
            cur_indices
                .iter()
                .map(|&idx| &records[idx])
                .filter(|r| pred(r, &item.target_key, range_opt))
                .collect()
        })
        .unwrap_or_default();
        item.attributions = attribute_cache_drop_causes_with_policy(policy, &matched);
    }

    let sort_items = |items: &mut Vec<CacheAnomalyItem>| {
        items.sort_by(|a, b| {
            let sev_rank = |s: &str| -> u8 { mux::mux2(s == "critical", 0, 1) };
            sev_rank(&a.severity)
                .cmp(&sev_rank(&b.severity))
                .then_with(|| b.extra_uncached_tokens.cmp(&a.extra_uncached_tokens))
        });
    };
    sort_items(&mut bundle.active_alerts);
    sort_items(&mut bundle.suppressed_items);

    let critical_count = bundle
        .active_alerts
        .iter()
        .filter(|a| a.severity == "critical")
        .count();
    let warning_count = bundle
        .active_alerts
        .iter()
        .filter(|a| a.severity == "warning")
        .count();
    let status = mux::mux2_owned(
        critical_count > 0,
        "critical".to_string(),
        mux::mux2_owned(
            warning_count > 0,
            "warning".to_string(),
            "healthy".to_string(),
        ),
    );

    CacheAnomalyReport {
        status,
        warning_count,
        critical_count,
        suppressed_count: bundle.suppressed_items.len(),
        baseline_days: policy.cache_baseline_days,
        active_alerts: std::mem::take(&mut bundle.active_alerts),
        suppressed_items: std::mem::take(&mut bundle.suppressed_items),
        known_patterns: known_patterns.to_vec(),
    }
}

// ---------------------------------------------------------------------------
// Circuit: S7UsageTelemetryAggregation
//   FoldDimensionalUsageBuckets
//     -> DetectCacheBaselineAndBucketAnomalies
//     -> AttributeCacheDropRootCauses
// ---------------------------------------------------------------------------

/// Compact hot-port request for `S7UsageTelemetryAggregation` (`16B <= 64B`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsageTelemetryPlanRequest {
    pub hourly_buckets: bool,
    pub tz_offset_secs: i32,
    pub now_ms: i64,
}

/// Read-only context for `S7UsageTelemetryAggregation`.
pub struct UsageTelemetryPlanContext<'a> {
    pub policy: &'a UsageTelemetryPolicyTable,
    pub records: &'a [UsageLedgerRecord],
    pub filter: &'a StatsFilter,
    pub resolved_timezone: &'a str,
    pub range_key: &'a str,
    pub project_names: &'a BTreeMap<String, String>,
    pub task_meta: &'a BTreeMap<String, TaskUsageMeta>,
    pub known_patterns: &'a [KnownCachePattern],
}

#[derive(Debug, Clone)]
pub struct FoldedUsageDimensions {
    pub hourly_buckets: bool,
    pub effective_start_ms: i64,
    pub summary: MetricTotals,
    pub time_series: Vec<TimeBucketPoint>,
    pub by_model: Vec<ModelStatsRow>,
    pub by_provider_key_model: Vec<ProviderKeyModelStatsRow>,
    pub by_project: Vec<ProjectStatsRow>,
    pub by_agent_category: Vec<CategoryStatsRow>,
    pub by_work_role: Vec<CategoryStatsRow>,
    pub by_project_agent_role: Vec<ProjectAgentRoleRow>,
    pub by_task: Vec<TaskUsageStatsRow>,
    pub available_providers: Vec<String>,
    pub available_models: Vec<String>,
    pub available_projects: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct UnattributedAnomalyBundle {
    pub dims: FoldedUsageDimensions,
    pub active_alerts: Vec<CacheAnomalyItem>,
    pub suppressed_items: Vec<CacheAnomalyItem>,
    pub cur_indices: Vec<usize>,
}

fn fold_dimensional_usage_buckets(
    ctx: &UsageTelemetryPlanContext<'_>,
    req: UsageTelemetryPlanRequest,
) -> Result<FoldedUsageDimensions, String> {
    let mut avail_providers = BTreeSet::new();
    let mut avail_models = BTreeSet::new();
    let mut avail_projects = BTreeMap::<String, String>::new();

    let mut summary_acc = Accum::default();
    let mut by_model_acc = BTreeMap::<String, Accum>::new();
    let mut by_pkm_acc = BTreeMap::<(String, String, String), Accum>::new();
    let mut by_project_acc = BTreeMap::<String, Accum>::new();
    let mut by_agent_cat_acc = BTreeMap::<String, Accum>::new();
    let mut by_work_role_acc = BTreeMap::<String, Accum>::new();
    let mut by_proj_agent_role_acc = BTreeMap::<(String, String, String), Accum>::new();
    #[derive(Default)]
    struct TaskAccum {
        metrics: Accum,
        project_id: String,
        agent_key: String,
        agent_category: String,
        work_role: String,
        first_ts_ms: i64,
        last_ts_ms: i64,
        last_latency_ms: u64,
        model_calls: BTreeMap<String, u64>,
    }

    let mut by_task_acc = BTreeMap::<String, TaskAccum>::new();
    let mut actual_min_ts_ms: i64 = i64::MAX;
    let mut ts_acc = BTreeMap::<i64, TimeBucketPoint>::new();

    for r in ctx.records {
        cmp::in_range_incl(r.ts_ms, ctx.filter.start_ms, ctx.filter.end_ms).then(|| -> Result<(), String> {
            avail_providers.insert(r.provider_id.clone());
            avail_models.insert(r.model.clone());
            let pname = ctx
                .project_names
                .get(&r.project_id)
                .cloned()
                .unwrap_or_else(|| r.project_id.clone());
            avail_projects.insert(r.project_id.clone(), pname);

            matches_dimensional_filters_pure(r, ctx.filter).then(|| -> Result<(), String> {
                actual_min_ts_ms = mux::mux2(
                    r.ts_ms > 0 && r.ts_ms < actual_min_ts_ms,
                    r.ts_ms,
                    actual_min_ts_ms,
                );

                summary_acc.add(r);
                by_model_acc
                    .entry(r.model.clone())
                    .or_default()
                    .add(r);
                by_pkm_acc
                    .entry((r.provider_id.clone(), r.key_id.clone(), r.model.clone()))
                    .or_default()
                    .add(r);
                by_project_acc
                    .entry(r.project_id.clone())
                    .or_default()
                    .add(r);
                by_agent_cat_acc
                    .entry(r.agent_category.clone())
                    .or_default()
                    .add(r);
                by_work_role_acc
                    .entry(r.work_role.clone())
                    .or_default()
                    .add(r);
                by_proj_agent_role_acc
                    .entry((
                        r.project_id.clone(),
                        r.agent_category.clone(),
                        r.work_role.clone(),
                    ))
                    .or_default()
                    .add(r);
                r.task_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|tid| {
                        let ta = by_task_acc.entry(tid.to_string()).or_insert_with(|| TaskAccum {
                            project_id: r.project_id.clone(),
                            agent_key: r.agent_key.clone(),
                            agent_category: r.agent_category.clone(),
                            work_role: r.work_role.clone(),
                            first_ts_ms: r.ts_ms,
                            last_ts_ms: r.ts_ms,
                            last_latency_ms: r.latency_ms,
                            ..Default::default()
                        });
                        ta.metrics.add(r);
                        ta.first_ts_ms = ta.first_ts_ms.min(r.ts_ms);
                        let is_latest = r.ts_ms >= ta.last_ts_ms;
                        ta.last_ts_ms = mux::mux2(is_latest, r.ts_ms, ta.last_ts_ms);
                        ta.last_latency_ms =
                            mux::mux2(is_latest, r.latency_ms, ta.last_latency_ms);
                        ta.project_id = mux::mux2_owned(
                            is_latest && !r.project_id.is_empty(),
                            r.project_id.clone(),
                            ta.project_id.clone(),
                        );
                        ta.agent_key = mux::mux2_owned(
                            is_latest && !r.agent_key.is_empty(),
                            r.agent_key.clone(),
                            ta.agent_key.clone(),
                        );
                        ta.agent_category = mux::mux2_owned(
                            is_latest && !r.agent_category.is_empty(),
                            r.agent_category.clone(),
                            ta.agent_category.clone(),
                        );
                        ta.work_role = mux::mux2_owned(
                            is_latest && !r.work_role.is_empty(),
                            r.work_role.clone(),
                            ta.work_role.clone(),
                        );
                        logic::not(r.model.trim().is_empty()).then(|| {
                            *ta.model_calls
                                .entry(r.model.trim().to_string())
                                .or_insert(0) += 1;
                        });
                    });

                let (b_start, b_label) =
                    bucket_start_and_label_pure(r.ts_ms, req.hourly_buckets, req.tz_offset_secs)?;
                let eff_total = mux::mux2(
                    r.total_tokens > 0,
                    r.total_tokens,
                    r.input_tokens + r.output_tokens,
                );
                let entry = ts_acc.entry(b_start).or_insert_with(|| TimeBucketPoint {
                    bucket_start_ms: b_start,
                    label: b_label,
                    calls: 0,
                    errors: 0,
                    input_tokens: 0,
                    output_tokens: 0,
                    cached_input_tokens: 0,
                    total_tokens: 0,
                });
                entry.calls += 1;
                entry.errors += u64::from(logic::not(r.ok));
                entry.input_tokens += r.input_tokens;
                entry.output_tokens += r.output_tokens;
                entry.cached_input_tokens += r.cached_input_tokens;
                entry.total_tokens += eff_total;
                Ok(())
            })
            .transpose()?;
            Ok(())
        })
        .transpose()?;
    }

    let grand_total = summary_acc.total_tokens;
    let summary = summary_acc.finalize(grand_total);

    let mut by_model: Vec<ModelStatsRow> = by_model_acc
        .into_iter()
        .map(|(model, acc)| ModelStatsRow {
            model,
            metrics: acc.finalize(grand_total),
        })
        .collect();
    by_model.sort_by(|a, b| b.metrics.total_tokens.cmp(&a.metrics.total_tokens));

    let mut by_provider_key_model: Vec<ProviderKeyModelStatsRow> = by_pkm_acc
        .into_iter()
        .map(|((provider_id, key_id, model), acc)| ProviderKeyModelStatsRow {
            provider_id,
            key_id,
            model,
            metrics: acc.finalize(grand_total),
        })
        .collect();
    by_provider_key_model.sort_by(|a, b| b.metrics.total_tokens.cmp(&a.metrics.total_tokens));

    let mut by_project: Vec<ProjectStatsRow> = by_project_acc
        .into_iter()
        .map(|(project_id, acc)| {
            let project_name = ctx
                .project_names
                .get(&project_id)
                .cloned()
                .unwrap_or_else(|| project_id.clone());
            ProjectStatsRow {
                project_id,
                project_name,
                metrics: acc.finalize(grand_total),
            }
        })
        .collect();
    by_project.sort_by(|a, b| b.metrics.total_tokens.cmp(&a.metrics.total_tokens));

    let mut by_agent_category: Vec<CategoryStatsRow> = by_agent_cat_acc
        .into_iter()
        .map(|(key, acc)| CategoryStatsRow {
            label: agent_category_label(&key).to_string(),
            key,
            metrics: acc.finalize(grand_total),
        })
        .collect();
    by_agent_category.sort_by(|a, b| b.metrics.total_tokens.cmp(&a.metrics.total_tokens));

    let mut by_work_role: Vec<CategoryStatsRow> = by_work_role_acc
        .into_iter()
        .map(|(key, acc)| CategoryStatsRow {
            label: work_role_label(&key).to_string(),
            key,
            metrics: acc.finalize(grand_total),
        })
        .collect();
    by_work_role.sort_by(|a, b| b.metrics.total_tokens.cmp(&a.metrics.total_tokens));

    let mut by_project_agent_role: Vec<ProjectAgentRoleRow> = by_proj_agent_role_acc
        .into_iter()
        .map(|((project_id, agent_category, work_role), acc)| {
            let project_name = ctx
                .project_names
                .get(&project_id)
                .cloned()
                .unwrap_or_else(|| project_id.clone());
            ProjectAgentRoleRow {
                project_id,
                project_name,
                agent_category_label: agent_category_label(&agent_category).to_string(),
                agent_category,
                work_role_label: work_role_label(&work_role).to_string(),
                work_role,
                metrics: acc.finalize(grand_total),
            }
        })
        .collect();
    by_project_agent_role.sort_by(|a, b| b.metrics.total_tokens.cmp(&a.metrics.total_tokens));

    let mut by_task: Vec<TaskUsageStatsRow> = by_task_acc
        .into_iter()
        .map(|(task_id, ta)| {
            let meta = ctx.task_meta.get(&task_id);
            let task_title = meta
                .map(|m| m.title.as_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(task_id.as_str())
                .to_string();
            let status = meta
                .map(|m| m.status.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "unknown".to_string());
            let project_name = ctx
                .project_names
                .get(&ta.project_id)
                .cloned()
                .unwrap_or_else(|| ta.project_id.clone());
            let models: Vec<String> = ta.model_calls.keys().cloned().collect();
            let primary_model = ta
                .model_calls
                .iter()
                .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0)))
                .map(|(m, _)| m.clone())
                .unwrap_or_default();
            let wall_ms = meta
                .and_then(|m| m.created_at_ms.map(|c| (m, c)))
                .map_or_else(
                    || {
                        ta.last_ts_ms
                            .saturating_sub(ta.first_ts_ms)
                            .max(0) as u64
                            + ta.last_latency_ms
                    },
                    |(m, created_ms)| {
                        let end_ms = mux::mux2(
                            m.is_terminal,
                            m.updated_at_ms.unwrap_or(ta.last_ts_ms),
                            req.now_ms,
                        );
                        end_ms.saturating_sub(created_ms).max(0) as u64
                    },
                );
            let duration_ms = wall_ms.max(ta.metrics.total_latency_ms);
            TaskUsageStatsRow {
                task_id,
                task_title,
                project_id: ta.project_id,
                project_name,
                agent_key: ta.agent_key,
                agent_category_label: agent_category_label(&ta.agent_category).to_string(),
                agent_category: ta.agent_category,
                work_role_label: work_role_label(&ta.work_role).to_string(),
                work_role: ta.work_role,
                status,
                primary_model,
                models,
                first_ts_ms: ta.first_ts_ms,
                last_ts_ms: ta.last_ts_ms,
                duration_ms,
                metrics: ta.metrics.finalize(grand_total),
            }
        })
        .collect();
    by_task.sort_by(|a, b| {
        b.last_ts_ms
            .cmp(&a.last_ts_ms)
            .then_with(|| b.metrics.total_tokens.cmp(&a.metrics.total_tokens))
    });
    by_task.truncate(300);

    let effective_start_ms = mux::mux2(
        ctx.filter.start_ms == 0 && actual_min_ts_ms != i64::MAX,
        actual_min_ts_ms,
        ctx.filter.start_ms,
    );

    Ok(FoldedUsageDimensions {
        hourly_buckets: req.hourly_buckets,
        effective_start_ms,
        summary,
        time_series: ts_acc.into_values().collect(),
        by_model,
        by_provider_key_model,
        by_project,
        by_agent_category,
        by_work_role,
        by_project_agent_role,
        by_task,
        available_providers: avail_providers.into_iter().collect(),
        available_models: avail_models.into_iter().collect(),
        available_projects: avail_projects.into_iter().collect(),
    })
}

fn detect_cache_baseline_and_bucket_anomalies(
    ctx: &UsageTelemetryPlanContext<'_>,
    dims: FoldedUsageDimensions,
) -> Result<UnattributedAnomalyBundle, String> {
    let (active_alerts, suppressed_items, cur_indices) = detect_unattributed_cache_anomalies(
        ctx.policy,
        ctx.records,
        ctx.filter,
        ctx.project_names,
        &dims.time_series,
        ctx.known_patterns,
    );
    Ok(UnattributedAnomalyBundle {
        dims,
        active_alerts,
        suppressed_items,
        cur_indices,
    })
}

fn attribute_cache_drop_root_causes(
    ctx: &UsageTelemetryPlanContext<'_>,
    mut bundle: UnattributedAnomalyBundle,
) -> Result<UsageStatsReport, String> {
    let time_series = bundle.dims.time_series.clone();
    let cur_indices = bundle.cur_indices.clone();
    let cache_anomalies = populate_and_sort_cache_anomalies(
        ctx.policy,
        ctx.records,
        &cur_indices,
        ctx.filter,
        &time_series,
        ctx.known_patterns,
        &mut bundle,
    );
    let d = bundle.dims;
    Ok(UsageStatsReport {
        ok: true,
        range_key: ctx.range_key.to_string(),
        start_ms: d.effective_start_ms,
        end_ms: ctx.filter.end_ms,
        bucket_unit: mux::mux2_owned(d.hourly_buckets, "hour".into(), "day".into()),
        timezone: ctx.resolved_timezone.to_string(),
        summary: d.summary,
        time_series: d.time_series,
        by_model: d.by_model,
        by_provider_key_model: d.by_provider_key_model,
        by_project: d.by_project,
        by_agent_category: d.by_agent_category,
        by_work_role: d.by_work_role,
        by_project_agent_role: d.by_project_agent_role,
        by_task: d.by_task,
        available_providers: d.available_providers,
        available_models: d.available_models,
        available_projects: d.available_projects,
        cache_anomalies,
    })
}

/// Compile-time wired S7 multi-dimensional usage telemetry & cache anomaly circuit.
#[compile_chips(typed)]
pub fn s7_usage_telemetry_aggregation<'a>() -> impl CompositeChip<UsageTelemetryPlanContext<'a>, UsageTelemetryPlanRequest, UsageStatsReport, > {
    StaticChain::bind_chips(
        "S7UsageTelemetryAggregation",
        "usage_telemetry_plan_request",
        "usage_stats_report",
        [
            Chip::new(
                "FoldDimensionalUsageBuckets",
                "usage_telemetry_plan_request",
                "folded_usage_dimensions",
                Effect::Pure,
                fold_dimensional_usage_buckets,
            ),
            Chip::new(
                "DetectCacheBaselineAndBucketAnomalies",
                "folded_usage_dimensions",
                "unattributed_anomaly_bundle",
                Effect::Pure,
                detect_cache_baseline_and_bucket_anomalies,
            ),
            Chip::new(
                "AttributeCacheDropRootCauses",
                "unattributed_anomaly_bundle",
                "usage_stats_report",
                Effect::Pure,
                attribute_cache_drop_root_causes,
            ),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_rec(ts_ms: i64, inp: u64, cached: u64) -> UsageLedgerRecord {
        UsageLedgerRecord {
            ts: "2026-12-15T00:00:00Z".into(),
            ts_ms,
            provider_id: "codex-oauth".into(),
            key_id: "oauth:12345678".into(),
            model: "gpt-5.4".into(),
            project_id: "proj-a".into(),
            agent_key: "proj-a:implicit".into(),
            agent_category: "implicit".into(),
            work_role: "orchestration".into(),
            task_id: Some("task-1".into()),
            ok: true,
            error_code: None,
            input_tokens: inp,
            output_tokens: 200,
            cached_input_tokens: cached,
            total_tokens: inp + 200,
            latency_ms: 400,
        }
    }

    #[test]
    fn cold_policy_table_replacement_steers_drop_severity_and_baseline_window() {
        let day_ms = 86_400_000_i64;
        let win_start = 1_796_700_000_000_i64;
        let mut recs = Vec::new();
        for i in 0..25 {
            recs.push(mk_rec(win_start - day_ms + i * 60_000, 20_000, 18_000)); // 90%
        }
        for i in 0..20 {
            recs.push(mk_rec(win_start + i * 60_000, 20_000, 14_000)); // 70% (-20pp)
        }
        let filter = StatsFilter {
            start_ms: win_start,
            end_ms: win_start + day_ms,
            bucket_unit: "hour".into(),
            ..Default::default()
        };
        let names = BTreeMap::new();

        // Default policy: -20pp is >= 12pp (warn) and < 25pp (crit) -> warning
        let empty_task_meta = BTreeMap::new();
        let ctx_default = UsageTelemetryPlanContext {
            policy: &DEFAULT_USAGE_TELEMETRY_POLICY_TABLE,
            records: &recs,
            filter: &filter,
            resolved_timezone: "Asia/Shanghai",
            range_key: "custom",
            project_names: &names,
            task_meta: &empty_task_meta,
            known_patterns: &[],
        };
        let rep_default = s7_usage_telemetry_aggregation()
            .run(
                &ctx_default,
                UsageTelemetryPlanRequest {
                    hourly_buckets: true,
                    tz_offset_secs: 8 * 3600,
                    now_ms: win_start + day_ms,
                },
            )
            .expect("default aggregation");
        assert_eq!(rep_default.cache_anomalies.status, "warning");

        // Stricter cold policy: drop_crit_tenths = 180 (18.0pp) -> flips status to critical!
        let strict_policy = UsageTelemetryPolicyTable {
            drop_crit_tenths: 180,
            cache_baseline_days: 7,
            ..DEFAULT_USAGE_TELEMETRY_POLICY_TABLE
        };
        let ctx_strict = UsageTelemetryPlanContext {
            policy: &strict_policy,
            ..ctx_default
        };
        let rep_strict = s7_usage_telemetry_aggregation()
            .run(
                &ctx_strict,
                UsageTelemetryPlanRequest {
                    hourly_buckets: true,
                    tz_offset_secs: 8 * 3600,
                    now_ms: win_start + day_ms,
                },
            )
            .expect("strict aggregation");
        assert_eq!(rep_strict.cache_anomalies.status, "critical");
        assert_eq!(rep_strict.cache_anomalies.baseline_days, 7);
    }
}
