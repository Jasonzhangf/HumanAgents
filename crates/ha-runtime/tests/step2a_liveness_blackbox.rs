//! Step2A no-watchdog liveness regressions.
//!
//! Proves the deterministic DAG / state-graph forward edges do not depend on
//! any background heuristic rescue loop.

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    default_explicit_agent_for_project, default_implicit_agent_for_project,
    DeliveryOutcome, TaskKind, TaskStatus, ToolCall,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

struct RemoveOnDrop(PathBuf);
impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        if self.0.exists() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

fn make_rt(label: &str) -> (Arc<KernelRuntime>, PathBuf, RemoveOnDrop) {
    let dir = PathBuf::from(format!("/Volumes/extension/tmp/humanagent/step2a-live-{label}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let guard = RemoveOnDrop(dir.clone());
    (rt, dir, guard)
}

fn project_ws(rt: &Arc<KernelRuntime>, dir: &std::path::Path, name: &str) -> String {
    let ws_dir = dir.join(name);
    std::fs::create_dir_all(&ws_dir).unwrap();
    rt.create_workspace_with_machine(name, &ws_dir.to_string_lossy(), None, None)
        .projects[0]
        .id
        .clone()
}

fn base_task(project_id: &str, agent_key: &str, title: &str, directive: &str) -> TaskCreateInput {
    TaskCreateInput {
        title: title.into(),
        directive: directive.into(),
        project_id: Some(project_id.into()),
        agent_key: Some(agent_key.into()),
        initial_owner: Some(agent_key.into()),
        creator_id: Some(default_explicit_agent_for_project(project_id)),
        task_kind: Some(TaskKind::Fast),
        ..Default::default()
    }
}

async fn call_tool(
    rt: &Arc<KernelRuntime>,
    task_id: &str,
    snap: &ha_types::TaskSnapshot,
    holder: &str,
    name: &str,
    args: Value,
) -> ha_types::ToolResult {
    let arguments: BTreeMap<String, Value> = args
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    rt.handle_kernel_tool(
        task_id,
        snap,
        holder,
        &ToolCall {
            call_id: format!("call-{name}-{}", uuid::Uuid::new_v4().simple()),
            name: name.into(),
            arguments,
        },
        &[],
    )
    .await
    .unwrap_or_else(|| panic!("{name} must be registered"))
}

async fn wait_until<F: Fn() -> bool>(label: &str, f: F) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if f() {
            return;
        }
        assert!(tokio::time::Instant::now() < deadline, "timeout waiting for {label}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn terminal_close_wakes_created_waiting_dag_dependent() {
    let (rt, dir, _guard) = make_rt("dag-close");
    let proj = project_ws(&rt, &dir, "DagWS");
    let imp = default_implicit_agent_for_project(&proj);
    let upstream = rt
        .create_task(base_task(&proj, &imp, "upstream", "do upstream"), false, CreateTrustLevel::Internal)
        .unwrap()
        .snapshot;
    let mut dep = base_task(&proj, &imp, "dependent", "do dependent");
    dep.depends_on = vec![upstream.task_id.clone()];
    let dependent = rt
        .create_task(dep, true, CreateTrustLevel::Internal)
        .unwrap()
        .snapshot;
    assert_eq!(rt.get_task(&dependent.task_id).unwrap().snapshot.turn_count, 0);

    rt.close_task_by_actor_with_result(
        &upstream.task_id,
        "admin",
        "succeeded",
        Some("upstream delivered"),
        Some(DeliveryOutcome::VerifiedDelivered),
    )
    .unwrap();

    wait_until("dependent turn starts after terminal close", || {
        let snap = rt.get_task(&dependent.task_id).unwrap().snapshot;
        snap.turn_count > 0 || snap.status.is_terminal()
    })
    .await;
}

#[tokio::test]
async fn stop_task_wakes_dependent_to_visible_failed_state() {
    let (rt, dir, _guard) = make_rt("dag-stop");
    let proj = project_ws(&rt, &dir, "StopWS");
    let imp = default_implicit_agent_for_project(&proj);
    let upstream = rt
        .create_task(base_task(&proj, &imp, "stop-upstream", "do"), false, CreateTrustLevel::Internal)
        .unwrap()
        .snapshot;
    let mut dep = base_task(&proj, &imp, "stop-dependent", "do");
    dep.depends_on = vec![upstream.task_id.clone()];
    let dependent = rt
        .create_task(dep, true, CreateTrustLevel::Internal)
        .unwrap()
        .snapshot;

    rt.stop_task(&upstream.task_id, "stopped by operator").await.unwrap();

    wait_until("dependent fails after upstream stop", || {
        rt.get_task(&dependent.task_id)
            .map(|t| t.snapshot.status == TaskStatus::Failed)
            .unwrap_or(false)
    })
    .await;
}

#[tokio::test]
async fn handoff_ready_for_review_directly_wakes_target_owner() {
    let (rt, dir, _guard) = make_rt("rfr-handoff");
    let proj = project_ws(&rt, &dir, "HandoffWS");
    let imp = default_implicit_agent_for_project(&proj);
    let exp = default_explicit_agent_for_project(&proj);
    let task = rt
        .create_task(base_task(&proj, &imp, "rfr-handoff-task", "do"), false, CreateTrustLevel::Internal)
        .unwrap()
        .snapshot;

    let result = call_tool(
        &rt,
        &task.task_id,
        &task,
        &imp,
        "task.handoff",
        json!({
            "taskId": task.task_id,
            "toOwner": exp,
            "stage": "ready_for_review",
            "reason": "work complete"
        }),
    )
    .await;
    assert!(result.ok, "handoff must succeed: {}", result.output);

    let relay_exists = rt.list_tasks(None).iter().any(|t| {
        t.snapshot.directive.contains("已移交至等待验收")
            || t.snapshot.directive.contains("待验收回执")
            || t.snapshot.directive.contains("handoff_ready_for_review")
    });
    assert!(relay_exists, "RFR handoff must directly wake toOwner without watchdog");
}

#[tokio::test]
async fn parent_closed_child_completion_escalates_to_project_explicit() {
    let (rt, dir, _guard) = make_rt("parent-closed");
    let proj = project_ws(&rt, &dir, "ClosedParentWS");
    let imp = default_implicit_agent_for_project(&proj);

    let mut child_input = base_task(&proj, &imp, "orphan-child", "child work");
    // Parent no longer exists/cannot wake, and creator is not a valid dispatcher.
    child_input.parent_task_id = Some("task-nonexistent-parent".into());
    child_input.creator_id = Some("invalid_creator_key".into());
    let child = rt
        .create_task(child_input, false, CreateTrustLevel::Internal)
        .unwrap()
        .snapshot;

    rt.resume_task_by_actor(&child.task_id, &imp).unwrap();
    wait_until("closed-parent child escalates to explicit", || {
        let child_done = rt
            .get_task(&child.task_id)
            .map(|t| {
                t.snapshot.status == TaskStatus::ReadyForReview
                    || t.snapshot.status.is_terminal()
            })
            .unwrap_or(false);
        let explicit_notice = rt.list_tasks(None).iter().any(|t| {
            t.snapshot.directive.contains("后台异常升级")
                || t.snapshot.directive.contains("待验收回执")
        });
        child_done && explicit_notice
    })
    .await;
}

#[tokio::test]
async fn cross_project_ticket_creation_wakes_receiver_without_watchdog() {
    let (rt, dir, _guard) = make_rt("ticket-wake");
    let proj_a = project_ws(&rt, &dir, "AlphaWS");
    let proj_b = project_ws(&rt, &dir, "BetaWS");
    let explicit_a = default_explicit_agent_for_project(&proj_a);
    let session_a = rt
        .create_task(
            TaskCreateInput {
                title: "Alpha explicit session".into(),
                directive: "coordinate".into(),
                project_id: Some(proj_a.clone()),
                agent_key: Some(explicit_a.clone()),
                initial_owner: Some(explicit_a.clone()),
                creator_id: Some(explicit_a.clone()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let res = call_tool(
        &rt,
        &session_a.task_id,
        &session_a,
        &explicit_a,
        "ticket.create",
        json!({
            "projectId": proj_b,
            "kind": "simple",
            "title": "Cross project ticket wake",
            "description": "receiver must be woken immediately"
        }),
    )
    .await;
    assert!(res.ok, "ticket.create must succeed: {}", res.output);
    let ticket_id = res
        .output
        .lines()
        .find_map(|_| None::<String>)
        .or_else(|| {
            serde_json::from_str::<Value>(&res.output)
                .ok()
                .and_then(|v| v.pointer("/ticket/ticketId").and_then(Value::as_str).map(str::to_string))
        });
    let receiver_task = rt.list_tasks(None).into_iter().any(|t| {
        t.snapshot.directive.contains("Cross project ticket wake")
            && t.snapshot.ticket_id.is_some()
            && ticket_id
                .as_deref()
                .map(|id| t.snapshot.ticket_id.as_deref() == Some(id))
                .unwrap_or(true)
    });
    assert!(receiver_task, "ticket creation must immediately wake receiver: {}", res.output);
}
