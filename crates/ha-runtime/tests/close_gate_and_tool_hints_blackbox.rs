//! Blackbox tests for Item #3 (parent `task.close` child `deliveryOutcome` inheritance &
//! `HA-ERR-GATE-008` UX) and Item #4 (`swarm.read` unknown task/ticket hints & `exec_command`
//! `apply_patch` missing-binary hint).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    agent_key_for_project, ConsoleAgentRole, FileChangeRecord, TaskKind,
    TaskStage, ToolCall,
};
use serde_json::json;

struct TempRunDir {
    path: PathBuf,
    ws_dir: PathBuf,
}

impl TempRunDir {
    fn new(label: &str) -> Self {
        let base = if Path::new("/Volumes/extension/tmp").exists() {
            PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir()
        };
        let path = base.join(format!(
            "close_gate_hints_{}_{}",
            label,
            uuid::Uuid::new_v4().simple()
        ));
        let ws_dir = path.join("ws");
        std::fs::create_dir_all(&ws_dir).expect("create temp workspace");
        Self { path, ws_dir }
    }
}

impl Drop for TempRunDir {
    fn drop(&mut self) {
        if self.path.exists() {
            if let Err(err) = std::fs::remove_dir_all(&self.path) {
                eprintln!("cleanup {}: {err}", self.path.display());
            }
        }
    }
}

fn setup_runtime(tmp: &TempRunDir) -> (Arc<KernelRuntime>, String, String, String) {
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let ws = rt.create_workspace_with_machine(
        "CloseGateHints",
        tmp.ws_dir.to_str().expect("ws path"),
        None,
        None,
    );
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
    let implicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Implicit);
    (rt, proj_id, explicit_key, implicit_key)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn parent_task_close_inherits_child_delivery_outcome_and_reports_accurate_errors() {
    let tmp = TempRunDir::new("parent_child_close");
    let (rt, proj_id, explicit_key, implicit_key) = setup_runtime(&tmp);

    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit parent".into(),
                directive: "Coordinate child tasks".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                agent_key: Some(explicit_key.clone()),
                initial_owner: Some(explicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_str().unwrap().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // 3a: Child records verified_delivered via turn.end (zero file changes). Parent closes
    // child with outcome="succeeded" and NO deliveryOutcome arg -> must succeed.
    let child_ok = rt
        .create_task(
            TaskCreateInput {
                title: "Delivered child".into(),
                directive: "Verify offline state".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(parent.task_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                task_kind: Some(TaskKind::Debug),
                canonical_dispatch_kind: Some("work".into()),
                workspace_cwd: Some(tmp.ws_dir.to_str().unwrap().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let child_ok_end = rt
        .handle_kernel_tool(
            &child_ok.task_id,
            &rt.get_task(&child_ok.task_id).unwrap().snapshot,
            &implicit_key,
            &ToolCall {
                call_id: "c-child-ok-end".into(),
                name: "turn.end".into(),
                arguments: [
                    ("outcome".into(), json!("succeeded")),
                    ("deliveryOutcome".into(), json!("verified_delivered")),
                    ("summary".into(), json!("Offline verification passed")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(child_ok_end.ok, "child_ok turn.end failed: {}", child_ok_end.output);

    let close_child_ok = rt
        .handle_kernel_tool(
            &parent.task_id,
            &rt.get_task(&parent.task_id).unwrap().snapshot,
            &explicit_key,
            &ToolCall {
                call_id: "c-close-child-ok".into(),
                name: "task.close".into(),
                arguments: [
                    ("taskId".into(), json!(child_ok.task_id)),
                    ("outcome".into(), json!("succeeded")),
                    ("summary".into(), json!("Child verified_delivered accepted")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        close_child_ok.ok,
        "parent task.close(succeeded) without deliveryOutcome must inherit child's verified_delivered: {}",
        close_child_ok.output
    );
    assert_eq!(
        rt.get_task(&child_ok.task_id).unwrap().snapshot.stage,
        Some(TaskStage::Closed)
    );

    // 3b: Child has file changes + executed_pending_review. Parent calls task.close(succeeded)
    // WITHOUT deliveryOutcome -> must reject with HA-ERR-GATE-008 naming executed_pending_review
    // (NOT "缺少结构化 deliveryOutcome") and using canonical task.close / ask.user names.
    let child_pending = rt
        .create_task(
            TaskCreateInput {
                title: "Pending review child".into(),
                directive: "Edit code".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(parent.task_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                task_kind: Some(TaskKind::Debug),
                canonical_dispatch_kind: Some("work".into()),
                workspace_cwd: Some(tmp.ws_dir.to_str().unwrap().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let fc = [FileChangeRecord {
        path: "crates/demo/src/lib.rs".into(),
        added: 2,
        removed: 1,
        diff: None,
        byte_evidence: None,
    }];
    let child_pending_end = rt
        .handle_kernel_tool(
            &child_pending.task_id,
            &rt.get_task(&child_pending.task_id).unwrap().snapshot,
            &implicit_key,
            &ToolCall {
                call_id: "c-child-pending-end".into(),
                name: "turn.end".into(),
                arguments: [
                    ("outcome".into(), json!("succeeded")),
                    ("deliveryOutcome".into(), json!("executed_pending_review")),
                    ("summary".into(), json!("Edited lib.rs pending review")),
                    (
                        "closeoutChecklist".into(),
                        json!({"goalsDone": true, "verified": false, "resourcesCleaned": true}),
                    ),
                ]
                .into_iter()
                .collect(),
            },
            &fc,
        )
        .await
        .unwrap();
    assert!(
        child_pending_end.ok,
        "child_pending turn.end failed: {}",
        child_pending_end.output
    );

    let close_child_pending = rt
        .handle_kernel_tool(
            &parent.task_id,
            &rt.get_task(&parent.task_id).unwrap().snapshot,
            &explicit_key,
            &ToolCall {
                call_id: "c-close-child-pending".into(),
                name: "task.close".into(),
                arguments: [
                    ("taskId".into(), json!(child_pending.task_id)),
                    ("outcome".into(), json!("succeeded")),
                    ("summary".into(), json!("Try close pending child")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!close_child_pending.ok, "pending child close as succeeded must be rejected");
    let err_out = &close_child_pending.output;
    assert!(err_out.contains("HA-ERR-GATE-008"), "got: {err_out}");
    assert!(
        err_out.contains("executed_pending_review"),
        "must report actual child deliveryOutcome instead of missing: {err_out}"
    );
    assert!(
        !err_out.contains("缺少结构化 deliveryOutcome"),
        "must not falsely claim deliveryOutcome is missing: {err_out}"
    );
    assert!(err_out.contains("task.close"), "got: {err_out}");
    assert!(err_out.contains("ask.user"), "got: {err_out}");
    assert!(!err_out.contains("user.op"), "must not reference retired user.op: {err_out}");

    // Stop child_pending so parent can self-close cleanly.
    let stop_pending = rt
        .handle_kernel_tool(
            &parent.task_id,
            &rt.get_task(&parent.task_id).unwrap().snapshot,
            &explicit_key,
            &ToolCall {
                call_id: "c-stop-pending".into(),
                name: "task.close".into(),
                arguments: [
                    ("taskId".into(), json!(child_pending.task_id)),
                    ("outcome".into(), json!("stopped")),
                    ("summary".into(), json!("Stopped pending review child")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(stop_pending.ok, "stop pending failed: {}", stop_pending.output);

    // 3c: Parent records turn.end(deliveryOutcome="handed_off") while waiting, then later
    // self-closes via task.close(taskId="", outcome="succeeded", ...) without deliveryOutcome.
    // Must NOT inherit parent's own stale handed_off and must succeed cleanly.
    let parent_wait = rt
        .handle_kernel_tool(
            &parent.task_id,
            &rt.get_task(&parent.task_id).unwrap().snapshot,
            &explicit_key,
            &ToolCall {
                call_id: "c-parent-wait".into(),
                name: "turn.end".into(),
                arguments: [
                    ("outcome".into(), json!("succeeded")),
                    ("deliveryOutcome".into(), json!("handed_off")),
                    ("summary".into(), json!("Waiting on delegated work")),
                    ("userSummary".into(), json!("正在等待子任务结果")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(parent_wait.ok, "parent wait turn.end failed: {}", parent_wait.output);

    let parent_close = rt
        .handle_kernel_tool(
            &parent.task_id,
            &rt.get_task(&parent.task_id).unwrap().snapshot,
            &explicit_key,
            &ToolCall {
                call_id: "c-parent-close".into(),
                name: "task.close".into(),
                arguments: [
                    ("taskId".into(), json!("")),
                    ("outcome".into(), json!("succeeded")),
                    ("summary".into(), json!("All work delivered to user")),
                    ("userReply".into(), json!("已完成并交付。")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        parent_close.ok,
        "parent self-close must not inherit stale handed_off: {}",
        parent_close.output
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn swarm_read_unknown_task_and_ticket_guide_caller_to_list() {
    let tmp = TempRunDir::new("swarm_read_unknown");
    let (rt, proj_id, explicit_key, _) = setup_runtime(&tmp);

    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Swarm read caller".into(),
                directive: "Check unknown IDs".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                agent_key: Some(explicit_key.clone()),
                initial_owner: Some(explicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_str().unwrap().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let bad_task = rt
        .handle_kernel_tool(
            &parent.task_id,
            &parent,
            &explicit_key,
            &ToolCall {
                call_id: "c-bad-task".into(),
                name: "swarm.read".into(),
                arguments: [("taskId".into(), json!("task-nonexistent-9999"))]
                    .into_iter()
                    .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!bad_task.ok);
    assert!(bad_task.output.contains("HA-ERR-INPUT-003"), "got: {}", bad_task.output);
    assert!(bad_task.output.contains("swarm.list"), "got: {}", bad_task.output);
    assert!(
        !bad_task.output.contains("swarm.op(action=\"read\")"),
        "must not tell caller to retry swarm.read: {}",
        bad_task.output
    );

    let bad_ticket = rt
        .handle_kernel_tool(
            &parent.task_id,
            &parent,
            &explicit_key,
            &ToolCall {
                call_id: "c-bad-ticket".into(),
                name: "swarm.read".into(),
                arguments: [("ticketId".into(), json!("tkt-nonexistent-9999"))]
                    .into_iter()
                    .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!bad_ticket.ok);
    assert!(bad_ticket.output.contains("HA-ERR-INPUT-003"), "got: {}", bad_ticket.output);
    assert!(bad_ticket.output.contains("ticket_list"), "got: {}", bad_ticket.output);
}

#[tokio::test]
async fn lead_closeout_nudges_once_for_uncleaned_child_worker_browser_resource() {
    let tmp = TempRunDir::new("ha-child-ledger-closeout");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("demo", tmp.ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = format!("{proj_id}:explicit");
    let implicit_key = format!("{proj_id}:implicit");

    let lead = rt
        .create_task(
            TaskCreateInput {
                title: "Lead DAG".into(),
                directive: "Coordinate workers".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                task_kind: Some(TaskKind::Work),
                workspace_cwd: Some(tmp.ws_dir.to_str().unwrap().into()),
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
                title: "Browser worker".into(),
                directive: "Open QA browser".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(lead.task_id.clone()),
                creator_id: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                task_kind: Some(TaskKind::Work),
                workspace_cwd: Some(tmp.ws_dir.to_str().unwrap().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    rt.store
        .append(
            &rt.store.journal_path(&worker.task_id),
            "tool.call",
            [
                ("callId".into(), json!("c-ego")),
                ("name".into(), json!("exec_command")),
                (
                    "arguments".into(),
                    json!({ "command": "ego-browser nodejs -e 'await createTaskSpace(\"child-qa\");'" }),
                ),
            ]
            .into_iter()
            .collect(),
        )
        .unwrap();
    // Mark worker finished without closing its ego-browser TaskSpace so Lead reaches terminal closeout.
    rt.store
        .append(
            &rt.store.journal_path(&worker.task_id),
            "task.closed",
            [
                ("status".into(), json!("succeeded")),
                ("outcome".into(), json!("succeeded")),
                ("deliveryOutcome".into(), json!("investigated_only")),
                ("summary".into(), json!("Finished QA")),
            ]
            .into_iter()
            .collect(),
        )
        .unwrap();
    let replayed = rt.store.rebuild_task_snapshot(&worker.task_id).unwrap();
    rt.cache_task_snapshot(&worker.task_id, replayed);

    // First Lead closeout attempt without cleanup/note nudges once citing child task + resource.
    let first = rt
        .handle_kernel_tool(
            &lead.task_id,
            &rt.get_task(&lead.task_id).unwrap().snapshot,
            &implicit_key,
            &ToolCall {
                call_id: "c-lead-end-1".into(),
                name: "turn.end".into(),
                arguments: [
                    ("outcome".into(), json!("succeeded")),
                    ("deliveryOutcome".into(), json!("verified_delivered")),
                    ("summary".into(), json!("All workers complete")),
                    (
                        "closeoutChecklist".into(),
                        json!({"goalsDone": true, "verified": true, "resourcesCleaned": true}),
                    ),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!first.ok, "expected Lead closeout nudge on uncleaned child resource, got: {}", first.output);
    assert!(
        first.output.contains(&worker.task_id) && first.output.contains("ego-browser:child-qa"),
        "nudge must identify child worker and resource: {}",
        first.output
    );

    // Second attempt with explicit retention note passes cleanly.
    let second = rt
        .handle_kernel_tool(
            &lead.task_id,
            &rt.get_task(&lead.task_id).unwrap().snapshot,
            &implicit_key,
            &ToolCall {
                call_id: "c-lead-end-2".into(),
                name: "turn.end".into(),
                arguments: [
                    ("outcome".into(), json!("succeeded")),
                    ("deliveryOutcome".into(), json!("verified_delivered")),
                    ("summary".into(), json!("All workers complete")),
                    ("note".into(), json!("kept child-qa browser open intentionally for human inspection")),
                    (
                        "closeoutChecklist".into(),
                        json!({"goalsDone": true, "verified": true, "resourcesCleaned": true}),
                    ),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(second.ok, "expected second attempt with retention note to pass: {}", second.output);
}
