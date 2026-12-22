use std::collections::BTreeMap;

use ha_operators::checkpoint_tree_op::{diff_workspace_fingerprints, path_matches_write_scope};
use ha_operators::fsm::connection_route_fsm_op::{reassemble_udp_chunks, split_udp_chunks};
use ha_operators::l0_shared::l0_filter_sort_indices;
use ha_operators::ota_op::parse_version_rank;
use ha_operators::shared_chips::eval_shared_time_window;
use ha_operators::stats_op::{StatsFilter, UsageLedgerRecord};
use ha_operators::subjects::s11_graph_semantic_plan::{
    s11_graph_critical_path_plan, GraphCriticalEdgeInput, GraphCriticalNodeInput,
    GraphCriticalPathContext, GraphCriticalPathRequest,
};
use ha_operators::subjects::s7_usage_telemetry_plan::{
    s7_usage_telemetry_aggregation, UsageTelemetryPlanContext, UsageTelemetryPlanRequest,
    DEFAULT_USAGE_TELEMETRY_POLICY_TABLE,
};
use ha_types::{WorkspaceFileFingerprint, WorkspaceFingerprint};
use pipeline_runtime::ontology::CompositeChip;
use pipeline_runtime::operators::{fold, graph, parse_gate, timer};

#[test]
fn appsdk_v0_1_0032_absorbed_operators_are_available_and_deterministic() {
    assert_eq!(parse_gate::normalize_rel_path("./a/../b\\c.txt"), "a/../b/c.txt");
    let prefixes = ["crates/foo".to_string()];
    assert!(parse_gate::path_within_prefixes("crates/foo/src/lib.rs", &prefixes, false));
    assert_eq!(parse_gate::parse_semver_core("v1.2.3-beta+meta"), Ok((1, 2, 3)));
    assert_eq!(parse_gate::split_chunks(b"abcdef", 2).unwrap().len(), 3);
    assert_eq!(parse_gate::reassemble_chunks(&[Some(vec![1u8, 2]), Some(vec![3])]).unwrap(), vec![1, 2, 3]);

    let window = timer::time_window(1_500, 1_000, 500, true);
    assert_eq!((window.elapsed_ms, window.remaining_ms, window.expired), (500, 0, true));
    assert_eq!(timer::bucket_start_ms(3_661_000, 3_600_000, 0), Ok(3_600_000));

    let topo = graph::topo_order_cycle_safe(&["c", "a", "b"], &[("a", "b"), ("b", "c")]);
    assert_eq!(topo.order, vec!["a", "b", "c"]);
    assert!(topo.cycle_node_ids.is_empty());
    let path = graph::longest_weighted_path(&[("a", 2u64), ("b", 3), ("c", 4)], &[("a", "b"), ("b", "c")]);
    assert_eq!(path.node_ids, vec!["a", "b", "c"]);
    assert_eq!(path.total_weight, 9);

    let items = [("z", 1), ("a", 2), ("b", 3)];
    assert_eq!(
        fold::filter_rank_indices(&items, |(k, _)| *k != "b", |(_, rank)| *rank),
        vec![0, 1]
    );
}

#[test]
fn ha_wrappers_delegate_with_preserved_behavior() {
    let window = eval_shared_time_window(2_000, 1_000, 500);
    assert_eq!((window.elapsed_ms, window.remaining_ms, window.expired), (1_000, 0, true));
    let zero = eval_shared_time_window(0, 0, 0);
    assert!(zero.expired);

    let nodes = vec![
        GraphCriticalNodeInput { task_id: "root".into(), weight: 10, finished: true },
        GraphCriticalNodeInput { task_id: "mid".into(), weight: 100, finished: false },
        GraphCriticalNodeInput { task_id: "leaf".into(), weight: 25, finished: false },
    ];
    let edges = vec![
        GraphCriticalEdgeInput { from: "root".into(), to: "mid".into(), is_dependency: false },
        GraphCriticalEdgeInput { from: "mid".into(), to: "leaf".into(), is_dependency: true },
    ];
    let ctx = GraphCriticalPathContext { nodes: &nodes, edges: &edges };
    let result = s11_graph_critical_path_plan()
        .run(&ctx, GraphCriticalPathRequest { include_bottleneck: true })
        .expect("critical path chip");
    assert_eq!(result.node_ids, vec!["root", "mid", "leaf"]);
    assert_eq!(result.edge_keys, vec!["root->mid", "mid->leaf"]);
    assert_eq!(result.bottleneck_task_id.as_deref(), Some("mid"));

    let rec = UsageLedgerRecord {
        ts: "2026-12-15T00:00:00Z".into(),
        ts_ms: 1_796_688_000_000,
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
        input_tokens: 1_000,
        output_tokens: 200,
        cached_input_tokens: 500,
        total_tokens: 1_200,
        latency_ms: 100,
    };
    let filter = StatsFilter {
        start_ms: rec.ts_ms - 3_600_000,
        end_ms: rec.ts_ms + 3_600_000,
        bucket_unit: "hour".into(),
        ..Default::default()
    };
    let names = BTreeMap::new();
    let task_meta = BTreeMap::new();
    let ctx = UsageTelemetryPlanContext {
        policy: &DEFAULT_USAGE_TELEMETRY_POLICY_TABLE,
        records: std::slice::from_ref(&rec),
        filter: &filter,
        resolved_timezone: "Asia/Shanghai",
        range_key: "custom",
        project_names: &names,
        task_meta: &task_meta,
        known_patterns: &[],
    };
    let report = s7_usage_telemetry_aggregation()
        .run(
            &ctx,
            UsageTelemetryPlanRequest {
                hourly_buckets: true,
                tz_offset_secs: 8 * 3600,
                now_ms: rec.ts_ms + 3_600_000,
            },
        )
        .expect("usage aggregation");
    assert!(report.ok);
    assert_eq!(report.time_series.len(), 1);
    assert_eq!(report.time_series[0].bucket_start_ms, rec.ts_ms);
    assert_eq!(report.time_series[0].label, "12-08 08:00");

    assert!(path_matches_write_scope("crates/ha-operators/src/lib.rs", &["crates/ha-operators".into()]));
    assert!(path_matches_write_scope("anything", &[]));
    assert!(!path_matches_write_scope("crates/ha-operators2/a.rs", &["crates/ha-operators".into()]));

    let mut before_files = BTreeMap::new();
    before_files.insert(
        "a.rs".to_string(),
        WorkspaceFileFingerprint { status: "M".into(), content_hash: 1, size_bytes: 10 },
    );
    before_files.insert(
        "removed.rs".to_string(),
        WorkspaceFileFingerprint { status: "M".into(), content_hash: 2, size_bytes: 20 },
    );
    let mut after_files = BTreeMap::new();
    after_files.insert(
        "a.rs".to_string(),
        WorkspaceFileFingerprint { status: "M".into(), content_hash: 9, size_bytes: 30 },
    );
    after_files.insert(
        "added.rs".to_string(),
        WorkspaceFileFingerprint { status: "A".into(), content_hash: 3, size_bytes: 40 },
    );
    let saved = WorkspaceFingerprint { git_head: Some("old".into()), is_git_repo: true, dirty_files: before_files };
    let current = WorkspaceFingerprint { git_head: Some("new".into()), is_git_repo: true, dirty_files: after_files };
    let diff = diff_workspace_fingerprints(Some(&saved), &current, &["a.rs".into()], None);
    assert_eq!(diff.git_head_changed, Some((Some("old".into()), Some("new".into()))));
    assert_eq!(diff.in_scope_changes.iter().map(|l| (l.status, l.path.as_str())).collect::<Vec<_>>(), vec![("M", "a.rs")]);
    assert_eq!(
        diff.other_workspace_changes.iter().map(|l| (l.status, l.path.as_str())).collect::<Vec<_>>(),
        vec![("A", "added.rs"), ("R", "removed.rs")]
    );

    assert_eq!(split_udp_chunks(&[], 900), vec![Vec::<u8>::new()]);
    let chunks = split_udp_chunks(b"0123456789", 4);
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0], b"0123456789");
    let reassembled = reassemble_udp_chunks(&[Some(b"ab".to_vec()), None]);
    assert_eq!(reassembled, None);

    assert_eq!(parse_version_rank("v1.2.3-beta"), (1, 2, 3));
    assert_eq!(parse_version_rank("0.1.44"), (0, 1, 44));
    assert_eq!(l0_filter_sort_indices(&[3, 1, 2], |v| *v > 1, |v| *v), vec![2, 0]);
}
