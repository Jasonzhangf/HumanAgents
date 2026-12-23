use ha_operators::subjects::s10_provider_routing::s10_provider_select;
use ha_operators::subjects::s11_graph_semantic_plan::{
    summarize_dead_upstream_task_text, GraphCriticalEdgeInput, GraphCriticalNodeInput,
    GraphCriticalPathContext, GraphCriticalPathRequest, s11_graph_critical_path_plan,
};
use ha_operators::subjects::s11_projection::{
    project_task_runtime_status, resolve_section_routing,
};
use ha_types::{
    AgentRuntimeStatus, ProviderCandidateSpec, ProviderRoutingContext, ProviderSelectMode,
    ProviderSelectRequest, TaskSnapshot,
};
use pipeline_runtime::ontology::CompositeChip;

fn source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read source")
}

fn mk_candidate() -> ProviderCandidateSpec {
    ProviderCandidateSpec {
        id: "pool-http".to_string(),
        kind: "http".to_string(),
        enabled: true,
        protocol: Some("responses".to_string()),
        base_url: Some("http://127.0.0.1:4444".to_string()),
        model: Some("m1".to_string()),
        models: vec!["m1".to_string()],
        effort: None,
        prompt_mode: None,
        has_api_key: false,
        oauth_authorized: true,
        circuit_routable: true,
        consecutive_failures: 0,
        circuit_open: false,
        last_error: None,
    }
}

#[test]
fn z2h_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/subjects/s10_provider_routing/select.rs",
        "src/subjects/s11_project_center/s11_graph_semantic_plan.rs",
        "src/subjects/s11_projection/mod.rs",
    ] {
        assert!(
            source(rel).lines().next().unwrap_or("") == "// @chip:circuit-pure",
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z2h_provider_select_default_pool_resolves_spec() {
    let ctx = ProviderRoutingContext {
        pool: vec![mk_candidate()],
        default_provider_id: Some("pool-http".to_string()),
        default_model_id: Some("m1".to_string()),
        provider_mode: "rcc".to_string(),
        ..Default::default()
    };
    let admitted = s10_provider_select()
        .run(
            &ctx,
            ProviderSelectRequest {
                mode: ProviderSelectMode::DefaultPoolOnly,
                is_subagent: false,
                provider_id: None,
                model_override: None,
                agent_key: None,
                allow_default_fallback: false,
                require_enabled: true,
                require_auth_and_circuit: true,
            },
        )
        .expect("default pool selection succeeds");
    assert_eq!(admitted.selected_provider_id, "pool-http");
    assert_eq!(admitted.selected_model.as_deref(), Some("m1"));
}

#[test]
fn z2h_projection_and_graph_semantic_helpers_preserve_behavior() {
    let row = resolve_section_routing(Some("BOARD")).unwrap();
    assert!(row.need_board);
    assert!(!row.need_overview);
    assert_eq!(
        project_task_runtime_status(true, false, false, false).unwrap(),
        AgentRuntimeStatus::Busy
    );

    let mut snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
        "taskId": "t-z2h",
        "title": "s11",
        "directive": "work",
        "ownerEpoch": 1,
        "status": "succeeded",
        "turnCount": 0,
        "createdAt": "2026-12-15T00:00:00Z",
        "updatedAt": "2026-12-15T00:00:00Z",
    }))
    .unwrap();
    snap.output = "0123456789".to_string();
    assert_eq!(summarize_dead_upstream_task_text(&snap, false, 5), "01234…");

    let nodes = vec![
        GraphCriticalNodeInput { task_id: "root".into(), weight: 2, finished: true },
        GraphCriticalNodeInput { task_id: "leaf".into(), weight: 3, finished: false },
    ];
    let edges = vec![GraphCriticalEdgeInput {
        from: "root".into(),
        to: "leaf".into(),
        is_dependency: true,
    }];
    let ctx = GraphCriticalPathContext { nodes: &nodes, edges: &edges };
    let res = s11_graph_critical_path_plan()
        .run(&ctx, GraphCriticalPathRequest { include_bottleneck: true })
        .unwrap();
    assert_eq!(res.node_ids, vec!["root".to_string(), "leaf".to_string()]);
    assert_eq!(res.bottleneck_task_id.as_deref(), Some("leaf"));
}