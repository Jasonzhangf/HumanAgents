//! Real public-kernel regression for failed atomic inbox writes after committed closure.
//! The old save owner drops rename errors after publishing memory, so these assertions
//! protect durable work and close isolation. No provider/model execution is needed.
use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{inbox::InboxEnqueueInput, CreateTrustLevel, KernelRuntime};
use ha_types::{
    AgentInboxItem, InboxCategory, InboxItemStatus, InboxPriority, KernelError, TaskSnapshot,
    TaskStage, TicketStatus, ToolCall,
};
use serde_json::{json, Value};
use std::{path::PathBuf, sync::Arc};
use tokio::sync::broadcast;

struct Fixture {
    rt: Arc<KernelRuntime>,
    base: PathBuf,
    pid: String,
}

impl Fixture {
    async fn new() -> Self {
        let base =
            std::env::temp_dir().join(format!("ha-bug0103-{}", uuid::Uuid::new_v4().simple()));
        let project = base.join("project");
        std::fs::create_dir_all(&project).expect("create real project directory");
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(base.join("data")),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("Inbox persistence regression", project.to_str().unwrap());
        let pid = ws.projects[0].id.clone();
        rt.pause_project(&pid).await;
        assert!(rt.list_inbox_items(None, None, true).is_empty());
        Self { rt, base, pid }
    }

    fn inbox_path(&self) -> PathBuf {
        self.rt.config.data_root.join("agent-inbox.json")
    }

    fn inject_directory(&self) -> std::io::Error {
        let path = self.inbox_path();
        assert!(
            !path.exists(),
            "empty fixture must not have a persisted inbox"
        );
        std::fs::create_dir(&path).expect("replace absent inbox with a directory");
        assert!(path.is_dir());
        // Same-parent writes work; renaming a file onto the directory is the actual failure.
        let probe = self.rt.config.data_root.join("inbox-rename-probe.tmp");
        std::fs::write(&probe, "[]").expect("same-directory temporary file is writable");
        let error = std::fs::rename(&probe, &path).expect_err("file-to-directory rename must fail");
        assert!(probe.is_file());
        std::fs::remove_file(&probe).expect("remove owned rename probe");
        println!(
            "BUG0103 fault: mkdir {} (is_dir=true); same-parent write succeeded",
            path.display()
        );
        println!("BUG0103 expected_error=io error: {error}");
        error
    }

    fn restore_directory(&self) {
        std::fs::remove_dir(self.inbox_path()).expect("restore inbox destination");
        println!("BUG0103 restore: rmdir {}", self.inbox_path().display());
        assert!(!self.inbox_path().exists());
    }

    fn root(&self, title: &str) -> TaskSnapshot {
        let implicit = format!("{}:implicit", self.pid);
        self.rt
            .create_task(
                TaskCreateInput {
                    title: title.into(),
                    directive: "Summarize project findings".into(),
                    creator_id: Some("user".into()),
                    project_id: Some(self.pid.clone()),
                    initial_owner: Some(implicit.clone()),
                    agent_key: Some(implicit),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create ordinary root task")
            .snapshot
    }

    async fn close(&self, root: &TaskSnapshot, ticket: Option<&str>) {
        let (name, arguments) = match ticket {
            Some(id) => (
                "ticket.resolve",
                json!({"ticketId": id, "summary": "Project findings delivered"}),
            ),
            None => (
                "task.close",
                json!({"taskId": root.task_id, "outcome": "succeeded", "summary": "Project findings delivered"}),
            ),
        };
        let result = self
            .rt
            .handle_kernel_tool(
                &root.task_id,
                root,
                &format!("{}:explicit", self.pid),
                &ToolCall {
                    call_id: format!("bug0103-{}", root.task_id),
                    name: name.into(),
                    arguments: serde_json::from_value(arguments).unwrap(),
                },
                &[],
            )
            .await
            .expect("recognized real kernel tool");
        assert!(result.ok, "{name} must commit closure: {}", result.output);
        assert!(self
            .rt
            .read_task_journal_tail(&root.task_id, 100)
            .iter()
            .any(|e| e.kind == "task.closed"));
        assert_eq!(
            self.rt.get_task(&root.task_id).unwrap().snapshot.stage,
            Some(TaskStage::Closed)
        );
        if let Some(ticket_id) = ticket {
            let persisted = self
                .rt
                .list_structured_tickets(Some(&self.pid))
                .into_iter()
                .find(|t| t.ticket_id == ticket_id)
                .unwrap();
            assert_eq!(persisted.status, TicketStatus::Resolved);
            assert_eq!(
                persisted.linked_task_id.as_deref(),
                Some(root.task_id.as_str())
            );
        }
        println!("BUG0103 closed op={name} root={} ticket={ticket:?} tool_ok=true journal=task.closed stage=Closed", root.task_id);
    }

    fn mint_ticket(&self, root: &TaskSnapshot) -> String {
        let ticket = self
            .rt
            .mint_dispatch_ticket_with_bugs(
                &self.pid,
                None,
                "Project report",
                "Summarize findings",
                "user",
                None,
                &format!("{}:implicit", self.pid),
                Some(&root.task_id),
                &[],
            )
            .expect("mint real linked ticket");
        assert_eq!(
            ticket.linked_task_id.as_deref(),
            Some(root.task_id.as_str())
        );
        assert!(!matches!(
            ticket.status,
            TicketStatus::Resolved | TicketStatus::Rejected
        ));
        assert!(ticket.remote_origin.is_none());
        ticket.ticket_id
    }

    fn open_unlinked_ticket(&self) -> String {
        // Same-project self-assignment keeps `create_structured_ticket` on the branch that only
        // appends the journal record, so this fixture proves it launches no dispatch task.
        let explicit = format!("{}:explicit", self.pid);
        let ticket = self
            .rt
            .create_structured_ticket(
                &self.pid,
                "task",
                "Legacy orphan triage regression",
                "Awaiting explicit triage",
                Some(&explicit),
                &explicit,
                None,
            )
            .expect("create genuinely Open unlinked ticket");
        assert_eq!(ticket.status, TicketStatus::Open);
        assert!(ticket.linked_task_id.is_none());
        assert!(
            self.rt.list_tasks(Some(&self.pid)).is_empty(),
            "ticket creation must not launch a dispatch"
        );
        ticket.ticket_id
    }

    fn memory_items(&self, root: &TaskSnapshot) -> Vec<AgentInboxItem> {
        self.rt
            .list_inbox_items(
                Some(&format!("{}:memory", self.pid)),
                Some(InboxCategory::Memory),
                true,
            )
            .into_iter()
            .filter(|it| it.ref_task_id.as_deref() == Some(root.task_id.as_str()))
            .collect()
    }

    fn audit_ids(&self, root: &TaskSnapshot) -> Vec<String> {
        let marker = format!("[记忆审计:{}]", root.task_id);
        self.rt
            .list_tasks(Some(&self.pid))
            .into_iter()
            .filter(|t| t.snapshot.title.starts_with(&marker))
            .map(|t| t.snapshot.task_id)
            .collect()
    }

    fn assert_failed_branch(&self, root: &TaskSnapshot, events: &mut broadcast::Receiver<Value>) {
        let items = self.memory_items(root);
        let published = memory_events(events, &format!("{}:memory", self.pid));
        let audits = self.audit_ids(root);
        println!(
            "BUG0103 failure evidence root={} items={:?} events={} audit_task_ids={audits:?}",
            root.task_id,
            items.iter().map(|it| &it.id).collect::<Vec<_>>(),
            json!(published)
        );
        assert!(
            items.is_empty(),
            "failed inbox save published ghost Memory items: {items:?}"
        );
        assert!(
            published.is_empty(),
            "failed inbox save emitted success events: {published:?}"
        );
        assert!(
            audits.is_empty(),
            "failed inbox save spawned audit tasks: {audits:?}"
        );
        assert!(self.inbox_path().is_dir());
    }

    fn assert_success_branch(&self, root: &TaskSnapshot, events: &mut broadcast::Receiver<Value>) {
        let items = self.memory_items(root);
        assert_eq!(items.len(), 1);
        let item = &items[0];
        assert_eq!(item.category, InboxCategory::Memory);
        assert_eq!(item.priority, InboxPriority::P2);
        assert_eq!(item.status, InboxItemStatus::Queued);
        assert_eq!(
            item.dedupe_key.as_deref(),
            Some(format!("memory_task:{}", root.task_id).as_str())
        );
        assert_eq!(item.ref_task_id.as_deref(), Some(root.task_id.as_str()));
        assert_eq!(item.ref_ticket_id, root.ticket_id);
        let published = memory_events(events, &format!("{}:memory", self.pid));
        assert_eq!(
            published.len(),
            1,
            "exactly one durable enqueue success event"
        );
        assert_eq!(published[0]["data"]["itemId"], item.id);
        let audits = self.audit_ids(root);
        assert_eq!(
            audits.len(),
            1,
            "idle Memory agent gets exactly one independent audit"
        );
        let on_disk: Vec<AgentInboxItem> =
            serde_json::from_str(&std::fs::read_to_string(self.inbox_path()).unwrap()).unwrap();
        assert_eq!(on_disk.iter().filter(|it| it.id == item.id).count(), 1);
        let reloaded = KernelRuntime::new(self.rt.config.clone(), true);
        let recovered = reloaded.list_inbox_items(
            Some(&format!("{}:memory", self.pid)),
            Some(InboxCategory::Memory),
            true,
        );
        assert_eq!(
            recovered
                .iter()
                .filter(|it| it.id == item.id && it.ref_task_id == item.ref_task_id)
                .count(),
            1
        );
        println!(
            "BUG0103 success root={} item_id={} event={} audit_task_id={} disk_id={} reload_id={}",
            root.task_id, item.id, published[0], audits[0], item.id, item.id
        );
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.base).expect("clean owned UUID fixture directory");
    }
}

fn memory_events(events: &mut broadcast::Receiver<Value>, target: &str) -> Vec<Value> {
    let mut matching = Vec::new();
    loop {
        match events.try_recv() {
            Ok(event) => {
                if event["kind"] == "inbox.updated" && event["data"]["agentKey"] == target {
                    matching.push(event);
                }
            }
            Err(broadcast::error::TryRecvError::Empty) => return matching,
            Err(error) => panic!("event evidence lost: {error}"),
        }
    }
}

fn inbox_events(events: &mut broadcast::Receiver<Value>) -> Vec<Value> {
    let mut matching = Vec::new();
    loop {
        match events.try_recv() {
            Ok(event) => {
                if event["kind"] == "inbox.updated" {
                    matching.push(event);
                }
            }
            Err(broadcast::error::TryRecvError::Empty) => return matching,
            Err(error) => panic!("event evidence lost: {error}"),
        }
    }
}

// Isolate OS stderr capture in the test executable itself, with no production capture hook.
fn replay_with_stderr(name: &str, op: &str) -> bool {
    if std::env::var("BUG0103_CLOSE_CHILD").as_deref() == Ok(name) {
        return false;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env("BUG0103_CLOSE_CHILD", name)
        .output()
        .expect("run real kernel child test");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    print!("{stdout}");
    eprint!("{stderr}");
    assert!(
        output.status.success(),
        "real kernel child failed: {}",
        output.status
    );
    let expected = stdout
        .lines()
        .find_map(|line| line.strip_prefix("BUG0103 expected_error="))
        .expect("actual rename failure reason");
    let closed = stdout
        .lines()
        .find(|line| line.starts_with("BUG0103 closed "))
        .unwrap();
    let root = closed
        .split_whitespace()
        .find_map(|part| part.strip_prefix("root="))
        .unwrap();
    let diagnostic = stderr
        .lines()
        .find(|line| {
            line.contains(&format!("{op} post-close memory activation failed for"))
                && line.contains(root)
        })
        .expect("post-close failure must record the entry point and original task ID");
    assert!(
        diagnostic.contains(expected),
        "original io/OS rename error must be preserved: {diagnostic}"
    );
    if op == "ticket.resolve" {
        let ticket = closed
            .split("ticket=Some(\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap();
        assert!(
            diagnostic.contains(ticket),
            "ticket failure must retain ticket ID: {diagnostic}"
        );
    }
    true
}

#[tokio::test]
async fn task_close_memory_inbox_write_failure_is_isolated() {
    if replay_with_stderr(
        "task_close_memory_inbox_write_failure_is_isolated",
        "task.close",
    ) {
        return;
    }
    let fixture = Fixture::new().await;
    let bad = fixture.root("Project report with unavailable inbox");
    fixture.inject_directory();
    let mut events = fixture.rt.subscribe_events();
    fixture.close(&bad, None).await;
    fixture.assert_failed_branch(&bad, &mut events);
    fixture.restore_directory();
    let good = fixture.root("Project report with durable inbox");
    let mut events = fixture.rt.subscribe_events();
    fixture.close(&good, None).await;
    fixture.assert_success_branch(&good, &mut events);
}

// Give the linked task the same substantive delivery a completed turn would persist.
fn commit_project_delivery(fixture: &Fixture, root: &TaskSnapshot) {
    ha_operators::checkpoint_op::commit_checkpoint(
        &fixture.rt.store,
        &root.task_id,
        ha_operators::checkpoint_op::CommitCheckpointInput {
            outcome: "succeeded".into(),
            summary: "Project findings delivered".into(),
            turn_count: 1,
            compressed: None,
            recovery_state: None,
        },
    )
    .expect("commit real substantive delivery checkpoint");
    let durable = fixture
        .rt
        .store
        .rebuild_task_snapshot(&root.task_id)
        .expect("durable task snapshot");
    assert_eq!(
        durable.checkpoint.as_ref().map(|c| c.summary.as_str()),
        Some("Project findings delivered")
    );
    assert_ne!(durable.stage, Some(TaskStage::Closed));
}

#[tokio::test]
async fn ticket_resolve_memory_inbox_write_failure_is_isolated() {
    if replay_with_stderr(
        "ticket_resolve_memory_inbox_write_failure_is_isolated",
        "ticket.resolve",
    ) {
        return;
    }
    let fixture = Fixture::new().await;
    let bad = fixture.root("Linked project report with unavailable inbox");
    commit_project_delivery(&fixture, &bad);
    let bad_ticket = fixture.mint_ticket(&bad);
    fixture.inject_directory();
    let mut events = fixture.rt.subscribe_events();
    fixture.close(&bad, Some(&bad_ticket)).await;
    fixture.assert_failed_branch(&bad, &mut events);
    fixture.restore_directory();
    let good = fixture.root("Linked project report with durable inbox");
    commit_project_delivery(&fixture, &good);
    let good_ticket = fixture.mint_ticket(&good);
    let mut events = fixture.rt.subscribe_events();
    fixture.close(&good, Some(&good_ticket)).await;
    fixture.assert_success_branch(&good, &mut events);
}

// A deferred dispatch that fails to persist its Inbox item must keep the original Inbox error and
// may claim a Ticket reverse link only from the real Ticket-owner update receipt.
#[cfg(unix)]
#[tokio::test]
async fn deferred_task_create_inbox_failure_reports_ticket_owner_receipt() {
    use std::os::unix::fs::PermissionsExt;

    for deny_ticket_append in [false, true] {
        let fixture = Fixture::new().await;
        let ticket_id = fixture.open_unlinked_ticket();
        let root = fixture.root("Deferred task parent");
        let implicit = format!("{}:implicit", fixture.pid);
        let explicit = format!("{}:explicit", fixture.pid);
        let ticket_path = fixture.rt.config.data_root.join("tickets.jsonl");
        let original_ticket_bytes =
            std::fs::read(&ticket_path).expect("ticket ledger is readable before the fault");
        let rename_error = fixture.inject_directory();
        let inbox_expected = KernelError::Io(rename_error).to_string();
        let append_error = if deny_ticket_append {
            let permissions = std::fs::metadata(&ticket_path)
                .expect("ticket ledger metadata")
                .permissions();
            std::fs::set_permissions(&ticket_path, std::fs::Permissions::from_mode(0o400))
                .expect("deny ticket ledger appends");
            let probe = std::fs::OpenOptions::new()
                .append(true)
                .open(&ticket_path)
                .expect_err("an unprivileged append to a 0o400 ledger must fail");
            assert_eq!(probe.kind(), std::io::ErrorKind::PermissionDenied);
            assert_eq!(
                std::fs::read(&ticket_path).expect("denied ledger stays readable"),
                original_ticket_bytes
            );
            let expected = KernelError::Io(probe).to_string();
            Some((permissions, expected))
        } else {
            None
        };

        let result = fixture
            .rt
            .handle_kernel_tool(
                &root.task_id,
                &root,
                &explicit,
                &ToolCall {
                    call_id: "bug0103-deferred-ticket-receipt".into(),
                    name: "task.create".into(),
                    arguments: serde_json::from_value(json!({
                        "title": "Deferred Inbox regression child",
                        "directive": "Summarize two project findings",
                        "toAgentKey": implicit,
                        "ticketId": ticket_id,
                        "taskKind": "simple",
                        "deferred": true,
                    }))
                    .unwrap(),
                },
                &[],
            )
            .await;

        if let Some((permissions, _)) = &append_error {
            std::fs::set_permissions(&ticket_path, permissions.clone())
                .expect("restore ticket ledger permissions");
        }
        let result = result.expect("recognized real kernel tool");
        if let Some((_, expected)) = append_error {
            println!("BUG0103 denied append error={expected}");
            assert!(
                !result.output.contains("已链接"),
                "rejected Ticket write must not claim a link: {}",
                result.output
            );
            assert!(
                result.output.contains(&format!("ticket {ticket_id} 未确认反向链接")),
                "rejected Ticket write must report the unconfirmed link: {}",
                result.output
            );
            assert!(
                result.output.contains(&expected),
                "rejected Ticket write must surface the actual append error: {}",
                result.output
            );
            let ledger = std::fs::read(&ticket_path).expect("ticket ledger stays readable");
            assert_eq!(
                ledger, original_ticket_bytes,
                "a rejected append must leave the ticket ledger byte-identical"
            );
        }

        assert_eq!(result.call_id, "bug0103-deferred-ticket-receipt");
        assert_eq!(result.name, "task.create");
        assert!(!result.ok, "faulted deferred dispatch must fail: {}", result.output);
        assert!(
            result.output.contains("尚未 dispatch"),
            "report must state the child was not dispatched: {}",
            result.output
        );
        assert!(
            result.output.contains("不要再创建副本"),
            "report must keep the no-duplicate guidance: {}",
            result.output
        );

        let children = fixture
            .rt
            .list_tasks(Some(&fixture.pid))
            .into_iter()
            .filter(|t| t.snapshot.parent_task_id.as_deref() == Some(root.task_id.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(children.len(), 1, "exactly one child task is created");
        let child = &children[0].snapshot;
        assert!(
            result.output.starts_with(&format!(
                "deferred task inbox enqueue failed for {}: {inbox_expected}",
                child.task_id
            )),
            "the exact primary Inbox failure must be preserved: {}",
            result.output
        );
        assert_eq!(child.ticket_id.as_deref(), Some(ticket_id.as_str()));
        assert_eq!(child.status, ha_types::TaskStatus::Created);
        let journal = fixture.rt.read_task_journal_tail(&child.task_id, 100);
        assert!(journal.iter().any(|e| e.kind == "task.created"));
        assert!(
            !journal
                .iter()
                .any(|e| e.kind == "task.queued" || e.kind == "task.started"),
            "failed deferred dispatch must not queue or start the child"
        );
        let child_items = fixture
            .rt
            .list_inbox_items(Some(&implicit), Some(InboxCategory::Task), true)
            .into_iter()
            .filter(|it| it.ref_task_id.as_deref() == Some(child.task_id.as_str()))
            .collect::<Vec<_>>();
        assert!(
            child_items.is_empty(),
            "failed Inbox save must not publish an item: {child_items:?}"
        );
        let queued = ha_operators::dispatch_log_op::load_dispatch_events(
            &fixture.rt.config.data_root,
            Some(root.task_id.as_str()),
            100,
        )
        .into_iter()
        .filter(|e| e.task_id == child.task_id && e.status == "queued")
        .collect::<Vec<_>>();
        assert!(
            queued.is_empty(),
            "failed deferred dispatch must not log a queued event: {queued:?}"
        );

        let persisted = fixture
            .rt
            .list_structured_tickets(Some(&fixture.pid))
            .into_iter()
            .find(|t| t.ticket_id == ticket_id)
            .expect("ticket survives the failed dispatch");
        println!(
            "BUG0103 deferred receipt deny_ticket_append={deny_ticket_append} root={} child={} ticket={} status={:?} linked={:?} output={}",
            root.task_id, child.task_id, ticket_id, persisted.status, persisted.linked_task_id,
            result.output
        );
        if deny_ticket_append {
            assert_eq!(persisted.status, TicketStatus::Open);
            assert!(persisted.linked_task_id.is_none());
        } else {
            assert_eq!(persisted.status, TicketStatus::InProgress);
            assert_eq!(
                persisted.linked_task_id.as_deref(),
                Some(child.task_id.as_str())
            );
            assert!(
                result.output.contains(&format!("ticket {ticket_id} 已链接")),
                "an actual owner receipt must be reported as linked: {}",
                result.output
            );
        }
    }
}

async fn native_tool(
    fixture: &Fixture,
    root: &TaskSnapshot,
    holder: &str,
    call_id: &str,
    name: &str,
    args: Value,
) -> ha_types::ToolResult {
    let call = ToolCall {
        call_id: call_id.into(),
        name: name.into(),
        arguments: serde_json::from_value(args).unwrap(),
    };
    let result = fixture
        .rt
        .handle_kernel_tool(&root.task_id, root, holder, &call, &[])
        .await
        .expect("recognized native kernel tool");
    assert_eq!(result.call_id, call_id);
    assert_eq!(result.name, name);
    result
}

#[derive(Debug, PartialEq)]
struct ReplayEvidence {
    inbox_bytes: Option<Vec<u8>>,
    ticket_bytes: Option<Vec<u8>>,
    inbox_projection: Value,
    child: Value,
    child_ids: Vec<String>,
    journal: Value,
    dispatch: Value,
    #[cfg(unix)]
    inbox_identity: Option<(u64, u64)>,
}

fn replay_evidence(fixture: &Fixture, root: &TaskSnapshot, child_id: &str) -> ReplayEvidence {
    let read = |path: PathBuf| match std::fs::read(&path) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => panic!("cannot read replay evidence {}: {error}", path.display()),
    };
    let child = fixture
        .rt
        .get_task(child_id)
        .expect("existing replay child")
        .snapshot;
    let journal = fixture.rt.read_task_journal_tail(child_id, 100);
    assert_eq!(
        journal.iter().filter(|e| e.kind == "task.created").count(),
        1
    );
    assert!(!journal.iter().any(|e| e.kind == "task.started"));
    if child.status == ha_types::TaskStatus::Created {
        assert!(!journal.iter().any(|e| e.kind == "task.queued"));
    }
    let mut child_ids = fixture
        .rt
        .list_tasks(Some(&fixture.pid))
        .into_iter()
        .filter(|t| t.snapshot.parent_task_id.as_deref() == Some(root.task_id.as_str()))
        .map(|t| t.snapshot.task_id)
        .collect::<Vec<_>>();
    child_ids.sort();
    assert_eq!(child_ids, vec![child_id.to_string()]);
    ReplayEvidence {
        inbox_bytes: read(fixture.inbox_path()),
        ticket_bytes: read(fixture.rt.config.data_root.join("tickets.jsonl")),
        inbox_projection: serde_json::to_value(fixture.rt.list_inbox_items(None, None, true))
            .unwrap(),
        child: serde_json::to_value(child).unwrap(),
        child_ids,
        journal: serde_json::to_value(journal).unwrap(),
        dispatch: serde_json::to_value(ha_operators::dispatch_log_op::load_dispatch_events(
            &fixture.rt.config.data_root,
            Some(root.task_id.as_str()),
            100,
        ))
        .unwrap(),
        #[cfg(unix)]
        inbox_identity: {
            use std::os::unix::fs::MetadataExt;
            match std::fs::metadata(fixture.inbox_path()) {
                Ok(metadata) => Some((metadata.dev(), metadata.ino())),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => panic!("cannot stat replay Inbox evidence: {error}"),
            }
        },
    }
}

fn assert_replay_unchanged(
    fixture: &Fixture,
    root: &TaskSnapshot,
    child_id: &str,
    before: ReplayEvidence,
    events: &mut broadcast::Receiver<Value>,
) {
    assert!(
        inbox_events(events).is_empty(),
        "replay must not publish Inbox events"
    );
    assert_eq!(replay_evidence(fixture, root, child_id), before);
}

async fn create_deferred_replay_child(
    fixture: &Fixture,
    root: &TaskSnapshot,
    explicit: &str,
    implicit: &str,
    args: &Value,
) -> (String, AgentInboxItem) {
    let first = native_tool(
        fixture,
        root,
        explicit,
        "replay-first-create",
        "task.create",
        args.clone(),
    )
    .await;
    assert!(first.ok, "first deferred creation: {}", first.output);
    let receipt: Value = serde_json::from_str(&first.output).unwrap();
    let child_id = receipt["taskId"]
        .as_str()
        .expect("flattened taskId")
        .to_string();
    assert_eq!(receipt["agentKey"], implicit);
    assert_eq!(receipt["status"], "created");
    let child = fixture.rt.get_task(&child_id).unwrap().snapshot;
    assert_eq!(child.parent_task_id.as_deref(), Some(root.task_id.as_str()));
    assert_eq!(child.status, ha_types::TaskStatus::Created);
    assert_eq!(child.agent_key.as_deref(), Some(implicit));
    let items = fixture
        .rt
        .list_inbox_items(Some(implicit), Some(InboxCategory::Task), true);
    assert_eq!(items.len(), 1);
    let item = items.into_iter().next().unwrap();
    assert_eq!(item.status, InboxItemStatus::Queued);
    assert_eq!(item.target_agent_key, implicit);
    assert_eq!(item.category, InboxCategory::Task);
    assert_eq!(item.ref_task_id.as_deref(), Some(child_id.as_str()));
    assert_eq!(
        item.dedupe_key.as_deref(),
        Some(format!("task:{child_id}").as_str())
    );
    let disk: Vec<AgentInboxItem> =
        serde_json::from_slice(&std::fs::read(fixture.inbox_path()).unwrap()).unwrap();
    assert_eq!(serde_json::to_value(disk).unwrap(), json!([item]));
    let evidence = replay_evidence(fixture, root, &child_id);
    let dispatch = evidence
        .dispatch
        .as_array()
        .expect("complete dispatch vector");
    assert_eq!(dispatch.len(), 1, "first creation emits exactly one audit");
    assert_eq!(dispatch[0]["taskId"], child_id);
    assert_eq!(dispatch[0]["action"], "task.create");
    assert_eq!(dispatch[0]["status"], "queued");
    (child_id, item)
}

#[tokio::test]
async fn deferred_task_create_replay_requires_active_inbox() {
    for (dismiss, final_status) in [
        (true, InboxItemStatus::Dismissed),
        (false, InboxItemStatus::Done),
    ] {
        let fixture = Fixture::new().await;
        let ticket_id = fixture.open_unlinked_ticket();
        let root = fixture.root("Deferred replay parent");
        let explicit = format!("{}:explicit", fixture.pid);
        let implicit = format!("{}:implicit", fixture.pid);
        let args = json!({
            "title": "Deferred Inbox replay child",
            "directive": "Summarize two project findings",
            "toAgentKey": implicit,
            "ticketId": ticket_id,
            "taskKind": "simple",
            "deferred": true,
        });
        let (child_id, item) =
            create_deferred_replay_child(&fixture, &root, &explicit, &implicit, &args).await;
        let mut events = fixture.rt.subscribe_events();
        let before = replay_evidence(&fixture, &root, &child_id);
        let active = native_tool(
            &fixture,
            &root,
            &explicit,
            "replay-active-queued",
            "task.create",
            args.clone(),
        )
        .await;
        assert!(active.ok, "active exact replay: {}", active.output);
        let receipt: Value = serde_json::from_str(&active.output).unwrap();
        assert_eq!(receipt["reused"], true);
        assert_eq!(receipt["taskId"], child_id);
        assert_eq!(receipt["status"], "created");
        assert_replay_unchanged(&fixture, &root, &child_id, before, &mut events);

        let completed = native_tool(
            &fixture,
            &root,
            &implicit,
            "replay-complete",
            "inbox.complete",
            json!({"ids": [item.id], "dismiss": dismiss}),
        )
        .await;
        assert!(completed.ok, "native completion: {}", completed.output);
        let receipt: Value = serde_json::from_str(&completed.output).unwrap();
        assert_eq!(receipt["updatedCount"], 1);
        assert_eq!(receipt["items"][0]["id"], item.id);
        assert_eq!(receipt["items"][0]["status"], json!(final_status));
        let disk: Vec<AgentInboxItem> =
            serde_json::from_slice(&std::fs::read(fixture.inbox_path()).unwrap()).unwrap();
        assert_eq!(disk.len(), 1);
        assert_eq!(disk[0].id, item.id);
        assert_eq!(disk[0].status, final_status);
        assert_eq!(
            fixture.rt.get_task(&child_id).unwrap().snapshot.status,
            ha_types::TaskStatus::Created
        );
        for call_id in ["replay-terminal-first", "replay-terminal-second"] {
            let mut events = fixture.rt.subscribe_events();
            let before = replay_evidence(&fixture, &root, &child_id);
            let result = native_tool(
                &fixture,
                &root,
                &explicit,
                call_id,
                "task.create",
                args.clone(),
            )
            .await;
            assert!(
                !result.ok,
                "terminal {final_status:?} replay falsely succeeded: {}",
                result.output
            );
            assert!(
                result.output.contains("没有活动的 Task Inbox 项"),
                "{}",
                result.output
            );
            assert!(result.output.contains(&implicit), "{}", result.output);
            assert!(result.output.contains(&child_id), "{}", result.output);
            assert_replay_unchanged(&fixture, &root, &child_id, before, &mut events);
            println!("BUG0103 native terminal {final_status:?} {call_id}: refused; ledgers, inode, Journal, dispatch, child and events unchanged");
        }
    }
}

#[tokio::test]
async fn deferred_task_create_replay_uses_committed_owner_and_preserves_queued_reuse() {
    let fixture = Fixture::new().await;
    let ticket_id = fixture.open_unlinked_ticket();
    let root = fixture.root("Committed owner replay parent");
    let explicit = format!("{}:explicit", fixture.pid);
    let implicit = format!("{}:implicit", fixture.pid);
    let patrol = format!("{}:patrol", fixture.pid);
    let args = json!({
        "title": "Deferred Inbox replay child",
        "directive": "Summarize two project findings",
        "toAgentKey": implicit,
        "ticketId": ticket_id,
        "taskKind": "simple",
        "deferred": true,
    });
    let (child_id, item) =
        create_deferred_replay_child(&fixture, &root, &explicit, &implicit, &args).await;
    let mut alternate = args.clone();
    alternate["toAgentKey"] = json!(patrol);
    let mut events = fixture.rt.subscribe_events();
    let before = replay_evidence(&fixture, &root, &child_id);
    let result = native_tool(
        &fixture,
        &root,
        &explicit,
        "replay-alternate-target",
        "task.create",
        alternate,
    )
    .await;
    assert!(
        result.ok,
        "valid alternate request must reuse committed owner: {}",
        result.output
    );
    let receipt: Value = serde_json::from_str(&result.output).unwrap();
    assert_eq!(receipt["reused"], true);
    assert_eq!(receipt["taskId"], child_id);
    assert_eq!(receipt["status"], "created");
    assert_eq!(receipt["agentKey"], implicit);
    assert!(fixture
        .rt
        .list_inbox_items(Some(&patrol), None, true)
        .is_empty());
    assert_replay_unchanged(&fixture, &root, &child_id, before, &mut events);
    println!("BUG0103 native alternate target: committed owner retained; no mutation");

    let claimed = native_tool(
        &fixture,
        &root,
        &implicit,
        "replay-claim",
        "inbox.claim",
        json!({"ids": [item.id]}),
    )
    .await;
    assert!(claimed.ok, "native Claim: {}", claimed.output);
    let receipt: Value = serde_json::from_str(&claimed.output).unwrap();
    assert_eq!(receipt["claimedCount"], 1);
    assert_eq!(receipt["claimed"][0]["id"], item.id);
    assert_eq!(receipt["claimed"][0]["status"], "claimed");
    assert_eq!(receipt["claimed"][0]["claimedByTaskId"], root.task_id);
    assert_eq!(
        fixture.rt.get_task(&child_id).unwrap().snapshot.status,
        ha_types::TaskStatus::Created
    );
    let mut events = fixture.rt.subscribe_events();
    let before = replay_evidence(&fixture, &root, &child_id);
    let result = native_tool(
        &fixture,
        &root,
        &explicit,
        "replay-active-claimed",
        "task.create",
        args.clone(),
    )
    .await;
    assert!(result.ok, "Claimed item is active: {}", result.output);
    let receipt: Value = serde_json::from_str(&result.output).unwrap();
    assert_eq!(receipt["reused"], true);
    assert_eq!(receipt["taskId"], child_id);
    assert_eq!(receipt["status"], "created");
    assert_eq!(receipt["agentKey"], implicit);
    assert_replay_unchanged(&fixture, &root, &child_id, before, &mut events);
    println!("BUG0103 native Claimed replay: reused Created child; no mutation");

    let registry = fixture.rt.list_workspaces();
    assert!(!registry
        .global_projects
        .iter()
        .chain(registry.workspaces.iter().flat_map(|w| w.projects.iter()))
        .any(|p| p.id == "proj-bug0103-absent"));
    let mut unknown = args.clone();
    unknown["toAgentKey"] = json!("proj-bug0103-absent:implicit");
    let mut events = fixture.rt.subscribe_events();
    let before = replay_evidence(&fixture, &root, &child_id);
    let result = native_tool(
        &fixture,
        &root,
        &explicit,
        "replay-unknown-project",
        "task.create",
        unknown,
    )
    .await;
    assert!(!result.ok, "unknown project must fail: {}", result.output);
    assert!(
        result.output.contains("目标项目不存在"),
        "{}",
        result.output
    );
    assert_replay_unchanged(&fixture, &root, &child_id, before, &mut events);
    println!("BUG0103 native unknown project: rejected; no mutation");

    let queued_fixture = Fixture::new().await;
    let queued_root = queued_fixture.root("Queued replay parent");
    let prerequisite = queued_fixture.root("Unfinished queue prerequisite");
    let queued_implicit = format!("{}:implicit", queued_fixture.pid);
    let queued_explicit = format!("{}:explicit", queued_fixture.pid);
    let child = queued_fixture
        .rt
        .create_task(
            TaskCreateInput {
                title: "Already queued replay child".into(),
                directive: "Summarize after prerequisite".into(),
                project_id: Some(queued_fixture.pid.clone()),
                parent_task_id: Some(queued_root.task_id.clone()),
                initial_owner: Some(queued_implicit.clone()),
                agent_key: Some(queued_implicit.clone()),
                depends_on: vec![prerequisite.task_id.clone()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("public ordinary child seed")
        .snapshot;
    assert_eq!(
        child.parent_task_id.as_deref(),
        Some(queued_root.task_id.as_str())
    );
    assert_eq!(child.status, ha_types::TaskStatus::Created);
    assert!(child.subagent_role.is_none());
    assert_eq!(
        queued_fixture.rt.resume_project(&queued_fixture.pid)["ok"],
        true
    );
    queued_fixture
        .rt
        .enqueue(&child.task_id)
        .expect("public enqueue after resume");
    assert_eq!(
        queued_fixture
            .rt
            .get_task(&child.task_id)
            .unwrap()
            .snapshot
            .status,
        ha_types::TaskStatus::Queued
    );
    assert_eq!(
        queued_fixture
            .rt
            .get_task(&prerequisite.task_id)
            .unwrap()
            .snapshot
            .status,
        ha_types::TaskStatus::Created
    );
    assert!(queued_fixture
        .rt
        .list_inbox_items(None, None, true)
        .is_empty());
    let mut events = queued_fixture.rt.subscribe_events();
    let before = replay_evidence(&queued_fixture, &queued_root, &child.task_id);
    assert!(before.inbox_bytes.is_none());
    let result = native_tool(
        &queued_fixture,
        &queued_root,
        &queued_explicit,
        "replay-already-queued",
        "task.create",
        json!({
            "title": child.title,
            "directive": "Summarize after prerequisite",
            "toAgentKey": queued_implicit,
            "taskKind": "simple",
            "deferred": true,
        }),
    )
    .await;
    assert!(
        result.ok,
        "already Queued child without Inbox must remain reusable: {}",
        result.output
    );
    let receipt: Value = serde_json::from_str(&result.output).unwrap();
    assert_eq!(receipt["reused"], true);
    assert_eq!(receipt["taskId"], child.task_id);
    assert_eq!(receipt["status"], "queued");
    assert_eq!(receipt["agentKey"], queued_implicit);
    assert_replay_unchanged(
        &queued_fixture,
        &queued_root,
        &child.task_id,
        before,
        &mut events,
    );
    assert_eq!(
        queued_fixture
            .rt
            .get_task(&child.task_id)
            .unwrap()
            .snapshot
            .status,
        ha_types::TaskStatus::Queued
    );
    println!(
        "BUG0103 native already Queued child without Inbox: reused; remains Queued; no mutation"
    );
}

// Replay the reconcile regression in a child process so the failure report can be asserted
// exactly, with no production capture hook.
fn replay_reconcile_with_stderr(name: &str) -> bool {
    if std::env::var("BUG0103_RECONCILE_CHILD").as_deref() == Ok(name) {
        return false;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env("BUG0103_RECONCILE_CHILD", name)
        .output()
        .expect("run real reconcile child test");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    print!("{stdout}");
    eprint!("{stderr}");
    assert!(
        output.status.success(),
        "real reconcile child failed: {}",
        output.status
    );
    let evidence = stdout
        .lines()
        .find(|line| line.starts_with("BUG0103 reconcile failure evidence "))
        .expect("reconcile failure evidence line");
    let ticket = evidence
        .split_whitespace()
        .find_map(|part| part.strip_prefix("ticket="))
        .expect("evidence ticket id");
    let expected = stdout
        .lines()
        .find_map(|line| line.strip_prefix("BUG0103 expected_error="))
        .expect("actual rename failure reason");
    let diagnostic = stderr
        .lines()
        .find(|line| {
            line.contains("reconcile legacy-orphan ticket inbox wake failed for ticket_id=")
                && line.contains(ticket)
        })
        .expect("reconcile failure must record the ticket id");
    assert!(
        diagnostic.contains(expected),
        "original io/OS error must be preserved: {diagnostic}"
    );
    true
}

#[test]
fn reconcile_legacy_orphan_ticket_keeps_open_and_retries_inbox_on_disk_failure() {
    if replay_reconcile_with_stderr(
        "reconcile_legacy_orphan_ticket_keeps_open_and_retries_inbox_on_disk_failure",
    ) {
        return;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let fixture = runtime.block_on(Fixture::new());
    let ticket_id = fixture.open_unlinked_ticket();
    let target = format!("{}:explicit", fixture.pid);
    let dedupe = format!("legacy-orphan-ticket:{ticket_id}");
    fixture.inject_directory();
    let mut events = fixture.rt.subscribe_events();
    fixture.rt.reconcile_global_ticket_and_bug_states();
    let persisted = fixture
        .rt
        .list_structured_tickets(Some(&fixture.pid))
        .into_iter()
        .find(|t| t.ticket_id == ticket_id)
        .expect("reconcile must never drop the persistent ticket");
    let orphan_items = fixture
        .rt
        .list_inbox_items(Some(&target), Some(InboxCategory::Task), true)
        .into_iter()
        .filter(|it| it.dedupe_key.as_deref() == Some(dedupe.as_str()))
        .collect::<Vec<_>>();
    let published = memory_events(&mut events, &target);
    println!(
        "BUG0103 reconcile failure evidence ticket={ticket_id} status={:?} items={:?} events={}",
        persisted.status,
        orphan_items.iter().map(|it| &it.id).collect::<Vec<_>>(),
        json!(published)
    );
    assert_eq!(
        persisted.status,
        TicketStatus::Open,
        "failed inbox persistence must keep the ticket Open"
    );
    assert!(
        orphan_items.is_empty(),
        "failed inbox save published phantom items: {orphan_items:?}"
    );
    assert!(
        published.is_empty(),
        "failed inbox save emitted inbox.updated: {published:?}"
    );
    assert!(fixture.inbox_path().is_dir());
    fixture.restore_directory();
    fixture.rt.reconcile_global_ticket_and_bug_states();
    let retried = fixture
        .rt
        .list_inbox_items(Some(&target), Some(InboxCategory::Task), true)
        .into_iter()
        .filter(|it| it.dedupe_key.as_deref() == Some(dedupe.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(retried.len(), 1, "next reconcile tick must publish once");
    let item = &retried[0];
    assert_eq!(item.ref_ticket_id.as_deref(), Some(ticket_id.as_str()));
    assert_eq!(item.status, InboxItemStatus::Queued);
    let on_disk: Vec<AgentInboxItem> =
        serde_json::from_str(&std::fs::read_to_string(fixture.inbox_path()).unwrap()).unwrap();
    assert_eq!(on_disk.iter().filter(|it| it.id == item.id).count(), 1);
    let reloaded = KernelRuntime::new(fixture.rt.config.clone(), true);
    let recovered = reloaded
        .list_inbox_items(Some(&target), Some(InboxCategory::Task), true)
        .into_iter()
        .filter(|it| it.dedupe_key.as_deref() == Some(dedupe.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(recovered.len(), 1, "reload must not duplicate the item");
    assert_eq!(recovered[0].id, item.id);
    assert_eq!(recovered[0].ref_ticket_id, item.ref_ticket_id);
    println!(
        "BUG0103 reconcile recovery ticket={ticket_id} item_id={} disk_id={} reload_id={}",
        item.id, item.id, recovered[0].id
    );
}

#[test]
fn inbox_save_failure_does_not_publish_candidate() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let fixture = runtime.block_on(Fixture::new());
    let target = format!("{}:implicit", fixture.pid);
    let input = InboxEnqueueInput {
        target_agent_key: target.clone(),
        project_id: Some(fixture.pid.clone()),
        category: InboxCategory::Task,
        priority: InboxPriority::P3,
        title: "Original queued report".into(),
        summary: "Waiting for a claim".into(),
        source: "user".into(),
        dedupe_key: Some("bug0103-candidate".into()),
        ref_task_id: None,
        ref_ticket_id: None,
    };
    let (original, created) = fixture
        .rt
        .enqueue_inbox_item(input.clone())
        .expect("persist original item");
    assert!(created);
    let path = fixture.inbox_path();
    let saved = fixture.rt.config.data_root.join("agent-inbox.json.saved");
    std::fs::rename(&path, &saved).expect("move original durable inbox aside");
    std::fs::create_dir(&path).expect("replace inbox file with directory");
    assert!(path.is_dir());
    println!(
        "BUG0103 candidate fault: mv {} {}; mkdir {} (is_dir=true)",
        path.display(),
        saved.display(),
        path.display()
    );
    let mut events = fixture.rt.subscribe_events();
    let mut update = input;
    update.title = "Uncommitted replacement report".into();
    update.priority = InboxPriority::P0;
    assert_io_error(fixture.rt.enqueue_inbox_item(update), "enqueue");
    assert_original_item(&fixture, &target, &original);
    assert_io_error(
        fixture.rt.claim_inbox_items(
            Some(&target),
            &[original.id.clone()],
            Some("candidate-claimer"),
        ),
        "claim",
    );
    assert_original_item(&fixture, &target, &original);
    assert_io_error(
        fixture
            .rt
            .complete_inbox_items(&[original.id.clone()], false),
        "complete",
    );
    assert_original_item(&fixture, &target, &original);
    assert!(
        matches!(
            events.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ),
        "failed writers must not emit inbox.updated"
    );
    std::fs::remove_dir(&path).expect("remove directory fault");
    std::fs::rename(&saved, &path).expect("restore original durable inbox file");
    println!(
        "BUG0103 candidate restore: rmdir {}; mv {} {}",
        path.display(),
        saved.display(),
        path.display()
    );
    let claimed = fixture
        .rt
        .claim_inbox_items(
            Some(&target),
            &[original.id.clone()],
            Some("candidate-claimer"),
        )
        .expect("claim after restoring disk");
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].status, InboxItemStatus::Claimed);
    assert_eq!(
        claimed[0].claimed_by_task_id.as_deref(),
        Some("candidate-claimer")
    );
    let dismissed = fixture
        .rt
        .complete_inbox_items(&[original.id.clone()], true)
        .expect("dismiss after restoring disk");
    assert_eq!(dismissed.len(), 1);
    assert_eq!(dismissed[0].status, InboxItemStatus::Dismissed);
    let on_disk: Vec<AgentInboxItem> =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let persisted = on_disk.iter().find(|it| it.id == original.id).unwrap();
    assert_eq!(persisted.status, InboxItemStatus::Dismissed);
    assert_eq!(
        persisted.claimed_by_task_id.as_deref(),
        Some("candidate-claimer")
    );
    assert_eq!(persisted.title, original.title);
    assert_eq!(persisted.priority, original.priority);
    println!(
        "BUG0103 candidate recovery item={} disk_status={:?}",
        persisted.id, persisted.status
    );
}

// BUG0103/0145: `complete_inbox_items` is a sole-FSM operator. When *no* wanted id can legally
// transition, it must be an exact zero-IO no-op success — never a save, never a broadcast, and
// never a masked storage fault — while an eligible mixed batch still propagates the real IO error.
#[test]
fn inbox_complete_zero_transitions_do_not_write_or_publish() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let fixture = runtime.block_on(Fixture::new());
    let target = format!("{}:implicit", fixture.pid);
    let inbox_path = fixture.inbox_path();
    let enqueue = |title: &str, dedupe: &str| InboxEnqueueInput {
        target_agent_key: target.clone(),
        project_id: Some(fixture.pid.clone()),
        category: InboxCategory::Task,
        priority: InboxPriority::P3,
        title: title.into(),
        summary: "BUG0103/0145 zero-transition fixture".into(),
        source: "user".into(),
        dedupe_key: Some(dedupe.into()),
        ref_task_id: None,
        ref_ticket_id: None,
    };
    let read_disk = || {
        serde_json::from_str::<Vec<AgentInboxItem>>(
            &std::fs::read_to_string(&inbox_path).unwrap(),
        )
        .unwrap()
    };
    let memory_snapshot = || {
        serde_json::to_string(&fixture.rt.list_inbox_items(
            Some(&target),
            Some(InboxCategory::Task),
            true,
        ))
        .unwrap()
    };

    // A terminal item: the sole existing InboxFSM can never move it again, so a batch holding only
    // it is a zero-transition batch.
    let (terminal, _) = fixture
        .rt
        .enqueue_inbox_item(enqueue(
            "Already terminal memory report",
            "bug0103-0145-terminal",
        ))
        .expect("persist terminal fixture item");
    let claimed = fixture
        .rt
        .claim_inbox_items(
            Some(&target),
            &[terminal.id.clone()],
            Some("zero-transition-claimer"),
        )
        .expect("claim terminal item");
    assert_eq!(claimed.len(), 1);
    let dismissed = fixture
        .rt
        .complete_inbox_items(&[terminal.id.clone()], true)
        .expect("dismiss terminal fixture item");
    assert_eq!(dismissed.len(), 1);
    assert_eq!(dismissed[0].status, InboxItemStatus::Dismissed);
    // An independently queued item: the eligible half of a mixed batch.
    let (queued, _) = fixture
        .rt
        .enqueue_inbox_item(enqueue(
            "Fresh independently queued report",
            "bug0103-0145-queued",
        ))
        .expect("persist independently queued fixture item");
    assert_eq!(queued.status, InboxItemStatus::Queued);

    let healthy_bytes = std::fs::read(&inbox_path).expect("durable inbox is readable before fault");
    let memory_before = memory_snapshot();
    let disk_before = read_disk();
    let terminal_json = serde_json::to_string(
        disk_before.iter().find(|it| it.id == terminal.id).unwrap(),
    )
    .unwrap();
    assert_eq!(
        disk_before
            .iter()
            .find(|it| it.id == queued.id)
            .unwrap()
            .status,
        InboxItemStatus::Queued
    );

    // Real disk fault: the atomic write destination is a directory, so `rename(tmp, path)` fails.
    let saved = fixture.rt.config.data_root.join("agent-inbox.json.saved");
    std::fs::rename(&inbox_path, &saved).expect("move durable inbox aside");
    std::fs::create_dir(&inbox_path).expect("replace inbox file with directory");
    assert!(inbox_path.is_dir());
    let probe = fixture.rt.config.data_root.join("inbox-rename-probe-0145.tmp");
    std::fs::write(&probe, "[]").expect("same-parent probe is writable");
    let rename_error =
        std::fs::rename(&probe, &inbox_path).expect_err("file-to-directory rename must fail");
    assert!(probe.is_file());
    std::fs::remove_file(&probe).expect("remove owned rename probe");
    let expected = KernelError::Io(rename_error).to_string();
    println!(
        "BUG0103 0145 fault: mv {} {}; mkdir {} (is_dir=true)",
        inbox_path.display(),
        saved.display(),
        inbox_path.display()
    );
    println!("BUG0103 0145 expected_error={expected}");

    let mut events = fixture.rt.subscribe_events();

    // Under the fault: terminal-only (dismiss=false then dismiss=true) and missing-only batches are
    // exact successful empty receipts with zero IO and zero broadcast.
    for (label, dismiss) in [("complete", false), ("dismiss", true)] {
        let result = fixture
            .rt
            .complete_inbox_items(&[terminal.id.clone()], dismiss)
            .unwrap_or_else(|error| {
                panic!(
                    "old candidate masked a real IO fault as a {label} failure: {error:?}"
                )
            });
        assert!(
            result.is_empty(),
            "{label} terminal-only must update nothing: {result:?}"
        );
        assert!(
            inbox_path.is_dir(),
            "{label} zero-transition batch must not replace the faulted destination"
        );
        assert_eq!(
            memory_snapshot(),
            memory_before,
            "{label} zero-transition batch must not mutate memory"
        );
    }
    let missing_only = fixture
        .rt
        .complete_inbox_items(&["ibx-does-not-exist".to_string()], false)
        .expect("missing-only batch must be an exact successful empty receipt");
    assert!(missing_only.is_empty(), "missing-only must update nothing");
    assert!(inbox_path.is_dir());
    assert_eq!(memory_snapshot(), memory_before);
    assert!(
        matches!(
            events.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ),
        "zero-transition batches must not emit inbox.updated"
    );

    // An eligible mixed batch must expose the exact original IO error and publish nothing.
    let mixed = fixture
        .rt
        .complete_inbox_items(&[terminal.id.clone(), queued.id.clone()], false);
    match mixed {
        Err(KernelError::Io(error)) => {
            assert_eq!(
                KernelError::Io(error).to_string(),
                expected,
                "eligible mixed batch must expose the exact original rename error"
            );
            println!("BUG0103 0145 mixed batch surfaced the real io error: {expected}");
        }
        other => panic!("eligible mixed batch must surface the original IO fault: {other:?}"),
    }
    assert_eq!(
        memory_snapshot(),
        memory_before,
        "failed mixed batch must not mutate memory"
    );
    assert!(
        inbox_path.is_dir(),
        "failed mixed batch must not replace the faulted destination"
    );
    let residue = std::fs::read_dir(&fixture.rt.config.data_root)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("agent-inbox.json.tmp-")
        })
        .count();
    assert_eq!(
        residue,
        0,
        "failed writers must not leave atomic-write residue in data_root"
    );
    assert!(
        matches!(
            events.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ),
        "failed writers must not emit inbox.updated"
    );

    // Restore the durable file.
    std::fs::remove_dir(&inbox_path).expect("remove directory fault");
    std::fs::rename(&saved, &inbox_path).expect("restore durable inbox file");
    println!(
        "BUG0103 0145 restore: rmdir {}; mv {} {}",
        inbox_path.display(),
        saved.display(),
        inbox_path.display()
    );

    // Healthy zero-transition batch: exact empty receipt, byte-identical file, same unix inode.
    let healthy_noop = fixture
        .rt
        .complete_inbox_items(&[terminal.id.clone()], false)
        .expect("healthy terminal-only batch stays a successful empty receipt");
    assert!(healthy_noop.is_empty());
    let after_noop_bytes =
        std::fs::read(&inbox_path).expect("read inbox after healthy no-op");
    assert_eq!(
        after_noop_bytes, healthy_bytes,
        "healthy zero-transition batch must not rewrite the file"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let before = std::fs::metadata(&inbox_path).expect("stat healthy inbox");
        assert!(before.file_type().is_file());
        let healthy_dismiss = fixture
            .rt
            .complete_inbox_items(&[terminal.id.clone()], true)
            .expect("healthy terminal-only dismiss stays a successful empty receipt");
        assert!(healthy_dismiss.is_empty());
        let after = std::fs::metadata(&inbox_path).expect("stat after no-op");
        assert!(after.file_type().is_file());
        assert_eq!(
            (after.dev(), after.ino()),
            (before.dev(), before.ino()),
            "healthy zero-transition batch must not rewrite the file (same unix dev/ino)"
        );
        println!(
            "BUG0103 0145 healthy no-op inode dev={} ino={} unchanged",
            after.dev(),
            after.ino()
        );
    }
    assert_eq!(memory_snapshot(), memory_before);
    assert!(
        matches!(
            events.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ),
        "no-op completion must not emit inbox.updated"
    );

    // Healthy mixed batch: only the eligible item is written; the terminal item is untouched.
    let healthy_mixed = fixture
        .rt
        .complete_inbox_items(&[terminal.id.clone(), queued.id.clone()], false)
        .expect("healthy mixed batch persists the eligible item only");
    assert_eq!(healthy_mixed.len(), 1);
    assert_eq!(healthy_mixed[0].id, queued.id);
    assert_eq!(healthy_mixed[0].status, InboxItemStatus::Done);
    let on_disk = read_disk();
    let persisted_terminal = on_disk
        .iter()
        .find(|it| it.id == terminal.id)
        .expect("terminal item survives the healthy mixed batch");
    assert_eq!(persisted_terminal.status, InboxItemStatus::Dismissed);
    assert_eq!(
        serde_json::to_string(persisted_terminal).unwrap(),
        terminal_json,
        "terminal item must stay byte-identical in the mixed batch"
    );
    let persisted_queued = on_disk
        .iter()
        .find(|it| it.id == queued.id)
        .expect("eligible item is persisted by the healthy mixed batch");
    assert_eq!(persisted_queued.status, InboxItemStatus::Done);
    assert_eq!(persisted_queued.title, queued.title);
    assert_eq!(
        persisted_queued.dedupe_key.as_deref(),
        queued.dedupe_key.as_deref()
    );
    let published = inbox_events(&mut events);
    assert_eq!(
        published.len(),
        1,
        "exactly one inbox.updated for the eligible item"
    );
    assert_eq!(published[0]["data"]["action"], "done");
    assert_eq!(published[0]["data"]["ids"], json!([queued.id]));
    println!(
        "BUG0103 0145 healthy mixed item={} action={} ids={}",
        persisted_queued.id,
        published[0]["data"]["action"],
        published[0]["data"]["ids"]
    );
}

#[test]
fn inbox_claim_replay_does_not_write_or_publish() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let fixture = runtime.block_on(Fixture::new());
    let target = format!("{}:implicit", fixture.pid);
    let path = fixture.inbox_path();
    let enqueue = |title: &str, dedupe: &str| InboxEnqueueInput {
        target_agent_key: target.clone(),
        project_id: Some(fixture.pid.clone()),
        category: InboxCategory::Task,
        priority: InboxPriority::P3,
        title: title.into(),
        summary: "BUG0103 claim replay fixture".into(),
        source: "user".into(),
        dedupe_key: Some(dedupe.into()),
        ref_task_id: None,
        ref_ticket_id: None,
    };
    let (first, _) = fixture
        .rt
        .enqueue_inbox_item(enqueue("First claim report", "bug0103-0155-first"))
        .expect("persist first taskless item");
    let (second, _) = fixture
        .rt
        .enqueue_inbox_item(enqueue("Second queued report", "bug0103-0155-second"))
        .expect("persist second taskless item");
    let initial_claim = fixture
        .rt
        .claim_inbox_items(Some(&target), &[first.id.clone()], Some("first-claimer"))
        .expect("claim first fixture item");
    assert_eq!(initial_claim.len(), 1);
    assert_eq!(initial_claim[0].status, InboxItemStatus::Claimed);
    assert_eq!(
        initial_claim[0].claimed_by_task_id.as_deref(),
        Some("first-claimer")
    );
    assert!(initial_claim[0].claimed_at.is_some());
    let first_before = serde_json::to_value(&initial_claim[0]).unwrap();
    let live_snapshot =
        || serde_json::to_value(fixture.rt.list_inbox_items(None, None, true)).unwrap();
    let live_before = live_snapshot();
    let healthy_bytes = std::fs::read(&path).expect("read healthy inbox");
    let saved = fixture.rt.config.data_root.join("agent-inbox.json.saved");
    std::fs::rename(&path, &saved).expect("move healthy inbox aside");
    let probe_error = fixture.inject_directory();
    let assert_fault_unchanged = || {
        assert_eq!(
            live_snapshot(),
            live_before,
            "failed Claim must not mutate live state"
        );
        assert_eq!(std::fs::read(&saved).unwrap(), healthy_bytes);
        assert!(
            path.is_dir(),
            "failed Claim must preserve the faulted destination"
        );
        assert_eq!(std::fs::read_dir(&path).unwrap().count(), 0);
    };
    let mut events = fixture.rt.subscribe_events();

    for caller in ["first-claimer", "different-claimer"] {
        match fixture
            .rt
            .claim_inbox_items(Some(&target), &[first.id.clone()], Some(caller))
        {
            Err(KernelError::Invalid(message)) => {
                assert_eq!(message, "未找到可认领（queued）的待办项");
            }
            other => {
                panic!("repeated Claim by {caller} must return exact Invalid before IO: {other:?}")
            }
        }
        assert_fault_unchanged();
        assert!(
            inbox_events(&mut events).is_empty(),
            "denied Claim must not publish"
        );
        println!("BUG0103 replay caller={caller} exact Invalid; no state/disk/publication change");
    }

    match fixture.rt.claim_inbox_items(
        Some(&target),
        &[first.id.clone(), second.id.clone()],
        Some("different-claimer"),
    ) {
        Err(KernelError::Io(error)) => {
            assert_eq!(error.kind(), probe_error.kind());
            assert_eq!(error.raw_os_error(), probe_error.raw_os_error());
            println!("BUG0103 mixed Claim original rename error={error}");
        }
        other => panic!("eligible mixed Claim must expose the real rename IO: {other:?}"),
    }
    assert_fault_unchanged();
    assert!(
        inbox_events(&mut events).is_empty(),
        "failed mixed Claim must not publish"
    );
    assert!(
        std::fs::read_dir(&fixture.rt.config.data_root)
            .unwrap()
            .map(|entry| entry.expect("read owned data directory"))
            .all(|entry| !entry
                .file_name()
                .to_string_lossy()
                .starts_with("agent-inbox.tmp-")),
        "failed atomic writer must clean its temporary file"
    );

    fixture.restore_directory();
    std::fs::rename(&saved, &path).expect("restore healthy inbox");
    #[cfg(unix)]
    let metadata_before = std::fs::metadata(&path).expect("stat restored inbox");
    for caller in ["first-claimer", "different-claimer"] {
        match fixture
            .rt
            .claim_inbox_items(Some(&target), &[first.id.clone()], Some(caller))
        {
            Err(KernelError::Invalid(message)) => {
                assert_eq!(message, "未找到可认领（queued）的待办项");
            }
            other => panic!("healthy repeated Claim must return exact Invalid: {other:?}"),
        }
        assert_eq!(live_snapshot(), live_before);
        assert_eq!(std::fs::read(&path).unwrap(), healthy_bytes);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let after = std::fs::metadata(&path).expect("stat after healthy replay");
            assert_eq!(
                (after.dev(), after.ino()),
                (metadata_before.dev(), metadata_before.ino()),
                "denied Claim must not rewrite the healthy file"
            );
        }
        assert!(
            inbox_events(&mut events).is_empty(),
            "healthy replay must not publish"
        );
    }

    let mixed = fixture
        .rt
        .claim_inbox_items(
            Some(&target),
            &[first.id.clone(), second.id.clone()],
            Some("different-claimer"),
        )
        .expect("healthy mixed Claim persists only the queued item");
    assert_eq!(mixed.len(), 1);
    assert_eq!(mixed[0].id, second.id);
    assert_eq!(mixed[0].status, InboxItemStatus::Claimed);
    assert_eq!(
        mixed[0].claimed_by_task_id.as_deref(),
        Some("different-claimer")
    );
    assert!(mixed[0].claimed_at.is_some());
    let live = fixture.rt.list_inbox_items(None, None, true);
    let disk: Vec<AgentInboxItem> = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    for items in [&live, &disk] {
        assert_eq!(items.len(), 2);
        assert_eq!(
            serde_json::to_value(items.iter().find(|it| it.id == first.id).unwrap()).unwrap(),
            first_before,
            "mixed Claim must preserve the entire already-claimed item"
        );
        assert_eq!(
            serde_json::to_value(items.iter().find(|it| it.id == second.id).unwrap()).unwrap(),
            serde_json::to_value(&mixed[0]).unwrap()
        );
    }
    let published = inbox_events(&mut events);
    assert_eq!(published.len(), 1);
    assert_eq!(published[0]["data"]["action"], "claimed");
    assert_eq!(published[0]["data"]["ids"], json!([second.id]));
    println!(
        "BUG0103 healthy mixed Claim only item={} action={} ids={}",
        mixed[0].id, published[0]["data"]["action"], published[0]["data"]["ids"]
    );
}

// Isolate OS stderr capture in the test executable itself, with no production capture hook.
fn replay_policy_override_with_stderr(name: &str) -> bool {
    if std::env::var("BUG0103_POLICY_OVERRIDE_CHILD").as_deref() == Ok(name) {
        return false;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env("BUG0103_POLICY_OVERRIDE_CHILD", name)
        .output()
        .expect("run real kernel child test");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    print!("{stdout}");
    eprint!("{stderr}");
    assert!(
        output.status.success(),
        "real kernel child failed: {}",
        output.status
    );
    let expected = stdout
        .lines()
        .find_map(|line| line.strip_prefix("BUG0103 expected_error="))
        .expect("actual rename failure reason");
    let evidence = stdout
        .lines()
        .find(|line| line.starts_with("BUG0103 policy override failure evidence "))
        .expect("policy override failure evidence line");
    let project = evidence
        .split_whitespace()
        .find_map(|part| part.strip_prefix("projectId="))
        .expect("evidence projectId");
    let actor = evidence
        .split_whitespace()
        .find_map(|part| part.strip_prefix("actor="))
        .expect("evidence actor");
    let diagnostic = stderr
        .lines()
        .find(|line| {
            line.contains("record_policy_mutation_audit inbox wake failed for scope=project")
                && line.contains(&format!("projectId={project}"))
                && line.contains(&format!("actor={actor}"))
        })
        .expect(
            "policy override inbox failure must record scope, project, actor and the runtime error",
        );
    assert!(
        diagnostic.contains(expected),
        "original io/OS rename error must be preserved: {diagnostic}"
    );
    true
}

// A committed runtime policy override must keep its effective in-memory state when the
// post-commit Memory inbox wake fails on real disk IO, must publish no item or event, and must
// report the original IO error together with the mutation's scope, project and actor.
#[test]
fn policy_override_inbox_write_failure_preserves_effective_policy() {
    if replay_policy_override_with_stderr(
        "policy_override_inbox_write_failure_preserves_effective_policy",
    ) {
        return;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let fixture = runtime.block_on(Fixture::new());
    let memory_key = format!("{}:memory", fixture.pid);
    let actor = "bug0103-policy-audit-probe";
    fixture.inject_directory();
    let mut events = fixture.rt.subscribe_events();
    let mut changed = ha_operators::fsm::ProjectPolicyOverride::default();
    changed
        .role_sandbox_unrestricted
        .insert("implicit".into(), true);
    fixture
        .rt
        .set_project_policy_override(&fixture.pid, changed.clone(), Some(actor))
        .expect("a failed inbox wake must not roll back the committed policy override");
    let committed = fixture.rt.get_runtime_policy_overrides();
    let stored = committed
        .project_overrides
        .get(&fixture.pid)
        .expect("committed project override must stay visible");
    assert_eq!(
        &stored.role_sandbox_unrestricted, &changed.role_sandbox_unrestricted,
        "effective policy must stay committed despite the inbox write failure"
    );
    assert_eq!(stored.updated_by.as_deref(), Some(actor));
    let audits = fixture.rt.list_policy_mutation_audits(50);
    let ours: Vec<&Value> = audits
        .iter()
        .filter(|row| row["data"]["actor"] == json!(actor))
        .collect();
    assert_eq!(
        ours.len(),
        1,
        "preexisting policy audit append must still record the mutation: {audits:?}"
    );
    assert_eq!(ours[0]["data"]["scope"], json!("project"));
    assert_eq!(ours[0]["data"]["projectId"], json!(fixture.pid));
    let items = fixture
        .rt
        .list_inbox_items(Some(&memory_key), Some(InboxCategory::Memory), true);
    let published = inbox_events(&mut events);
    assert!(
        items.is_empty(),
        "failed inbox save published ghost Memory items: {items:?}"
    );
    assert!(
        published.is_empty(),
        "failed inbox save emitted inbox.updated: {published:?}"
    );
    assert!(fixture.inbox_path().is_dir());
    println!(
        "BUG0103 policy override failure evidence projectId={} actor={} policyVisible=true items=0 events=0",
        fixture.pid, actor
    );
    fixture.restore_directory();
    let mut retried_policy = changed.clone();
    retried_policy
        .role_sandbox_unrestricted
        .insert("explicit".into(), true);
    fixture
        .rt
        .set_project_policy_override(&fixture.pid, retried_policy, Some(actor))
        .expect("a durable inbox destination must accept the retried mutation");
    let retried = fixture
        .rt
        .list_inbox_items(Some(&memory_key), Some(InboxCategory::Memory), true);
    assert_eq!(retried.len(), 1, "recovery must publish exactly one item");
    let expected_dedupe = format!("policy_audit:project:{}", fixture.pid);
    assert_eq!(
        retried[0].dedupe_key.as_deref(),
        Some(expected_dedupe.as_str())
    );
    let on_disk: Vec<AgentInboxItem> =
        serde_json::from_str(&std::fs::read_to_string(fixture.inbox_path()).unwrap()).unwrap();
    assert_eq!(
        on_disk.iter().filter(|it| it.id == retried[0].id).count(),
        1
    );
    println!(
        "BUG0103 policy override recovery item={} disk_id={}",
        retried[0].id, retried[0].id
    );
}

// Capture the production diagnostic in a separate process without a runtime logging hook.
fn replay_rejection_reflection_with_stderr(name: &str) -> bool {
    if std::env::var("BUG0103_REJECTION_REFLECTION_CHILD").as_deref() == Ok(name) {
        return false;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env("BUG0103_REJECTION_REFLECTION_CHILD", name)
        .output()
        .expect("run real rejection-reflection child test");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    print!("{stdout}");
    eprint!("{stderr}");
    assert!(
        output.status.success(),
        "real kernel child failed: {}",
        output.status
    );
    let expected = stdout
        .lines()
        .find_map(|line| line.strip_prefix("BUG0103 expected_error="))
        .expect("actual rename failure reason");
    let evidence = stdout
        .lines()
        .find(|line| line.starts_with("BUG0103 rejection reflection failure evidence "))
        .expect("rejection-reflection failure evidence line");
    let agent = evidence
        .split_whitespace()
        .find_map(|part| part.strip_prefix("agent="))
        .expect("evidence agent");
    let batch = evidence
        .split_whitespace()
        .find_map(|part| part.strip_prefix("batch="))
        .expect("evidence rejected sample ID");
    let diagnostic = stderr
        .lines()
        .find(|line| {
            line.contains("trigger_rejection_habit_reflection inbox enqueue failed")
                && line.contains(agent)
                && line.contains(batch)
        })
        .expect("enqueue failure must record the original error with agent and batch context");
    assert!(
        diagnostic.contains(expected),
        "original IO/OS error must survive: {diagnostic}"
    );
    true
}

// A failed Inbox rename must leave the real rejected sample unwatermarked and retryable.
#[test]
fn rejection_reflection_inbox_write_failure_preserves_unwatermarked_batch() {
    if replay_rejection_reflection_with_stderr(
        "rejection_reflection_inbox_write_failure_preserves_unwatermarked_batch",
    ) {
        return;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _runtime_guard = runtime.enter();
    let fixture = runtime.block_on(Fixture::new());
    let memory_key = ha_types::agent_key_for_project(
        ha_types::DEFAULT_GLOBAL_PROJECT_ID,
        ha_types::ConsoleAgentRole::Memory,
    );
    let sample = fixture.rt.propose_memory_for_approval(
        ha_types::MemoryTargetScope::ProjectMemory,
        Some(&fixture.pid),
        None,
        "单次交付过程记录",
        "本轮完成文件核对和构建，未抽象为可复用的规则。",
    );
    assert!(fixture.rt.resolve_pending_memory(&sample.id, false));
    let pending_path = fixture.rt.config.data_root.join("memory/pending.jsonl");
    let pending_before = std::fs::read(&pending_path).expect("read real rejected-sample journal");
    let rows_before: Vec<Value> = String::from_utf8(pending_before.clone())
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(rows_before.iter().any(|row| {
        row["kind"] == "memory.removed"
            && row["data"]["id"] == sample.id
            && row["data"]["trackReflection"] == true
    }));
    assert!(!rows_before
        .iter()
        .any(|row| row["kind"] == "memory.rejection_reflected"));
    let tasks_before: Vec<String> = fixture
        .rt
        .list_tasks(None)
        .into_iter()
        .map(|t| t.snapshot.task_id)
        .collect();
    fixture.inject_directory();
    let mut events = fixture.rt.subscribe_events();
    let failed = fixture.rt.trigger_rejection_habit_reflection();
    let items = fixture.rt.list_inbox_items(None, None, true);
    let published = inbox_events(&mut events);
    let tasks_after: Vec<String> = fixture
        .rt
        .list_tasks(None)
        .into_iter()
        .map(|t| t.snapshot.task_id)
        .collect();
    let pending_after = std::fs::read(&pending_path).unwrap();
    println!(
        "BUG0103 rejection reflection failure evidence agent={} batch={} result={failed:?} items={} events={} tasks_before={} tasks_after={} journalUnchanged={}",
        memory_key, sample.id, items.len(), published.len(), tasks_before.len(), tasks_after.len(),
        pending_before == pending_after
    );
    assert!(
        failed.is_none(),
        "failed enqueue must not create a reflection task: {failed:?}"
    );
    assert!(
        items.is_empty(),
        "failed enqueue must not publish a live ghost: {items:?}"
    );
    assert!(
        published.is_empty(),
        "failed enqueue must not emit inbox.updated: {published:?}"
    );
    assert_eq!(
        tasks_after, tasks_before,
        "failed enqueue must create no task"
    );
    assert_eq!(
        pending_after, pending_before,
        "failed enqueue must leave the batch unwatermarked"
    );
    assert!(
        fixture.inbox_path().is_dir(),
        "failed rename must not publish disk JSON"
    );
    assert!(std::fs::read_dir(fixture.inbox_path())
        .unwrap()
        .next()
        .is_none());

    fixture.restore_directory();
    let task_id = fixture
        .rt
        .trigger_rejection_habit_reflection()
        .expect("the same rejected sample must dispatch after disk recovery");
    let recovered = fixture.rt.list_inbox_items(None, None, true);
    assert_eq!(
        recovered.len(),
        1,
        "recovery must persist only one Inbox item"
    );
    let item = &recovered[0];
    assert_eq!(item.target_agent_key, memory_key);
    assert_eq!(item.category, InboxCategory::Memory);
    assert_eq!(item.status, InboxItemStatus::Queued);
    assert_eq!(
        item.dedupe_key.as_deref(),
        Some("memory_rejection_reflection")
    );
    let disk_bytes = std::fs::read(fixture.inbox_path()).unwrap();
    let on_disk: Vec<AgentInboxItem> = serde_json::from_slice(&disk_bytes).unwrap();
    assert_eq!(on_disk.len(), 1);
    assert_eq!(
        serde_json::to_value(&on_disk[0]).unwrap(),
        serde_json::to_value(item).unwrap()
    );
    let published = inbox_events(&mut events);
    assert_eq!(
        published.len(),
        1,
        "recovery must publish exactly one Inbox event"
    );
    assert_eq!(published[0]["data"]["itemId"], item.id);
    let task = fixture
        .rt
        .get_task(&task_id)
        .expect("durable reflection task");
    assert_eq!(
        task.snapshot.agent_key.as_deref(),
        Some(memory_key.as_str())
    );
    assert!(task.snapshot.directive.contains(&sample.id));
    let tasks = fixture.rt.list_tasks(None);
    assert_eq!(
        tasks.len(),
        tasks_before.len() + 1,
        "recovery must create exactly one task"
    );
    let recovered_journal = std::fs::read(&pending_path).unwrap();
    let rows: Vec<Value> = String::from_utf8(recovered_journal.clone())
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let watermarks: Vec<&Value> = rows
        .iter()
        .filter(|row| row["kind"] == "memory.rejection_reflected")
        .collect();
    assert_eq!(watermarks.len(), 1);
    assert_eq!(watermarks[0]["data"]["ids"], json!([sample.id]));
    assert!(fixture.rt.trigger_rejection_habit_reflection().is_none());
    assert_eq!(std::fs::read(fixture.inbox_path()).unwrap(), disk_bytes);
    assert_eq!(std::fs::read(&pending_path).unwrap(), recovered_journal);
    assert_eq!(fixture.rt.list_inbox_items(None, None, true).len(), 1);
    assert_eq!(fixture.rt.list_tasks(None).len(), tasks.len());
    assert!(
        inbox_events(&mut events).is_empty(),
        "repeat must emit no duplicate event"
    );
    println!(
        "BUG0103 rejection reflection recovery batch={} item={} disk_id={} task={} events=1 watermarks=1 repeatDuplicates=0",
        sample.id, item.id, on_disk[0].id, task_id
    );
}

fn assert_original_item(fixture: &Fixture, target: &str, original: &AgentInboxItem) {
    let items = fixture
        .rt
        .list_inbox_items(Some(target), Some(InboxCategory::Task), true);
    assert_eq!(items.len(), 1);
    assert_eq!(
        serde_json::to_value(&items[0]).unwrap(),
        serde_json::to_value(original).unwrap()
    );
    assert_eq!(items[0].status, InboxItemStatus::Queued);
    assert!(items[0].claimed_by_task_id.is_none());
    assert!(items[0].claimed_at.is_none());
}

fn assert_io_error<T: std::fmt::Debug>(result: Result<T, KernelError>, op: &str) {
    match result {
        Err(KernelError::Io(error)) => {
            println!("BUG0103 candidate {op} failed with actual io error: {error}")
        }
        other => panic!("{op} must expose the original IO failure: {other:?}"),
    }
}

// Reclaim is a boot/reconcile `usize` owner, not a `Result` owner: on a real disk failure it must
// report zero, keep the item `Claimed`, and broadcast nothing, then succeed after recovery.
#[test]
fn reclaim_keeps_claimed_item_and_reports_zero_on_disk_failure() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let fixture = runtime.block_on(Fixture::new());
    let target = format!("{}:implicit", fixture.pid);
    let input = InboxEnqueueInput {
        target_agent_key: target.clone(),
        project_id: Some(fixture.pid.clone()),
        category: InboxCategory::Task,
        priority: InboxPriority::P3,
        title: "Stale claimed report".into(),
        summary: "Claimed by a task that is no longer live".into(),
        source: "user".into(),
        dedupe_key: Some("bug0103-reclaim".into()),
        ref_task_id: None,
        ref_ticket_id: None,
    };
    let (original, created) = fixture
        .rt
        .enqueue_inbox_item(input)
        .expect("persist reclaim fixture item");
    assert!(created);
    let claimed = fixture
        .rt
        .claim_inbox_items(Some(&target), &[original.id.clone()], Some("absent-claimer"))
        .expect("claim by an absent claiming task");
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].status, InboxItemStatus::Claimed);
    let path = fixture.inbox_path();
    let saved = fixture.rt.config.data_root.join("agent-inbox.json.saved");
    std::fs::rename(&path, &saved).expect("move durable inbox aside");
    std::fs::create_dir(&path).expect("replace inbox file with directory");
    assert!(path.is_dir());
    println!(
        "BUG0103 reclaim fault: mv {} {}; mkdir {} (is_dir=true)",
        path.display(),
        saved.display(),
        path.display()
    );
    let mut events = fixture.rt.subscribe_events();
    assert_eq!(
        fixture.rt.reclaim_stale_claimed_inbox_items(),
        0,
        "failed reclaim save must report zero reclaimed items"
    );
    let still_claimed = fixture
        .rt
        .list_inbox_items(Some(&target), Some(InboxCategory::Task), true)
        .into_iter()
        .find(|it| it.id == original.id)
        .expect("reclaim failure must not drop the item");
    assert_eq!(still_claimed.status, InboxItemStatus::Claimed);
    assert_eq!(
        still_claimed.claimed_by_task_id.as_deref(),
        Some("absent-claimer")
    );
    assert!(still_claimed.claimed_at.is_some());
    assert!(
        matches!(
            events.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ),
        "failed reclaim must not emit inbox.updated"
    );
    std::fs::remove_dir(&path).expect("remove directory fault");
    std::fs::rename(&saved, &path).expect("restore durable inbox file");
    println!(
        "BUG0103 reclaim restore: rmdir {}; mv {} {}",
        path.display(),
        saved.display(),
        path.display()
    );
    assert_eq!(
        fixture.rt.reclaim_stale_claimed_inbox_items(),
        1,
        "reclaim must release exactly one stale claimed item after recovery"
    );
    let recovered = fixture
        .rt
        .list_inbox_items(Some(&target), Some(InboxCategory::Task), true)
        .into_iter()
        .find(|it| it.id == original.id)
        .expect("reclaimed item stays in the task bar");
    assert_eq!(recovered.status, InboxItemStatus::Queued);
    assert!(recovered.claimed_by_task_id.is_none());
    assert!(recovered.claimed_at.is_none());
    let on_disk: Vec<AgentInboxItem> =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let persisted = on_disk
        .iter()
        .find(|it| it.id == original.id)
        .expect("reclaimed item must be persisted");
    assert_eq!(persisted.status, InboxItemStatus::Queued);
    assert!(persisted.claimed_by_task_id.is_none());
    println!(
        "BUG0103 reclaim recovery item={} mem_status={:?} disk_status={:?}",
        recovered.id, recovered.status, persisted.status
    );
}
