//! Focused blackbox tests for Single-Track Subagent Return (`HYBRID_BOARD_HANDOFF_TABLE`),
//! Swarm Board Interrupt Grading (`SWARM_BOARD_WAKE_TABLE`), and Closeout-Only Single Review:
//! - Worker completion (`executed_pending_review`) returns on a single track to `Leader` (`wokeLeader=true`, zero peer bypass)
//! - Informational board posts (`note`, `progress`, `handoff`) record silently without waking sleeping tasks,
//!   while interrupt board posts (`question`, `blocker`, `status`) wake the addressed member
//! - Closeout `Reviewer (verdict="ok")` returns to `Leader` (`wokeLeader=true`) and remains fresh across final wrap-up

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{BugKind, ByteChangeEvidence, FileChangeRecord, SubagentRole, TaskKind, ToolCall};
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn args(value: Value) -> BTreeMap<String, Value> {
    value
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

struct TestRoot(std::path::PathBuf);
impl Drop for TestRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn single_track_subagent_return_board_interrupt_grading_and_closeout_review_work_end_to_end() {
    let root = TestRoot(
        std::env::temp_dir().join(format!("ha-single-track-{}", uuid::Uuid::new_v4().simple())),
    );
    std::fs::create_dir_all(&root.0).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let ws = rt.create_workspace_with_machine("single-track", &root.0.to_string_lossy(), None, None);
    let project_id = ws.projects[0].id.clone();
    let explicit = ha_types::default_explicit_agent_for_project(&project_id);
    let implicit = ha_types::default_implicit_agent_for_project(&project_id);

    let bug = rt
        .create_bug(
            Some(&project_id),
            BugKind::Feature,
            "单轨结项审查与看板中断分级",
            "消融 Worker<->Reviewer 双轨直连与版本过期重交，收敛为单轨返回 Leader + 结项单次审查",
            Some("P1"),
            Some("user"),
            vec![],
            vec![],
            "user",
        )
        .unwrap();

    let leader = rt
        .create_task(
            TaskCreateInput {
                title: "Leader 交付主线".into(),
                directive: "汇总各切片并在结项时派发单次 Reviewer".into(),
                project_id: Some(project_id.clone()),
                creator_id: Some(explicit.clone()),
                agent_key: Some(implicit.clone()),
                initial_owner: Some(implicit.clone()),
                task_kind: Some(TaskKind::Work),
                bug_ids: vec![bug.bug_id.clone()],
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
                title: "实现切片 Worker".into(),
                directive: "完成核心实现并交回 Leader".into(),
                project_id: Some(project_id.clone()),
                parent_task_id: Some(leader.task_id.clone()),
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

    let leader_yield = rt
        .handle_kernel_tool(
            &leader.task_id,
            &leader,
            &implicit,
            &ToolCall {
                call_id: "leader-yield".into(),
                name: "turn.end".into(),
                arguments: args(json!({
                    "outcome": "succeeded",
                    "summary": "已派发 Worker，挂起等待单轨回传"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(leader_yield.ok, "{}", leader_yield.output);

    // Informational Swarm Board post (`progress`) records silently without waking sleeping Leader
    let prog_res = rt
        .post_swarm_board_message(
            &leader.task_id,
            Some(&worker.task_id),
            &worker.title,
            "worker",
            "progress",
            "@leader 已完成 50% 代码切片",
            &["leader".into()],
        )
        .unwrap();
    assert_eq!(
        prog_res["wokenTaskIds"],
        json!([]),
        "informational progress post must NOT wake sleeping Leader: {prog_res}"
    );
    assert_eq!(prog_res["queuedTaskIds"], json!([]));

    // Interrupt Swarm Board post (`blocker`) DOES wake sleeping Leader
    let blocker_res = rt
        .post_swarm_board_message(
            &leader.task_id,
            Some(&worker.task_id),
            &worker.title,
            "worker",
            "blocker",
            "@leader 需要确认接口边界",
            &["leader".into()],
        )
        .unwrap();
    assert_eq!(blocker_res["wokenTaskIds"], json!([leader.task_id]));

    // Worker finishes -> returns on single track to Leader (`wake_leader`, `wokeLeader=true`)
    let fc = vec![FileChangeRecord {
        path: "crates/ha-runtime/src/project_center.rs".into(),
        added: 8,
        removed: 2,
        diff: None,
        byte_evidence: Some(ByteChangeEvidence { changed: true }),
    }];
    let worker_end = rt
        .handle_kernel_tool(
            &worker.task_id,
            &worker,
            &implicit,
            &ToolCall {
                call_id: "worker-submit".into(),
                name: "turn.end".into(),
                arguments: args(json!({
                    "outcome": "succeeded",
                    "deliveryOutcome": "executed_pending_review",
                    "summary": "切片实现与自测通过，交回 Leader"
                })),
            },
            &fc,
        )
        .await
        .unwrap();
    assert!(worker_end.ok, "{}", worker_end.output);
    let w_json: Value = serde_json::from_str(&worker_end.output).unwrap();
    assert_eq!(w_json["peerHandoff"]["action"], "wake_leader");
    assert_eq!(w_json["peerHandoff"]["targetTaskId"], leader.task_id);
    assert_eq!(w_json["peerHandoff"]["wokeLeader"], true);
    let _ = rt.stop_task(&worker.task_id, "settle worker").await;

    // Leader dispatches ONE closeout Reviewer at project completion
    let reviewer = rt
        .create_task(
            TaskCreateInput {
                title: "结项单次 Reviewer".into(),
                directive: "对完整交付做一次性结项独立复核".into(),
                project_id: Some(project_id.clone()),
                parent_task_id: Some(leader.task_id.clone()),
                creator_id: Some(implicit.clone()),
                agent_key: Some(implicit.clone()),
                initial_owner: Some(implicit.clone()),
                subagent_role: Some(SubagentRole::Reviewer),
                task_kind: Some(TaskKind::Work),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let rw = rt
        .handle_kernel_tool(
            &reviewer.task_id,
            &reviewer,
            &implicit,
            &ToolCall {
                call_id: "rev-report".into(),
                name: "review.write_report".into(),
                arguments: args(json!({
                    "title": "Closeout Review",
                    "content": "# Closeout Review\n\n- Gate 1 Result Correctness: PASS\n- Gate 2 Plan Conformance: PASS\n- Verdict: ok\n"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(rw.ok, "{}", rw.output);
    let report_path = serde_json::from_str::<Value>(&rw.output).unwrap()["reportPath"]
        .as_str()
        .unwrap()
        .to_string();

    let rev_snap = rt.get_task(&reviewer.task_id).unwrap().snapshot;
    let rev_end = rt
        .handle_kernel_tool(
            &reviewer.task_id,
            &rev_snap,
            &implicit,
            &ToolCall {
                call_id: "rev-end".into(),
                name: "turn.end".into(),
                arguments: args(json!({
                    "outcome": "succeeded",
                    "verdict": "ok",
                    "reportPath": report_path,
                    "summary": "结项审查通过"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(rev_end.ok, "{}", rev_end.output);
    let r_json: Value = serde_json::from_str(&rev_end.output).unwrap();
    assert_eq!(r_json["peerHandoff"]["action"], "wake_leader");
    assert_eq!(r_json["peerHandoff"]["targetTaskId"], leader.task_id);
    assert_eq!(r_json["peerHandoff"]["wokeLeader"], true);
    let _ = rt.stop_task(&reviewer.task_id, "settle reviewer").await;

    let leader_snap = rt.get_task(&leader.task_id).unwrap().snapshot;
    let close_res = rt
        .handle_kernel_tool(
            &leader.task_id,
            &leader_snap,
            &explicit,
            &ToolCall {
                call_id: "leader-close".into(),
                name: "task.close".into(),
                arguments: args(json!({
                    "taskId": leader.task_id,
                    "outcome": "succeeded",
                    "deliveryOutcome": "verified_delivered",
                    "summary": "单轨结项验收完成"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(close_res.ok, "closeout must succeed cleanly: {}", close_res.output);
}
