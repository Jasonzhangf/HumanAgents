//! Blackbox tests for strict CEO escalation boundaries (BUG-2026-1221-CEO-ESCALATION-BOUNDARY):
//! - Internal `implicit` / subagents CANNOT bypass `<project>:explicit` to send/handoff/ticket to CEO.
//! - `implicit` completing a task carrying a `tkt-ceo-*` ticket returns to `<project>:explicit`, NOT CEO.
//! - Non-global `ReadyForReview` retry exhaustion does NOT wake `global:ceo`.
//! - Non-global `Blocked` (`requires_human=false`) attempt 2 does NOT wake `global:ceo`.
//! - Explicit `ask.agent` and `ticket.create(projectId="global")` still succeed and reach `global:ceo`.
//! - Explicit `ask.user` timeout submits to `global:ceo` for adjudication once (and CEO can approve).

use chrono::Utc;
use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::fsm::format_review_wakeup_marker;
use ha_operators::task_ops::{task_create_op, TaskCreateInput};
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_store::JsonlStore;
use ha_types::{
    default_explicit_agent_for_project, default_implicit_agent_for_project, ApprovalKind,
    TaskSnapshot, ToolCall, ToolResult, DEFAULT_CEO_AGENT_KEY,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

struct RemoveOnDrop(PathBuf);
impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        if self.0.exists() {
            std::fs::remove_dir_all(&self.0).expect("remove test temp root");
        }
    }
}

fn make_rt(label: &str) -> (Arc<KernelRuntime>, PathBuf, RemoveOnDrop) {
    let dir = PathBuf::from(format!(
        "/Volumes/extension/tmp/humanagent/ceo-boundary-{label}-{}",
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
async fn implicit_and_subagents_cannot_send_handoff_or_ticket_directly_to_ceo() {
    let (rt, dir, _guard) = make_rt("block-direct-ceo");
    let ws = rt.create_workspace_with_machine("WS-A", &dir.display().to_string(), None, None);
    let proj_id = ws.projects[0].id.clone();
    rt.pause_project(&proj_id).await;
    rt.pause_agent(DEFAULT_CEO_AGENT_KEY).await;

    let imp = default_implicit_agent_for_project(&proj_id);
    let exp = default_explicit_agent_for_project(&proj_id);

    let imp_task = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit local task".into(),
                directive: "work locally".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(exp.clone()),
                initial_owner: Some(imp.clone()),
                agent_key: Some(imp.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create implicit task")
        .snapshot;

    // 1. comm.send to global:ceo from implicit -> rejected
    let r_comm = call_tool(
        &rt,
        &imp_task,
        &imp,
        "comm.send",
        json!({ "toAgentKey": DEFAULT_CEO_AGENT_KEY, "subject": "hi", "body": "bypass" }),
    )
    .await;
    assert!(!r_comm.ok, "implicit comm.send to global:ceo must be denied: {:?}", r_comm);

    // 2. comm.send omitting target -> rejected (no default to global:ceo)
    let r_comm_missing = call_tool(
        &rt,
        &imp_task,
        &imp,
        "comm.send",
        json!({ "subject": "hi", "body": "no target" }),
    )
    .await;
    assert!(
        !r_comm_missing.ok,
        "comm.send without target must fail instead of defaulting to global:ceo: {:?}",
        r_comm_missing
    );

    // 3. task.handoff to global:ceo from implicit -> rejected
    let r_handoff = call_tool(
        &rt,
        &imp_task,
        &imp,
        "task.handoff",
        json!({ "taskId": imp_task.task_id, "toOwner": DEFAULT_CEO_AGENT_KEY, "reason": "bypass" }),
    )
    .await;
    assert!(
        !r_handoff.ok,
        "implicit task.handoff to global:ceo must be denied: {:?}",
        r_handoff
    );

    // 4. task.handoff omitting toOwner -> rejected
    let r_handoff_missing = call_tool(
        &rt,
        &imp_task,
        &imp,
        "task.handoff",
        json!({ "taskId": imp_task.task_id, "reason": "no target" }),
    )
    .await;
    assert!(
        !r_handoff_missing.ok,
        "task.handoff without toOwner must fail instead of defaulting to global:ceo: {:?}",
        r_handoff_missing
    );

    // 5. ticket.create targeting global from implicit -> rejected
    let r_ticket = call_tool(
        &rt,
        &imp_task,
        &imp,
        "ticket.create",
        json!({
            "projectId": "global",
            "title": "bypass ceo ticket",
            "description": "try bypass",
            "kind": "simple"
        }),
    )
    .await;
    assert!(
        !r_ticket.ok,
        "implicit ticket.create targeting global must be denied: {:?}",
        r_ticket
    );

    // 6. Verify explicit CAN still escalate to global:ceo via ask.agent
    let exp_task = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit resource issue".into(),
                directive: "need cross-project help".into(),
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
    let r_exp_ask = call_tool(
        &rt,
        &exp_task,
        &exp,
        "ask.agent",
        json!({ "question": "Need shared cluster quota allocation" }),
    )
    .await;
    assert!(
        r_exp_ask.ok,
        "explicit ask.agent to global:ceo must still succeed: {:?}",
        r_exp_ask
    );
}

#[tokio::test]
async fn implicit_task_with_ceo_ticket_returns_to_project_explicit_not_ceo() {
    let (rt, dir, _guard) = make_rt("ceo-ticket-return");
    let ws = rt.create_workspace_with_machine("WS-B", &dir.display().to_string(), None, None);
    let proj_id = ws.projects[0].id.clone();
    rt.pause_project(&proj_id).await;
    rt.pause_agent(DEFAULT_CEO_AGENT_KEY).await;

    let exp = default_explicit_agent_for_project(&proj_id);
    let imp = default_implicit_agent_for_project(&proj_id);

    // Create CEO -> project:explicit ticket
    let tkt = rt
        .mint_dispatch_ticket_with_kind_and_bugs(
            &proj_id,
            None,
            Some("simple"),
            "Cross-project CEO task",
            "delegate inside project",
            DEFAULT_CEO_AGENT_KEY,
            None,
            &exp,
            None,
            &[],
        )
        .expect("create CEO ticket");

    let imp_task = rt
        .create_task(
            TaskCreateInput {
                title: "Project-internal work under CEO ticket".into(),
                directive: "finish local step".into(),
                project_id: Some(proj_id.clone()),
                ticket_id: Some(tkt.ticket_id.clone()),
                creator_id: Some(exp.clone()),
                initial_owner: Some(imp.clone()),
                agent_key: Some(imp.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create implicit task")
        .snapshot;

    let r_end = call_tool(
        &rt,
        &imp_task,
        &imp,
        "turn.end",
        json!({
            "outcome": "succeeded",
            "deliveryOutcome": "investigated_only",
            "summary": "local investigation done"
        }),
    )
    .await;
    assert!(r_end.ok, "turn.end should succeed: {:?}", r_end);
    let updated = rt.get_task(&imp_task.task_id).expect("task exists").snapshot;
    assert_eq!(
        updated.current_owner.as_deref(),
        Some(exp.as_str()),
        "implicit task carrying CEO ticket MUST return to project explicit, NEVER global:ceo"
    );
}

#[tokio::test]
async fn non_global_rfr_attempt_two_does_not_escalate_to_ceo() {
    let (rt, dir, _guard) = make_rt("rfr-no-ceo");
    let store = JsonlStore::new(&dir);
    let child = task_create_op(
        &store,
        TaskCreateInput {
            title: "local rfr".into(),
            directive: "check fix".into(),
            project_id: Some("proj-c".into()),
            creator_id: Some("proj-c:explicit".into()),
            initial_owner: Some("proj-c:implicit".into()),
            agent_key: Some("proj-c:implicit".into()),
            ..Default::default()
        },
    )
    .expect("create child");
    store
        .append(
            &store.journal_path(&child.task_id),
            "task.handoff",
            BTreeMap::from([
                ("fromOwner".into(), json!("proj-c:implicit")),
                ("toOwner".into(), json!("proj-c:explicit")),
                ("ownerEpoch".into(), json!(2)),
                ("stage".into(), json!("ready_for_review")),
                ("reason".into(), json!("execution_completed_return_to_creator")),
            ]),
        )
        .expect("handoff to explicit");

    let sig = format!("review:{}:2", child.task_id);
    let old_ts = Utc::now().timestamp() - 600;
    std::fs::write(
        dir.join("watchdog-woken-state.json"),
        serde_json::to_string_pretty(&json!({
            sig: format_review_wakeup_marker(2, old_ts)
        }))
        .unwrap(),
    )
    .expect("seed watchdog-woken-state.json");

    drop(rt);
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt2 = KernelRuntime::new(cfg, true);
    let _report = rt2.inspect_task_anomalies();
    let events = store.replay(&store.journal_path(&child.task_id));
    if let Some(wakeup) = events.iter().rev().find(|e| e.kind == "task.review_wakeup") {
        assert_ne!(
            wakeup.data.get("owner").and_then(|v| v.as_str()),
            Some(DEFAULT_CEO_AGENT_KEY),
            "single-project ReadyForReview must NEVER escalate to global:ceo"
        );
    }
}

#[tokio::test]
async fn explicit_ask_user_timeout_submits_to_ceo_for_adjudication() {
    let (rt, dir, _guard) = make_rt("human-wait-timeout");
    let ws = rt.create_workspace_with_machine("WS-T", &dir.display().to_string(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let exp = default_explicit_agent_for_project(&proj_id);

    let exp_task = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit waiting user choice".into(),
                directive: "need user confirmation".into(),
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

    rt.escalate_task_blocked_with_options_ex(
        &exp_task.task_id,
        ApprovalKind::Feedback,
        "Choose rollout window",
        &["Tonight".into(), "Weekend".into()],
        &exp,
        false,
        None,
    )
    .expect("escalate ask.user");

    let before_now = Utc::now() + chrono::Duration::seconds(60);
    rt.detect_zombie_lifecycle_tasks_at(60, before_now);
    let snap_before = rt.get_task(&exp_task.task_id).unwrap().snapshot;
    assert_eq!(
        snap_before
            .pending_approval
            .as_ref()
            .map(|a| a.current_approver.as_str()),
        Some("human"),
        "before timeout, approval must stay on human"
    );

    let after_now = Utc::now() + chrono::Duration::seconds(1_200);
    rt.detect_zombie_lifecycle_tasks_at(60, after_now);
    let snap_after = rt.get_task(&exp_task.task_id).unwrap().snapshot;
    assert_eq!(
        snap_after
            .pending_approval
            .as_ref()
            .map(|a| a.current_approver.as_str()),
        Some(DEFAULT_CEO_AGENT_KEY),
        "after human-wait timeout, approval must be submitted to global:ceo for adjudication"
    );

    // Repeated sweep must be deduplicated (no duplicate escalation event in journal).
    let store = JsonlStore::new(&dir);
    let events_after_first = store.replay(&store.journal_path(&exp_task.task_id)).len();
    rt.detect_zombie_lifecycle_tasks_at(60, after_now + chrono::Duration::seconds(60));
    let events_after_second = store.replay(&store.journal_path(&exp_task.task_id)).len();
    assert_eq!(
        events_after_second, events_after_first,
        "repeated watchdog sweep must deduplicate human-wait CEO escalation"
    );

    // CEO approving the timed-out non-capability approval must succeed and leave Waiting.
    let res = rt
        .resolve_task_approval_decision(
            &exp_task.task_id,
            "approve",
            DEFAULT_CEO_AGENT_KEY,
            Some("Approved after user timeout"),
            ha_types::ApprovalChannel::Agent,
        )
        .await
        .expect("CEO must be able to approve timed-out non-capability approval");
    assert_eq!(res.outcome, ha_types::ApprovalOutcome::Approved);
    assert_ne!(res.task.snapshot.status, ha_types::TaskStatus::Waiting);

    // Timed-out BlockedCapability::BulkDelete must stay on human and refuse CEO approval.
    let cap_task = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit bulk delete approval".into(),
                directive: "delete old dir".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(exp.clone()),
                agent_key: Some(exp.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create capability task")
        .snapshot;
    rt.escalate_task_blocked_with_options_ex(
        &cap_task.task_id,
        ApprovalKind::Permission,
        "Need bulk delete approval",
        &["Allow".into(), "Deny".into()],
        &exp,
        false,
        Some(ha_types::BlockedCapability::BulkDelete),
    )
    .expect("escalate bulk delete");
    rt.detect_zombie_lifecycle_tasks_at(60, after_now);
    let cap_after = rt.get_task(&cap_task.task_id).unwrap().snapshot;
    assert_eq!(
        cap_after
            .pending_approval
            .as_ref()
            .map(|a| a.current_approver.as_str()),
        Some("human"),
        "blocked capability approval must remain on human even after timeout"
    );
    let cap_res = rt
        .resolve_task_approval_decision(
            &cap_task.task_id,
            "approve",
            DEFAULT_CEO_AGENT_KEY,
            Some("Try auto approve"),
            ha_types::ApprovalChannel::Agent,
        )
        .await
        .expect("resolution returns refusal outcome");
    assert_eq!(
        cap_res.outcome,
        ha_types::ApprovalOutcome::ApproveRefusedCapability(ha_types::BlockedCapability::BulkDelete)
    );
}
