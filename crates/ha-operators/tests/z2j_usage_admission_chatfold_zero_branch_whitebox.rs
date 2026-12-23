use ha_operators::subjects::s11_runtime_projection_plan::chat_fold::fold_effective_chat_entries;
use ha_operators::subjects::s4_execution::create_admission::s4_task_create_admission;
use ha_operators::subjects::s7_usage_telemetry_plan::{
    matches_dimensional_filters_pure, s7_usage_telemetry_aggregation,
    UsageTelemetryPlanContext, UsageTelemetryPlanRequest, UsageTelemetryPolicyTable,
    DEFAULT_USAGE_TELEMETRY_POLICY_TABLE,
};
use ha_operators::stats_op::{StatsFilter, UsageLedgerRecord};
use ha_types::JournalEntry;
use pipeline_runtime::ontology::CompositeChip;
use std::collections::BTreeMap;

fn source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read source")
}

#[test]
fn z2j_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/subjects/s7_telemetry/s7_usage_telemetry_plan.rs",
        "src/subjects/s4_execution/create_admission.rs",
        "src/subjects/s11_projection/s11_runtime_projection_plan/chat_fold.rs",
    ] {
        assert!(
            source(rel).lines().next().unwrap_or("") == "// @chip:circuit-pure",
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z2j_usage_telemetry_preserves_filtering_and_aggregation() {
    let rec = UsageLedgerRecord {
        ts: "2026-12-15T00:00:00Z".into(),
        ts_ms: 1_800_000_000_000,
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
        input_tokens: 100,
        output_tokens: 20,
        cached_input_tokens: 50,
        total_tokens: 120,
        latency_ms: 400,
    };
    let filter = StatsFilter {
        start_ms: 1_800_000_000_000 - 1000,
        end_ms: 1_800_000_000_000 + 1000,
        bucket_unit: "hour".into(),
        ..Default::default()
    };
    assert!(matches_dimensional_filters_pure(&rec, &filter));
    let records = vec![rec];
    let names = BTreeMap::new();
    let task_meta = BTreeMap::new();
    let ctx = UsageTelemetryPlanContext {
        policy: &DEFAULT_USAGE_TELEMETRY_POLICY_TABLE,
        records: &records,
        filter: &filter,
        resolved_timezone: "Asia/Shanghai",
        range_key: "custom",
        project_names: &names,
        task_meta: &task_meta,
        known_patterns: &[],
    };
    let _policy: UsageTelemetryPolicyTable = DEFAULT_USAGE_TELEMETRY_POLICY_TABLE;
    let rep = s7_usage_telemetry_aggregation()
        .run(
            &ctx,
            UsageTelemetryPlanRequest {
                hourly_buckets: false,
                tz_offset_secs: 0,
                now_ms: 1_800_000_000_000,
            },
        )
        .expect("usage telemetry aggregation");
    assert_eq!(rep.summary.calls, 1);
}

#[test]
fn z2j_create_admission_chip_topology_preserved() {
    assert_eq!(s4_task_create_admission().inspect().graph.id, "S4TaskCreateAdmission");
    pipeline_runtime::graph_topology(&s4_task_create_admission().inspect().graph)
        .expect("create admission graph topology");
}

#[test]
fn z2j_chat_fold_rollback_boundaries_preserved() {
    let entry = |seq: u64, kind: &str, before: Option<u64>| {
        let mut data = BTreeMap::new();
        if let Some(before) = before {
            data.insert("beforeSeq".to_string(), serde_json::json!(before));
        }
        JournalEntry {
            seq,
            ts: format!("2026-12-20T00:00:{seq:02}Z"),
            kind: kind.to_string(),
            data,
        }
    };
    let folded = fold_effective_chat_entries(vec![
        entry(1, "chat.message", None),
        entry(2, "chat.message", None),
        entry(3, "chat.rollback", Some(3)),
        entry(4, "chat.message", None),
    ]);
    let seqs: Vec<u64> = folded.iter().map(|e| e.seq).collect();
    assert_eq!(seqs, vec![1, 2, 4]);
}