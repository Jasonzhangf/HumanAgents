//! Focused HTTP blackbox tests for Unified Project Center Projection API:
//! - `GET /api/projects/{project_id}/center` and `GET /api/query/project/center`
//! - Optional `?rootTaskId=` Leader subgraph scope filter
//! - Real requirements goal, real node-count progress, strict passive `needsAttention`
//! - Dual Member status (`businessStatus` vs `runtimeStatus`), Graph decomposition vs dependency edges + deadProducer
//! - `GET /api/system/ui-schema` `projectCenterTabs` + dual member status metadata
use ha_runtime::EscalateBlockedOptionsInput;

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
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
    let ws = rt.create_workspace_with_machine("CenterDemo", &ws_dir.display().to_string(), None, None);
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
                write_scope: vec!["crates/ha-operators/src/subjects/s11_project_center/project_center_op.rs".into()],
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

    // 5. Verified delivered task WITHOUT output/reportPath -> summary-only MUST have fullContentAvailable == false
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

    // 5b. Verified delivered task WITH real model.text output -> deliverableContent populated & fullContentAvailable == true
    let worker_rich_deliverable = rt
        .create_task(
            TaskCreateInput {
                title: "完整产出交付物".into(),
                directive: "输出完整设计文档".into(),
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
    let rich_output = "# Full Architecture Deliverable\n\nDetailed module contracts and verification steps.";
    rt.store
        .append(
            &rt.store.journal_path(&worker_rich_deliverable.task_id),
            "model.text",
            BTreeMap::from([("text".into(), json!(rich_output))]),
        )
        .unwrap();
    rt.store
        .append(
            &rt.store.journal_path(&worker_rich_deliverable.task_id),
            "checkpoint",
            BTreeMap::from([
                ("checkpointId".into(), json!("ckpt-rich-1")),
                ("outcome".into(), json!("succeeded")),
                ("summary".into(), json!("已输出完整架构文档")),
                ("turnCount".into(), json!(1)),
            ]),
        )
        .unwrap();
    rt.store
        .append(
            &rt.store.journal_path(&worker_rich_deliverable.task_id),
            "task.closed",
            BTreeMap::from([
                ("outcome".into(), json!("succeeded")),
                ("closedBy".into(), json!(implicit)),
                ("deliveryOutcome".into(), json!("verified_delivered")),
            ]),
        )
        .unwrap();

    // 5c. Stopped worker under leader_task -> counted in board.counts.stopped & ended, NEVER in counts.done
    let worker_stopped = rt
        .create_task(
            TaskCreateInput {
                title: "已中止探索任务".into(),
                directive: "模拟停止".into(),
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
            &rt.store.journal_path(&worker_stopped.task_id),
            "task.closed",
            BTreeMap::from([
                ("outcome".into(), json!("stopped")),
                ("closedBy".into(), json!(implicit)),
                ("summary".into(), json!("人工中止")),
            ]),
        )
        .unwrap();

    // 5d. Dedicated waiting Reviewer (separate canonical identity (implicit, reviewer)) -> tests waiting/runtime separation
    let reviewer_waiting_dep = rt
        .create_task(
            TaskCreateInput {
                title: "独立审查等待上游".into(),
                directive: "等待后端 API 完成后审查".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(leader_task.task_id.clone()),
                creator_id: Some(implicit.clone()),
                agent_key: Some(implicit.clone()),
                initial_owner: Some(implicit.clone()),
                subagent_role: Some(SubagentRole::Reviewer),
                task_kind: Some(TaskKind::Fast),
                depends_on: vec![worker_running.task_id.clone()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // 5e. Historical terminal root task -> MUST appear in overview.historicalGoals, NEVER in overview.workGoals
    let historical_root = rt
        .create_task(
            TaskCreateInput {
                title: "历史已结案根目标".into(),
                directive: "已完成的历史目标".into(),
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
    rt.store
        .append(
            &rt.store.journal_path(&historical_root.task_id),
            "task.closed",
            BTreeMap::from([
                ("outcome".into(), json!("succeeded")),
                ("closedBy".into(), json!("user")),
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

    let closed_stopped_hist = rt
        .create_task(
            TaskCreateInput {
                title: "已取消的历史旧规划".into(),
                directive: "已停止历史子任务，不再阻塞等待上游".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(leader_task.task_id.clone()),
                creator_id: Some(implicit.clone()),
                agent_key: Some(implicit.clone()),
                initial_owner: Some(implicit.clone()),
                subagent_role: Some(SubagentRole::Reviewer),
                task_kind: Some(TaskKind::Search),
                depends_on: vec![failed_upstream.task_id.clone()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    rt.store
        .append(
            &rt.store.journal_path(&closed_stopped_hist.task_id),
            "task.closed",
            BTreeMap::from([
                ("outcome".into(), json!("stopped")),
                ("closedBy".into(), json!(explicit.clone())),
                ("summary".into(), json!("负责人确认取消该旧规划")),
            ]),
        )
        .unwrap();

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
    rt.escalate_task_blocked_with_options_ex(EscalateBlockedOptionsInput { task_id: &explicit_ask.task_id, kind: ApprovalKind::Feedback, reason: "请确认是否启用增量发布？", options: &["立即启用".into(), "暂缓".into()], requested_by: &explicit, multi_select: false, capability: None })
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

    // Rebuild runtime state without mutating fixture tasks via boot recovery
    let rt = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(root.0.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        true,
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

    let app = ha_server::build_router_with_options(rt, None, std::sync::Arc::new(ha_server::auth::AllowAllPolicy));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = reqwest::Client::new();
    let base = format!("http://{addr}");

    // Verify GET /api/query/project/center
    let center: Value = client
        .get(format!("{base}/api/query/project/center?id={proj_id}"))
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

    // Overview: workGoals contains active roots ONLY (never historical_root), historicalGoals has historical_root
    let goals = center["overview"]["workGoals"].as_array().unwrap();
    assert!(
        !goals.iter().any(|g| g["rootTaskId"] == historical_root.task_id),
        "terminal root must NOT appear in active workGoals"
    );
    let hist_goals = center["overview"]["historicalGoals"].as_array().unwrap();
    assert!(
        hist_goals.iter().any(|g| g["rootTaskId"] == historical_root.task_id && g["isActive"] == false),
        "terminal root must appear in historicalGoals"
    );
    let root_goal = goals
        .iter()
        .find(|g| g["rootTaskId"] == root_task.task_id)
        .expect("root workGoal must exist");
    assert_eq!(root_goal["leader"], implicit);
    assert_eq!(root_goal["isActive"], true);
    assert_eq!(root_goal["doneNodes"], 2);
    assert_eq!(root_goal["totalNodes"], 12);

    // Unified Leader across Overview, Board, and Graph (primary active root agrees across all 3)
    let graph_leaders = center["graph"]["leaders"].as_array().unwrap();
    assert_eq!(graph_leaders[0]["isActive"], true);
    assert_eq!(center["board"]["leader"], goals[0]["leader"]);
    assert_eq!(center["board"]["leader"], graph_leaders[0]["leader"]);
    assert_ne!(center["board"]["leader"], "user");
    let graph_root_leader = graph_leaders
        .iter()
        .find(|l| l["rootTaskId"] == root_task.task_id)
        .unwrap();
    assert_eq!(graph_root_leader["leader"], implicit);
    assert_eq!(graph_root_leader["isActive"], true);
    let graph_hist_leader = graph_leaders
        .iter()
        .find(|l| l["rootTaskId"] == historical_root.task_id)
        .unwrap();
    assert_eq!(graph_hist_leader["isActive"], false);

    // Overview: recentDeliverables truthful fullContentAvailable & deliverableContent
    let delivs = center["overview"]["recentDeliverables"].as_array().unwrap();
    let summary_only_deliv = delivs
        .iter()
        .find(|d| d["taskId"] == worker_done.task_id)
        .expect("worker_done in recentDeliverables");
    assert_eq!(summary_only_deliv["deliveryOutcome"], "verified_delivered");
    assert_eq!(summary_only_deliv["fullContentAvailable"], false);
    assert!(summary_only_deliv["deliverableContent"].is_null());

    let rich_deliv = delivs
        .iter()
        .find(|d| d["taskId"] == worker_rich_deliverable.task_id)
        .expect("worker_rich_deliverable in recentDeliverables");
    assert_eq!(rich_deliv["fullContentAvailable"], true);
    assert_eq!(rich_deliv["deliverableContent"], rich_output);

    // Board: 4 columns with separated done vs ended / failed / stopped counts + terminalOutcome metadata
    assert_eq!(center["board"]["scope"], "project");
    assert!(center["board"]["columns"]["pending_review"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["taskId"] == worker_pending_review.task_id));
    let done_col = center["board"]["columns"]["done"].as_array().unwrap();
    assert!(done_col.iter().any(|t| t["taskId"] == worker_done.task_id && t["terminalOutcome"] == "succeeded"));
    assert!(done_col.iter().any(|t| t["taskId"] == failed_upstream.task_id && t["terminalOutcome"] == "failed"));
    assert!(done_col.iter().any(|t| t["taskId"] == worker_stopped.task_id && t["terminalOutcome"] == "stopped"));
    assert_eq!(center["board"]["counts"]["done"], 3); // worker_done + worker_rich_deliverable + historical_root
    assert_eq!(center["board"]["counts"]["failed"], 1);
    assert_eq!(center["board"]["counts"]["stopped"], 2);
    assert_eq!(center["board"]["counts"]["ended"], 6);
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

    // Members: management (Explicit + Implicit) and deduplicated execution members with waiting/runtime separation
    let mgmt = center["members"]["management"].as_array().unwrap();
    assert!(mgmt.iter().any(|m| m["role"] == "explicit" && m["agentKey"] == explicit));
    assert!(mgmt.iter().any(|m| m["role"] == "implicit" && m["agentKey"] == implicit));
    let exec = center["members"]["execution"].as_array().unwrap();
    let implicit_workers: Vec<&Value> = exec
        .iter()
        .filter(|m| m["agentKey"] == implicit && m["role"] == "worker")
        .collect();
    assert_eq!(
        implicit_workers.len(),
        1,
        "all active + historical worker tasks under {implicit} must deduplicate into 1 member entry, got {implicit_workers:?}"
    );
    assert_eq!(implicit_workers[0]["taskId"], worker_pending_review.task_id);
    assert_eq!(implicit_workers[0]["scope"], json!(["crates/ha-operators/src/subjects/s11_project_center/project_center_op.rs"]));
    assert_eq!(implicit_workers[0]["businessStatus"], "pending_review");
    assert_eq!(implicit_workers[0]["runtimeStatus"], "released");

    let wait_dep_reviewer = exec
        .iter()
        .find(|m| m["agentKey"] == implicit && m["role"] == "reviewer")
        .expect("waiting reviewer member in execution members");
    assert_eq!(wait_dep_reviewer["currentTaskId"], reviewer_waiting_dep.task_id);
    assert_eq!(wait_dep_reviewer["currentTaskTitle"], reviewer_waiting_dep.title);
    assert_eq!(wait_dep_reviewer["scope"], json!([]));
    assert!(wait_dep_reviewer["waitingReason"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(wait_dep_reviewer["lastProgress"].as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(wait_dep_reviewer["businessStatus"], "waiting_dependency");
    assert_eq!(wait_dep_reviewer["runtimeStatus"], "not_started");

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
    assert_eq!(dead_node["localDepStatus"], "blocked_dead_upstream");
    assert_eq!(dead_node["onCriticalPath"], true);
    assert!(matches!(dead_node["inSocket"].as_str(), Some("critical_dead" | "dep_dead")));
    assert!(dead_node["semanticTitle"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(dead_node["semanticRoleLabel"].as_str().is_some_and(|s| !s.is_empty()));

    // Graph also projects semantic decomposition trees, global summary, critical path & edge visualKind
    let global_summary = &center["graph"]["globalSummary"];
    assert_eq!(global_summary["globalStatus"], "critical_blocked");
    assert!(global_summary["totalTrees"].as_u64().unwrap_or(0) >= 2);
    assert!(global_summary["deadNodes"].as_u64().unwrap_or(0) >= 1);
    let trees = center["graph"]["trees"].as_array().unwrap();
    let active_tree = trees
        .iter()
        .find(|t| t["rootTaskId"] == root_task.task_id)
        .expect("root_task tree in graph.trees");
    assert_eq!(active_tree["globalStatus"], "critical_blocked");
    assert_eq!(active_tree["isActive"], true);
    assert!(!active_tree["criticalPathNodeIds"].as_array().unwrap().is_empty());
    assert!(edges.iter().any(|e| {
        e["visualKind"] == "critical_dead" && e["onCriticalPath"] == true
    }));

    let closed_hist_node = nodes
        .iter()
        .find(|n| n["taskId"] == closed_stopped_hist.task_id)
        .expect("closed_stopped_hist node in graph");
    assert_eq!(
        closed_hist_node["deadProducer"], false,
        "closed+stopped historical task must NOT trigger false deadProducer alerts"
    );
    assert!(
        closed_hist_node["waitingReason"].is_null(),
        "closed+stopped historical task must NOT show waitingReason"
    );

    // Verify ?rootTaskId= scoping & /api/query/project/center
    let scoped: Value = client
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
    assert_eq!(scoped["board"]["scope"], "task");
    assert_eq!(scoped["board"]["rootTaskId"], root_task.task_id);
    assert_eq!(scoped["board"]["leader"], implicit);
    assert_eq!(scoped["board"]["counts"]["all"], 12);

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
    assert_eq!(via_query["board"]["counts"]["all"], 12);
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

#[tokio::test]
async fn idle_project_reports_empty_work_goals_and_dynamic_leader_override_unifies_views() {
    let root = TestRoot(
        std::env::temp_dir().join(format!("ha-pc-idle-leader-{}", uuid::Uuid::new_v4().simple())),
    );
    std::fs::create_dir_all(&root.0).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let ws = rt.create_workspace_with_machine("IdleLeaderDemo", &root.0.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit = ha_types::default_explicit_agent_for_project(&proj_id);
    let implicit = ha_types::default_implicit_agent_for_project(&proj_id);

    // 1. Only terminal root exists -> idle project reports workGoals.len() == 0, historicalGoals.len() == 1
    let hist = rt
        .create_task(
            TaskCreateInput {
                title: "已关闭历史目标".into(),
                directive: "历史记录".into(),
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
    rt.store
        .append(
            &rt.store.journal_path(&hist.task_id),
            "task.closed",
            BTreeMap::from([
                ("outcome".into(), json!("succeeded")),
                ("closedBy".into(), json!("user")),
            ]),
        )
        .unwrap();
    let rt_rebuilt = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(root.0.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        false,
    );
    let idle_proj = rt_rebuilt.project_center_projection(&proj_id, None, None);
    assert_eq!(idle_proj["overview"]["workGoals"].as_array().unwrap().len(), 0);
    assert_eq!(idle_proj["overview"]["historicalGoals"].as_array().unwrap().len(), 1);
    assert_eq!(idle_proj["board"]["leader"], explicit);

    // 2. Active root with explicit `leaderAgentKey` overrides child delegation across Overview, Board, and Graph
    let held_root = rt
        .create_task(
            TaskCreateInput {
                title: "动态 Leader 测试目标".into(),
                directive: "Explicit 显式持单作为 Leader".into(),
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
    // Even if an implicit child exists, explicit `leaderAgentKey` on root takes precedence
    let _child = rt
        .create_task(
            TaskCreateInput {
                title: "协助子任务".into(),
                directive: "子任务".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(held_root.task_id.clone()),
                creator_id: Some(explicit.clone()),
                agent_key: Some(implicit.clone()),
                initial_owner: Some(implicit.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    rt.store
        .append(
            &rt.store.journal_path(&held_root.task_id),
            "task.updated",
            BTreeMap::from([("leaderAgentKey".into(), json!(explicit))]),
        )
        .unwrap();

    let app = ha_server::build_router_with_options(KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(root.0.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        false,
    ), None, std::sync::Arc::new(ha_server::auth::AllowAllPolicy));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let center: Value = reqwest::Client::new()
        .get(format!("http://{addr}/api/query/project/center?id={proj_id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let wg = center["overview"]["workGoals"].as_array().unwrap();
    assert_eq!(wg.len(), 1);
    assert_eq!(wg[0]["rootTaskId"], held_root.task_id);
    assert_eq!(wg[0]["leader"], explicit);
    assert_eq!(center["board"]["leader"], explicit);
    let leaders = center["graph"]["leaders"].as_array().unwrap();
    assert_eq!(leaders[0]["rootTaskId"], held_root.task_id);
    assert_eq!(leaders[0]["leader"], explicit);
    assert_eq!(leaders[0]["isActive"], true);
    assert_eq!(leaders[1]["rootTaskId"], hist.task_id);
    assert_eq!(leaders[1]["isActive"], false);

    handle.abort();
}

#[tokio::test]
async fn project_center_swarm_board_endpoints_and_task_switch_model_work_end_to_end() {
    let root = TestRoot(
        std::env::temp_dir().join(format!("ha-pc-swarm-{}", uuid::Uuid::new_v4().simple())),
    );
    std::fs::create_dir_all(&root.0).unwrap();
    let rt = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(root.0.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        false,
    );
    let ws = rt.create_workspace_with_machine("pc-swarm", &root.0.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let implicit = ha_types::default_implicit_agent_for_project(&proj_id);

    let root_task = rt
        .create_task(
            TaskCreateInput {
                title: "Swarm Root Goal".into(),
                directive: "orchestrate members".into(),
                project_id: Some(proj_id.clone()),
                leader_agent_key: Some(implicit.clone()),
                creator_id: Some(implicit.clone()),
                agent_key: Some(implicit.clone()),
                initial_owner: Some(implicit.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let worker = rt
        .create_task(
            TaskCreateInput {
                title: "Worker Peer".into(),
                directive: "implement and post screenshot".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(root_task.task_id.clone()),
                subagent_role: Some(SubagentRole::Worker),
                creator_id: Some(implicit.clone()),
                agent_key: Some(implicit.clone()),
                initial_owner: Some(implicit.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let app = ha_server::build_router_with_options(std::sync::Arc::clone(&rt), None, std::sync::Arc::new(ha_server::auth::AllowAllPolicy));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = reqwest::Client::new();

    // 1. POST /api/op/project/{id} op=swarm_post wakes mentioned worker
    let op_post: Value = client
        .post(format!("http://{addr}/api/op/project/{proj_id}"))
        .json(&json!({
            "op": "swarm_post",
            "rootTaskId": root_task.task_id,
            "text": "@worker please report visual verification status"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(op_post["ok"], true);
    assert_eq!(op_post["seq"], 1);
    assert!(op_post["wokenTaskIds"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v == &worker.task_id));

    // 2. POST /api/op/project/{id} op=swarm_post parses Screenshot: visual timeline
    let rest_post_res = client
        .post(format!("http://{addr}/api/op/project/{proj_id}"))
        .json(&json!({
            "op": "swarm_post",
            "rootTaskId": root_task.task_id,
            "text": "Visual check done.\nScreenshot: /tmp/pc-swarm-shot.png | Dark mode card contrast verified"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(rest_post_res.status().as_u16(), 200);
    let rest_post: Value = rest_post_res.json().await.unwrap();
    assert_eq!(rest_post["seq"], 2);
    assert_eq!(rest_post["screenshots"].as_array().unwrap().len(), 1);

    // 3. GET /api/projects/{id}/swarm-board and GET /api/projects/{id}/center expose swarmBoard
    let board_res: Value = client
        .get(format!("http://{addr}/api/projects/{proj_id}/swarm-board"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(board_res["headSeq"], 2);
    assert_eq!(board_res["screenshots"].as_array().unwrap().len(), 1);
    assert_eq!(board_res["roster"].as_array().unwrap().len(), 2);

    // 3b. Worker posts a silent persistent note; HTTP query filters by kind=note & fromTaskId
    // and projects latestNotesByTask + roster[].latestNote.
    rt.post_swarm_board_message(
        &root_task.task_id,
        (Some(&worker.task_id), "Worker Peer", "worker"),
        ("note", "pitfall: read nested data.tasksVersion"),
        &[],
    )
    .unwrap();
    let filtered_board: Value = client
        .get(format!(
            "http://{addr}/api/projects/{proj_id}/swarm-board?kind=note&fromTaskId={}&includeRoster=true",
            worker.task_id
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(filtered_board["messages"].as_array().unwrap().len(), 1);
    assert_eq!(filtered_board["messages"][0]["kind"], "note");
    assert_eq!(
        filtered_board["latestNotesByTask"][&worker.task_id]["text"],
        "pitfall: read nested data.tasksVersion"
    );
    let worker_roster = filtered_board["roster"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["taskId"] == worker.task_id)
        .unwrap();
    assert_eq!(
        worker_roster["latestNote"]["text"],
        "pitfall: read nested data.tasksVersion"
    );

    let center: Value = client
        .get(format!("http://{addr}/api/query/project/center?id={proj_id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(center["swarmBoard"]["headSeq"], 3);
    assert_eq!(center["swarmBoard"]["messages"].as_array().unwrap().len(), 3);

    // 4. POST /api/op/task/{id} op=switch_model on a fresh non-running task succeeds cleanly
    let switch_target = rt
        .create_task(
            TaskCreateInput {
                title: "Model Switch Target".into(),
                directive: "waiting for provider switch".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: None,
                creator_id: Some(implicit.clone()),
                agent_key: Some(implicit.clone()),
                initial_owner: Some(implicit.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let switch_res: Value = client
        .post(format!("http://{addr}/api/op/task/{}", switch_target.task_id))
        .json(&json!({
            "op": "switch_model",
            "providerId": "rcc-anthropic",
            "model": "claude-sonnet-4-6",
            "reason": "e2e model switch"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(switch_res["ok"], true, "switch_res={switch_res}");
    assert_eq!(switch_res["providerId"], "rcc-anthropic");
    assert_eq!(switch_res["modelOverride"], "claude-sonnet-4-6");

    handle.abort();
}

#[tokio::test]
async fn memory_audit_tasks_remain_isolated_from_explicit_state_and_project_center() {
    let root = TestRoot(
        std::env::temp_dir().join(format!("ha-pc-mem-iso-{}", uuid::Uuid::new_v4().simple())),
    );
    std::fs::create_dir_all(&root.0).unwrap();
    let rt = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(root.0.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        false,
    );
    let ws = rt.create_workspace_with_machine("mem-iso-ws", &root.0.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit = ha_types::default_explicit_agent_for_project(&proj_id);
    let memory_agent = ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Memory);

    let mem_task = rt
        .create_task(
            TaskCreateInput {
                title: "[记忆审计:task-deadbeef] Background Memory Scan".into(),
                directive: "silent memory audit".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(memory_agent.clone()),
                initial_owner: Some(memory_agent.clone()),
                task_category: Some(ha_types::TaskCategory::MemoryAudit),
                dispatch_purpose: Some(ha_types::DispatchPurpose {
                    kind: ha_types::DispatchPurposeKind::MemoryAudit,
                    source_task_id: None,
                    target_id: None,
                    scope_ids: Vec::new(),
                    memory_review_trigger: None,
                    reconcile_scope: None,
                }),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let app = ha_server::build_router_with_options(std::sync::Arc::clone(&rt), None, std::sync::Arc::new(ha_server::auth::AllowAllPolicy));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = reqwest::Client::new();
    let exp_state: Value = client
        .get(format!("http://{addr}/api/agents/{explicit}/state"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let exp_ids: Vec<&str> = exp_state["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["taskId"].as_str())
        .collect();
    assert!(
        !exp_ids.contains(&mem_task.task_id.as_str()),
        "MemoryAudit task must NOT appear in Explicit agent state: {exp_ids:?}"
    );

    let mem_state: Value = client
        .get(format!("http://{addr}/api/agents/{memory_agent}/state"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mem_ids: Vec<&str> = mem_state["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["taskId"].as_str())
        .collect();
    assert!(
        mem_ids.contains(&mem_task.task_id.as_str()),
        "MemoryAudit task must remain visible in its own :memory agent state"
    );

    let center: Value = client
        .get(format!("http://{addr}/api/query/project/center?id={proj_id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(center["overview"]["executingNow"].as_array().unwrap().len(), 0);
    assert_eq!(center["overview"]["workGoals"].as_array().unwrap().len(), 0);
    assert_eq!(center["board"]["counts"]["all"], 0);

    handle.abort();
}

#[tokio::test]
async fn http_session_slash_commands_compact_clear_new_and_cache_invalidation() {
    let root = TestRoot(
        std::env::temp_dir().join(format!("ha-slash-http-{}", uuid::Uuid::new_v4().simple())),
    );
    std::fs::create_dir_all(&root.0).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let ws = rt.create_workspace_with_machine("SlashHttpDemo", &root.0.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit = ha_types::default_explicit_agent_for_project(&proj_id);
    let encoded_explicit = explicit.replace(':', "%3A");

    let app = ha_server::build_router_with_options(std::sync::Arc::clone(&rt), None, std::sync::Arc::new(ha_server::auth::AllowAllPolicy));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = reqwest::Client::new();
    let base = format!("http://{addr}");

    // Seed conversation
    for q in ["what is status?", "any blockers?"] {
        let res = client
            .post(format!("{base}/api/chat"))
            .json(&json!({ "agentKey": explicit, "input": q }))
            .send()
            .await
            .unwrap();
        assert!(res.status().is_success());
    }
    let hist_before: Value = client
        .get(format!("{base}/api/chat/history?agentKey={encoded_explicit}&limit=50"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let prev_seq = hist_before["latestSeq"].as_u64().unwrap();
    assert_eq!(hist_before["messages"].as_array().unwrap().len(), 4);

    // /compact via POST /api/chat -> GET /api/chat/history?sinceSeq=prev_seq MUST return full refreshed view (`incremental=false`)
    let compact_resp: Value = client
        .post(format!("{base}/api/chat"))
        .json(&json!({ "agentKey": explicit, "input": "/compact 聚焦重点" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(compact_resp["decision"]["command"], "compact");
    assert_eq!(compact_resp["decision"]["compactedCount"], 4);

    let hist_compact: Value = client
        .get(format!(
            "{base}/api/chat/history?agentKey={encoded_explicit}&sinceSeq={prev_seq}&limit=50",
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(hist_compact["incremental"], false);
    assert_eq!(hist_compact["messages"].as_array().unwrap().len(), 1);
    assert_eq!(hist_compact["messages"][0]["data"]["isCompactionSummary"], true);

    // /new via POST /api/chat
    let new_resp: Value = client
        .post(format!("{base}/api/chat"))
        .json(&json!({ "agentKey": explicit, "input": "/new 新阶段" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(new_resp["decision"]["command"], "new");
    let hist_new: Value = client
        .get(format!("{base}/api/chat/history?agentKey={encoded_explicit}&limit=50"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(hist_new["messages"].as_array().unwrap().len(), 1);
    assert_eq!(hist_new["messages"][0]["data"]["isSessionBoundary"], true);

    // /clear via POST /api/chat
    let clear_resp: Value = client
        .post(format!("{base}/api/chat"))
        .json(&json!({ "agentKey": explicit, "input": "/clear" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(clear_resp["decision"]["command"], "clear");
    let hist_clear: Value = client
        .get(format!("{base}/api/chat/history?agentKey={encoded_explicit}&limit=50"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(hist_clear["messages"].as_array().unwrap().len(), 0);

    handle.abort();
}

#[tokio::test]
async fn project_center_incremental_sections_pagination_wakeup_filter_and_memory_summary() {
    let root = TestRoot(
        std::env::temp_dir().join(format!("ha-pc-incr-{}", uuid::Uuid::new_v4().simple())),
    );
    std::fs::create_dir_all(&root.0).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let ws = rt.create_workspace_with_machine("IncrWs", &root.0.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit = ha_types::default_explicit_agent_for_project(&proj_id);

    // 1. Seed wakeup/diagnostic reminder tasks that MUST be excluded from Overview & Board.
    let wakeup_relay = rt
        .create_task(
            TaskCreateInput {
                title: "持票唤醒推进：检查启动遗留".into(),
                directive: "检查遗留".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit.clone()),
                initial_owner: Some(explicit.clone()),
                task_category: Some(ha_types::TaskCategory::WakeupRelay),
                dispatch_purpose: Some(ha_types::DispatchPurpose {
                    kind: ha_types::DispatchPurposeKind::WakeupRelay,
                    source_task_id: None,
                    target_id: None,
                    scope_ids: Vec::new(),
                    memory_review_trigger: None,
                    reconcile_scope: None,
                }),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let boot_monitor = rt
        .create_task(
            TaskCreateInput {
                title: "[生命周期守护唤醒] 重启恢复核查".into(),
                directive: "重启核查".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("framework-monitor".into()),
                agent_key: Some(explicit.clone()),
                initial_owner: Some(explicit.clone()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // 2. Seed 3 closed historical root tasks (distinct timestamps via updated_at order).
    let mut closed_titles = Vec::new();
    for idx in 1..=3 {
        let t = rt
            .create_task(
                TaskCreateInput {
                    title: format!("历史里程碑目标 #{idx}"),
                    directive: format!("完成目标 {idx}"),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(explicit.clone()),
                    initial_owner: Some(explicit.clone()),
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
                &rt.store.journal_path(&t.task_id),
                "task.closed",
                BTreeMap::from([
                    ("outcome".into(), json!("succeeded")),
                    ("closedBy".into(), json!(explicit)),
                    ("deliveryOutcome".into(), json!("verified_delivered")),
                ]),
            )
            .unwrap();
        closed_titles.push(t.title);
    }

    // 3. Seed one active root task and pending memory approvals (1 global, 1 project).
    let active_root = rt
        .create_task(
            TaskCreateInput {
                title: "当前活跃主目标".into(),
                directive: "持续执行中".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit.clone()),
                initial_owner: Some(explicit.clone()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // Reload runtime so task.closed entries are folded into snapshots cleanly.
    let rt = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(root.0.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        false,
    );
    rt.propose_memory_for_approval(ha_types::MemoryTargetScope::GlobalMemory, None, None, "全局记忆建议", "全局记忆内容")
        .expect("global memory proposal");
    rt.propose_memory_for_approval(ha_types::MemoryTargetScope::ProjectMemory, Some(&proj_id), None, "项目记忆建议", "项目记忆内容")
        .expect("project memory proposal");

    let app = ha_server::build_router_with_options(std::sync::Arc::clone(&rt), None, std::sync::Arc::new(ha_server::auth::AllowAllPolicy));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = reqwest::Client::new();
    let base = format!("http://{addr}");

    // A. Overview section only + history pagination + wakeup exclusion.
    let ov_page1: Value = client
        .get(format!(
            "{base}/api/query/project/center?id={proj_id}&section=overview&historyLimit=2&historyOffset=0"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ov_page1["ok"], true);
    assert_eq!(ov_page1["unchanged"], false);
    assert_eq!(ov_page1["section"], "overview");
    assert!(ov_page1.get("board").is_none(), "section=overview must omit board");
    assert!(ov_page1.get("members").is_none(), "section=overview must omit members");
    assert_eq!(ov_page1["overview"]["historicalGoalsTotal"], 3);
    assert_eq!(ov_page1["overview"]["historicalGoalsHasMore"], true);
    assert_eq!(ov_page1["overview"]["historicalGoals"].as_array().unwrap().len(), 2);
    let work_ids: Vec<&str> = ov_page1["overview"]["workGoals"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|g| g["rootTaskId"].as_str())
        .collect();
    assert_eq!(work_ids, vec![active_root.task_id.as_str()]);
    assert!(!work_ids.contains(&wakeup_relay.task_id.as_str()));
    assert!(!work_ids.contains(&boot_monitor.task_id.as_str()));

    let ov_page2: Value = client
        .get(format!(
            "{base}/api/query/project/center?id={proj_id}&section=overview&historyLimit=2&historyOffset=2"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ov_page2["overview"]["historicalGoals"].as_array().unwrap().len(), 1);
    assert_eq!(ov_page2["overview"]["historicalGoalsHasMore"], false);

    // B. Incremental sinceVersion short-circuit returns unchanged: true.
    let proj_ver = ov_page1["projectVersion"].as_str().unwrap();
    let encoded_ver = proj_ver.replace(':', "%3A");
    let ov_same: Value = client
        .get(format!(
            "{base}/api/query/project/center?id={proj_id}&section=overview&historyLimit=2&historyOffset=0&sinceVersion={encoded_ver}"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ov_same["ok"], true);
    assert_eq!(ov_same["unchanged"], true);
    assert_eq!(ov_same["projectVersion"], proj_ver);
    assert!(ov_same.get("overview").is_none());

    // C. Board section only + done pagination (counts stay complete).
    let board_p1: Value = client
        .get(format!(
            "{base}/api/query/project/center?id={proj_id}&section=board&doneLimit=2&doneOffset=0"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(board_p1["section"], "board");
    assert!(board_p1.get("overview").is_none());
    assert!(board_p1.get("members").is_none());
    assert_eq!(board_p1["board"]["counts"]["ended"], 3);
    assert_eq!(board_p1["board"]["counts"]["done"], 3);
    assert_eq!(board_p1["board"]["doneTotal"], 3);
    assert_eq!(board_p1["board"]["doneHasMore"], true);
    assert_eq!(board_p1["board"]["columns"]["done"].as_array().unwrap().len(), 2);

    let board_p2: Value = client
        .get(format!(
            "{base}/api/query/project/center?id={proj_id}&section=board&doneLimit=2&doneOffset=2"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(board_p2["board"]["doneHasMore"], false);
    assert_eq!(board_p2["board"]["columns"]["done"].as_array().unwrap().len(), 1);

    // D. Lightweight pending memory summary endpoint.
    let mem_sum: Value = client
        .get(format!("{base}/api/memory/pending?summaryOnly=true"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(mem_sum["ok"], true);
    assert_eq!(mem_sum["summaryOnly"], true);
    assert_eq!(mem_sum["total"], 2);
    assert_eq!(mem_sum["globalTotal"], 1);
    assert_eq!(mem_sum["byProject"][&proj_id], 1);

    handle.abort();
}

#[tokio::test]
async fn global_ceo_project_center_aggregates_projects_with_source_attribution_and_tiers() {
    let root = TestRoot(
        std::env::temp_dir().join(format!("ha-pc-ceo-scope-{}", uuid::Uuid::new_v4().simple())),
    );
    let alpha_dir = root.0.join("alpha");
    let beta_dir = root.0.join("beta");
    std::fs::create_dir_all(&alpha_dir).unwrap();
    std::fs::create_dir_all(&beta_dir).unwrap();
    let report_path = alpha_dir.join("alpha-report.md");
    std::fs::write(&report_path, "# Alpha 交付报告\n已完成真实回归。").unwrap();

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let ws_alpha = rt.create_workspace_with_machine("AlphaApp", &alpha_dir.display().to_string(), None, None);
    let ws_beta = rt.create_workspace_with_machine("BetaService", &beta_dir.display().to_string(), None, None);
    let alpha_id = ws_alpha.projects[0].id.clone();
    let beta_id = ws_beta.projects[0].id.clone();
    let alpha_explicit = ha_types::default_explicit_agent_for_project(&alpha_id);
    let beta_implicit = ha_types::default_implicit_agent_for_project(&beta_id);

    // 1. Cross-project task sitting in global scope with noisy wrapper & suffix
    let cross_task = rt
        .create_task(
            TaskCreateInput {
                title: "收到消息唤醒：[派发协助] 修好登录按钮（HA-ERR-EXEC-001）".into(),
                directive: "等待 CEO 复核".into(),
                project_id: Some("global".into()),
                creator_id: Some(alpha_explicit.clone()),
                agent_key: Some(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
                initial_owner: Some(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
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
            &rt.store.journal_path(&cross_task.task_id),
            "task.updated",
            BTreeMap::from([(
                "deliveryOutcome".into(),
                Value::String(DeliveryOutcome::ExecutedPendingReview.as_str().into()),
            )]),
        )
        .unwrap();
    rt.store
        .append(
            &rt.store.journal_path(&cross_task.task_id),
            "task.handoff",
            BTreeMap::from([
                ("fromOwner".into(), json!(ha_types::DEFAULT_CEO_AGENT_KEY)),
                ("toOwner".into(), json!(ha_types::DEFAULT_CEO_AGENT_KEY)),
                ("stage".into(), json!("ready_for_review")),
                ("ownerEpoch".into(), json!(1)),
            ]),
        )
        .unwrap();

    // 2. Active task running inside BetaService workspace
    let beta_running = rt
        .create_task(
            TaskCreateInput {
                title: "构建并发调度引擎".into(),
                directive: "实现调度核心".into(),
                project_id: Some(beta_id.clone()),
                creator_id: Some(ha_types::default_explicit_agent_for_project(&beta_id)),
                agent_key: Some(beta_implicit.clone()),
                initial_owner: Some(beta_implicit.clone()),
                workspace_cwd: Some(beta_dir.display().to_string()),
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
            &rt.store.journal_path(&beta_running.task_id),
            "task.updated",
            BTreeMap::from([("status".into(), json!(TaskStatus::Running))]),
        )
        .unwrap();

    // 3. Verified deliverable inside AlphaApp workspace
    let alpha_done = rt
        .create_task(
            TaskCreateInput {
                title: "输出 Alpha 验收报告".into(),
                directive: "交付并写报告".into(),
                project_id: Some(alpha_id.clone()),
                creator_id: Some(alpha_explicit.clone()),
                agent_key: Some(alpha_explicit.clone()),
                initial_owner: Some(alpha_explicit.clone()),
                workspace_cwd: Some(alpha_dir.display().to_string()),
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
            &rt.store.journal_path(&alpha_done.task_id),
            "model.text",
            BTreeMap::from([("text".into(), json!("# Alpha 交付报告\n已完成真实回归。"))]),
        )
        .unwrap();
    rt.store
        .append(
            &rt.store.journal_path(&alpha_done.task_id),
            "checkpoint",
            BTreeMap::from([
                ("checkpointId".into(), json!("ckpt-alpha-1")),
                ("outcome".into(), json!("succeeded")),
                ("summary".into(), json!("已完成真实回归并写入交付报告")),
                ("turnCount".into(), json!(1)),
            ]),
        )
        .unwrap();
    rt.store
        .append(
            &rt.store.journal_path(&alpha_done.task_id),
            "task.closed",
            BTreeMap::from([
                ("outcome".into(), json!("succeeded")),
                ("closedBy".into(), json!(alpha_explicit)),
                (
                    "deliveryOutcome".into(),
                    json!(DeliveryOutcome::VerifiedDelivered),
                ),
            ]),
        )
        .unwrap();

    drop(rt);
    let rt = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(root.0.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        true,
    );

    let app = ha_server::build_router_with_options(std::sync::Arc::clone(&rt), None, std::sync::Arc::new(ha_server::auth::AllowAllPolicy));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = reqwest::Client::new();
    let base = format!("http://{addr}");
    let body: Value = client
        .get(format!("{base}/api/query/project/center?id=global"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    assert_eq!(body["ok"], true);
    assert_eq!(body["overview"]["needsAttention"].as_array().unwrap().len(), 0);

    let tiered = &body["overview"]["tieredOverview"];
    assert_eq!(tiered["isGlobalCeoScope"], true);
    assert!(tiered["counts"]["projects"].as_u64().unwrap() >= 2);
    assert!(tiered["counts"]["urgent"].as_u64().unwrap() >= 1);
    assert!(tiered["counts"]["completed"].as_u64().unwrap() >= 1);

    let urgent = tiered["urgent"].as_array().unwrap();
    let cross_urgent = urgent
        .iter()
        .find(|u| u["sourceTaskId"] == cross_task.task_id)
        .expect("cross-project pending_review item must surface in CEO urgent tier");
    assert_eq!(cross_urgent["displayTitle"], "修好登录按钮");
    assert_eq!(cross_urgent["sourceProjectId"], alpha_id);
    assert_eq!(cross_urgent["sourceProjectName"], "AlphaApp");
    assert_eq!(cross_urgent["sourceActorLabel"], "AlphaApp · 交互 Agent");

    let running_groups = tiered["runningByProject"].as_array().unwrap();
    let beta_group = running_groups
        .iter()
        .find(|g| g["projectId"] == beta_id)
        .expect("BetaService running group must appear in CEO tieredOverview");
    assert_eq!(beta_group["projectName"], "BetaService");
    assert_eq!(beta_group["activeTaskCount"], 1);
    let beta_item = &beta_group["activeTasks"].as_array().unwrap()[0];
    assert_eq!(beta_item["taskId"], beta_running.task_id);
    assert_eq!(beta_item["sourceActorLabel"], "BetaService · 后台编排");

    let completed = tiered["completed"].as_array().unwrap();
    let alpha_deliv = completed
        .iter()
        .find(|c| c["taskId"] == alpha_done.task_id)
        .expect("AlphaApp completed deliverable must aggregate to CEO overview");
    assert_eq!(alpha_deliv["sourceProjectName"], "AlphaApp");
    assert_eq!(alpha_deliv["fullContentAvailable"], true);

    let board_pr = body["board"]["columns"]["pending_review"].as_array().unwrap();
    assert!(board_pr.iter().any(|t| {
        t["taskId"] == cross_task.task_id
            && t["displayTitle"] == "修好登录按钮"
            && t["sourceProjectName"] == "AlphaApp"
    }));
    let board_pending = body["board"]["columns"]["pending"].as_array().unwrap();
    assert!(board_pending.iter().any(|t| t["taskId"] == beta_running.task_id));

    handle.abort();
}

#[tokio::test]
async fn overview_and_dashboard_expose_patrol_cards_and_playbooks_http_blackbox() {
    let root = TestRoot(
        std::env::temp_dir().join(format!("ha-pc-patrol-{}", uuid::Uuid::new_v4().simple())),
    );
    let alpha_dir = root.0.join("alpha");
    std::fs::create_dir_all(&alpha_dir).unwrap();

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    ha_plugins::install_default_plugins(&rt);
    let ws = rt.create_workspace_with_machine("AlphaOps", &alpha_dir.display().to_string(), None, None);
    let alpha_id = ws.projects[0].id.clone();
    let alpha_name = ws.projects[0].name.clone();

    let job = rt
        .create_patrol_job(ha_runtime::patrol_jobs::CreatePatrolJobParams {
            project_id: alpha_id.clone(),
            title: "服务健康增量巡检".into(),
            description: "核对服务健康与基线变化".into(),
            check_prompt: "只读核对指标变化并按模板自更新".into(),
            schedule: ha_types::PatrolSchedule {
                kind: ha_types::PatrolScheduleKind::Interval,
                interval_minutes: Some(30),
                time_of_day: None,
                weekdays: Vec::new(),
                timezone: "Asia/Shanghai".into(),
            },
            deliver_to_agent_key: None,
            runner_agent_key: ha_runtime::patrol_jobs::resolve_patrol_runner_from_args(
                &alpha_id,
                None,
                Some(true),
            ),
            created_by_agent: format!("{alpha_id}:explicit"),
            enabled: true,
            ..Default::default()
        })
        .unwrap();

    rt.update_patrol_job(
        &job.id,
        ha_runtime::patrol_jobs::UpdatePatrolJobParams {
            changed: Some(true),
            delta_summary: Some("新增延迟异常 1 项".into()),
            playbook_content: Some("# 巡检软规则\n- 优先查看错误日志\n".into()),
            ..Default::default()
        },
    )
    .unwrap();

    let app = ha_server::build_router_with_options(std::sync::Arc::clone(&rt), None, std::sync::Arc::new(ha_server::auth::AllowAllPolicy));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = reqwest::Client::new();
    let base = format!("http://{addr}");

    let proj_ov: Value = client
        .get(format!("{base}/api/query/project/center?id={alpha_id}&section=overview"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(proj_ov["ok"], true);
    let patrols = proj_ov["overview"]["patrols"].as_array().unwrap();
    assert_eq!(patrols.len(), 1);
    assert_eq!(patrols[0]["id"], job.id);
    assert_eq!(patrols[0]["lastDelta"], "新增延迟异常 1 项");
    assert!(patrols[0]["playbookContent"].as_str().unwrap().contains("优先查看错误日志"));

    let global_ov: Value = client
        .get(format!("{base}/api/query/project/center?id=global&section=overview"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(global_ov["ok"], true);
    let global_patrols = global_ov["overview"]["patrols"].as_array().unwrap();
    assert!(global_patrols
        .iter()
        .any(|p| p["id"] == job.id && p["projectName"] == alpha_name));

    let dash: Value = client
        .get(format!("{base}/api/runtime/status?includeTasks=false"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(dash["ok"], true);
    assert!(dash["patrolJobs"].as_array().unwrap().iter().any(|p| p["id"] == job.id));

    handle.abort();
}

#[tokio::test]
async fn project_swarm_concurrency_update_projection_and_spawn_enforcement() {
    let ext_tmp = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        std::path::PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir().join("humanagent-tests")
    };
    std::fs::create_dir_all(&ext_tmp).unwrap();
    let root = TestRoot(ext_tmp.join(format!("ha-swarm-conc-{}", uuid::Uuid::new_v4().simple())));
    let ws_dir = root.0.join("workspace");
    std::fs::create_dir_all(&ws_dir).unwrap();

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine(
        "SwarmConcApp",
        &ws_dir.display().to_string(),
        None,
        None,
    );
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
    let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

    let app = ha_server::build_router_with_options(
        std::sync::Arc::clone(&rt),
        None,
        std::sync::Arc::new(ha_server::auth::AllowAllPolicy),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = reqwest::Client::new();
    let base = format!("http://{addr}");

    // 1. Update project concurrency to 2 (Explicit + Implicit only, Swarm parallel OFF)
    let upd_res: Value = client
        .post(format!("{base}/api/op/project/{proj_id}"))
        .json(&json!({
            "op": "update",
            "highConcurrency": false,
            "maxConcurrency": 2
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(upd_res["ok"], true);
    assert_eq!(upd_res["project"]["highConcurrency"], false);
    assert_eq!(upd_res["project"]["maxConcurrency"], 2);
    assert_eq!(upd_res["swarmConcurrency"]["mode"], "serial");
    assert_eq!(upd_res["swarmConcurrency"]["maxParallelFanout"], 1);
    assert_eq!(upd_res["swarmConcurrency"]["effectiveWorkerQueueCap"], 1);

    // 2. GET /api/workspaces reflects the unified live concurrency immediately
    let ws_list: Value = client
        .get(format!("{base}/api/workspaces"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let found_proj = ws_list["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|w| w["projects"].as_array().unwrap().iter())
        .find(|p| p["id"] == proj_id)
        .expect("project present in /api/workspaces");
    assert_eq!(found_proj["highConcurrency"], false);
    assert_eq!(found_proj["maxConcurrency"], 2);

    // 3. GET /api/query/project/center reflects swarmConcurrency
    let center: Value = client
        .get(format!("{base}/api/query/project/center?id={proj_id}&section=overview"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(center["ok"], true);
    assert_eq!(center["swarmConcurrency"]["highConcurrency"], false);
    assert_eq!(center["swarmConcurrency"]["maxConcurrency"], 2);
    assert_eq!(center["swarmConcurrency"]["mode"], "serial");
    assert_eq!(center["swarmConcurrency"]["maxParallelFanout"], 1);

    // 4. Create an Implicit Leader task and test swarm.spawn enforcement
    let lead_task = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit Leader".into(),
                directive: "Coordinate work".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                workspace_cwd: Some(ws_dir.display().to_string()),
                task_kind: Some(TaskKind::Search),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let two_shards_call = ha_types::ToolCall {
        call_id: "call-shards-serial".into(),
        name: "swarm.spawn".into(),
        arguments: BTreeMap::from([
            ("role".into(), json!("worker")),
            ("deferred".into(), json!(true)),
            (
                "shards".into(),
                json!([
                    { "title": "并行搜索分片 A", "directive": "scan part A" },
                    { "title": "并行搜索分片 B", "directive": "scan part B" }
                ]),
            ),
        ]),
    };
    let rejected = rt
        .handle_kernel_tool(
            &lead_task.task_id,
            &lead_task,
            &implicit_key,
            &two_shards_call,
            &[],
        )
        .await
        .expect("swarm.spawn should be handled by kernel tool dispatcher");
    assert!(
        rejected.ok,
        "deferred 2-shard batch has free online slots under maxConcurrency=2 and must be admitted: {rejected:?}"
    );

    // 5. Raise concurrency to 4 (Swarm parallel ON, maxParallelFanout=3) -> 2 shards succeed
    let raise_res: Value = client
        .post(format!("{base}/api/op/project/{proj_id}"))
        .json(&json!({
            "op": "update",
            "highConcurrency": true,
            "maxConcurrency": 4
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(raise_res["swarmConcurrency"]["mode"], "parallel");
    assert_eq!(raise_res["swarmConcurrency"]["maxParallelFanout"], 3);

    let allowed = rt
        .handle_kernel_tool(
            &lead_task.task_id,
            &lead_task,
            &implicit_key,
            &two_shards_call,
            &[],
        )
        .await
        .expect("swarm.spawn should be handled by kernel tool dispatcher");
    assert!(
        allowed.ok,
        "2-shard parallel worker batch must succeed after raising maxConcurrency=4: {allowed:?}"
    );

    handle.abort();
}

#[tokio::test]
async fn project_center_updates_and_projects_per_project_berserk_mode() {
    let ext_tmp = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        std::path::PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir().join("humanagent-tests")
    };
    std::fs::create_dir_all(&ext_tmp).unwrap();
    let root = TestRoot(ext_tmp.join(format!("ha-berserk-mode-{}", uuid::Uuid::new_v4().simple())));
    let ws_dir = root.0.join("workspace");
    std::fs::create_dir_all(&ws_dir).unwrap();

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine(
        "BerserkModeApp",
        &ws_dir.display().to_string(),
        None,
        None,
    );
    let proj_id = ws.projects[0].id.clone();

    let app = ha_server::build_router_with_options(
        std::sync::Arc::clone(&rt),
        None,
        std::sync::Arc::new(ha_server::auth::AllowAllPolicy),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = reqwest::Client::new();
    let base = format!("http://{addr}");

    // 1. Default berserkMode must be false on project center and workspaces list
    let init_center: Value = client
        .get(format!("{base}/api/query/project/center?id={proj_id}&section=overview"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(init_center["swarmConcurrency"]["berserkMode"], false);

    // 2. Enable berserkMode with parallel concurrency (6)
    let upd_res: Value = client
        .post(format!("{base}/api/op/project/{proj_id}"))
        .json(&json!({
            "op": "update",
            "highConcurrency": true,
            "maxConcurrency": 6,
            "berserkMode": true
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(upd_res["ok"], true);
    assert_eq!(upd_res["project"]["berserkMode"], true);
    assert_eq!(upd_res["swarmConcurrency"]["berserkMode"], true);

    let ws_list: Value = client
        .get(format!("{base}/api/workspaces"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let found_proj = ws_list["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|w| w["projects"].as_array().unwrap().iter())
        .find(|p| p["id"] == proj_id)
        .expect("project present in /api/workspaces");
    assert_eq!(found_proj["berserkMode"], true);

    let center: Value = client
        .get(format!("{base}/api/query/project/center?id={proj_id}&section=overview"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(center["swarmConcurrency"]["berserkMode"], true);

    // 3. Lowering concurrency to serial (2) forces effective swarmConcurrency.berserkMode == false
    let serial_res: Value = client
        .post(format!("{base}/api/op/project/{proj_id}"))
        .json(&json!({
            "op": "update",
            "highConcurrency": false,
            "maxConcurrency": 2
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(serial_res["swarmConcurrency"]["mode"], "serial");
    assert_eq!(serial_res["swarmConcurrency"]["berserkMode"], false);

    handle.abort();
}
