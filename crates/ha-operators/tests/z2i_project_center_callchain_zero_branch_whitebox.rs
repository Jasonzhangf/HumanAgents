use ha_operators::subjects::s11_project_center::{
    s11_execution_graph, s11_project_overview, ProjectCenterBoardColumn, ProjectCenterReadContext,
    ProjectCenterTaskEntry, ProjectExecutionGraphRequest, ProjectOverviewRequest,
};
use ha_operators::subjects::s11_runtime_projection_plan::callchain::resolve_task_live_stats_pure;
use ha_types::{AgentRuntimeStatus, TaskLiveStats, TaskSnapshot, TaskStatus};
use pipeline_runtime::ontology::CompositeChip;
use std::collections::{BTreeMap, HashMap, HashSet};

fn source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read source")
}

fn entry(id: &str) -> ProjectCenterTaskEntry {
    let mut snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
        "taskId": id,
        "title": format!("Task {id}"),
        "directive": "z2i",
        "ownerEpoch": 1,
        "status": "running",
        "turnCount": 1,
        "createdAt": "2026-12-20T00:00:00Z",
        "updatedAt": "2026-12-20T01:00:00Z",
    }))
    .expect("snapshot");
    snap.project_id = Some("p1".into());
    snap.agent_key = Some("p1:implicit".into());
    snap.current_owner = Some("p1:implicit".into());
    snap.creator_id = Some("p1:explicit".into());
    snap.status = TaskStatus::Running;
    ProjectCenterTaskEntry {
        snapshot: snap,
        runtime_status: AgentRuntimeStatus::Busy,
        semantic_stage: "running".into(),
        waiting_on_timer: false,
        waiting_on_managed_exec: false,
        running_managed_exec_count: 1,
        provider_id: None,
        model: None,
        total_tokens: 10,
        live_stats: TaskLiveStats::default(),
        last_step_label: Some("editing".into()),
        last_activity_at: "2026-12-20T01:00:00Z".into(),
        available_operations: Vec::new(),
        awaits_review: false,
        center_column: ProjectCenterBoardColumn::InProgress,
        inference_paused: false,
        approver_live: Some(true),
        approver_paused: false,
    }
}

fn context() -> ProjectCenterReadContext {
    ProjectCenterReadContext::new(
        "p1".into(),
        "Project One".into(),
        "p1:explicit".into(),
        None,
        false,
        12,
        0,
        50,
        0,
        12,
        HashSet::from(["t1".to_string()]),
        HashMap::from([("p1:implicit".to_string(), true)]),
        vec![entry("t1")],
        Vec::new(),
        None,
    )
}

#[test]
fn z2i_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/subjects/s11_project_center/overview.rs",
        "src/subjects/s11_project_center/graph.rs",
        "src/subjects/s11_projection/s11_runtime_projection_plan/callchain.rs",
    ] {
        assert!(
            source(rel).lines().next().unwrap_or("") == "// @chip:circuit-pure",
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z2i_project_center_overview_and_graph_preserve_behavior() {
    let ctx = context();
    let ov = s11_project_overview()
        .run(&ctx, ProjectOverviewRequest { include_overview: true })
        .expect("overview chip");
    assert_eq!(ov.overview.expect("overview")["kpis"]["inProgress"], 1);

    let gr = s11_execution_graph()
        .run(
            &ctx,
            ProjectExecutionGraphRequest {
                include_full_graph: true,
                boot_check: false,
            },
        )
        .expect("execution graph chip");
    let graph = gr.graph.expect("graph");
    assert_eq!(graph["nodes"].as_array().unwrap().len(), 1);
}

#[test]
fn z2i_callchain_live_stats_fallback_behavior() {
    let snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
        "taskId": "t1",
        "title": "z2i",
        "directive": "work",
        "ownerEpoch": 1,
        "status": "running",
        "turnCount": 1,
        "createdAt": "2026-12-20T00:00:00Z",
        "updatedAt": "2026-12-20T01:00:00Z",
    }))
    .unwrap();
    let stats = resolve_task_live_stats_pure(
        &HashMap::new(),
        &snap,
        &BTreeMap::new(),
        &BTreeMap::new(),
        Some("p1"),
        Some("m1"),
        "fallback-model",
    );
    assert_eq!(stats.provider_id.as_deref(), Some("p1"));
    assert_eq!(stats.model.as_deref(), Some("m1"));
}