use ha_operators::subjects::s11_project_center::{
    s11_project_board, s11_project_overview, ProjectBoardRequest, ProjectCenterBoardColumn,
    ProjectCenterReadContext, ProjectCenterTaskEntry, ProjectOverviewRequest,
};
use ha_types::{AgentRuntimeStatus, TaskSnapshot, TaskStatus};
use pipeline_runtime::ontology::CompositeChip;
use std::collections::{HashMap, HashSet};

fn entry(id: &str) -> ProjectCenterTaskEntry {
    let mut snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
        "taskId": id,
        "title": format!("Task {id}"),
        "directive": "split project center",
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
        live_stats: ha_types::TaskLiveStats::default(),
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
fn whitebox_project_overview_and_board_are_independent_composed_chips() {
    assert_eq!(s11_project_overview().inspect().graph.id, "S11ProjectOverview");
    assert_eq!(s11_project_board().inspect().graph.id, "S11ProjectBoard");
    let ctx = context();
    let ov = s11_project_overview()
        .run(&ctx, ProjectOverviewRequest { include_overview: true })
        .expect("overview chip");
    let overview = ov.overview.expect("overview value");
    assert_eq!(overview["kpis"]["inProgress"], 1);

    let bd = s11_project_board()
        .run(&ctx, ProjectBoardRequest { include_board: true })
        .expect("board chip");
    let board = bd.board.expect("board value");
    assert_eq!(board["counts"]["all"], 1);
    assert_eq!(board["columns"]["in_progress"].as_array().unwrap().len(), 1);
}
