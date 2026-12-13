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
    let body = "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"plain reply\"}\n\nevent: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n";
    let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len());
    socket.write_all(reply.as_bytes()).await.unwrap();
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
        fs::write(&cli, "#!/bin/sh\ncat >/dev/null\necho '{\"event\":\"result\",\"result\":{\"status\":\"SUCCESS\",\"response\":\"AGY reply\"}}'\n").unwrap();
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
