//! Focused HTTP blackbox tests for Unified Project Center Projection API:
//! - `GET /api/projects/{project_id}/center` and `GET /api/query/project/center`
//! - Optional `?rootTaskId=` Leader subgraph scope filter
//! - Real requirements goal, real node-count progress, strict passive `needsAttention`
//! - Dual Member status (`businessStatus` vs `runtimeStatus`), Graph decomposition vs dependency edges + deadProducer
//! - `GET /api/system/ui-schema` `projectCenterTabs` + dual member status metadata

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_server::build_headless_router;
use ha_types::{
    ApprovalKind, DeliveryOutcome, DesignSession, DesignSessionStatus, SubagentRole, TaskKind,
    TaskStage, TaskStatus,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;

struct TestRoot(std::path::PathBuf);
impl Drop for TestRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn project_center_api_projects_overview_board_members_graph_and_strict_needs_attention() {
    let root = TestRoot(
        std::env::temp_dir().join(format!("ha-pc-api-{}", uuid::Uuid::new_v4().simple())),
    );
    let ws_dir = root.0.join("workspace");
    std::fs::create_dir_all(ws_dir.join(".appsdk")).unwrap();
    std::fs::write(
        ws_dir.join(".appsdk/requirements.json"),
        json!({
            "changes": [
                {
                    "request": {
                        "project_id": "humanagent",
                        "requirement_id": "pc-v1-goal",
                        "text": "HumanAgent Project Center V1\n4 core views"
                    },
                    "result": {
                        "requirement_id": "pc-v1-goal",
                        "status": "active",
                        "text": "HumanAgent Project Center V1\n4 core views",
                        "version": 1
                    }
                }
            ]
        })
        .to_string(),
    )
    .unwrap();

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let ws = rt.create_workspace("CenterDemo", &ws_dir.display().to_string());
    let proj_id = ws.projects[0].id.clone();
    let _ = rt.update_project(&proj_id, Some("CenterDemo"), None).unwrap();
    let explicit = ha_types::default_explicit_agent_for_project(&proj_id);
    let implicit = ha_types::default_implicit_agent_for_project(&proj_id);

    // 1. Root goal task (Explicit -> Implicit leader subtree)
    let root_task = rt
        .create_task(
            TaskCreateInput {
                title: "重构项目中心".into(),
                directive: "实现 Overview/Board/Members/Graph".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                agent_key: Some(explicit.clone()),
                initial_owner: Some(explicit.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let leader_task = rt
        .create_task(
            TaskCreateInput {
                title: "执行项目中心后端与前端".into(),
                directive: "拆解并推进交付".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(root_task.task_id.clone()),
                creator_id: Some(explicit.clone()),
                agent_key: Some(implicit.clone()),
                initial_owner: Some(implicit.clone()),
                task_kind: Some(TaskKind::Work),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // 2. Active running Worker (in_progress + executing + running)
    let worker_running = rt
        .create_task(
            TaskCreateInput {
                title: "实现后端 Projection API".into(),
                directive: "编写 project_center_op".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(leader_task.task_id.clone()),
                creator_id: Some(implicit.clone()),
                agent_key: Some(implicit.clone()),
                initial_owner: Some(implicit.clone()),
                subagent_role: Some(SubagentRole::Worker),
                task_kind: Some(TaskKind::Work),
                write_scope: vec!["crates/ha-runtime/src/project_center.rs".into()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // 3. Dependency-waiting Worker (pending + waiting_dependency + not_started)
    let worker_waiting_dep = rt
        .create_task(
            TaskCreateInput {
                title: "前端联调接入".into(),
                directive: "依赖后端 Projection API".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(leader_task.task_id.clone()),
                creator_id: Some(implicit.clone()),
                agent_key: Some(implicit.clone()),
                initial_owner: Some(implicit.clone()),
                subagent_role: Some(SubagentRole::Worker),
                task_kind: Some(TaskKind::Work),
                depends_on: vec![worker_running.task_id.clone()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // 4. Submitted Worker awaiting review (pending_review + pending_review + released)
    let worker_pending_review = rt
        .create_task(
            TaskCreateInput {
                title: "表驱动规则收口".into(),
                directive: "提交审查".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(leader_task.task_id.clone()),
                creator_id: Some(implicit.clone()),
                agent_key: Some(implicit.clone()),
                initial_owner: Some(implicit.clone()),
                subagent_role: Some(SubagentRole::Worker),
                task_kind: Some(TaskKind::Work),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    rt.store
        .append(
            &rt.store.journal_path(&worker_pending_review.task_id),
            "task.updated",
            BTreeMap::from([(
                "deliveryOutcome".into(),
                Value::String(DeliveryOutcome::ExecutedPendingReview.as_str().into()),
            )]),
        )
        .unwrap();
    rt.store
        .append(
            &rt.store.journal_path(&worker_pending_review.task_id),
            "task.handoff",
            BTreeMap::from([
                ("fromOwner".into(), json!(implicit)),
                ("toOwner".into(), json!(implicit)),
                ("stage".into(), json!("ready_for_review")),
                ("ownerEpoch".into(), json!(1)),
            ]),
        )
        .unwrap();

    // 5. Verified delivered task -> recentDeliverables + done column
    let worker_done = rt
        .create_task(
            TaskCreateInput {
                title: "完成 Schema 契约".into(),
                directive: "输出最终契约".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(leader_task.task_id.clone()),
                creator_id: Some(implicit.clone()),
                agent_key: Some(implicit.clone()),
                initial_owner: Some(implicit.clone()),
                subagent_role: Some(SubagentRole::Worker),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    rt.store
        .append(
            &rt.store.journal_path(&worker_done.task_id),
            "checkpoint",
            BTreeMap::from([
                ("checkpointId".into(), json!("ckpt-done-1")),
                ("outcome".into(), json!("succeeded")),
                ("summary".into(), json!("已完成 Schema 契约并通过验证")),
                ("turnCount".into(), json!(1)),
            ]),
        )
        .unwrap();
    rt.store
        .append(
            &rt.store.journal_path(&worker_done.task_id),
            "task.closed",
            BTreeMap::from([
                ("outcome".into(), json!("succeeded")),
                ("closedBy".into(), json!(implicit)),
                ("deliveryOutcome".into(), json!("verified_delivered")),
            ]),
        )
        .unwrap();

    // 6. Failed upstream producer + downstream task -> deadProducer == true
    let failed_upstream = rt
        .create_task(
            TaskCreateInput {
                title: "上游构建失败任务".into(),
                directive: "模拟失败".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(leader_task.task_id.clone()),
                creator_id: Some(implicit.clone()),
                agent_key: Some(implicit.clone()),
                initial_owner: Some(implicit.clone()),
                subagent_role: Some(SubagentRole::Worker),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    rt.store
        .append(
            &rt.store.journal_path(&failed_upstream.task_id),
            "task.failed",
            BTreeMap::from([
                ("code".into(), json!("build.failed")),
                ("message".into(), json!("compile failed")),
            ]),
        )
        .unwrap();

    let blocked_by_dead = rt
        .create_task(
            TaskCreateInput {
                title: "下游集成验证".into(),
                directive: "等待上游构建".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(leader_task.task_id.clone()),
                creator_id: Some(implicit.clone()),
                agent_key: Some(implicit.clone()),
                initial_owner: Some(implicit.clone()),
                subagent_role: Some(SubagentRole::Worker),
                task_kind: Some(TaskKind::Fast),
                depends_on: vec![failed_upstream.task_id.clone()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // 7. Routine waiting task WITHOUT explicit human approval -> must NOT enter needsAttention!
    let routine_wait = rt
        .create_task(
            TaskCreateInput {
                title: "内部常规等待任务".into(),
                directive: "内部协调等待".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit.clone()),
                agent_key: Some(implicit.clone()),
                initial_owner: Some(implicit.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    rt.store
        .append(
            &rt.store.journal_path(&routine_wait.task_id),
            "task.updated",
            BTreeMap::from([("stage".into(), json!("waiting_user"))]),
        )
        .unwrap();

    // 8. Explicit ask.user task (requires_human = true) -> MUST enter needsAttention as ask_user!
    let explicit_ask = rt
        .create_task(
            TaskCreateInput {
                title: "确认发布策略".into(),
                directive: "询问用户发布方式".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                agent_key: Some(explicit.clone()),
                initial_owner: Some(explicit.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    rt.escalate_task_blocked_with_options_ex(
        &explicit_ask.task_id,
        ApprovalKind::Feedback,
        "请确认是否启用增量发布？",
        &["立即启用".into(), "暂缓".into()],
        &explicit,
        false,
        None,
    )
    .unwrap();

    // 9. Paused-for-human Design session -> MUST enter needsAttention as design_paused_for_human!
    let designs_dir = root.0.join("designs");
    std::fs::create_dir_all(&designs_dir).unwrap();
    let design = DesignSession {
        design_id: "design-pc-test".into(),
        project_id: proj_id.clone(),
        workspace_cwd: Some(ws_dir.display().to_string()),
        title: "架构评审方案".into(),
        goal: "讨论 Project Center API 设计".into(),
        status: DesignSessionStatus::PausedForHuman,
        participants: Vec::new(),
        round_budget: 3,
        current_round: 2,
        active_ticket_holder_id: None,
        active_task_id: None,
        status_message: Some("等待你确认方案方向".into()),
        doc_path: None,
        seed_docs: Vec::new(),
        rounds: Vec::new(),
        human_messages: Vec::new(),
        final_design_markdown: Some("# Draft".into()),
        final_design_path: None,
        delivered_ticket_id: None,
        delivered_bug_id: None,
        delivered_bug_kind: None,
        participant_conversations: BTreeMap::new(),
        created_at: "2026-12-13T00:00:00Z".into(),
        updated_at: "2026-12-13T00:00:00Z".into(),
    };
    std::fs::write(
        designs_dir.join("design-pc-test.json"),
        serde_json::to_string_pretty(&design).unwrap(),
    )
    .unwrap();

    // Rebuild runtime state so all journal-appended transitions are loaded + mark worker_running live
    let rt = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(root.0.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        false,
    );
    // Simulate active execution of worker_running via store/task status
    assert_eq!(
        rt.get_task(&worker_done.task_id).unwrap().snapshot.status,
        TaskStatus::Succeeded
    );
    assert_eq!(
        rt.get_task(&worker_done.task_id).unwrap().snapshot.stage,
        Some(TaskStage::Closed)
    );
    assert_eq!(
        rt.get_task(&worker_pending_review.task_id)
            .unwrap()
            .snapshot
            .status,
        TaskStatus::ReadyForReview
    );
    assert_eq!(
        rt.list_design_sessions(Some(&proj_id))[0].status,
        DesignSessionStatus::PausedForHuman
    );

    let app = build_headless_router(rt);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = reqwest::Client::new();
    let base = format!("http://{addr}");

    // Verify GET /api/projects/{project_id}/center
    let center: Value = client
        .get(format!("{base}/api/projects/{proj_id}/center"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(center["ok"], true);
    assert_eq!(center["projectId"], proj_id);
    assert_eq!(center["projectName"], "CenterDemo");

    // Overview: real goal from .appsdk/requirements.json
    assert_eq!(center["overview"]["goal"]["title"], "HumanAgent Project Center V1");
    assert_eq!(center["overview"]["goal"]["source"], "requirements_file");
    assert!(center["overview"]["goal"]["requirementsPath"]
        .as_str()
        .unwrap()
        .ends_with(".appsdk/requirements.json"));

    // Overview: strict needsAttention (ONLY explicit ask_user + design_paused_for_human, NEVER routine_wait)
    let attention = center["overview"]["needsAttention"].as_array().unwrap();
    assert_eq!(
        attention.len(),
        2,
        "only explicit ask_user and paused_for_human design may appear in needsAttention: {attention:?}"
    );
    assert!(attention.iter().any(|a| a["kind"] == "ask_user" && a["sourceTaskId"] == explicit_ask.task_id));
    assert!(attention.iter().any(|a| a["kind"] == "design_paused_for_human" && a["id"] == design.design_id));
    assert!(!attention.iter().any(|a| a["sourceTaskId"] == routine_wait.task_id));
    assert_eq!(center["overview"]["kpis"]["needsAttention"], 2);

    // Overview: workGoals uses real node counts (doneNodes / totalNodes) and actual Leader
    let goals = center["overview"]["workGoals"].as_array().unwrap();
    let root_goal = goals
        .iter()
        .find(|g| g["rootTaskId"] == root_task.task_id)
        .expect("root workGoal must exist");
    assert_eq!(root_goal["leader"], implicit);
    assert_eq!(root_goal["doneNodes"], 1);
    assert_eq!(root_goal["totalNodes"], 8);

    // Overview: recentDeliverables contains verified_delivered worker_done
    let delivs = center["overview"]["recentDeliverables"].as_array().unwrap();
    assert!(delivs.iter().any(|d| d["taskId"] == worker_done.task_id && d["deliveryOutcome"] == "verified_delivered"));

    // Board: 4 columns with real items
    assert_eq!(center["board"]["scope"], "project");
    assert!(center["board"]["columns"]["pending_review"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["taskId"] == worker_pending_review.task_id));
    assert!(center["board"]["columns"]["done"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["taskId"] == worker_done.task_id));
    let board_dead_item = center["board"]["columns"]["pending"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["taskId"] == blocked_by_dead.task_id)
        .expect("blocked_by_dead item in board.columns.pending");
    assert_eq!(board_dead_item["deadProducer"], true);
    assert!(board_dead_item["waitingReason"]
        .as_str()
        .is_some_and(|s| !s.is_empty()));
    assert!(board_dead_item["recoveryOwner"]
        .as_str()
        .is_some_and(|s| !s.is_empty()));

    // Members: management (Explicit + Implicit) and execution (Worker dual statuses)
    let mgmt = center["members"]["management"].as_array().unwrap();
    assert!(mgmt.iter().any(|m| m["role"] == "explicit" && m["agentKey"] == explicit));
    assert!(mgmt.iter().any(|m| m["role"] == "implicit" && m["agentKey"] == implicit));
    let exec = center["members"]["execution"].as_array().unwrap();
    let pending_rev_member = exec
        .iter()
        .find(|m| m["taskId"] == worker_pending_review.task_id)
        .expect("submitted worker in execution members");
    assert_eq!(pending_rev_member["businessStatus"], "pending_review");
    assert_eq!(pending_rev_member["runtimeStatus"], "released");
    let wait_dep_member = exec
        .iter()
        .find(|m| m["taskId"] == worker_waiting_dep.task_id)
        .expect("dependency-waiting worker in execution members");
    assert_eq!(wait_dep_member["businessStatus"], "waiting_dependency");
    assert_eq!(wait_dep_member["runtimeStatus"], "not_started");

    // Graph: distinguishes decomposition vs dependency edges + highlights deadProducer
    let edges = center["graph"]["edges"].as_array().unwrap();
    assert!(edges.iter().any(|e| {
        e["kind"] == "decomposition"
            && e["from"] == leader_task.task_id
            && e["to"] == worker_running.task_id
    }));
    assert!(edges.iter().any(|e| {
        e["kind"] == "dependency"
            && e["from"] == worker_running.task_id
            && e["to"] == worker_waiting_dep.task_id
    }));
    let nodes = center["graph"]["nodes"].as_array().unwrap();
    let dead_node = nodes
        .iter()
        .find(|n| n["taskId"] == blocked_by_dead.task_id)
        .expect("blocked_by_dead node in graph");
    assert_eq!(dead_node["deadProducer"], true);
    assert!(dead_node["recoveryOwner"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(dead_node["waitingReason"].as_str().is_some_and(|s| !s.is_empty()));

    // Verify ?rootTaskId= scoping & /api/query/project/center parity
    let scoped: Value = client
        .get(format!(
            "{base}/api/projects/{proj_id}/center?rootTaskId={}",
            root_task.task_id
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(scoped["board"]["scope"], "task");
    assert_eq!(scoped["board"]["rootTaskId"], root_task.task_id);
    assert_eq!(scoped["board"]["leader"], implicit);
    assert_eq!(scoped["board"]["counts"]["all"], 8);

    let via_query: Value = client
        .get(format!(
            "{base}/api/query/project/center?id={proj_id}&rootTaskId={}",
            root_task.task_id
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(via_query["board"]["counts"]["all"], 8);
    assert_eq!(via_query["projectId"], proj_id);

    // Verify GET /api/system/ui-schema exposes projectCenterTabs & dual member statuses
    let schema: Value = client
        .get(format!("{base}/api/system/ui-schema"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let tabs = schema["projectCenterTabs"].as_array().unwrap();
    assert_eq!(tabs.len(), 9);
    let tab_ids: Vec<&str> = tabs.iter().filter_map(|t| t["id"].as_str()).collect();
    assert_eq!(
        tab_ids,
        vec![
            "overview", "board", "members", "graph", "design", "bugs", "tickets", "patrol",
            "browser"
        ]
    );
    assert_eq!(
        schema["memberBusinessStatuses"]["waiting_dependency"]["badgeCls"],
        "pc-biz-waiting"
    );
    assert_eq!(
        schema["memberRuntimeStatuses"]["released"]["badgeCls"],
        "pc-rt-released"
    );

    handle.abort();
}
