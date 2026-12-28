//! Regression tests for 2-hop independent-review Bug closeout (`BUG-global-0009`)
//! and root explicit closeout blocking while verified child Bug deliveries remain open.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    agent_key_for_project, BugKind, BugStatus, ConsoleAgentRole, DeliveryOutcome,
    SubagentRole, TaskKind, TaskStage, TaskStatus, ToolCall,
};
use serde_json::{json, Value};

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
            "bug_2hop_gate_{}_{}",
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
        "Bug2HopGate",
        tmp.ws_dir.to_str().expect("ws path"),
        None,
        None,
    );
    let pid = ws.projects[0].id.clone();
    let explicit = agent_key_for_project(&pid, ConsoleAgentRole::Explicit);
    let implicit = agent_key_for_project(&pid, ConsoleAgentRole::Implicit);
    (rt, pid, explicit, implicit)
}

fn append_and_refresh(rt: &KernelRuntime, task_id: &str, kind: &str, data: Value) {
    let fields: BTreeMap<String, Value> =
        serde_json::from_value(data).expect("journal event object");
    rt.store
        .append(&rt.store.journal_path(task_id), kind, fields)
        .expect("append journal event");
    rt.commit_task_state_and_broadcast(task_id, "task.updated", json!({}))
        .expect("refresh snapshot");
}

fn seed_2hop_parent_and_children(
    rt: &Arc<KernelRuntime>,
    pid: &str,
    explicit: &str,
    implicit: &str,
    bug_id: &str,
) -> (ha_types::TaskSnapshot, ha_types::TaskSnapshot, ha_types::TaskSnapshot) {
    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "拆分并启动 P4-0".into(),
                directive: "扇出实施与独审".into(),
                project_id: Some(pid.to_string()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit.to_string()),
                agent_key: Some(explicit.to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create parent")
        .snapshot;

    let failed_attempt = rt
        .create_task(
            TaskCreateInput {
                title: "P4-0 首轮尝试失败".into(),
                directive: "初次修复失败".into(),
                project_id: Some(pid.to_string()),
                parent_task_id: Some(parent.task_id.clone()),
                subagent_role: Some(SubagentRole::Worker),
                creator_id: Some(explicit.to_string()),
                initial_owner: Some(implicit.to_string()),
                agent_key: Some(implicit.to_string()),
                task_kind: Some(TaskKind::Debug),
                canonical_dispatch_kind: Some("bug".into()),
                bug_ids: vec![bug_id.to_string()],
                write_scope: vec!["crates/ha-operators/src/code_intel/nncode.rs".into()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create failed worker")
        .snapshot;
    append_and_refresh(
        rt,
        &failed_attempt.task_id,
        "task.closed",
        json!({
            "closedBy": explicit,
            "outcome": "failed",
            "deliveryOutcome": "rejected",
            "summary": "首轮失败"
        }),
    );

    let worker = rt
        .create_task(
            TaskCreateInput {
                title: "P4-0 接续实施".into(),
                directive: "修复并合入 main".into(),
                project_id: Some(pid.to_string()),
                parent_task_id: Some(parent.task_id.clone()),
                subagent_role: Some(SubagentRole::Worker),
                creator_id: Some(explicit.to_string()),
                initial_owner: Some(implicit.to_string()),
                agent_key: Some(implicit.to_string()),
                task_kind: Some(TaskKind::Debug),
                canonical_dispatch_kind: Some("bug".into()),
                bug_ids: vec![bug_id.to_string()],
                write_scope: vec!["crates/ha-operators/src/code_intel/nncode.rs".into()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create worker")
        .snapshot;
    append_and_refresh(
        rt,
        &worker.task_id,
        "task.updated",
        json!({
            "changedFiles": [{
                "path": "crates/ha-operators/src/code_intel/nncode.rs",
                "added": 10,
                "removed": 4
            }],
            "deliveryOutcome": DeliveryOutcome::VerifiedDelivered.as_str(),
        }),
    );
    append_and_refresh(
        rt,
        &worker.task_id,
        "task.closed",
        json!({
            "closedBy": explicit,
            "outcome": "succeeded",
            "deliveryOutcome": DeliveryOutcome::VerifiedDelivered.as_str(),
            "summary": "PR merged"
        }),
    );

    let reviewer = rt
        .create_task(
            TaskCreateInput {
                title: "P4-0 独立复核".into(),
                directive: "独立只读复核".into(),
                project_id: Some(pid.to_string()),
                parent_task_id: Some(parent.task_id.clone()),
                subagent_role: Some(SubagentRole::Reviewer),
                creator_id: Some(explicit.to_string()),
                initial_owner: Some(implicit.to_string()),
                agent_key: Some(implicit.to_string()),
                task_kind: Some(TaskKind::Search),
                canonical_dispatch_kind: Some("search".into()),
                bug_ids: vec![bug_id.to_string()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create reviewer")
        .snapshot;
    append_and_refresh(
        rt,
        &reviewer.task_id,
        "task.closed",
        json!({
            "closedBy": explicit,
            "outcome": "succeeded",
            "deliveryOutcome": DeliveryOutcome::VerifiedDelivered.as_str(),
            "summary": "[done] 独立审查通过"
        }),
    );

    let parent_now = rt.get_task(&parent.task_id).expect("parent").snapshot;
    let worker_now = rt.get_task(&worker.task_id).expect("worker").snapshot;
    let reviewer_now = rt.get_task(&reviewer.task_id).expect("reviewer").snapshot;
    assert_eq!(worker_now.status, TaskStatus::Succeeded);
    assert_eq!(worker_now.stage, Some(TaskStage::Closed));
    (parent_now, worker_now, reviewer_now)
}

fn attach_parent_review_receipt(
    rt: &KernelRuntime,
    tmp: &TempRunDir,
    parent: &ha_types::TaskSnapshot,
    reviewer: &ha_types::TaskSnapshot,
    implicit: &str,
    issued_at: &str,
    receipt_id: &str,
) {
    let report = tmp.path.join(format!("{receipt_id}.md"));
    std::fs::write(
        &report,
        "# Independent Review Report\n\nVerified commit and blackbox tests.\nVerdict: ok\n",
    )
    .expect("write review report");
    append_and_refresh(
        rt,
        &parent.task_id,
        "review.receipt",
        json!({
            "receiptId": receipt_id,
            "reviewerTaskId": reviewer.task_id,
            "reviewedTaskId": parent.task_id,
            "reviewedDeliveryVersion": parent.delivery_version,
            "reviewerAgentKey": implicit,
            "verdict": "ok",
            "reportPath": report.display().to_string(),
            "summary": "[done] 独立只读复核通过",
            "issuedAt": issued_at
        }),
    );
}

#[tokio::test]
async fn whitebox_2hop_worker_with_parent_review_resolves_bug_and_unreviewed_worker_still_denied() {
    let tmp = TempRunDir::new("whitebox");
    let (rt, pid, explicit, implicit) = setup_runtime(&tmp);

    let bug = rt
        .create_bug(
            Some(&pid),
            BugKind::Bug,
            "P4-0 nn-code 拒绝优先",
            "fix normalize priority",
            Some("p2"),
            Some("agent"),
            vec![],
            vec![],
            &explicit,
        )
        .expect("create bug");

    let (parent, _worker, reviewer) =
        seed_2hop_parent_and_children(&rt, &pid, &explicit, &implicit, &bug.bug_id);

    // Without an independent review receipt on parent, resolving the Bug MUST still fail closed.
    let err_before = ha_runtime::bugs::update_bug_via_chip(
        &rt,
        &bug.bug_id,
        Some(BugStatus::Resolved),
        Some("no review yet"),
        None,
        Some("attempt before review"),
        None,
        false,
        None,
        &explicit,
    )
    .expect_err("unreviewed 2-hop worker must NOT resolve Bug");
    assert!(
        err_before.to_string().contains("HA-ERR-GATE-006"),
        "expected HA-ERR-GATE-006, got: {err_before}"
    );

    // Attach valid independent review receipt on parent.
    let issued_at = (chrono::Utc::now() + chrono::Duration::seconds(1)).to_rfc3339();
    attach_parent_review_receipt(&rt, &tmp, &parent, &reviewer, &implicit, &issued_at, "rev-2hop-ok");

    let resolved = ha_runtime::bugs::update_bug_via_chip(
        &rt,
        &bug.bug_id,
        Some(BugStatus::Resolved),
        Some("PR merged and independently reviewed"),
        None,
        Some("PR merged and independently reviewed"),
        None,
        false,
        None,
        &explicit,
    )
    .expect("2-hop worker backed by valid parent review receipt must resolve Bug");
    assert_eq!(resolved.status, BugStatus::Resolved);

    // Reopen MUST invalidate the pre-reopen delivery and parent review receipt.
    let _reopened = rt
        .reopen_bug(&bug.bug_id, "regression found", None, Some("auditor"), &explicit)
        .expect("reopen bug");
    let err_after_reopen = ha_runtime::bugs::update_bug_via_chip(
        &rt,
        &bug.bug_id,
        Some(BugStatus::Resolved),
        Some("try reuse stale pre-reopen receipt"),
        None,
        Some("stale"),
        None,
        false,
        None,
        &explicit,
    )
    .expect_err("pre-reopen parent review receipt must NOT resolve reopened Bug");
    assert!(
        err_after_reopen.to_string().contains("HA-ERR-GATE-006"),
        "expected HA-ERR-GATE-006 after reopen, got: {err_after_reopen}"
    );
}

#[tokio::test]
async fn blackbox_parent_explicit_task_close_blocked_until_delivered_bug_resolved_and_allows_backlog_bugs() {
    let tmp = TempRunDir::new("blackbox");
    let (rt, pid, explicit, implicit) = setup_runtime(&tmp);

    let bug_delivered = rt
        .create_bug(
            Some(&pid),
            BugKind::Bug,
            "P4-0 已交付待关单",
            "delivered by child worker",
            Some("p2"),
            Some("agent"),
            vec![],
            vec![],
            &explicit,
        )
        .expect("create delivered bug");

    let feat_backlog = rt
        .create_bug(
            Some(&pid),
            BugKind::Feature,
            "P4-A 积压未派发特性",
            "untouched backlog feature",
            Some("p2"),
            Some("agent"),
            vec![],
            vec![],
            &explicit,
        )
        .expect("create backlog feature");

    let (parent, _worker, reviewer) =
        seed_2hop_parent_and_children(&rt, &pid, &explicit, &implicit, &bug_delivered.bug_id);
    let issued_at = (chrono::Utc::now() + chrono::Duration::seconds(1)).to_rfc3339();
    attach_parent_review_receipt(&rt, &tmp, &parent, &reviewer, &implicit, &issued_at, "rev-2hop-bb");

    let parent_now = rt.get_task(&parent.task_id).expect("parent").snapshot;
    let blocked_close = rt
        .handle_kernel_tool(
            &parent_now.task_id,
            &parent_now,
            &explicit,
            &ToolCall {
                call_id: "call-close-1".into(),
                name: "task.close".into(),
                arguments: serde_json::from_value(json!({
                    "taskId": "",
                    "outcome": "succeeded",
                    "summary": "尝试在未关闭已交付 Bug 时正式结案",
                    "userReply": "done",
                    "needsUserCorrection": false,
                    "closeoutChecklist": {
                        "goalsDone": true,
                        "verified": true,
                        "resourcesCleaned": true
                    }
                }))
                .unwrap(),
            },
            &[],
        )
        .await
        .expect("handle_kernel_tool task.close");
    assert!(
        !blocked_close.ok,
        "parent explicit task.close(succeeded) must be blocked while delivered child Bug is open, got ok output: {}",
        blocked_close.output
    );
    assert!(
        blocked_close.output.contains(&bug_delivered.bug_id),
        "close rejection must name the open delivered Bug {}: {}",
        bug_delivered.bug_id,
        blocked_close.output
    );
    assert!(
        !blocked_close.output.contains(&feat_backlog.bug_id),
        "close rejection must NOT mention untouched backlog feature {}: {}",
        feat_backlog.bug_id,
        blocked_close.output
    );

    // Resolve the delivered Bug via bug.update.
    let parent_now = rt.get_task(&parent.task_id).expect("parent").snapshot;
    let bug_res = rt
        .handle_kernel_tool(
            &parent_now.task_id,
            &parent_now,
            &explicit,
            &ToolCall {
                call_id: "call-bug-resolve".into(),
                name: "bug.update".into(),
                arguments: serde_json::from_value(json!({
                    "bugId": bug_delivered.bug_id,
                    "status": "resolved",
                    "resolution": "PR merged and independently reviewed"
                }))
                .unwrap(),
            },
            &[],
        )
        .await
        .expect("handle_kernel_tool bug.update");
    assert!(
        bug_res.ok,
        "bug.update(resolved) must succeed for 2-hop worker backed by parent review: {}",
        bug_res.output
    );

    // Retry parent explicit closeout while backlog feature remains open -> MUST succeed.
    let parent_now = rt.get_task(&parent.task_id).expect("parent").snapshot;
    let ok_close = rt
        .handle_kernel_tool(
            &parent_now.task_id,
            &parent_now,
            &explicit,
            &ToolCall {
                call_id: "call-close-2".into(),
                name: "task.close".into(),
                arguments: serde_json::from_value(json!({
                    "taskId": "",
                    "outcome": "succeeded",
                    "summary": "已交付 Bug 已正式关单，积压特性保持开放",
                    "userReply": "已交付并收口。",
                    "needsUserCorrection": false,
                    "closeoutChecklist": {
                        "goalsDone": true,
                        "verified": true,
                        "resourcesCleaned": true
                    }
                }))
                .unwrap(),
            },
            &[],
        )
        .await
        .expect("handle_kernel_tool task.close retry");
    assert!(
        ok_close.ok,
        "parent explicit task.close(succeeded) must succeed once delivered Bug is resolved even with open backlog feature: {}",
        ok_close.output
    );
}
