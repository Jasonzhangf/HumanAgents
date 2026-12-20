use ha_operators::subjects::s11_projection::{
    s11_project_board, s11_project_overview, ProjectBoardRequest, ProjectCenterBoardColumn,
    ProjectCenterReadContext, ProjectCenterTaskEntry, ProjectOverviewRequest,
};
use ha_types::{AgentRuntimeStatus, TaskSnapshot, TaskStatus};
use pipeline_runtime::ontology::CompositeChip;
use std::collections::{HashMap, HashSet};

fn entry(id: &str, status: TaskStatus, column: ProjectCenterBoardColumn) -> ProjectCenterTaskEntry {
    let mut snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
        "taskId": id,
        "title": format!("Task {id}"),
        "directive": "project center blackbox",
        "ownerEpoch": 1,
        "status": "queued",
        "turnCount": 0,
        "createdAt": "2026-12-20T00:00:00Z",
        "updatedAt": "2026-12-20T00:00:00Z",
    }))
    .expect("snapshot");
    snap.project_id = Some("p1".into());
    snap.agent_key = Some("p1:implicit".into());
    snap.current_owner = Some("p1:implicit".into());
    snap.creator_id = Some("p1:explicit".into());
    snap.status = status;
    ProjectCenterTaskEntry {
        snapshot: snap,
        runtime_status: AgentRuntimeStatus::Busy,
        semantic_stage: "queued".into(),
        waiting_on_timer: false,
        waiting_on_managed_exec: false,
        running_managed_exec_count: 0,
        provider_id: None,
        model: None,
        total_tokens: 0,
        live_stats: ha_types::TaskLiveStats::default(),
        last_step_label: None,
        last_activity_at: "2026-12-20T00:00:00Z".into(),
        available_operations: Vec::new(),
        awaits_review: false,
        center_column: column,
        inference_paused: false,
        approver_live: Some(true),
        approver_paused: false,
    }
}

#[test]
fn blackbox_project_center_sections_are_served_by_separate_board_and_overview_chips() {
    let ctx = ProjectCenterReadContext::new(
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
        vec![
            entry("t1", TaskStatus::Running, ProjectCenterBoardColumn::InProgress),
            entry("t2", TaskStatus::Queued, ProjectCenterBoardColumn::Pending),
        ],
        Vec::new(),
        None,
    );

    let overview = s11_project_overview()
        .run(&ctx, ProjectOverviewRequest { include_overview: true })
        .expect("S11ProjectOverview")
        .overview
        .expect("overview present");
    assert_eq!(overview["kpis"]["inProgress"], 1);

    let board = s11_project_board()
        .run(&ctx, ProjectBoardRequest { include_board: true })
        .expect("S11ProjectBoard")
        .board
        .expect("board present");
    assert_eq!(board["counts"]["all"], 2);
    assert_eq!(board["columns"]["pending"].as_array().unwrap().len(), 1);
    assert_eq!(board["columns"]["in_progress"].as_array().unwrap().len(), 1);
}
