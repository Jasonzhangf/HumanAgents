use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::{task_acquire_lease_op, task_handoff_op, TaskCreateInput};
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{TaskKind, TaskSnapshot, TaskStage, ToolCall, DEFAULT_CEO_AGENT_KEY};
use serde_json::{json, Value};
use std::{fs, path::PathBuf, sync::Arc, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

struct Root(PathBuf);

impl Root {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("ha-closure-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn runtime(&self, url: Option<String>) -> Arc<KernelRuntime> {
        KernelRuntime::new(
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(self.0.clone()),
                provider: Some(if url.is_some() { "rcc" } else { "fake" }.into()),
                rcc_base_url: url,
                model: Some("fixture".into()),
                ..Default::default()
            })),
            true,
        )
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

/// Creates a task whose workspace is the given directory (the shared `create` helper
/// pins every task to the runtime data root, which would mix journal writes with sources).
fn create_in_workspace(
    rt: &Arc<KernelRuntime>,
    owner: &str,
    workspace: &std::path::Path,
    input: TaskCreateInput,
) -> TaskSnapshot {
    rt.create_task(
        TaskCreateInput {
            title: "Turn closure".into(),
            directive: "Report the outcome".into(),
            initial_owner: Some(owner.into()),
            agent_key: Some(owner.into()),
            workspace_cwd: Some(workspace.display().to_string()),
            ..input
        },
        false,
        CreateTrustLevel::Internal,
    )
    .unwrap()
    .snapshot
}

fn create(rt: &Arc<KernelRuntime>, owner: &str, input: TaskCreateInput) -> TaskSnapshot {
    rt.create_task(
        TaskCreateInput {
            title: "Turn closure".into(),
            directive: "Report the outcome".into(),
            initial_owner: Some(owner.into()),
            agent_key: Some(owner.into()),
            workspace_cwd: Some(rt.config.data_root.display().to_string()),
            ..input
        },
        false,
        CreateTrustLevel::Internal,
    )
    .unwrap()
    .snapshot
}

#[tokio::test]
async fn turn_return_never_settles_a_ticket_and_ticket_disposition_never_closes_a_task() {
    for (outcome, rejected) in [("succeeded", false), ("failed", true)] {
        let root = Root::new();
        let rt = root.runtime(None);
        let holder = "test:implicit";
        let ticket = rt
            .mint_dispatch_ticket_with_bugs(
                "test",
                None,
                "request",
                "question",
                DEFAULT_CEO_AGENT_KEY,
                None,
                holder,
                None,
                &[],
            )
            .unwrap();
        let task = create(
            &rt,
            holder,
            TaskCreateInput {
                creator_id: Some("test:explicit".into()),
                project_id: Some("test".into()),
                ticket_id: Some(ticket.ticket_id.clone()),
                ..Default::default()
            },
        );
        let id = &task.task_id;
        rt.update_structured_ticket(&ticket.ticket_id, holder, None, Some(id), None)
            .unwrap();
        if !rejected {
            let missing_evidence = rt.resolve_or_reject_ticket(
                &ticket.ticket_id,
                holder,
                false,
                "ticket result without delivery evidence",
            );
            assert!(
                missing_evidence.is_err(),
                "Ticket resolution must require structured delivery evidence"
            );
            let unchanged = rt
                .list_structured_tickets(Some("test"))
                .into_iter()
                .find(|t| t.ticket_id == ticket.ticket_id)
                .unwrap();
            assert_eq!(unchanged.status, ticket.status);
            assert_eq!(unchanged.linked_task_id.as_deref(), Some(id.as_str()));
        }
        let delivery_outcome = if rejected {
            "rejected"
        } else {
            "verified_delivered"
        };
        let result = rt
            .handle_kernel_tool(
                id,
                &task,
                holder,
                &ToolCall {
                    call_id: "end".into(),
                    name: "turn.end".into(),
                    arguments: [
                        ("summary".into(), json!("turn summary")),
                        ("outcome".into(), json!(outcome)),
                        ("deliveryOutcome".into(), json!(delivery_outcome)),
                    ]
                    .into(),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(result.ok, "{}", result.output);
        let still_open = rt
            .list_structured_tickets(Some("test"))
            .into_iter()
            .find(|t| t.ticket_id == ticket.ticket_id)
            .unwrap();
        assert_eq!(still_open.status, ticket.status);
        assert_eq!(still_open.linked_task_id.as_deref(), Some(id.as_str()));
        let before = rt.store.rebuild_task_snapshot(id).unwrap();
        let settled = rt
            .resolve_or_reject_ticket(&ticket.ticket_id, holder, rejected, "ticket result")
            .unwrap();
        assert_eq!(
            settled.status,
            if rejected {
                ha_types::TicketStatus::Rejected
            } else {
                ha_types::TicketStatus::Resolved
            }
        );
        let after = rt.store.rebuild_task_snapshot(id).unwrap();
        assert_eq!(
            (
                after.owner_epoch,
                after.current_owner,
                after.stage,
                after.checkpoints.len()
            ),
            (
                before.owner_epoch,
                before.current_owner,
                before.stage,
                before.checkpoints.len()
            )
        );
    }
}

#[tokio::test]
async fn unrelated_inbound_ticket_cannot_change_the_turn_receiver() {
    let root = Root::new();
    let rt = root.runtime(None);
    let ws = rt.create_workspace("turn", root.0.to_str().unwrap());
    let project = ws.projects[0].id.as_str();
    let key = ha_types::default_explicit_agent_for_project(project);
    let holder = key.as_str();
    let task = create(
        &rt,
        holder,
        TaskCreateInput {
            project_id: Some(project.into()),
            creator_id: Some("user".into()),
            ..Default::default()
        },
    );
    assert!(task.ticket_id.is_none());
    let bug = rt
        .create_bug(
            Some(project), ha_types::BugKind::Bug, "other work", "independent goal",
            Some("p1"), Some("test"), vec![], vec![], holder,
        )
        .unwrap();
    let ticket = rt
        .mint_dispatch_ticket_with_bugs(
            project, None, "other request", "question", DEFAULT_CEO_AGENT_KEY,
            None, holder, None, std::slice::from_ref(&bug.bug_id),
        )
        .unwrap();
    assert!(ticket.linked_task_id.is_none());
    let bug_status = || rt.list_bugs(Some(project), None, true).into_iter()
        .find(|b| b.bug_id == bug.bug_id).unwrap().status;
    let before = bug_status();
    let result = rt
        .handle_kernel_tool(
            &task.task_id,
            &task,
            holder,
            &ToolCall {
                call_id: "end".into(),
                name: "turn.end".into(),
                arguments: [("summary".into(), json!("no receiver"))].into(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!result.ok && result.output.contains("HA-ERR-GATE-005"), "{}", result.output);
    assert!(!result.output.contains(&ticket.ticket_id));
    assert!(rt.store.rebuild_task_snapshot(&task.task_id).unwrap().checkpoints.is_empty());
    let delegated = create(
        &rt,
        holder,
        TaskCreateInput {
            project_id: Some(project.into()),
            creator_id: Some(DEFAULT_CEO_AGENT_KEY.into()),
            parent_task_id: Some(task.task_id.clone()),
            ..Default::default()
        },
    );
    assert!(delegated.ticket_id.is_none());
    let returned = rt
        .handle_kernel_tool(
            &delegated.task_id,
            &delegated,
            holder,
            &ToolCall {
                call_id: "return".into(),
                name: "turn.end".into(),
                arguments: [("summary".into(), json!("return to creator"))].into(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(returned.ok, "{}", returned.output);
    let after = rt.store.rebuild_task_snapshot(&delegated.task_id).unwrap();
    assert_eq!(after.current_owner.as_deref(), Some(DEFAULT_CEO_AGENT_KEY));
    assert_eq!(after.checkpoints.len(), 1);
    assert_eq!(bug_status(), before);
    assert_eq!(
        rt.list_structured_tickets(Some(project)).iter()
            .find(|t| t.ticket_id == ticket.ticket_id).unwrap().status,
        ticket.status
    );
}

#[tokio::test]
async fn reviewer_handoff_write_failure_cannot_issue_a_receipt() {
    let root = Root::new();
    let rt = root.runtime(None);
    let (parent, child, call) = review_fixture(&rt, None).await;
    let path = rt.store.journal_path(&child.task_id);
    let saved = make_read_only(&path);
    let result = rt.try_return_ownership_to_creator_with_report(
        &child.task_id, &child, "test:implicit", "succeeded", Some("ok"), "review done",
        call.arguments["reportPath"].as_str(), Some(parent.delivery_version),
    );
    fs::set_permissions(path, saved).unwrap();
    assert!(result.is_err());
    assert!(rt.store.rebuild_task_snapshot(&parent.task_id).unwrap().review_receipts.is_empty());
    assert_eq!(rt.store.rebuild_task_snapshot(&child.task_id).unwrap().owner_epoch, child.owner_epoch);
}

fn make_read_only(path: &std::path::Path) -> fs::Permissions {
    let saved = fs::metadata(path).unwrap().permissions();
    let mut restricted = saved.clone();
    restricted.set_readonly(true);
    fs::set_permissions(path, restricted).unwrap();
    saved
}

async fn review_fixture(rt: &Arc<KernelRuntime>, ticket: Option<&ha_types::TicketRecord>) -> (TaskSnapshot, TaskSnapshot, ToolCall) {
    let owner = "test:implicit";
    let parent = create(rt, owner, TaskCreateInput {
        task_kind: Some(TaskKind::Work),
        ticket_id: ticket.map(|t| t.ticket_id.clone()),
        project_id: ticket.map(|t| t.project_id.clone()),
        bug_ids: ticket.map(|t| t.bug_ids.clone()).unwrap_or_default(),
        creator_id: Some("test:explicit".into()),
        ..Default::default()
    });
    let (child, call) = reviewer(rt, &parent).await;
    (parent, child, call)
}

async fn reviewer(rt: &Arc<KernelRuntime>, parent: &TaskSnapshot) -> (TaskSnapshot, ToolCall) {
    let owner = "test:implicit";
    let child = create(rt, owner, TaskCreateInput {
        parent_task_id: Some(parent.task_id.clone()),
        creator_id: Some(owner.into()),
        subagent_role: Some(ha_types::SubagentRole::Reviewer),
        ..Default::default()
    });
    let report = rt.handle_kernel_tool(&child.task_id, &child, owner, &ToolCall {
        call_id: "report".into(), name: "review.write_report".into(),
        arguments: [("content".into(), json!("# Independent review\nFiles checked. Gate 1 behavior was exercised. Gate 2 plan was checked. Verdict: pass."))].into(),
    }, &[]).await.unwrap();
    assert!(report.ok, "{}", report.output);
    let path = serde_json::from_str::<Value>(&report.output).unwrap()["reportPath"].clone();
    (child, ToolCall {
        call_id: "return".into(), name: "turn.end".into(),
        arguments: [
            ("summary".into(), json!("review done")),
            ("verdict".into(), json!("ok")),
            ("reportPath".into(), path),
        ].into(),
    })
}

#[tokio::test]
async fn reviewer_receipt_failure_resumes_one_committed_handoff() {
    recover_review(false).await;
}

#[tokio::test]
async fn reviewer_ticket_failure_does_not_unlock_parent_acceptance() {
    recover_review(true).await;
}

async fn recover_review(ticket_failure: bool) {
    let root = Root::new();
    let rt = root.runtime(None);
    let owner = "test:implicit";
    let ticket = ticket_failure.then(|| {
        let ws = rt.create_workspace("Review", root.0.to_str().unwrap());
        let project = &ws.projects[0].id;
        let feature = rt.create_bug(
            Some(project), ha_types::BugKind::Feature, "review", "test ticket", None, None,
            vec![], vec![], DEFAULT_CEO_AGENT_KEY,
        ).unwrap();
        rt.mint_engineering_ticket_with_bugs(
            project, "work", "review", "test ticket", DEFAULT_CEO_AGENT_KEY, None, owner,
            None, &[feature.bug_id],
        ).unwrap()
    });
    let (parent, child, call) = review_fixture(&rt, ticket.as_ref()).await;
    let path = if ticket_failure {
        root.0.join("tickets.jsonl")
    } else {
        rt.store.journal_path(&parent.task_id)
    };
    let saved = make_read_only(&path);
    let result = rt.handle_kernel_tool(&child.task_id, &child, owner, &call, &[]).await.unwrap();
    fs::set_permissions(path, saved).unwrap();
    assert!(!result.ok, "{}", result.output);
    assert!(rt.store.rebuild_task_snapshot(&parent.task_id).unwrap().review_receipts.is_empty());
    assert!(rt.check_review_receipt_gate(&parent.task_id).is_err());
    let handed = rt.store.rebuild_task_snapshot(&child.task_id).unwrap();
    assert_eq!(handed.owner_epoch, child.owner_epoch + 1);
    assert_eq!(handed.stage, Some(TaskStage::Closed));
    drop(rt);
    let rt = root.runtime(None);
    for input in [&child, &handed] {
        let retry = rt.handle_kernel_tool(&child.task_id, input, owner, &call, &[]).await.unwrap();
        assert!(retry.ok, "{}", retry.output);
    }
    let after = rt.store.rebuild_task_snapshot(&parent.task_id).unwrap();
    assert_eq!(after.review_receipts.len(), 1);
    assert_eq!(after.review_receipts[0].reviewed_delivery_version, Some(parent.delivery_version));
    assert_eq!(after.review_receipts[0].verdict, "ok");
    if let Some(original) = ticket {
        let ticket = rt.list_structured_tickets(None).into_iter().find(|t| t.ticket_id == original.ticket_id).unwrap();
        assert_eq!(ticket.review_receipts, after.review_receipts);
    }
    assert_eq!(rt.store.rebuild_task_snapshot(&child.task_id).unwrap().owner_epoch, handed.owner_epoch);
    assert!(rt.check_review_receipt_gate(&parent.task_id).unwrap().is_some());
}

#[tokio::test]
async fn reviewer_losing_handoff_cas_cannot_publish_a_verdict() {
    let root = Root::new();
    let rt = root.runtime(None);
    let (parent, child, call) = review_fixture(&rt, None).await;
    let owner = "test:implicit";
    let barrier = std::sync::Barrier::new(2);
    let race = |verdict| {
        barrier.wait();
        rt.try_return_ownership_to_creator_with_report(
            &child.task_id, &child, owner, "succeeded", Some(verdict), "review done",
            call.arguments["reportPath"].as_str(), Some(parent.delivery_version),
        )
    };
    let (ok, reject) = std::thread::scope(|scope| {
        let ok = scope.spawn(|| race("ok"));
        let reject = race("rejected");
        (ok.join().unwrap(), reject)
    });
    assert_ne!(ok.is_ok(), reject.is_ok(), "{ok:?} {reject:?}");
    let receipts = rt.store.rebuild_task_snapshot(&parent.task_id).unwrap().review_receipts;
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].verdict, if ok.is_ok() { "ok" } else { "rejected" });
}

#[tokio::test]
async fn released_wait_cannot_rewrite_the_same_turn() {
    let root = Root::new();
    let rt = root.runtime(None);
    let owner = "test:implicit";
    let task = create(&rt, owner, TaskCreateInput {
        creator_id: Some(DEFAULT_CEO_AGENT_KEY.into()), ..Default::default()
    });
    let id = &task.task_id;
    create(&rt, "child:implicit", TaskCreateInput {
        parent_task_id: Some(id.clone()), creator_id: Some(owner.into()), ..Default::default()
    });
    let path = rt.store.journal_path(id);
    task_acquire_lease_op(&rt.store, id, owner, task.owner_epoch, false).unwrap();
    rt.store.append(&path, "task.started", [("holder".into(), json!(owner))].into()).unwrap();
    let leased = rt.store.rebuild_task_snapshot(id).unwrap();
    assert!(leased.active_lease.is_some());
    let end = |result: &str| ToolCall {
        call_id: result.into(), name: "turn.end".into(),
        arguments: [("summary".into(), json!("waiting")), ("deliveryOutcome".into(), json!(result))].into(),
    };
    let first = rt.handle_kernel_tool(id, &leased, owner, &end("handed_off"), &[]).await.unwrap();
    assert!(first.ok, "{}", first.output);
    let released = rt.store.rebuild_task_snapshot(id).unwrap();
    assert_eq!(released.owner_epoch, leased.owner_epoch);
    assert!(released.active_lease.is_none());
    let before = fs::read(&path).unwrap();
    let retry = rt.handle_kernel_tool(id, &leased, owner, &end("verified_delivered"), &[]).await.unwrap();
    assert!(!retry.ok, "{}", retry.output);
    assert_eq!(fs::read(path).unwrap(), before);
}

#[tokio::test]
async fn approved_version_cannot_cover_new_self_edits() {
    let root = Root::new();
    let rt = root.runtime(None);
    let (parent, child, call) = review_fixture(&rt, None).await;
    let result = rt.handle_kernel_tool(&child.task_id, &child, "test:implicit", &call, &[]).await.unwrap();
    assert!(result.ok, "{}", result.output);
    let id = &parent.task_id;
    let approved = rt.store.rebuild_task_snapshot(id).unwrap();
    assert!(rt.check_review_receipt_gate(id).unwrap().is_some());
    let close = ToolCall {
        call_id: "close".into(), name: "task.close".into(),
        arguments: [("summary".into(), json!("done")), ("deliveryOutcome".into(), json!("verified_delivered"))].into(),
    };
    let changes = [ha_types::FileChangeRecord {path: "src/lib.rs".into(), added: 1, removed: 0, diff: None, byte_evidence: Some(ha_types::ByteChangeEvidence { before_sha256: Some("a".repeat(64)), after_sha256: Some("b".repeat(64)) })}];
    let result = rt.handle_kernel_tool(id, &approved, "test:explicit", &close, &changes).await.unwrap();
    assert!(!result.ok, "{}", result.output);
    let current = rt.store.rebuild_task_snapshot(id).unwrap();
    assert_ne!(current.stage, Some(TaskStage::Closed));
    assert!(!rt.store.replay(&rt.store.journal_path(id)).iter().any(|e| e.kind == "task.closed"));
}

#[tokio::test]
async fn stale_self_close() {
    stale_effect("design:closure:member", false, false).await;
}

#[tokio::test]
async fn stale_rollback() {
    stale_effect("test:implicit", true, false).await;
}

#[tokio::test]
async fn stale_wait() {
    stale_effect("test:implicit", false, true).await;
}

#[tokio::test]
async fn stale_idle() {
    stale_effect("test:explicit", false, false).await;
}

async fn stale_effect(owner: &str, rollback: bool, waiting: bool) {
    let root = Root::new();
    let rt = root.runtime(None);
    let task = create(&rt, owner, TaskCreateInput {
        creator_id: Some(DEFAULT_CEO_AGENT_KEY.into()),
        ..Default::default()
    });
    let id = &task.task_id;
    if waiting {
        create(&rt, "child:implicit", TaskCreateInput {
            parent_task_id: Some(id.clone()),
            creator_id: Some(owner.into()),
            ..Default::default()
        });
    }
    let old = task_acquire_lease_op(&rt.store, id, owner, task.owner_epoch, false).unwrap();
    let next = task_acquire_lease_op(&rt.store, id, owner, old.owner_epoch, true).unwrap();
    let path = rt.store.journal_path(id);
    let before = fs::read(&path).unwrap();
    let result = rt.handle_kernel_tool(id, &old, owner, &ToolCall {
        call_id: "late".into(),
        name: "turn.end".into(),
        arguments: [
            ("summary".into(), json!("late response")),
            ("shouldRollback".into(), json!(rollback)),
            ("deliveryOutcome".into(), json!("investigated_only")),
        ].into(),
    }, &[]).await.unwrap();
    assert!(!result.ok, "stale turn accepted: {}", result.output);
    let after = rt.store.rebuild_task_snapshot(id).unwrap();
    assert_eq!(after.active_lease, next.active_lease);
    assert_eq!(after.owner_epoch, next.owner_epoch);
    assert_eq!(after.current_owner, next.current_owner);
    assert_eq!(after.stage, next.stage);
    assert_eq!(after.status, next.status);
    assert_eq!(after.checkpoint, next.checkpoint);
    assert_eq!(after.delivery_outcome, next.delivery_outcome);
    assert_eq!(fs::read(path).unwrap(), before);
}

#[tokio::test]
async fn stale_return_cannot_reclaim_another_owners_lease() {
    let root = Root::new();
    let rt = root.runtime(None);
    let owner = "test:implicit";
    let task = create(
        &rt,
        owner,
        TaskCreateInput {
            creator_id: Some(DEFAULT_CEO_AGENT_KEY.into()),
            ..Default::default()
        },
    );
    let id = &task.task_id;
    let next = task_handoff_op(
        &rt.store,
        id,
        owner,
        "next:explicit",
        task.owner_epoch,
        TaskStage::ReadyForReview,
        None,
        None,
    )
    .unwrap();
    let result = rt.try_return_ownership_to_creator_with_report(
        id,
        &task,
        owner,
        "succeeded",
        None,
        "late response",
        None,
        None,
    );
    assert!(
        result.is_err(),
        "stale return unexpectedly accepted: {result:?}"
    );
    let result = rt
        .handle_kernel_tool(
            id,
            &task,
            owner,
            &ToolCall {
                call_id: "stale".into(),
                name: "turn.end".into(),
                arguments: [("summary".into(), json!("late response"))].into(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!result.ok, "stale turn.end accepted: {}", result.output);
    let after = rt.store.rebuild_task_snapshot(id).unwrap();
    assert_eq!(after.current_owner, next.current_owner);
    assert_eq!(after.owner_epoch, next.owner_epoch);
    assert_eq!(after.checkpoint, next.checkpoint);
}

#[tokio::test]
async fn turn_end_accepts_its_start_but_rejects_a_replacement_lease() {
    let root = Root::new();
    let rt = root.runtime(None);
    let owner = "test:implicit";
    for replace in [true, false] {
        let task = create(
            &rt,
            owner,
            TaskCreateInput {
                creator_id: Some(DEFAULT_CEO_AGENT_KEY.into()),
                ..Default::default()
            },
        );
        let id = &task.task_id;
        let leased = task_acquire_lease_op(&rt.store, id, owner, task.owner_epoch, false).unwrap();
        rt.store
            .append(
                &rt.store.journal_path(id),
                "task.started",
                [("holder".into(), json!(owner))].into(),
            )
            .unwrap();
        let current = if replace {
            task_acquire_lease_op(&rt.store, id, owner, leased.owner_epoch, true).unwrap()
        } else {
            leased
        };
        let result = rt
            .handle_kernel_tool(
                id,
                &task,
                owner,
                &ToolCall {
                    call_id: "end".into(),
                    name: "turn.end".into(),
                    arguments: [("summary".into(), json!("done"))].into(),
                },
                &[],
            )
            .await
            .unwrap();
        let after = rt.store.rebuild_task_snapshot(id).unwrap();
        if replace {
            assert!(!result.ok, "replacement lease accepted: {}", result.output);
            assert_eq!(after.active_lease, current.active_lease);
            assert_eq!(after.owner_epoch, current.owner_epoch);
            assert!(after.checkpoint.is_none());
        } else {
            assert!(result.ok, "legitimate start rejected: {}", result.output);
            assert_eq!(after.current_owner.as_deref(), Some(DEFAULT_CEO_AGENT_KEY));
            assert!(after.checkpoint.is_some());
        }
    }
}

#[tokio::test]
async fn design_turn_end_requires_engineering_acceptance() {
    let root = Root::new();
    let rt = root.runtime(None);
    let owner = "design:closure:member";
    let task = create(
        &rt,
        owner,
        TaskCreateInput {
            task_kind: Some(TaskKind::Work),
            ..Default::default()
        },
    );
    let result = rt
        .handle_kernel_tool(
            &task.task_id,
            &task,
            owner,
            &ToolCall {
                call_id: "end".into(),
                name: "turn.end".into(),
                arguments: [("summary".into(), json!("work done"))].into(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        !result.ok && result.output.contains("deliveryOutcome"),
        "{}",
        result.output
    );
    assert_ne!(
        rt.store.rebuild_task_snapshot(&task.task_id).unwrap().stage,
        Some(TaskStage::Closed)
    );
}

/// Waits for the journal to reach a settled turn without depending on broadcast shape.
async fn settle(rt: &Arc<KernelRuntime>, id: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let kinds: Vec<String> = rt.store.replay(&rt.store.journal_path(id))
            .iter().map(|e| e.kind.clone()).collect();
        if kinds.iter().any(|k| matches!(k.as_str(), "checkpoint" | "task.failed")) {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "turn did not settle: {kinds:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Waits until the CLI's own tool activity is durable, so a cancel targets a live process.
async fn wait_for_tool_start(rt: &Arc<KernelRuntime>, id: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        if rt.store.replay(&rt.store.journal_path(id)).iter().any(|e| e.kind == "tool.call") {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "AGY tool activity never started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn run(rt: &Arc<KernelRuntime>, id: &str) -> Vec<Value> {
    let mut rx = rt.subscribe_events();
    rt.enqueue(id).unwrap();
    let mut events = vec![];
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let event = rx.recv().await.unwrap();
            if event["data"]["taskId"] != id {
                continue;
            }
            let done = event["kind"] == "task.updated"
                && event["data"] == json!({"taskId":id})
                && rt.store.replay(&rt.store.journal_path(id)).iter().any(|e| {
                    matches!(
                        e.kind.as_str(),
                        "checkpoint" | "task.failed" | "task.closed"
                    )
                });
            events.push(event);
            if done {
                break;
            }
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "turn did not finalize: {:?}",
            rt.store
                .replay(&rt.store.journal_path(id))
                .iter()
                .map(|e| &e.kind)
                .collect::<Vec<_>>()
        )
    });
    events
}

async fn plain_text(listener: TcpListener) {
    respond(listener, "text/event-stream", "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"plain reply\"}\n\nevent: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n").await;
}

async fn respond(listener: TcpListener, content_type: &str, body: &str) {
    let mut socket = BufReader::new(listener.accept().await.unwrap().0);
    let mut size = None;
    loop {
        let mut line = String::new();
        assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            size = Some(n.trim().parse::<usize>().unwrap());
        }
    }
    socket
        .read_exact(&mut vec![0; size.unwrap()])
        .await
        .unwrap();
    let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len());
    socket.write_all(reply.as_bytes()).await.unwrap();
}

#[tokio::test]
async fn committed_review_stops_batch_even_when_publication_fails() {
    let root = Root::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rt = root.runtime(Some(format!("http://{}", listener.local_addr().unwrap())));
    let (parent, child, end) = review_fixture(&rt, None).await;
    let path = rt.store.journal_path(&parent.task_id);
    let saved = make_read_only(&path);
    let report = end.arguments["reportPath"].as_str().unwrap();
    let before = fs::read(report).unwrap();
    let body = json!({"status":"completed","output":[
        {"type":"function_call","call_id":"end","name":"turn.end","arguments":json!(end.arguments).to_string()},
        {"type":"function_call","call_id":"late","name":"review.write_report","arguments":json!({"content":"# Replacement review\nFiles changed. Gate 1 failed, Gate 2 failed. Verdict: rejected."}).to_string()}
    ]}).to_string();
    tokio::join!(respond(listener, "application/json", &body), run(&rt, &child.task_id));
    fs::set_permissions(path, saved).unwrap();
    let entries = rt.store.replay(&rt.store.journal_path(&child.task_id));
    assert!(entries.iter().any(|e| e.kind == "task.handoff"));
    assert!(entries.iter().any(|e| e.kind == "tool.result" && e.data["name"] == "turn.end" && e.data["ok"] == false));
    assert_eq!(entries.iter().filter(|e| e.kind == "review.report_written").count(), 1);
    assert_eq!(fs::read(report).unwrap(), before);
    let handed = rt.store.rebuild_task_snapshot(&child.task_id).unwrap();
    let resumed = rt.handle_kernel_tool(&child.task_id, &handed, "test:implicit", &end, &[]).await.unwrap();
    assert!(resumed.ok, "{}", resumed.output);
    assert_eq!(rt.store.rebuild_task_snapshot(&parent.task_id).unwrap().review_receipts.len(), 1);
}

async fn http_reply(owner: &str, kind: Option<TaskKind>) {
    let root = Root::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rt = root.runtime(Some(format!("http://{}", listener.local_addr().unwrap())));
    let task = create(
        &rt,
        owner,
        TaskCreateInput {
            creator_id: Some("closure:explicit".into()),
            task_kind: kind,
            ..Default::default()
        },
    );
    let id = &task.task_id;
    let (_, events) = tokio::time::timeout(Duration::from_secs(12), async {
        tokio::join!(plain_text(listener), run(&rt, id))
    })
    .await
    .unwrap();
    let after = rt.store.rebuild_task_snapshot(id).unwrap();
    assert_eq!(after.checkpoints.last().unwrap().summary, "plain reply");
    let expected_close = task.is_design_member() && kind.is_none();
    assert_eq!(after.stage == Some(TaskStage::Closed), expected_close);
    assert_eq!(
        events.iter().any(|e| e["data"]["closed"] == true),
        expected_close
    );
    assert!(!rt
        .store
        .replay(&rt.store.journal_path(id))
        .iter()
        .any(|e| e.kind == "task.handoff"));
}

#[tokio::test]
async fn plain_http_reply_preserves_shared_ownership() {
    http_reply(DEFAULT_CEO_AGENT_KEY, None).await;
}

#[tokio::test]
async fn design_http_broadcast_requires_accepted_close() {
    http_reply("design:closure:member", None).await;
    http_reply("design:closure:member", Some(TaskKind::Work)).await;
}

#[cfg(unix)]
#[tokio::test]
async fn agy_cannot_close_unverified_engineering_work() {
    use std::os::unix::fs::PermissionsExt;
    let root = Root::new();
    // Scope the CLI override to this exact test in a separate process.
    if std::env::var_os("HA_CLOSURE_CHILD").is_none() {
        let cli = root.0.join("agy");
        // The fixture writes only where the task workspace opts in: a real edit must be
        // observed by the runtime itself, never inferred from the reported path.
        fs::write(&cli, r#"#!/bin/sh
cat >/dev/null
if [ -f allow-write ]; then
  mkdir -p src
  printf 'changed\n' > src/change.rs
  if [ -f fail-after-write ]; then echo "AGY init.model 不一致 agy-write-failure" >&2; exit 7; fi
  if [ -f no-result-event ]; then
    echo '{"event":"step_update","step_update":{"step_index":2,"state":"DONE","step_type":"tool","tool_name":"write_file","tool_info":{"name":"write_file","parameters":{"Path":"src/change.rs"}}}}'
    exit 0
  fi
  if [ -f empty-success ]; then
    echo '{"event":"result","result":{"status":"SUCCESS","response":""}}'
    exit 0
  fi
  if [ -f slow-write ]; then
    echo '{"event":"step_update","step_update":{"step_index":2,"state":"ACTIVE","step_type":"tool","tool_name":"write_file","tool_info":{"name":"write_file","parameters":{"Path":"src/change.rs"}}}}'
    sleep 60
    exit 0
  fi
fi
echo '{"event":"step_update","step_update":{"step_index":2,"state":"DONE","step_type":"tool","tool_name":"write_file","tool_info":{"name":"write_file","parameters":{"Path":"src/change.rs"}}}}'
echo '{"event":"result","result":{"status":"SUCCESS","response":"AGY reply"}}'
"#).unwrap();
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "agy_cannot_close_unverified_engineering_work",
                "--nocapture"
            ])
            .env("HA_CLOSURE_CHILD", "1")
            .env("HUMANAGENT_AGY_BIN", cli)
            .status()
            .unwrap()
            .success());
        return;
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rt = root.runtime(Some(format!("http://{}", listener.local_addr().unwrap())));
    rt.upsert_provider_pool_entry(
        serde_json::from_value(json!({
            "id":"fixture-agy","kind":"agy","model":"fixture","models":["fixture"]
        }))
        .unwrap(),
    )
    .unwrap();
    // The editing task owns a dedicated workspace so its real source change is not mixed
    // with the runtime data root, and the negative task owns a clean one.
    let write_ws = root.0.join("ws-write");
    fs::create_dir_all(&write_ws).unwrap();
    fs::write(write_ws.join("allow-write"), "").unwrap();
    let quiet_ws = root.0.join("ws-quiet");
    fs::create_dir_all(&quiet_ws).unwrap();
    let approved = create_in_workspace(&rt, DEFAULT_CEO_AGENT_KEY, &write_ws, TaskCreateInput {
        provider_id: Some("fixture-agy".into()), task_kind: Some(TaskKind::Work), ..Default::default()
    });
    let id = &approved.task_id;
    rt.store.append(&rt.store.journal_path(id), "task.updated",
        [("deliveryOutcome".into(), json!("verified_delivered"))].into()).unwrap();
    let (child, end) = reviewer(&rt, &approved).await;
    let result = rt.handle_kernel_tool(&child.task_id, &child, "test:implicit", &end, &[]).await.unwrap();
    assert!(result.ok, "{}", result.output);
    assert!(rt.check_review_receipt_gate(id).unwrap().is_some());
    run(&rt, id).await;
    let edited = rt.store.rebuild_task_snapshot(id).unwrap();
    assert_eq!(edited.delivery_version, approved.delivery_version + 1);
    let recorded = &edited.checkpoint.as_ref().unwrap().compressed.as_ref().unwrap().file_changes;
    assert!(
        recorded.iter().any(|fc| fc.path == "src/change.rs" && fc.added > 0),
        "the real source edit must be recorded: {recorded:?}"
    );
    assert_ne!(edited.stage, Some(TaskStage::Closed));
    assert_eq!(edited.checkpoint.as_ref().unwrap().outcome, "failed");
    assert!(rt.check_review_receipt_gate(id).is_err());
    // Negative case: the CLI reports the same path hint but changes nothing, so no
    // delivery source may be accounted and the version must not move.
    let quiet = create_in_workspace(&rt, DEFAULT_CEO_AGENT_KEY, &quiet_ws, TaskCreateInput {
        provider_id: Some("fixture-agy".into()), task_kind: Some(TaskKind::Work), ..Default::default()
    });
    run(&rt, &quiet.task_id).await;
    let unchanged = rt.store.rebuild_task_snapshot(&quiet.task_id).unwrap();
    assert_eq!(
        (unchanged.accounted_delivery_sources.len(), unchanged.delivery_version),
        (0, 0),
        "a path hint without a real change must never be accounted as a delivery source"
    );
    let failed_ws = root.0.join("ws-failed");
    fs::create_dir(&failed_ws).unwrap();
    for marker in ["allow-write", "fail-after-write"] { fs::write(failed_ws.join(marker), "").unwrap(); }
    let failed = create_in_workspace(&rt, DEFAULT_CEO_AGENT_KEY, &failed_ws, TaskCreateInput {
        provider_id: Some("fixture-agy".into()), task_kind: Some(TaskKind::Work), ..Default::default()
    });
    run(&rt, &failed.task_id).await;
    assert_eq!(fs::read(failed_ws.join("src/change.rs")).unwrap(), b"changed\n");
    let failure = rt.store.rebuild_task_snapshot(&failed.task_id).unwrap();
    let failed_journal = format!("{:?}", rt.store.replay(&rt.store.journal_path(&failed.task_id)));
    assert!(failed_journal.contains("agy-write-failure"));
    assert!(failed_journal.contains("文件差异不确定，未登记"));
    assert_eq!((failure.delivery_version, failure.accounted_delivery_sources.len()), (0, 0),
        "an unprovable stop must leave the delivery source unregistered");
    // Replay the reopen event without dispatching another editing CLI turn.
    rt.store.append(&rt.store.journal_path(id), "task.reopened",
        [("reopenedBy".into(), json!(DEFAULT_CEO_AGENT_KEY))].into()).unwrap();
    drop(rt);
    let rt = root.runtime(Some(format!("http://{}", listener.local_addr().unwrap())));
    assert!(rt.check_review_receipt_gate(id).is_err());
    let (child, end) = reviewer(&rt, &edited).await;
    let result = rt.handle_kernel_tool(&child.task_id, &child, "test:implicit", &end, &[]).await.unwrap();
    assert!(result.ok, "{}", result.output);
    assert!(rt.check_review_receipt_gate(id).unwrap().is_some());
    let waiting = create(
        &rt,
        DEFAULT_CEO_AGENT_KEY,
        TaskCreateInput {
            provider_id: Some("fixture-agy".into()),
            ..Default::default()
        },
    );
    rt.mint_dispatch_ticket_with_bugs(
        "other",
        None,
        "question",
        "answer",
        DEFAULT_CEO_AGENT_KEY,
        Some(&waiting.task_id),
        "other:explicit",
        None,
        &[],
    )
    .unwrap();
    run(&rt, &waiting.task_id).await;
    let pending = rt.store.rebuild_task_snapshot(&waiting.task_id).unwrap();
    assert_ne!(
        pending.stage,
        Some(TaskStage::Closed),
        "active outgoing ticket"
    );
    assert_eq!(pending.current_owner, waiting.current_owner);
    assert_eq!(pending.checkpoints.last().unwrap().summary, "AGY reply");
    let parent = create(
        &rt,
        DEFAULT_CEO_AGENT_KEY,
        TaskCreateInput {
            provider_id: Some("fixture-agy".into()),
            ..Default::default()
        },
    );
    let _child = create(
        &rt,
        "other:implicit",
        TaskCreateInput {
            parent_task_id: Some(parent.task_id.clone()),
            creator_id: Some(DEFAULT_CEO_AGENT_KEY.into()),
            ..Default::default()
        },
    );
    run(&rt, &parent.task_id).await;
    let pending = rt.store.rebuild_task_snapshot(&parent.task_id).unwrap();
    assert_ne!(pending.stage, Some(TaskStage::Closed), "live child");
    assert_eq!(pending.current_owner, parent.current_owner);
    assert_eq!(pending.checkpoints.last().unwrap().summary, "AGY reply");
    let task = create(
        &rt,
        DEFAULT_CEO_AGENT_KEY,
        TaskCreateInput {
            provider_id: Some("fixture-agy".into()),
            task_kind: Some(TaskKind::Work),
            ..Default::default()
        },
    );
    run(&rt, &task.task_id).await;
    let after = rt.store.rebuild_task_snapshot(&task.task_id).unwrap();
    assert_ne!(after.stage, Some(TaskStage::Closed));
    assert!(rt
        .store
        .replay(&rt.store.journal_path(&task.task_id))
        .iter()
        .any(|e| e.kind == "task.failed"
            && e.data["message"]
                .as_str()
                .unwrap()
                .contains("deliveryOutcome")));
}

/// One AGY turn whose CLI writes a real file but never proves completion. Every failure exit
/// must report the original cause, state that nothing was registered, and leave the delivery
/// source empty across the failed checkpoint, a retry and a journal replay.
#[cfg(unix)]
#[tokio::test]
async fn agy_unproven_success_never_registers_a_delivery_source() {
    use std::os::unix::fs::PermissionsExt;
    let root = Root::new();
    if std::env::var_os("HA_CLOSURE_CHILD").is_none() {
        let cli = root.0.join("agy");
        fs::write(&cli, r#"#!/bin/sh
cat >/dev/null
if [ -f allow-write ]; then
  mkdir -p src
  printf 'changed\n' > src/change.rs
fi
if [ -f no-result-event ]; then
  echo '{"event":"step_update","step_update":{"step_index":2,"state":"DONE","step_type":"tool","tool_name":"write_file","tool_info":{"name":"write_file","parameters":{"Path":"src/change.rs"}}}}'
  exit 0
fi
echo '{"event":"result","result":{"status":"SUCCESS","response":""}}'
"#).unwrap();
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "agy_unproven_success_never_registers_a_delivery_source",
                "--nocapture"
            ])
            .env("HA_CLOSURE_CHILD", "1")
            .env("HUMANAGENT_AGY_BIN", cli)
            .status()
            .unwrap()
            .success());
        return;
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rt = root.runtime(Some(format!("http://{}", listener.local_addr().unwrap())));
    rt.upsert_provider_pool_entry(
        serde_json::from_value(json!({
            "id":"fixture-agy","kind":"agy","model":"fixture","models":["fixture"]
        }))
        .unwrap(),
    )
    .unwrap();
    let ws = root.0.join("ws-unproven");
    fs::create_dir(&ws).unwrap();
    for marker in ["allow-write", "no-result-event"] {
        fs::write(ws.join(marker), "").unwrap();
    }
    let task = create_in_workspace(&rt, DEFAULT_CEO_AGENT_KEY, &ws, TaskCreateInput {
        provider_id: Some("fixture-agy".into()), task_kind: Some(TaskKind::Work), ..Default::default()
    });
    rt.enqueue(&task.task_id).unwrap();
    settle(&rt, &task.task_id).await;
    assert_eq!(fs::read(ws.join("src/change.rs")).unwrap(), b"changed\n");
    let failed = rt.store.rebuild_task_snapshot(&task.task_id).unwrap();
    let journal = format!("{:?}", rt.store.replay(&rt.store.journal_path(&task.task_id)));
    assert!(journal.contains("缺少成功结束事件"), "{journal}");
    assert!(journal.contains("文件差异不确定，未登记"), "{journal}");
    assert!(!failed.checkpoints.iter().any(|c| c.compressed.as_ref().is_some_and(|ck| ck
        .file_changes.iter().any(|fc| fc.path.contains("change.rs")))),
        "the unproven write must not reach the failed checkpoint: {:?}",
        failed.checkpoints.iter().map(|c| &c.summary).collect::<Vec<_>>());
    assert_eq!(
        (failed.delivery_version, failed.accounted_delivery_sources.len()),
        (0, 0),
        "an unproven success must not advance the delivery version"
    );
    // Retry: the same task runs again and again observes the unproven turn.
    rt.enqueue(&task.task_id).unwrap();
    settle(&rt, &task.task_id).await;
    let retried = rt.store.rebuild_task_snapshot(&task.task_id).unwrap();
    assert_eq!(
        (retried.delivery_version, retried.accounted_delivery_sources.len()),
        (0, 0),
        "a retry must not introduce the unregistered source"
    );
    // Replay: a fresh runtime folding the same journal must reach the same result.
    drop(rt);
    let rt = root.runtime(Some(format!("http://{}", listener.local_addr().unwrap())));
    let replayed = rt.store.rebuild_task_snapshot(&task.task_id).unwrap();
    assert_eq!(
        (replayed.delivery_version, replayed.accounted_delivery_sources.len()),
        (0, 0),
        "replaying the journal must not introduce the unregistered source"
    );
}

/// An AGY turn cancelled while it is still producing output keeps the backend's own reason,
/// states that the observed differences were left unregistered, and registers no source.
#[cfg(unix)]
#[tokio::test]
async fn agy_cancelled_turn_surfaces_reason_and_registers_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let root = Root::new();
    if std::env::var_os("HA_CLOSURE_CHILD").is_none() {
        let cli = root.0.join("agy");
        fs::write(&cli, r#"#!/bin/sh
cat >/dev/null
mkdir -p src
printf 'cancelled\n' > src/change.rs
echo '{"event":"step_update","step_update":{"step_index":2,"state":"DONE","step_type":"tool","tool_name":"write_file","tool_info":{"name":"write_file","parameters":{"Path":"src/change.rs"}}}}'
exec sleep 60
"#).unwrap();
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "agy_cancelled_turn_surfaces_reason_and_registers_nothing",
                "--nocapture"
            ])
            .env("HA_CLOSURE_CHILD", "1")
            .env("HUMANAGENT_AGY_BIN", cli)
            .status()
            .unwrap()
            .success());
        return;
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rt = root.runtime(Some(format!("http://{}", listener.local_addr().unwrap())));
    rt.upsert_provider_pool_entry(
        serde_json::from_value(json!({
            "id":"fixture-agy","kind":"agy","model":"fixture","models":["fixture"]
        }))
        .unwrap(),
    )
    .unwrap();
    let ws = root.0.join("ws-cancel");
    fs::create_dir(&ws).unwrap();
    let task = create_in_workspace(&rt, DEFAULT_CEO_AGENT_KEY, &ws, TaskCreateInput {
        provider_id: Some("fixture-agy".into()), task_kind: Some(TaskKind::Work), ..Default::default()
    });
    let mut events = rt.subscribe_events();
    let target = task.task_id.clone();
    // The reason is only broadcast once, so it is captured from the start of the turn.
    let (reason_tx, reason_rx) = tokio::sync::oneshot::channel::<String>();
    let collector = tokio::spawn(async move {
        while let Ok(event) = events.recv().await {
            if event["kind"] == "task.state_anomaly"
                && event["data"]["taskId"] == target
                && event["data"]["reason"] == "task.aborted"
            {
                let _ = reason_tx.send(event["data"]["message"].as_str().unwrap_or_default().to_owned());
                return;
            }
        }
    });
    rt.enqueue(&task.task_id).unwrap();
    // Cancel only after the CLI proved it started producing tool activity.
    wait_for_tool_start(&rt, &task.task_id).await;
    let stop = rt.stop_task(&task.task_id, "cancelled by test").await;
    assert!(stop.is_ok(), "stop must settle the live turn: {stop:?}");
    let message = tokio::time::timeout(Duration::from_secs(20), reason_rx)
        .await
        .expect("the upper layer must see the cancellation reason within the budget")
        .expect("cancellation reason channel stays open");
    collector.abort();
    assert!(message.contains("AGY 任务已被用户取消"), "{message}");
    assert!(message.contains("文件差异不确定，未登记"), "{message}");
    let stopped = rt.store.rebuild_task_snapshot(&task.task_id).unwrap();
    assert_eq!(
        (stopped.delivery_version, stopped.accounted_delivery_sources.len()),
        (0, 0),
        "a cancelled turn must not register a delivery source"
    );
}
