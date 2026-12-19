//! Public blackbox tests for S3 Commitment (`Ticket` creation, delegation reuse, and settlement).
//! Failure modes checked:
//! - same-project or non-explicit Ticket creation could slip past the S3 boundary;
//! - repeated delegation for the same single Bug could mint a duplicate Ticket or report `Created`;
//! - same-title distinct delegations could be blocked by legacy title deduplication;
//! - engineering Ticket could resolve without a valid `.md` `ReviewReceipt` or re-open/reject after terminal.

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::subjects::s3_commitment::{create_ticket_via_chip, settle_ticket_via_chip};
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    default_explicit_agent_for_project, default_implicit_agent_for_project, BugKind, BugStatus,
    DeliveryOutcome, SubagentRole, TaskKind, TaskSnapshot, TicketStatus, ToolCall, ToolResult,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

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
            call_id: format!("call-{name}"),
            name: name.to_string(),
            arguments,
        },
        &[],
    )
    .await
    .unwrap_or_else(|| panic!("{name} must be registered"))
}

fn spawn_session(
    rt: &Arc<KernelRuntime>,
    project_id: &str,
    agent_key: &str,
    title: &str,
) -> TaskSnapshot {
    rt.create_task(
        TaskCreateInput {
            title: title.into(),
            directive: "S3 commitment blackbox session".into(),
            project_id: Some(project_id.to_string()),
            agent_key: Some(agent_key.to_string()),
            initial_owner: Some(agent_key.to_string()),
            creator_id: Some(agent_key.to_string()),
            task_kind: Some(TaskKind::Fast),
            ..Default::default()
        },
        false,
        CreateTrustLevel::Internal,
    )
    .unwrap()
    .snapshot
}

#[tokio::test]
async fn s3_commitment_blackbox_enforces_boundary_truthful_reuse_and_settlement() {
    let dir = std::env::temp_dir().join(format!("ha-s3-blackbox-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);

    let ws_a = rt.create_workspace_with_machine("Alpha", &dir.join("alpha").to_string_lossy(), None, None);
    let proj_a = ws_a.projects[0].id.clone();
    let explicit_a = default_explicit_agent_for_project(&proj_a);

    let ws_b = rt.create_workspace_with_machine("Beta", &dir.join("beta").to_string_lossy(), None, None);
    let proj_b = ws_b.projects[0].id.clone();
    let explicit_b = default_explicit_agent_for_project(&proj_b);
    let implicit_b = default_implicit_agent_for_project(&proj_b);

    let session_a = spawn_session(&rt, &proj_a, &explicit_a, "Alpha explicit");
    let session_b = spawn_session(&rt, &proj_b, &explicit_b, "Beta explicit");

    // 1. Same-project and non-explicit cross-project attempts fail closed via public `ticket.create`.
    let same_proj = call_tool(
        &rt,
        &session_a,
        &explicit_a,
        "ticket.create",
        json!({
            "projectId": proj_a,
            "kind": "simple",
            "title": "Illegal local ticket",
            "description": "must use task.create"
        }),
    )
    .await;
    assert!(!same_proj.ok && same_proj.output.contains("同项目"), "{}", same_proj.output);

    let to_implicit = call_tool(
        &rt,
        &session_a,
        &explicit_a,
        "ticket.create",
        json!({
            "projectId": proj_b,
            "kind": "simple",
            "assigneeAgentKey": implicit_b,
            "title": "Illegal implicit ticket",
            "description": "must target explicit"
        }),
    )
    .await;
    assert!(!to_implicit.ok && to_implicit.output.contains("跨项目封装红线"), "{}", to_implicit.output);

    // 2. Same-title distinct cross-project `simple` tickets both succeed (zero same-title hard ban).
    let t_simple_1 = call_tool(
        &rt,
        &session_a,
        &explicit_a,
        "ticket.create",
        json!({
            "projectId": proj_b,
            "kind": "simple",
            "title": "Check deployment status",
            "description": "First inquiry"
        }),
    )
    .await;
    assert!(t_simple_1.ok, "{}", t_simple_1.output);
    let t_simple_1_json: Value = serde_json::from_str(&t_simple_1.output).unwrap();
    assert_eq!(t_simple_1_json["created"], true);
    let simple_id_1 = t_simple_1_json["ticket"]["ticketId"].as_str().unwrap().to_string();

    let t_simple_2 = call_tool(
        &rt,
        &session_a,
        &explicit_a,
        "ticket.create",
        json!({
            "projectId": proj_b,
            "kind": "simple",
            "title": "Check deployment status",
            "description": "Second distinct inquiry"
        }),
    )
    .await;
    assert!(t_simple_2.ok, "{}", t_simple_2.output);
    let t_simple_2_json: Value = serde_json::from_str(&t_simple_2.output).unwrap();
    assert_eq!(t_simple_2_json["created"], true);
    assert_ne!(t_simple_2_json["ticket"]["ticketId"], simple_id_1);

    // Rejecting simple_id_2 sets Rejected status cleanly.
    let reject_simple = call_tool(
        &rt,
        &session_b,
        &explicit_b,
        "ticket.reject",
        json!({
            "ticketId": t_simple_2_json["ticket"]["ticketId"],
            "reason": "Duplicate inquiry"
        }),
    )
    .await;
    assert!(reject_simple.ok, "{}", reject_simple.output);
    assert_eq!(
        rt.list_structured_tickets(Some(&proj_b))
            .into_iter()
            .find(|t| t.ticket_id == t_simple_2_json["ticket"]["ticketId"].as_str().unwrap())
            .unwrap()
            .status,
        TicketStatus::Rejected
    );

    // 2b. Terminal settlement has exactly one door: generic `ticket.update` must never reach
    // `Rejected` (or `Resolved`) status, because those paths bind delivery evidence.
    let terminal_by_update = call_tool(
        &rt,
        &session_a,
        &explicit_a,
        "ticket.update",
        json!({
            "ticketId": simple_id_1,
            "status": "rejected",
            "note": "bypass attempt"
        }),
    )
    .await;
    assert!(
        !terminal_by_update.ok && terminal_by_update.output.contains("不允许核销或驳回"),
        "{}",
        terminal_by_update.output
    );
    assert_eq!(
        rt.list_structured_tickets(Some(&proj_b))
            .into_iter()
            .find(|t| t.ticket_id == simple_id_1)
            .unwrap()
            .status,
        TicketStatus::Open
    );

    // 3. Truthful `Created` vs `Reused` (`is_created()`) on single-Bug delegation via S3 runtime owner.
    let bug = rt
        .create_bug(
            Some(&proj_b),
            BugKind::Bug,
            "S3 blackbox bug",
            "repro steps",
            Some("P1"),
            None,
            vec![],
            vec![],
            "user",
        )
        .unwrap();

    let first = create_ticket_via_chip(
        &rt,
        &proj_b,
        "bug",
        "Fix S3 bug",
        "initial delegation",
        None,
        &explicit_a,
        Some(&session_a.task_id),
        std::slice::from_ref(&bug.bug_id),
        None,
        true,
        None,
    )
    .unwrap();
    assert!(first.is_created(), "first creation must report Created");
    let ticket_id = first.record().ticket_id.clone();

    let reused = create_ticket_via_chip(
        &rt,
        &proj_b,
        "bug",
        "Fix S3 bug follow-up",
        "same initiator reuse",
        None,
        &explicit_a,
        Some(&session_a.task_id),
        std::slice::from_ref(&bug.bug_id),
        None,
        true,
        None,
    )
    .unwrap();
    assert!(!reused.is_created(), "repeat same-initiator delegation must report Reused");
    assert_eq!(reused.record().ticket_id, ticket_id);

    // 4. Premature `ticket.resolve` without ReviewReceipt fails; valid ReviewReceipt + VerifiedDelivered succeeds.
    let premature = call_tool(
        &rt,
        &session_b,
        &explicit_b,
        "ticket.resolve",
        json!({
            "ticketId": ticket_id,
            "resolution": "Tried skipping review",
            "deliveryOutcome": "verified_delivered"
        }),
    )
    .await;
    assert!(!premature.ok, "engineering ticket without ReviewReceipt must not resolve");

    let exec_b = rt
        .create_task(
            TaskCreateInput {
                title: "Implement S3 fix".into(),
                directive: "Fix bug".into(),
                project_id: Some(proj_b.clone()),
                ticket_id: Some(ticket_id.clone()),
                creator_id: Some(explicit_b.clone()),
                initial_owner: Some(implicit_b.clone()),
                agent_key: Some(implicit_b.clone()),
                task_kind: Some(TaskKind::Debug),
                write_scope: vec!["src/lib.rs".into()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    rt.update_structured_ticket(
        &ticket_id,
        &explicit_b,
        Some(TicketStatus::InProgress),
        Some(&exec_b.task_id),
        Some("bound execution task"),
    )
    .unwrap();

    let rev_b = rt
        .create_task(
            TaskCreateInput {
                title: "Independent S3 review".into(),
                directive: "Review S3 fix".into(),
                project_id: Some(proj_b.clone()),
                parent_task_id: Some(exec_b.task_id.clone()),
                creator_id: Some(implicit_b.clone()),
                initial_owner: Some(implicit_b.clone()),
                agent_key: Some(implicit_b.clone()),
                subagent_role: Some(SubagentRole::Reviewer),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let write_rep = call_tool(
        &rt,
        &rev_b,
        &implicit_b,
        "review.write_report",
        json!({
            "title": "S3 Blackbox Review",
            "content": "# S3 Blackbox Review\n\n- Verified S3 chip settlement and persistence.\n- Verdict: ok\n"
        }),
    )
    .await;
    assert!(write_rep.ok, "{}", write_rep.output);
    let report_path = serde_json::from_str::<Value>(&write_rep.output).unwrap()["reportPath"]
        .as_str()
        .unwrap()
        .to_string();

    let rev_end = call_tool(
        &rt,
        &rt.get_task(&rev_b.task_id).unwrap().snapshot,
        &implicit_b,
        "turn.end",
        json!({
            "outcome": "succeeded",
            "verdict": "ok",
            "reportPath": report_path,
            "summary": "S3 review ok"
        }),
    )
    .await;
    assert!(rev_end.ok, "{}", rev_end.output);
    let _ = rt.stop_task(&rev_b.task_id, "done").await;
    let _ = rt.stop_task(&exec_b.task_id, "done").await;

    let resolved = call_tool(
        &rt,
        &session_b,
        &explicit_b,
        "ticket.resolve",
        json!({
            "ticketId": ticket_id,
            "resolution": "Fixed and reviewed",
            "deliveryOutcome": "verified_delivered"
        }),
    )
    .await;
    assert!(resolved.ok, "{}", resolved.output);
    let resolved_ticket = rt
        .list_structured_tickets(Some(&proj_b))
        .into_iter()
        .find(|t| t.ticket_id == ticket_id)
        .unwrap();
    assert_eq!(resolved_ticket.status, TicketStatus::Resolved);
    assert_ne!(
        rt.get_bug(&bug.bug_id).unwrap().status,
        BugStatus::Resolved,
        "Ticket closure must not auto-resolve Bug"
    );

    // 5. Settling an already-Resolved Ticket to Rejected fails closed (FSM terminal guard).
    let terminal_err = settle_ticket_via_chip(
        &rt,
        &ticket_id,
        &explicit_b,
        true,
        "Cannot reject resolved ticket",
        Some(DeliveryOutcome::Rejected),
        false,
        None,
    )
    .unwrap_err();
    assert!(terminal_err.to_string().contains("终态"), "{terminal_err}");

    let _ = std::fs::remove_dir_all(&dir);
}
