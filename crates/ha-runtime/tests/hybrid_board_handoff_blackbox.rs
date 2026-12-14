//! Focused blackbox tests for Hybrid Swarm Board peer handoff (`HYBRID_BOARD_HANDOFF_TABLE`):
//! - `Worker (executed_pending_review)` -> wakes bound `Reviewer` directly (`wokeLeader=false`)
//! - `Reviewer (verdict="rejected")` under 2-round breaker -> wakes original `Worker` directly (`wokeLeader=false`)
//! - `Reviewer (verdict="ok")` OR 2-round breaker tripped OR failure/no-peer -> wakes `Leader` (`wokeLeader=true`)

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{BugKind, SubagentRole, TaskKind, TaskStatus, ToolCall};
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
async fn worker_reviewer_peer_handoff_loop_skips_leader_until_ok_and_respects_two_round_breaker() {
    let root = TestRoot(
        std::env::temp_dir().join(format!("ha-hybrid-peer-{}", uuid::Uuid::new_v4().simple())),
    );
    std::fs::create_dir_all(&root.0).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let ws = rt.create_workspace("hybrid-peer", &root.0.to_string_lossy());
    let project_id = ws.projects[0].id.clone();
    let explicit = ha_types::default_explicit_agent_for_project(&project_id);
    let implicit = ha_types::default_implicit_agent_for_project(&project_id);

    let bug = rt
        .create_bug(
            Some(&project_id),
            BugKind::Feature,
            "Hybrid Swarm Board 协作",
            "验证 Worker <-> Reviewer 直接交接与 2 轮熔断",
            Some("P1"),
            Some("user"),
            vec![],
            vec![],
            "user",
        )
        .unwrap();

    // Leader (`Implicit`) root execution task in Waiting standby
    let leader = rt
        .create_task(
            TaskCreateInput {
                title: "Leader 交付主线".into(),
                directive: "协调 Worker 与 Reviewer 交付".into(),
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

    // Sibling Worker task
    let worker = rt
        .create_task(
            TaskCreateInput {
                title: "后端实现 Worker".into(),
                directive: "实现目标接口并提交待审".into(),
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

    // Sibling Reviewer task created under the same Leader
    let reviewer = rt
        .create_task(
            TaskCreateInput {
                title: "独立 Reviewer".into(),
                directive: "独立复核 Worker 提交".into(),
                project_id: Some(project_id.clone()),
                parent_task_id: Some(leader.task_id.clone()),
                creator_id: Some(implicit.clone()),
                agent_key: Some(implicit.clone()),
                initial_owner: Some(implicit.clone()),
                subagent_role: Some(SubagentRole::Reviewer),
                task_kind: Some(TaskKind::Work),
                depends_on: vec![worker.task_id.clone()],
                reviewed_delivery_version: Some(0),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // Leader yields to Waiting while children run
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
                    "summary": "已派发 Worker 和 Reviewer，释放运行态等待结果"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(leader_yield.ok, "{}", leader_yield.output);
    let leader_inputs_before = rt
        .store
        .replay(&rt.store.journal_path(&leader.task_id))
        .into_iter()
        .filter(|e| e.kind == "task.input")
        .count();

    // 1. Worker submits executed_pending_review -> wakes peer Reviewer directly (wokeLeader=false)
    let worker_end_1 = rt
        .handle_kernel_tool(
            &worker.task_id,
            &worker,
            &implicit,
            &ToolCall {
                call_id: "worker-submit-1".into(),
                name: "turn.end".into(),
                arguments: args(json!({
                    "outcome": "succeeded",
                    "deliveryOutcome": "executed_pending_review",
                    "summary": "已完成初版实现，提交独立审查"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(worker_end_1.ok, "{}", worker_end_1.output);
    let w1_json: Value = serde_json::from_str(&worker_end_1.output).unwrap();
    assert_eq!(w1_json["peerHandoff"]["action"], "wake_reviewer");
    assert_eq!(w1_json["peerHandoff"]["targetTaskId"], reviewer.task_id);
    assert_eq!(w1_json["peerHandoff"]["wokeLeader"], false);

    // Reviewer received direct handoff input; Leader received zero wakeups
    let reviewer_inputs_1: Vec<_> = rt
        .store
        .replay(&rt.store.journal_path(&reviewer.task_id))
        .into_iter()
        .filter(|e| e.kind == "task.input")
        .collect();
    assert_eq!(reviewer_inputs_1.len(), 1);
    assert_eq!(
        rt.store
            .replay(&rt.store.journal_path(&leader.task_id))
            .into_iter()
            .filter(|e| e.kind == "task.input")
            .count(),
        leader_inputs_before
    );

    // 2. Reviewer round 1 rejects -> wakes Worker directly (under 2-round breaker, wokeLeader=false)
    let rev_snap_1 = rt.store.rebuild_task_snapshot(&reviewer.task_id).unwrap();
    let report_1 = rt
        .handle_kernel_tool(
            &reviewer.task_id,
            &rev_snap_1,
            &implicit,
            &ToolCall {
                call_id: "rev-report-1".into(),
                name: "review.write_report".into(),
                arguments: args(json!({
                    "content": "# Review Round 1\nGate 1: checked behavior.\nBlocking defect #1: missing boundary check.\nVerdict: rejected."
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(report_1.ok, "{}", report_1.output);
    let report_path_1 = serde_json::from_str::<Value>(&report_1.output).unwrap()["reportPath"]
        .as_str()
        .unwrap()
        .to_string();

    let rev_end_1 = rt
        .handle_kernel_tool(
            &reviewer.task_id,
            &rev_snap_1,
            &implicit,
            &ToolCall {
                call_id: "rev-reject-1".into(),
                name: "turn.end".into(),
                arguments: args(json!({
                    "outcome": "succeeded",
                    "verdict": "rejected",
                    "deliveryOutcome": "rejected",
                    "reportPath": report_path_1,
                    "summary": "发现 1 项阻断缺陷：缺少边界校验"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(rev_end_1.ok, "{}", rev_end_1.output);
    let r1_json: Value = serde_json::from_str(&rev_end_1.output).unwrap();
    assert_eq!(r1_json["peerHandoff"]["action"], "wake_worker");
    assert_eq!(r1_json["peerHandoff"]["targetTaskId"], worker.task_id);
    assert_eq!(r1_json["peerHandoff"]["wokeLeader"], false);

    // Worker received direct defect feedback with reportPath and transitioned back to Queued
    let worker_inputs: Vec<_> = rt
        .store
        .replay(&rt.store.journal_path(&worker.task_id))
        .into_iter()
        .filter(|e| e.kind == "task.input")
        .collect();
    assert_eq!(worker_inputs.len(), 1);
    let worker_msg = worker_inputs[0]
        .data
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("");
    assert!(worker_msg.contains(&report_path_1));
    assert_eq!(
        rt.store.rebuild_task_snapshot(&worker.task_id).unwrap().status,
        TaskStatus::Queued
    );
    // Leader still NOT woken, though authoritative ReviewReceipt was persisted on Leader
    let leader_after_r1 = rt.store.rebuild_task_snapshot(&leader.task_id).unwrap();
    assert_eq!(leader_after_r1.review_receipts.len(), 1);
    assert_eq!(leader_after_r1.review_receipts[0].verdict, "rejected");
    assert_eq!(
        rt.store
            .replay(&rt.store.journal_path(&leader.task_id))
            .into_iter()
            .filter(|e| e.kind == "task.input")
            .count(),
        leader_inputs_before
    );

    // 3. Worker fixes and re-submits -> wakes Reviewer directly again
    let worker_snap_2 = rt.store.rebuild_task_snapshot(&worker.task_id).unwrap();
    let worker_end_2 = rt
        .handle_kernel_tool(
            &worker.task_id,
            &worker_snap_2,
            &implicit,
            &ToolCall {
                call_id: "worker-submit-2".into(),
                name: "turn.end".into(),
                arguments: args(json!({
                    "outcome": "succeeded",
                    "deliveryOutcome": "executed_pending_review",
                    "summary": "已补齐边界校验，提交第二轮审查"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(worker_end_2.ok, "{}", worker_end_2.output);
    let w2_json: Value = serde_json::from_str(&worker_end_2.output).unwrap();
    assert_eq!(w2_json["peerHandoff"]["action"], "wake_reviewer");
    assert_eq!(w2_json["peerHandoff"]["wokeLeader"], false);

    // 4. Reviewer round 2 returns verdict="ok" -> wakes Leader (wokeLeader=true)
    let rev_snap_2 = rt.store.rebuild_task_snapshot(&reviewer.task_id).unwrap();
    let report_2 = rt
        .handle_kernel_tool(
            &reviewer.task_id,
            &rev_snap_2,
            &implicit,
            &ToolCall {
                call_id: "rev-report-2".into(),
                name: "review.write_report".into(),
                arguments: args(json!({
                    "content": "# Review Round 2\nGate 1: boundary check verified via blackbox test.\nGate 2: plan matches contract.\nVerdict: ok."
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(report_2.ok, "{}", report_2.output);
    let report_path_2 = serde_json::from_str::<Value>(&report_2.output).unwrap()["reportPath"]
        .as_str()
        .unwrap()
        .to_string();

    let rev_end_2 = rt
        .handle_kernel_tool(
            &reviewer.task_id,
            &rev_snap_2,
            &implicit,
            &ToolCall {
                call_id: "rev-ok-2".into(),
                name: "turn.end".into(),
                arguments: args(json!({
                    "outcome": "succeeded",
                    "verdict": "ok",
                    "reportPath": report_path_2,
                    "summary": "全部阻断项已修复，独立审查通过"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(rev_end_2.ok, "{}", rev_end_2.output);
    let r2_json: Value = serde_json::from_str(&rev_end_2.output).unwrap();
    assert_eq!(r2_json["peerHandoff"]["action"], "wake_leader");
    assert_eq!(r2_json["peerHandoff"]["wokeLeader"], true);
}

#[tokio::test]
async fn reviewer_second_rejection_trips_two_round_breaker_and_wakes_leader() {
    let root = TestRoot(
        std::env::temp_dir().join(format!("ha-hybrid-breaker-{}", uuid::Uuid::new_v4().simple())),
    );
    std::fs::create_dir_all(&root.0).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let ws = rt.create_workspace("hybrid-breaker", &root.0.to_string_lossy());
    let project_id = ws.projects[0].id.clone();
    let explicit = ha_types::default_explicit_agent_for_project(&project_id);
    let implicit = ha_types::default_implicit_agent_for_project(&project_id);

    let leader = rt
        .create_task(
            TaskCreateInput {
                title: "Leader 熔断测试".into(),
                directive: "验证 2 轮打回唤醒 Leader".into(),
                project_id: Some(project_id.clone()),
                creator_id: Some(explicit),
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

    let worker = rt
        .create_task(
            TaskCreateInput {
                title: "Worker".into(),
                directive: "执行".into(),
                project_id: Some(project_id.clone()),
                parent_task_id: Some(leader.task_id.clone()),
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

    let reviewer = rt
        .create_task(
            TaskCreateInput {
                title: "Reviewer".into(),
                directive: "审查".into(),
                project_id: Some(project_id.clone()),
                parent_task_id: Some(leader.task_id.clone()),
                creator_id: Some(implicit.clone()),
                agent_key: Some(implicit.clone()),
                initial_owner: Some(implicit.clone()),
                subagent_role: Some(SubagentRole::Reviewer),
                task_kind: Some(TaskKind::Work),
                depends_on: vec![worker.task_id.clone()],
                reviewed_delivery_version: Some(0),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // Round 1 rejection -> wakes Worker directly
    let rep1 = rt
        .handle_kernel_tool(
            &reviewer.task_id,
            &reviewer,
            &implicit,
            &ToolCall {
                call_id: "b-rep-1".into(),
                name: "review.write_report".into(),
                arguments: args(json!({
                    "content": "# Round 1\nGate 1: defect A persists. Gate 2: mismatch. Verdict: rejected."
                })),
            },
            &[],
        )
        .await
        .unwrap();
    let rp1 = serde_json::from_str::<Value>(&rep1.output).unwrap()["reportPath"]
        .as_str()
        .unwrap()
        .to_string();
    let end1 = rt
        .handle_kernel_tool(
            &reviewer.task_id,
            &reviewer,
            &implicit,
            &ToolCall {
                call_id: "b-end-1".into(),
                name: "turn.end".into(),
                arguments: args(json!({
                    "outcome": "succeeded",
                    "verdict": "rejected",
                    "reportPath": rp1,
                    "summary": "第 1 轮打回：缺陷 A"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    let e1: Value = serde_json::from_str(&end1.output).unwrap();
    assert_eq!(e1["peerHandoff"]["action"], "wake_worker");
    assert_eq!(e1["peerHandoff"]["wokeLeader"], false);
    assert_eq!(e1["peerHandoff"]["targetTaskId"], worker.task_id);

    // Round 2 rejection (same reviewer reopened via second worker submission) -> trips 2-round breaker -> wakes Leader!
    let worker_reworked = rt.store.rebuild_task_snapshot(&worker.task_id).unwrap();
    let _ = rt
        .handle_kernel_tool(
            &worker.task_id,
            &worker_reworked,
            &implicit,
            &ToolCall {
                call_id: "b-worker-2".into(),
                name: "turn.end".into(),
                arguments: args(json!({
                    "outcome": "succeeded",
                    "deliveryOutcome": "executed_pending_review",
                    "summary": "二轮提交"
                })),
            },
            &[],
        )
        .await
        .unwrap();

    let rev2 = rt.store.rebuild_task_snapshot(&reviewer.task_id).unwrap();
    let rep2 = rt
        .handle_kernel_tool(
            &reviewer.task_id,
            &rev2,
            &implicit,
            &ToolCall {
                call_id: "b-rep-2".into(),
                name: "review.write_report".into(),
                arguments: args(json!({
                    "content": "# Round 2\nGate 1: defect A STILL unresolved after rework. Gate 2: failed. Verdict: rejected."
                })),
            },
            &[],
        )
        .await
        .unwrap();
    let rp2 = serde_json::from_str::<Value>(&rep2.output).unwrap()["reportPath"]
        .as_str()
        .unwrap()
        .to_string();
    let end2 = rt
        .handle_kernel_tool(
            &reviewer.task_id,
            &rev2,
            &implicit,
            &ToolCall {
                call_id: "b-end-2".into(),
                name: "turn.end".into(),
                arguments: args(json!({
                    "outcome": "succeeded",
                    "verdict": "rejected",
                    "reportPath": rp2,
                    "summary": "第 2 轮打回：缺陷 A 仍未修复，触发 2 轮熔断"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(end2.ok, "{}", end2.output);
    let e2: Value = serde_json::from_str(&end2.output).unwrap();
    assert_eq!(e2["peerHandoff"]["action"], "wake_leader");
    assert_eq!(e2["peerHandoff"]["wokeLeader"], true);
    assert_eq!(e2["peerHandoff"]["rejectionBreakerTripped"], true);
}

#[tokio::test]
async fn unbound_or_ambiguous_sibling_peer_escalates_to_leader_without_guessing() {
    let root = TestRoot(
        std::env::temp_dir().join(format!("ha-hybrid-ambig-{}", uuid::Uuid::new_v4().simple())),
    );
    std::fs::create_dir_all(&root.0).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let ws = rt.create_workspace("hybrid-ambig", &root.0.to_string_lossy());
    let project_id = ws.projects[0].id.clone();
    let explicit = ha_types::default_explicit_agent_for_project(&project_id);
    let implicit = ha_types::default_implicit_agent_for_project(&project_id);

    let leader = rt
        .create_task(
            TaskCreateInput {
                title: "Leader".into(),
                directive: "检查无绑定/歧义绑定上交 Leader".into(),
                project_id: Some(project_id.clone()),
                creator_id: Some(explicit),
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

    let worker_unbound = rt
        .create_task(
            TaskCreateInput {
                title: "Unbound Worker".into(),
                directive: "无 depends_on 绑定".into(),
                project_id: Some(project_id.clone()),
                parent_task_id: Some(leader.task_id.clone()),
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

    // Sibling Reviewer under same parent WITHOUT depends_on on worker_unbound
    let _sibling_reviewer = rt
        .create_task(
            TaskCreateInput {
                title: "Unrelated Sibling Reviewer".into(),
                directive: "未绑定到 worker_unbound".into(),
                project_id: Some(project_id.clone()),
                parent_task_id: Some(leader.task_id.clone()),
                creator_id: Some(implicit.clone()),
                agent_key: Some(implicit.clone()),
                initial_owner: Some(implicit.clone()),
                subagent_role: Some(SubagentRole::Reviewer),
                task_kind: Some(TaskKind::Work),
                reviewed_delivery_version: Some(0),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let end_unbound = rt
        .handle_kernel_tool(
            &worker_unbound.task_id,
            &worker_unbound,
            &implicit,
            &ToolCall {
                call_id: "unbound-end".into(),
                name: "turn.end".into(),
                arguments: args(json!({
                    "outcome": "succeeded",
                    "deliveryOutcome": "executed_pending_review",
                    "summary": "无显式 depends_on 绑定"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(end_unbound.ok, "{}", end_unbound.output);
    let u_json: Value = serde_json::from_str(&end_unbound.output).unwrap();
    assert_eq!(u_json["peerHandoff"]["action"], "wake_leader");
    assert_eq!(u_json["peerHandoff"]["wokeLeader"], true);
}
