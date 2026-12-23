//! Blackbox runtime tests for BUG-2026-1223-ROUTECODEX-FRAMEWORK-GATES:
//! 1. `approval.approve(grantWriteScope=[...])` persists merged `writeScope` and survives
//!    `rebuild_task_snapshot`.
//! 2. `ask.agent` from a user-origin root explicit task still persists idempotent `task.input`
//!    on `global:ceo`'s main task even when CEO is busy; if unaddressed past
//!    `HA_TURN_HARD_TIMEOUT_SECS`, `enforce_deterministic_deadlines_at` escalates the root task
//!    to `human` (`requires_human = true`) instead of closing it as `failed`.
//! 3. `ReadyForReview` child task under a `Blocked` parent is NOT auto-failed by
//!    `enforce_deterministic_deadlines_at` after 1800s; once parent closes, timeout fires.

use chrono::Utc;
use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_store::JsonlStore;
use ha_types::{
    default_explicit_agent_for_project, default_implicit_agent_for_project, ApprovalKind,
    SubagentRole, TaskSnapshot, TaskStage, TaskStatus, ToolCall, ToolResult,
    DEFAULT_CEO_AGENT_KEY, DEFAULT_GLOBAL_PROJECT_ID,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

struct RemoveOnDrop(PathBuf);
impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        if self.0.exists() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

fn make_rt(label: &str) -> (Arc<KernelRuntime>, PathBuf, RemoveOnDrop) {
    let dir = PathBuf::from(format!(
        "/Volumes/extension/tmp/humanagent/rc-gates-{label}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).expect("create isolated ext tmp root");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let guard = RemoveOnDrop(dir.clone());
    (rt, dir, guard)
}

async fn call_tool(
    rt: &Arc<KernelRuntime>,
    snap: &TaskSnapshot,
    holder: &str,
    name: &str,
    args: Value,
) -> ToolResult {
    let arguments: BTreeMap<String, Value> = args
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    rt.handle_kernel_tool(
        &snap.task_id,
        snap,
        holder,
        &ToolCall {
            call_id: format!("call-{}-{}", name, uuid::Uuid::new_v4().simple()),
            name: name.to_string(),
            arguments,
        },
        &[],
    )
    .await
    .unwrap_or_else(|| panic!("{name} must be registered"))
}

#[tokio::test]
async fn approval_approve_grant_write_scope_persists_and_survives_rebuild() {
    let (rt, dir, _guard) = make_rt("grant-scope");
    let ws = rt.create_workspace_with_machine("WS-RC", &dir.display().to_string(), None, None);
    let proj_id = ws.projects[0].id.clone();
    rt.pause_project(&proj_id).await;
    let exp = default_explicit_agent_for_project(&proj_id);
    let imp = default_implicit_agent_for_project(&proj_id);

    let exp_task = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit manager".into(),
                directive: "manage worker".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(exp.clone()),
                agent_key: Some(exp.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create explicit task")
        .snapshot;

    let worker = rt
        .create_task(
            TaskCreateInput {
                title: "CI recovery worker".into(),
                directive: "fix CI".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(exp_task.task_id.clone()),
                creator_id: Some(exp.clone()),
                initial_owner: Some(imp.clone()),
                agent_key: Some(imp.clone()),
                subagent_role: Some(SubagentRole::Worker),
                write_scope: vec![".ha-scratch/ci-recovery".into()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create worker task")
        .snapshot;

    rt.escalate_task_blocked_with_options_ex(
        &worker.task_id,
        ApprovalKind::Permission,
        "Need .github/workflows/test.yml",
        &["Approve single file".into()],
        &imp,
        false,
        None,
    )
    .expect("worker escalates permission");

    let res = call_tool(
        &rt,
        &exp_task,
        &exp,
        "approval.approve",
        json!({
            "taskId": worker.task_id,
            "note": "Approved single workflow file",
            "grantWriteScope": [".github/workflows/test.yml", ".ha-scratch/ci-recovery"]
        }),
    )
    .await;
    assert!(res.ok, "approval.approve failed: {}", res.output);
    let receipt: Value = serde_json::from_str(&res.output).expect("json receipt");
    assert_eq!(
        receipt["writeScope"],
        json!([".ha-scratch/ci-recovery", ".github/workflows/test.yml"])
    );

    let store = JsonlStore::new(&dir);
    let rebuilt = store
        .rebuild_task_snapshot(&worker.task_id)
        .expect("rebuilt worker snapshot");
    assert_eq!(
        rebuilt.write_scope,
        vec![
            ".ha-scratch/ci-recovery".to_string(),
            ".github/workflows/test.yml".to_string()
        ]
    );
}

#[tokio::test]
async fn root_ask_agent_delivers_to_busy_ceo_and_escalates_to_human_on_timeout() {
    let (rt, dir, _guard) = make_rt("root-ask-ceo");
    let ws = rt.create_workspace_with_machine("WS-RC2", &dir.display().to_string(), None, None);
    let proj_id = ws.projects[0].id.clone();
    rt.pause_agent(DEFAULT_CEO_AGENT_KEY).await;
    let exp = default_explicit_agent_for_project(&proj_id);

    let ceo_task = rt
        .create_task(
            TaskCreateInput {
                title: "CEO main".into(),
                directive: "handle escalations".into(),
                project_id: Some(DEFAULT_GLOBAL_PROJECT_ID.into()),
                creator_id: Some("user".into()),
                initial_owner: Some(DEFAULT_CEO_AGENT_KEY.into()),
                agent_key: Some(DEFAULT_CEO_AGENT_KEY.into()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create ceo task")
        .snapshot;
    // Enqueue CEO main task while global:ceo is paused so `st.queue` marks the slot busy;
    // non-durable `wake_idle_ticket_holder` would drop the approval triage delivery.
    rt.enqueue(&ceo_task.task_id).expect("enqueue ceo task");

    let root_exp = rt
        .create_task(
            TaskCreateInput {
                title: "Root explicit task".into(),
                directive: "coordinate CI fix".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(exp.clone()),
                agent_key: Some(exp.clone()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create root explicit task")
        .snapshot;

    let ask_res = rt
        .escalate_task_agent_ask(
            &root_exp.task_id,
            "Need runtime writeScope expansion",
            &["Grant writeScope".into(), "Keep paused".into()],
            &exp,
        )
        .expect("explicit ask.agent");
    let apr_id = ask_res
        .snapshot
        .pending_approval
        .as_ref()
        .expect("pending approval")
        .approval_id
        .clone();
    let expected_delivery_id = format!("approval_triage:{}:{}", root_exp.task_id, apr_id);

    let store = JsonlStore::new(&dir);
    let ceo_events = store.replay(&store.journal_path(&ceo_task.task_id));
    assert!(
        ceo_events.iter().any(|e| {
            e.kind == "task.input"
                && e.data.get("deliveryEventId").and_then(Value::as_str)
                    == Some(expected_delivery_id.as_str())
        }),
        "busy CEO main task must still persist durable approval_triage deliveryEventId={expected_delivery_id}"
    );

    // Timeout on user-origin root task internal approval must escalate to human, NOT fail/close.
    // Use an unpaused runtime reloading the persisted journal (since `pause_agent` freezes
    // tasks whose `current_owner` is `global:ceo`).
    let cfg2 = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let _ = std::fs::remove_file(dir.join("inference-pause.json"));
    let rt2 = KernelRuntime::new(cfg2, true);
    let future = Utc::now() + chrono::Duration::hours(2);
    let acted = rt2.enforce_deterministic_deadlines_at(future);
    assert!(acted.contains(&root_exp.task_id), "acted={acted:?}");
    let after = rt2.get_task(&root_exp.task_id).unwrap().snapshot;
    assert_ne!(after.status, TaskStatus::Failed, "root task must not be auto-failed");
    assert_ne!(after.stage, Some(TaskStage::Closed), "root task must not be auto-closed");
    let ap = after.pending_approval.expect("approval must remain pending for human");
    assert!(ap.requires_human, "must escalate to requires_human=true");
    assert_eq!(ap.current_approver, "human");
    assert!(
        ap.reason.starts_with("[内部协调超时转人工] "),
        "reason should explain escalation: {}",
        ap.reason
    );
}

#[tokio::test]
async fn ready_for_review_child_waits_while_parent_is_blocked_then_times_out_after_parent_closes() {
    let (rt, dir, _guard) = make_rt("rfr-parent-busy");
    let ws = rt.create_workspace_with_machine("WS-RC3", &dir.display().to_string(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let exp = default_explicit_agent_for_project(&proj_id);
    let imp = default_implicit_agent_for_project(&proj_id);

    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Blocked explicit parent".into(),
                directive: "wait for CEO".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(exp.clone()),
                agent_key: Some(exp.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create parent")
        .snapshot;
    rt.escalate_task_agent_ask(
        &parent.task_id,
        "Waiting upstream decision",
        &["Continue".into()],
        &exp,
    )
    .expect("parent blocked");

    let child = rt
        .create_task(
            TaskCreateInput {
                title: "Delivered child waiting review".into(),
                directive: "do work".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(parent.task_id.clone()),
                creator_id: Some(exp.clone()),
                initial_owner: Some(imp.clone()),
                agent_key: Some(imp.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create child")
        .snapshot;

    let store = JsonlStore::new(&dir);
    store
        .append(
            &store.journal_path(&child.task_id),
            "task.handoff",
            BTreeMap::from([
                ("fromOwner".into(), json!(imp)),
                ("toOwner".into(), json!(exp)),
                ("ownerEpoch".into(), json!(2)),
                ("stage".into(), json!("ready_for_review")),
                ("reason".into(), json!("execution_completed_return_to_creator")),
            ]),
        )
        .expect("handoff child to ready_for_review");
    let child_rebuilt = store.rebuild_task_snapshot(&child.task_id).unwrap();
    rt.cache_task_snapshot(&child.task_id, child_rebuilt);

    let future = Utc::now() + chrono::Duration::hours(2);
    let _ = rt.enforce_deterministic_deadlines_at(future);
    let child_while_parent_blocked = rt.get_task(&child.task_id).unwrap().snapshot;
    assert_eq!(
        child_while_parent_blocked.status,
        TaskStatus::ReadyForReview,
        "child must NOT be auto-failed while parent is blocked/busy"
    );

    // Once parent is closed, child ReadyForReview timeout proceeds deterministically.
    let mut closed_parent = rt.get_task(&parent.task_id).unwrap().snapshot;
    closed_parent.stage = Some(TaskStage::Closed);
    closed_parent.status = TaskStatus::Stopped;
    rt.cache_task_snapshot(&parent.task_id, closed_parent);

    let acted_after = rt.enforce_deterministic_deadlines_at(future);
    assert!(
        acted_after.contains(&child.task_id),
        "child must time out once parent is closed, acted={acted_after:?}"
    );
    let child_after = rt.get_task(&child.task_id).unwrap().snapshot;
    assert_eq!(child_after.stage, Some(TaskStage::Closed));
    assert_eq!(child_after.status, TaskStatus::Failed);
}
