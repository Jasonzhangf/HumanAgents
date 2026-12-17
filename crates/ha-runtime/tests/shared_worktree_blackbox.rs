//! Public runtime blackbox for workers that share one engineering worktree.
//!
//! Failure modes covered here are independent: workers with the same suggested scope may
//! run together when assigned files differ, writeScope is not a permission list, and an
//! explicitly dependent conflicting handoff reads the persisted result before extending it.

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{SubagentRole, TaskKind, TaskStage, TaskStatus, ToolCall};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::Barrier,
};

struct TestDirectories(Vec<std::path::PathBuf>);

impl TestDirectories {
    fn new() -> Self {
        Self(Vec::new())
    }

    fn track(&mut self, path: std::path::PathBuf) {
        self.0.push(path);
    }

    fn clean(&mut self) -> std::io::Result<()> {
        let mut first_error = None;
        for path in self.0.drain(..) {
            match std::fs::remove_dir_all(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    eprintln!("failed to clean test-owned directory {}: {error}", path.display());
                    first_error.get_or_insert(error);
                }
            }
        }
        first_error.map_or(Ok(()), Err)
    }
}

impl Drop for TestDirectories {
    fn drop(&mut self) {
        if let Err(error) = self.clean() {
            eprintln!("failed to clean test-owned directory: {error}");
        }
    }
}

async fn read_http_request(socket: &mut tokio::net::TcpStream) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 8192];
    let mut header_end = None;
    let mut content_len = 0usize;
    loop {
        let n = socket.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if header_end.is_none() {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&buf[..pos]);
                for line in headers.lines() {
                    if let Some((key, value)) = line.split_once(':') {
                        if key.eq_ignore_ascii_case("content-length") {
                            content_len = value.trim().parse().unwrap_or(0);
                        }
                    }
                }
                header_end = Some(pos + 4);
            }
        }
        if header_end.is_some_and(|end| buf.len() >= end + content_len) {
            return Some(buf);
        }
    }
}

fn sse_tool_call(call_id: &str, name: &str, args: Value, response_id: &str) -> String {
    let item = json!({
        "type": "response.output_item.done",
        "item": { "type": "function_call", "call_id": call_id, "name": name,
                  "arguments": serde_json::to_string(&args).unwrap() }
    });
    let completed = json!({
        "type": "response.completed",
        "response": { "id": response_id, "status": "completed",
                       "usage": { "input_tokens": 5, "output_tokens": 3, "total_tokens": 8 } }
    });
    format!("event: response.output_item.done\ndata: {item}\n\nevent: response.completed\ndata: {completed}\n\n")
}

fn sse_two_tool_calls(a: (&str, &str, Value), b: (&str, &str, Value), response_id: &str) -> String {
    let item = |(call_id, name, args): (&str, &str, Value)| {
        json!({
            "type": "response.output_item.done",
            "item": { "type": "function_call", "call_id": call_id, "name": name,
                      "arguments": serde_json::to_string(&args).unwrap() }
        })
    };
    let completed = json!({
        "type": "response.completed",
        "response": { "id": response_id, "status": "completed",
                       "usage": { "input_tokens": 5, "output_tokens": 3, "total_tokens": 8 } }
    });
    format!(
        "event: response.output_item.done\ndata: {}\n\nevent: response.output_item.done\ndata: {}\n\nevent: response.completed\ndata: {}\n\n",
        item(a), item(b), completed
    )
}

async fn scripted_swarm_server() -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let first_wave = Arc::new(AtomicUsize::new(0));
    let barrier = Arc::new(Barrier::new(2));
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let handle = tokio::spawn({
        let first_wave = first_wave.clone();
        let barrier = barrier.clone();
        let active = active.clone();
        let peak = peak.clone();
        async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let first_wave = first_wave.clone();
                let barrier = barrier.clone();
                let active = active.clone();
                let peak = peak.clone();
                tokio::spawn(async move {
                    let Some(request) = read_http_request(&mut socket).await else {
                        return;
                    };
                    let end = request.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
                    let body: Value = serde_json::from_slice(&request[end..]).unwrap();
                    let ordinal = first_wave.fetch_add(1, Ordering::SeqCst);
                    if ordinal < 2 {
                        let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                        peak.fetch_max(now, Ordering::SeqCst);
                        tokio::time::timeout(std::time::Duration::from_secs(8), barrier.wait())
                            .await
                            .expect("both worker runtimes must reach the provider concurrently");
                    }
                    let payload = if ordinal < 2 {
                        let (declared, adjacent, content) = if ordinal == 0 {
                            ("declared-a.txt", "adjacent-a.txt", "A")
                        } else {
                            ("declared-b.txt", "adjacent-b.txt", "B")
                        };
                        let payload = sse_two_tool_calls(
                            (
                                "write-declared",
                                "write_file",
                                json!({"path": declared, "content": content}),
                            ),
                            (
                                "write-adjacent",
                                "write_file",
                                json!({"path": adjacent, "content": format!("{content}-adjacent")}),
                            ),
                            if ordinal == 0 { "writes-a" } else { "writes-b" },
                        );
                        active.fetch_sub(1, Ordering::SeqCst);
                        payload
                    } else {
                        sse_tool_call(
                            "finish",
                            "turn.end",
                            json!({"outcome":"succeeded", "summary":"worker complete"}),
                            "finish-response",
                        )
                    };
                    let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", payload.len(), payload);
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.shutdown().await;
                    let _ = body;
                });
            }
        }
    });
    (format!("http://{addr}"), peak, handle)
}

async fn scripted_handoff_server() -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let next = Arc::new(AtomicUsize::new(0));
    let server = tokio::spawn({
        let next = next.clone();
        async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let next = next.clone();
                tokio::spawn(async move {
                    if read_http_request(&mut socket).await.is_none() {
                        return;
                    }
                    let response_index = next.fetch_add(1, Ordering::SeqCst);
                    let (id, name, args, response_id) = match response_index {
                        0 => (
                            "write-first",
                            "write_file",
                            json!({"path":"shared.txt", "content":"first-result"}),
                            "first-write",
                        ),
                        1 => (
                            "handoff-first",
                            "turn.end",
                            json!({"outcome":"succeeded", "deliveryOutcome":"handed_off", "summary":"first result ready"}),
                            "first-handoff",
                        ),
                        2 => (
                            "read-second",
                            "read_file",
                            json!({"path":"shared.txt"}),
                            "second-read",
                        ),
                        3 => (
                            "write-second",
                            "write_file",
                            json!({"path":"shared.txt", "content":"first-result\nsecond-result"}),
                            "second-write",
                        ),
                        _ => (
                            "finish-second",
                            "turn.end",
                            json!({"outcome":"succeeded", "summary":"shared result extended"}),
                            "second-finish",
                        ),
                    };
                    let payload = sse_tool_call(id, name, args, response_id);
                    let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", payload.len(), payload);
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        }
    });
    (format!("http://{addr}"), server)
}

#[tokio::test]
async fn two_workers_share_worktree_run_concurrently_and_write_outside_declared_scope() {
    let mut cleanup = TestDirectories::new();
    let dir = std::env::temp_dir().join(format!(
        "ha-shared-worktree-{}",
        uuid::Uuid::new_v4().simple()
    ));
    cleanup.track(dir.clone());
    std::fs::create_dir_all(&dir).unwrap();
    let (base_url, peak, server) = scripted_swarm_server().await;
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.join("runtime")),
        provider: Some("rcc".into()),
        rcc_base_url: Some(base_url),
        model: Some("gpt-test-shared-worktree".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let root = std::env::current_dir()
        .unwrap()
        .join("target")
        .join(format!(
            "ha-shared-worktree-{}",
            uuid::Uuid::new_v4().simple()
        ));
    cleanup.track(root.clone());
    std::fs::create_dir_all(&root).unwrap();
    let ws = rt.create_workspace_with_machine("shared-worktree", root.to_str().unwrap(), None, None);
    let project = ws.projects[0].id.clone();
    let agent = ha_types::default_implicit_agent_for_project(&project);
    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "shared tree parent".into(),
                directive: "coordinate workers".into(),
                project_id: Some(project.clone()),
                agent_key: Some(agent.clone()),
                creator_id: Some(agent.clone()),
                workspace_cwd: Some(root.display().to_string()),
                task_kind: Some(TaskKind::Debug),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    for name in ["worker-a", "worker-b"] {
        rt.create_task(
            TaskCreateInput {
                title: name.into(),
                directive: format!("write {name}"),
                project_id: Some(project.clone()),
                agent_key: Some(agent.clone()),
                creator_id: Some(agent.clone()),
                parent_task_id: Some(parent.snapshot.task_id.clone()),
                workspace_cwd: Some(root.display().to_string()),
                write_scope: vec!["suggested-shared-scope".into()],
                subagent_role: Some(SubagentRole::Worker),
                task_kind: Some(TaskKind::Debug),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    }
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let workers: Vec<_> = rt
            .list_tasks(Some(&project))
            .into_iter()
            .filter(|t| {
                t.snapshot.parent_task_id.as_deref() == Some(parent.snapshot.task_id.as_str())
            })
            .collect();
        if workers.len() == 2
            && workers.iter().all(|t| {
                t.snapshot.status == TaskStatus::Succeeded
                    || t.snapshot.stage == Some(TaskStage::ReadyForReview)
            })
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "workers failed to finish: {:?}",
            workers
                .iter()
                .map(|t| (&t.snapshot.status, &t.snapshot.stage))
                .collect::<Vec<_>>()
        );
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    }
    assert!(
        peak.load(Ordering::SeqCst) >= 2,
        "both worker runtime requests must overlap at the controlled provider"
    );
    for (file, expected) in [
        ("declared-a.txt", "A"),
        ("adjacent-a.txt", "A-adjacent"),
        ("declared-b.txt", "B"),
        ("adjacent-b.txt", "B-adjacent"),
    ] {
        assert_eq!(
            std::fs::read_to_string(root.join(file)).unwrap(),
            expected,
            "tool write must persist in the shared worktree: {file}"
        );
    }
    server.abort();
    cleanup.clean().unwrap();
    assert!(!dir.exists(), "test runtime directory must be removed");
    assert!(!root.exists(), "test worktree directory must be removed");
}

#[tokio::test]
async fn same_scope_handoff_reads_and_preserves_prior_worker_result() {
    let mut cleanup = TestDirectories::new();
    let dir = std::env::temp_dir().join(format!(
        "ha-same-scope-handoff-{}",
        uuid::Uuid::new_v4().simple()
    ));
    cleanup.track(dir.clone());
    std::fs::create_dir_all(&dir).unwrap();
    let (base_url, server) = scripted_handoff_server().await;
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.join("runtime")),
        provider: Some("rcc".into()),
        rcc_base_url: Some(base_url),
        model: Some("gpt-test-handoff".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let root = std::env::current_dir()
        .unwrap()
        .join("target")
        .join(format!(
            "ha-same-scope-handoff-{}",
            uuid::Uuid::new_v4().simple()
        ));
    cleanup.track(root.clone());
    std::fs::create_dir_all(&root).unwrap();
    let ws = rt.create_workspace_with_machine("handoff-tree", root.to_str().unwrap(), None, None);
    let project = ws.projects[0].id.clone();
    let agent = ha_types::default_implicit_agent_for_project(&project);
    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "handoff parent".into(),
                directive: "sequence same-scope workers".into(),
                project_id: Some(project.clone()),
                agent_key: Some(agent.clone()),
                creator_id: Some(agent.clone()),
                workspace_cwd: Some(root.display().to_string()),
                task_kind: Some(TaskKind::Debug),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let make_worker = |title: &str, depends_on: Vec<String>| {
        rt.create_task(
            TaskCreateInput {
                title: title.into(),
                directive: title.into(),
                project_id: Some(project.clone()),
                agent_key: Some(agent.clone()),
                creator_id: Some(agent.clone()),
                manager_id: Some(agent.clone()),
                parent_task_id: Some(parent.snapshot.task_id.clone()),
                workspace_cwd: Some(root.display().to_string()),
                write_scope: vec!["shared.txt".into()],
                depends_on,
                requires_manager_acceptance: true,
                subagent_role: Some(SubagentRole::Worker),
                task_kind: Some(TaskKind::Debug),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap()
    };
    let first = make_worker("first same-scope worker", vec![]);
    let second = make_worker(
        "second same-scope worker",
        vec![first.snapshot.task_id.clone()],
    );
    assert_eq!(
        second.snapshot.depends_on,
        vec![first.snapshot.task_id.clone()],
        "the conflicting file handoff must be ordered by an explicit dependency"
    );
    for worker in [&first, &second] {
        assert_eq!(
            worker.snapshot.workspace_cwd.as_deref(),
            Some(root.to_string_lossy().as_ref()),
            "same-project workers must use the shared engineering worktree"
        );
    }
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let first_now = rt.get_task(&first.snapshot.task_id).unwrap().snapshot;
        if first_now.status == TaskStatus::ReadyForReview {
            assert_eq!(first_now.delivery_outcome, Some(ha_types::DeliveryOutcome::HandedOff));
            assert!(first_now.accepted_delivery_event_id.is_none());
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "first worker did not submit a manager-reviewable delivery: {:?}/{:?}",
            first_now.status,
            first_now.stage
        );
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    }
    let waiting_second = rt.get_task(&second.snapshot.task_id).unwrap().snapshot;
    assert_eq!(waiting_second.status, TaskStatus::Queued);
    assert_eq!(waiting_second.dependency_requirements.len(), 0);
    let first_submitted = rt.get_task(&first.snapshot.task_id).unwrap().snapshot;
    assert_eq!(
        ha_operators::dag_sched_op::dependency_edge_readiness(
            &first_submitted,
            ha_types::DependencyRequirement::LegacySuccess,
        ),
        ha_operators::dag_sched_op::DependencyReadiness::Waiting,
        "a submitted HandedOff result must remain pending until Manager acceptance"
    );

    let inspection = rt
        .handle_kernel_tool(
            &parent.snapshot.task_id,
            &parent.snapshot,
            &agent,
            &ToolCall {
                call_id: "inspect-first-delivery".into(),
                name: "task.inspect".into(),
                arguments: serde_json::from_value(json!({"taskId": first.snapshot.task_id})).unwrap(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(inspection.ok, "Manager could not inspect submitted delivery: {}", inspection.output);
    let inspection: Value = serde_json::from_str(&inspection.output).unwrap();
    let delivery_event_id = inspection["checkpoint"]["checkpointId"]
        .as_str()
        .expect("Manager-visible delivery event ID");
    let delivery_version = inspection["deliveryVersion"]
        .as_u64()
        .expect("Manager-visible delivery version");
    let accepted = rt
        .handle_kernel_tool(
            &parent.snapshot.task_id,
            &parent.snapshot,
            &agent,
            &ToolCall {
                call_id: "accept-first-delivery".into(),
                name: "task.accept".into(),
                arguments: serde_json::from_value(json!({
                    "taskId": first.snapshot.task_id,
                    "deliveryEventId": delivery_event_id,
                    "deliveryVersion": delivery_version,
                }))
                .unwrap(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(accepted.ok, "Manager could not accept submitted delivery: {}", accepted.output);
    let accepted_first = rt.get_task(&first.snapshot.task_id).unwrap().snapshot;
    assert!(accepted_first.accepted_delivery_event_id.is_some());
    assert_eq!(accepted_first.status, TaskStatus::Succeeded);
    assert_eq!(
        ha_operators::dag_sched_op::dependency_edge_readiness(
            &accepted_first,
            ha_types::DependencyRequirement::LegacySuccess,
        ),
        ha_operators::dag_sched_op::DependencyReadiness::Satisfied,
        "a persisted Manager acceptance must release the default legacy-success dependency"
    );
    let mut stale_handoff_after_stop = accepted_first.clone();
    stale_handoff_after_stop.status = TaskStatus::Stopped;
    stale_handoff_after_stop.stage = Some(TaskStage::Closed);
    stale_handoff_after_stop.delivery_outcome = Some(ha_types::DeliveryOutcome::HandedOff);
    stale_handoff_after_stop.accepted_delivery_event_id = None;
    stale_handoff_after_stop.accepted_delivery_version = None;
    for requirement in [
        ha_types::DependencyRequirement::Submitted,
        ha_types::DependencyRequirement::Accepted,
        ha_types::DependencyRequirement::Verified,
        ha_types::DependencyRequirement::LegacySuccess,
    ] {
        assert_eq!(
            ha_operators::dag_sched_op::dependency_edge_readiness(
                &stale_handoff_after_stop,
                requirement,
            ),
            ha_operators::dag_sched_op::DependencyReadiness::Failed,
            "a stopped task cannot satisfy {requirement:?} from a stale HandedOff outcome"
        );
    }
    loop {
        let first_now = rt.get_task(&first.snapshot.task_id).unwrap().snapshot;
        let second_now = rt.get_task(&second.snapshot.task_id).unwrap().snapshot;
        let done = |s: &ha_types::TaskSnapshot| {
            s.status == TaskStatus::Succeeded || s.stage == Some(TaskStage::ReadyForReview)
        };
        if done(&first_now) && done(&second_now) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "same-scope workers did not hand off and finish: first={:?}/{:?}, second={:?}/{:?}",
            first_now.status,
            first_now.stage,
            second_now.status,
            second_now.stage
        );
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    }
    assert_eq!(
        std::fs::read_to_string(root.join("shared.txt")).unwrap_or_else(|error| {
            panic!(
                "shared result must exist in the assigned worktree {}: {error}",
                root.display()
            )
        }),
        "first-result\nsecond-result"
    );
    server.abort();
    cleanup.clean().unwrap();
    assert!(!dir.exists(), "test runtime directory must be removed");
    assert!(!root.exists(), "test worktree directory must be removed");
}
