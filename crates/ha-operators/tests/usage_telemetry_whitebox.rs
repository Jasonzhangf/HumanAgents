use chrono::{TimeZone, Utc};
use ha_operators::stats_op::{
    aggregate_usage_stats_with_task_meta, fold_task_live_stats_from_ledger,
    resolve_stats_time_range, StatsFilter, TaskUsageMeta, UsageLedgerRecord,
};
use std::collections::BTreeMap;

fn make_rec(
    ts: &str,
    ts_ms: i64,
    task_id: Option<&str>,
    project_id: &str,
    model: &str,
    input_tokens: u64,
    cached_input_tokens: u64,
    output_tokens: u64,
    latency_ms: u64,
) -> UsageLedgerRecord {
    UsageLedgerRecord {
        ts: ts.to_string(),
        ts_ms,
        provider_id: "test-prov".to_string(),
        key_id: "key:abcd…1234".to_string(),
        model: model.to_string(),
        project_id: project_id.to_string(),
        agent_key: format!("{project_id}:explicit"),
        agent_category: "explicit".to_string(),
        work_role: "interaction".to_string(),
        task_id: task_id.map(ToString::to_string),
        ok: true,
        error_code: None,
        input_tokens,
        output_tokens,
        cached_input_tokens,
        total_tokens: input_tokens + output_tokens,
        latency_ms,
    }
}

#[test]
fn whitebox_resolve_stats_time_range_covers_today_7d_cycle_history_custom() {
    let now = Utc.with_ymd_and_hms(2026, 12, 20, 10, 0, 0).unwrap();

    let today = resolve_stats_time_range(Some("today"), None, None, "Asia/Shanghai", now);
    assert_eq!(today.canonical_key, "today");
    assert_eq!(today.bucket_unit, "hour");
    assert!(!today.is_all_history);
    assert!(today.start_ms < today.end_ms);

    let week = resolve_stats_time_range(Some("7d"), None, None, "Asia/Shanghai", now);
    assert_eq!(week.canonical_key, "last_week");
    assert_eq!(week.bucket_unit, "day");
    assert_eq!(today.start_ms - week.start_ms, 6 * 86_400_000);

    let cycle = resolve_stats_time_range(Some("cycle"), None, None, "Asia/Shanghai", now);
    assert_eq!(cycle.canonical_key, "cycle");
    assert_eq!(cycle.bucket_unit, "day");
    assert_eq!(today.start_ms - cycle.start_ms, 29 * 86_400_000);

    let cycle30 = resolve_stats_time_range(Some("30d"), None, None, "Asia/Shanghai", now);
    assert_eq!(cycle30.canonical_key, "cycle");

    let hist = resolve_stats_time_range(Some("history"), None, None, "Asia/Shanghai", now);
    assert_eq!(hist.canonical_key, "history");
    assert_eq!(hist.bucket_unit, "day");
    assert!(hist.is_all_history);
    assert_eq!(hist.start_ms, 0);

    let hist_alias = resolve_stats_time_range(Some("all"), None, None, "Asia/Shanghai", now);
    assert_eq!(hist_alias.canonical_key, "history");

    let custom = resolve_stats_time_range(
        Some("custom"),
        Some("2026-12-01"),
        Some("2026-12-10"),
        "Asia/Shanghai",
        now,
    );
    assert_eq!(custom.canonical_key, "custom");
    assert_eq!(custom.bucket_unit, "day");
    assert!(custom.start_ms < custom.end_ms);
}

#[test]
fn whitebox_s7_usage_aggregation_emits_by_task_and_total_latency() {
    let t0 = 1_797_700_000_000_i64;
    let records = vec![
        make_rec("2026-12-20T01:00:00Z", t0, Some("task-a"), "p1", "gpt-5.4", 10_000, 7_500, 1_200, 2_300),
        make_rec("2026-12-20T01:00:30Z", t0 + 30_000, Some("task-a"), "p1", "gpt-5.4", 10_000, 8_500, 800, 1_700),
        make_rec("2026-12-20T01:00:45Z", t0 + 45_000, Some("task-a"), "p1", "claude-sonnet-4", 4_000, 0, 500, 1_000),
        make_rec("2026-12-20T02:00:00Z", t0 + 3_600_000, Some("task-b"), "p2", "claude-sonnet-4", 5_000, 2_500, 1_000, 900),
    ];

    let mut project_names = BTreeMap::new();
    project_names.insert("p1".to_string(), "WS / Alpha".to_string());
    project_names.insert("p2".to_string(), "WS / Beta".to_string());

    let mut task_meta = BTreeMap::new();
    task_meta.insert(
        "task-a".to_string(),
        TaskUsageMeta {
            title: "Build telemetry".to_string(),
            status: "succeeded".to_string(),
            created_at_ms: Some(t0 - 5_000),
            updated_at_ms: Some(t0 + 55_000),
            is_terminal: true,
        },
    );

    let filter = StatsFilter {
        start_ms: 0,
        end_ms: t0 + 10_000_000,
        bucket_unit: "day".to_string(),
        timezone: Some("Asia/Shanghai".to_string()),
        tz_offset_secs: Some(8 * 3600),
        ..Default::default()
    };

    let rep = aggregate_usage_stats_with_task_meta(
        &records,
        &filter,
        &project_names,
        &task_meta,
        &[],
        "history",
        t0 + 5_000_000,
    );

    assert_eq!(rep.range_key, "history");
    assert_eq!(rep.start_ms, t0);
    assert_eq!(rep.summary.total_latency_ms, 5_900);
    assert_eq!(rep.summary.calls, 4);
    assert_eq!(rep.by_task.len(), 2);

    // Most recent task first: task-b then task-a
    let tb = &rep.by_task[0];
    assert_eq!(tb.task_id, "task-b");
    assert_eq!(tb.primary_model, "claude-sonnet-4");
    assert_eq!(tb.metrics.total_latency_ms, 900);
    assert_eq!(tb.duration_ms, 900);
    assert_eq!(tb.metrics.cache_hit_rate, 50.0);

    let ta = &rep.by_task[1];
    assert_eq!(ta.task_id, "task-a");
    assert_eq!(ta.task_title, "Build telemetry");
    assert_eq!(ta.project_name, "WS / Alpha");
    assert_eq!(ta.status, "succeeded");
    assert_eq!(ta.primary_model, "gpt-5.4");
    assert_eq!(ta.models, vec!["claude-sonnet-4", "gpt-5.4"]);
    assert_eq!(ta.metrics.calls, 3);
    assert_eq!(ta.metrics.input_tokens, 24_000);
    assert_eq!(ta.metrics.cached_input_tokens, 16_000);
    assert_eq!(ta.metrics.output_tokens, 2_500);
    assert_eq!(ta.metrics.total_latency_ms, 5_000);
    assert_eq!(ta.duration_ms, 60_000);
    assert_eq!(ta.metrics.cache_hit_rate, 66.7);
}

#[test]
fn whitebox_fold_task_live_stats_from_ledger_restores_counters() {
    let t0 = 1_797_700_000_000_i64;
    let records = vec![
        make_rec("2026-12-20T01:00:00Z", t0, Some("task-1"), "p1", "gpt-5.4", 10_000, 7_500, 1_200, 2_300),
        make_rec("2026-12-20T01:01:00Z", t0 + 60_000, Some("task-1"), "p1", "gpt-5.4", 10_000, 7_500, 800, 1_700),
        make_rec("2026-12-20T01:02:00Z", t0 + 120_000, None, "p1", "gpt-5.4", 1_000, 0, 100, 100),
    ];

    let folded = fold_task_live_stats_from_ledger(&records);
    assert_eq!(folded.len(), 1);
    let ls = folded.get("task-1").expect("task-1 live stats");
    assert_eq!(ls.model_calls, 2);
    assert_eq!(ls.input_tokens, 20_000);
    assert_eq!(ls.output_tokens, 2_000);
    assert_eq!(ls.cached_input_tokens, 15_000);
    assert_eq!(ls.total_tokens, 22_000);
    assert_eq!(ls.total_latency_ms, 4_000);
    assert_eq!(ls.duration_ms, 4_000);
    assert_eq!(ls.cache_hit_rate_tenths, Some(750));
    assert_eq!(ls.model.as_deref(), Some("gpt-5.4"));
    assert_eq!(ls.provider_id.as_deref(), Some("test-prov"));
    assert_eq!(ls.first_call_at.as_deref(), Some("2026-12-20T01:00:00Z"));
    assert_eq!(ls.last_execution_at.as_deref(), Some("2026-12-20T01:01:00Z"));
}
