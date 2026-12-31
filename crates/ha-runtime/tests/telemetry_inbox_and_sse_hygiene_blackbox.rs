//! Blackbox empirical tests for:
//! 1. Table-driven `agent-inbox.json` zombie reconciliation (unconsumable `:reviewer` slots,
//!    legacy `dedupeKey` ref extraction, TTL expiry, and boot/runtime sweeps).
//! 2. Removal of `<turn-telemetry>` tail injection from outbound LLM requests.
//! 3. Settling claimed inbox items on `Waiting` turn finalization.
//! 4. Removal of zero-subscriber `[sse] relay broadcast dropped` stderr spam.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};
use std::time::Duration;

use ha_config::{resolve_kernel_config, ConfigOverrides, ProviderPoolEntry};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{agent_key_for_project, ConsoleAgentRole, InboxItemStatus, TaskStatus};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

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
            "telemetry_inbox_sse_{}_{}",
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
            match std::fs::remove_dir_all(&self.path) {
                Ok(()) => {}
                Err(err) => eprintln!("cleanup {}: {err}", self.path.display()),
            }
        }
    }
}

fn responses_turn_end_sse(resp_id: &str) -> String {
    let args_str = serde_json::to_string(&json!({
        "outcome": "succeeded",
        "deliveryOutcome": "investigated_only",
        "summary": "turn complete waiting on external signal",
        "userSummary": "Turn complete and standing by."
    }))
    .unwrap();
    format!(
        "event: response.output_item.done\ndata: {}\n\nevent: response.completed\ndata: {}\n\n",
        json!({
            "type": "response.output_item.done",
            "item": {
                "type": "function_call",
                "call_id": format!("call_turn_end_{resp_id}"),
                "name": "turn.end",
                "arguments": args_str,
            }
        }),
        json!({
            "type": "response.completed",
            "response": {
                "id": resp_id,
                "status": "completed",
                "usage": { "input_tokens": 20, "output_tokens": 10, "total_tokens": 30 }
            }
        })
    )
}

async fn spawn_mock_model_server() -> (
    String,
    Arc<Mutex<Vec<Value>>>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let seq = Arc::new(AtomicUsize::new(0));
    let captured_ref = Arc::clone(&captured);

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let captured = Arc::clone(&captured_ref);
            let seq = Arc::clone(&seq);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 8192];
                let mut content_len = 0usize;
                let mut header_end = None;
                loop {
                    let Ok(n) = socket.read(&mut tmp).await else {
                        return;
                    };
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = Some(pos + 4);
                            let hdr = String::from_utf8_lossy(&buf[..pos]);
                            for line in hdr.lines().skip(1) {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(hend) = header_end {
                        if buf.len() >= hend + content_len {
                            break;
                        }
                    }
                }
                if let Some(hend) = header_end {
                    let body_bytes = &buf[hend..buf.len().min(hend + content_len)];
                    if let Ok(body) = serde_json::from_slice::<Value>(body_bytes) {
                        captured.lock().unwrap().push(body);
                    }
                }
                let idx = seq.fetch_add(1, Ordering::SeqCst);
                if idx == 1 {
                    let guard = captured.lock().unwrap();
                    if let Some(last) = guard.last() {
                        eprintln!("[mock-server] req #1 tail: {}", last.to_string().chars().rev().take(500).collect::<String>().chars().rev().collect::<String>());
                    }
                }
                let sse = responses_turn_end_sse(&format!("resp-{idx}"));
                let resp = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                socket.write_all(resp.as_bytes()).await.expect("write mock sse response");
            });
        }
    });
    (format!("http://127.0.0.1:{}", addr.port()), captured, handle)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boot_reconciles_unconsumable_reviewer_zombie_and_legacy_dedupe_refs() {
    let tmp = TempRunDir::new("inbox_reconcile");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg.clone(), true);
    let ws = rt.create_workspace_with_machine(
        "InboxProj",
        tmp.ws_dir.to_str().expect("ws path"),
        None,
        None,
    );
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);

    // Create a closed terminal task so `boot-rfr:<closed_tid>:4` points to a terminal entity.
    let closed_task = rt
        .create_task(
            TaskCreateInput {
                title: "Closed task for legacy dedupe test".into(),
                directive: "finish".into(),
                agent_key: Some(explicit_key.clone()),
                project_id: Some(proj_id.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_str().unwrap().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create closed task")
        .snapshot;
    let mut finish_data = BTreeMap::new();
    finish_data.insert("outcome".into(), json!("succeeded"));
    rt.store
        .append(&rt.store.journal_path(&closed_task.task_id), "task.completed", finish_data)
        .expect("append task.completed");
    let rebuilt = rt.store.rebuild_task_snapshot(&closed_task.task_id).expect("rebuild");
    rt.cache_task_snapshot(&closed_task.task_id, rebuilt);

    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let seeded_inbox = json!([
        {
            "id": "ibx-b480fcec",
            "targetAgentKey": format!("{proj_id}:reviewer"),
            "projectId": proj_id,
            "category": "task",
            "priority": "p1",
            "title": "Old unconsumable reviewer zombie",
            "summary": "Item sent to unconsumable reviewer slot",
            "source": "boot-authority-recovery",
            "dedupeKey": "custom:reviewer-zombie",
            "status": "queued",
            "createdAt": "2026-12-12T01:27:42.338Z",
            "updatedAt": "2026-12-12T02:07:51.002Z"
        },
        {
            "id": "ibx-missing-ticket",
            "targetAgentKey": format!("{proj_id}:reviewer"),
            "projectId": proj_id,
            "category": "task",
            "priority": "p1",
            "title": "Ticket recovery pointing to missing ticket",
            "summary": "Ticket recovery sent with missing ticket ref in dedupeKey",
            "source": "boot-authority-recovery",
            "dedupeKey": "ticket:tkt-proj-93fbbb9c-0028",
            "status": "queued",
            "createdAt": "2026-12-12T01:27:42.338Z",
            "updatedAt": "2026-12-12T02:07:51.002Z"
        },
        {
            "id": "ibx-legacy-rfr",
            "targetAgentKey": explicit_key,
            "projectId": proj_id,
            "category": "task",
            "priority": "p1",
            "title": "Legacy boot-rfr without refTaskId",
            "summary": "Boot recovery item whose dedupeKey encodes a closed task",
            "source": "boot-authority-recovery",
            "dedupeKey": format!("boot-rfr:{}:4", closed_task.task_id),
            "status": "claimed",
            "claimedByTaskId": "task-dead-claimer",
            "claimedAt": now,
            "createdAt": now,
            "updatedAt": now
        },
        {
            "id": "ibx-healthy-queued",
            "targetAgentKey": explicit_key,
            "projectId": proj_id,
            "category": "task",
            "priority": "p1",
            "title": "Healthy active explicit inbox item",
            "summary": "Still waiting for explicit agent pickup",
            "source": "user",
            "dedupeKey": "custom:healthy-1",
            "status": "queued",
            "createdAt": now,
            "updatedAt": now
        }
    ]);
    std::fs::write(
        tmp.path.join("agent-inbox.json"),
        serde_json::to_string_pretty(&seeded_inbox).unwrap(),
    )
    .expect("seed agent-inbox.json");

    // Re-boot fresh runtime reading seeded `agent-inbox.json`.
    let rt2 = KernelRuntime::new(cfg, false);
    rt2.rehydrate_runtime_topology(&HashSet::new());
    rt2.reclaim_stale_claimed_inbox_items();

    let raw = std::fs::read_to_string(tmp.path.join("agent-inbox.json")).expect("read inbox");
    let items: Vec<ha_types::AgentInboxItem> = serde_json::from_str(&raw).expect("parse inbox");
    let by_id: HashMap<&str, &ha_types::AgentInboxItem> =
        items.iter().map(|i| (i.id.as_str(), i)).collect();

    assert_eq!(
        by_id["ibx-b480fcec"].status,
        InboxItemStatus::Dismissed,
        "unconsumable :reviewer zombie must be dismissed (got {:?})",
        by_id["ibx-b480fcec"].status
    );
    assert_eq!(
        by_id["ibx-missing-ticket"].status,
        InboxItemStatus::Done,
        "missing ticket ref via dedupeKey must auto-complete to Done (got {:?})",
        by_id["ibx-missing-ticket"].status
    );
    assert_eq!(
        by_id["ibx-legacy-rfr"].status,
        InboxItemStatus::Done,
        "boot-rfr item referencing closed task via dedupeKey must auto-complete to Done (got {:?})",
        by_id["ibx-legacy-rfr"].status
    );
    assert_eq!(
        by_id["ibx-healthy-queued"].status,
        InboxItemStatus::Queued,
        "healthy queued explicit item must remain Queued"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_turn_sends_zero_turn_telemetry_and_settles_claimed_inbox_on_waiting_turn_end() {
    let tmp = TempRunDir::new("telemetry_off");
    let (mock_url, captured, srv) = spawn_mock_model_server().await;
    let mut cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("mock-responses".into()),
        model: Some("mock-model".into()),
        ..Default::default()
    }));
    cfg.default_provider_id = Some("mock-responses".into());
    let rt = KernelRuntime::new(cfg, true);
    rt.upsert_provider_pool_entry(ProviderPoolEntry {
        id: "mock-responses".into(),
        kind: "http".into(),
        label: Some("Mock Responses".into()),
        enabled: true,
        protocol: Some("responses".into()),
        base_url: Some(mock_url),
        api_key: Some("mock-key".into()),
        profile: None,
        model: Some("mock-model".into()),
        models: vec!["mock-model".into()],
        headers: BTreeMap::new(),
        effort: None,
        prompt_mode: None,
        custom_system_prompt: None,
        timeout_ms: None,
        first_response_timeout_ms: 45_000,
        max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
        send_prompt_cache_key: None,
        prompt_cache_retention: None,
        anthropic_cache_ttl: None,
    })
    .expect("upsert provider");
    rt.update_provider_defaults(
        Some("mock-responses".into()),
        Some("mock-model".into()),
        None,
        None,
        BTreeMap::new(),
    )
    .expect("set default provider");

    let ws = rt.create_workspace_with_machine(
        "TelemetryOffProj",
        tmp.ws_dir.to_str().expect("ws path"),
        None,
        None,
    );
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);

    let (item, _created_new) = rt
        .enqueue_inbox_item(ha_runtime::inbox::InboxEnqueueInput {
            target_agent_key: explicit_key.clone(),
            project_id: Some(proj_id.clone()),
            category: ha_types::InboxCategory::Task,
            priority: ha_types::InboxPriority::P1,
            title: "Queued notice for explicit".into(),
            summary: "Should settle to Done when turn ends in Waiting".into(),
            source: "test".into(),
            dedupe_key: Some("test:settle-on-wait".into()),
            ref_task_id: None,
            ref_ticket_id: None,
        })
        .expect("enqueue inbox item");

    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Verify zero turn-telemetry and inbox settle".into(),
                directive: "end turn waiting".into(),
                agent_key: Some(explicit_key.clone()),
                project_id: Some(proj_id.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_str().unwrap().into()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .expect("create task")
        .snapshot;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
    loop {
        let req_count = captured.lock().unwrap().len();
        let snap = rt.get_task(&created.task_id);
        let settled = snap.as_ref().is_some_and(|t| {
            matches!(
                t.snapshot.status,
                TaskStatus::Waiting | TaskStatus::Succeeded | TaskStatus::Failed
            )
        });
        if req_count > 0 && settled {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for turn completion (reqs={req_count}, status={:?})",
            snap.map(|t| t.snapshot.status)
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let reqs = captured.lock().unwrap().clone();
    assert!(!reqs.is_empty(), "mock server must receive at least one outbound model request");
    for (i, body) in reqs.iter().enumerate() {
        let serialized = body.to_string();
        assert!(
            !serialized.contains("<turn-telemetry>"),
            "outbound request #{i} must NOT contain <turn-telemetry>: {serialized}"
        );
    }

    let settle_deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    let found_status = loop {
        let raw = std::fs::read_to_string(tmp.path.join("agent-inbox.json")).expect("read inbox");
        let items: Vec<ha_types::AgentInboxItem> = serde_json::from_str(&raw).expect("parse inbox");
        let status = items
            .iter()
            .find(|x| x.id == item.id)
            .expect("inbox item exists")
            .status;
        if status == InboxItemStatus::Done || tokio::time::Instant::now() >= settle_deadline {
            break status;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(
        found_status,
        InboxItemStatus::Done,
        "claimed inbox item must settle to Done when task finishes turn into Waiting/Succeeded (got {:?})",
        found_status
    );

    let proj_src = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("src/projection.rs"),
    )
    .expect("read projection.rs");
    assert!(
        !proj_src.contains("[sse] relay broadcast dropped"),
        "projection.rs must not emit zero-subscriber SSE broadcast drop logs"
    );

    srv.abort();
}

#[tokio::test]
async fn swarm_list_and_read_default_to_compact_mode() {
    let tmp = TempRunDir::new("swarm_compact");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let proj_id = "proj-compact".to_string();
    let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
    let root = rt
        .create_task(
            TaskCreateInput {
                title: "Compact root".into(),
                directive: "x".repeat(2500),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create root task");
    let child = rt
        .create_task(
            TaskCreateInput {
                title: "Compact child".into(),
                directive: "do child work".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                parent_task_id: Some(root.snapshot.task_id.clone()),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create child task");

    let mk_args = |v: Value| -> BTreeMap<String, Value> {
        v.as_object()
            .unwrap()
            .iter()
            .map(|(k, val)| (k.clone(), val.clone()))
            .collect()
    };

    // swarm.list defaults to compact
    let list_compact = rt
        .handle_kernel_tool(
            &root.snapshot.task_id,
            &root.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "sl-1".into(),
                name: "swarm.list".into(),
                arguments: mk_args(json!({})),
            },
            &[],
        )
        .await
        .expect("swarm.list compact");
    assert!(list_compact.ok, "{}", list_compact.output);
    let lc: Value = serde_json::from_str(&list_compact.output).unwrap();
    assert_eq!(lc["subagentCount"], 1);
    assert!(lc.get("swarmSlots").is_some());
    assert!(lc.get("board").is_none(), "compact swarm.list must omit board");
    assert!(
        lc.get("projectCenter").is_none(),
        "compact swarm.list must omit projectCenter"
    );
    assert!(
        lc["subagents"][0].get("availableOperations").is_none(),
        "compact swarm.list subagent must omit availableOperations"
    );
    assert!(
        lc["scope"].get("tasks").is_none(),
        "compact swarm.list must omit duplicate scope.tasks"
    );

    // swarm.list compact=false restores full shape
    let list_full = rt
        .handle_kernel_tool(
            &root.snapshot.task_id,
            &root.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "sl-2".into(),
                name: "swarm.list".into(),
                arguments: mk_args(json!({ "compact": false })),
            },
            &[],
        )
        .await
        .expect("swarm.list full");
    let lf: Value = serde_json::from_str(&list_full.output).unwrap();
    assert!(lf.get("board").is_some(), "compact=false must restore board");
    assert!(
        lf.get("projectCenter").is_some(),
        "compact=false must restore projectCenter"
    );
    assert!(
        lf["subagents"][0].get("availableOperations").is_some(),
        "compact=false must restore availableOperations"
    );
    assert!(
        lf["scope"].get("tasks").is_some(),
        "compact=false must restore scope.tasks"
    );

    // swarm.read defaults to compact
    let read_compact = rt
        .handle_kernel_tool(
            &root.snapshot.task_id,
            &root.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "sr-1".into(),
                name: "swarm.read".into(),
                arguments: mk_args(json!({ "taskId": root.snapshot.task_id })),
            },
            &[],
        )
        .await
        .expect("swarm.read compact");
    let rc: Value = serde_json::from_str(&read_compact.output).unwrap();
    assert!(rc.get("swarmRole").is_some());
    assert!(rc.get("status").is_some());
    assert!(rc.get("liveObservation").is_some());
    assert!(rc["liveObservation"].get("children").is_none());
    assert_eq!(rc["liveObservation"]["childrenTotal"], 1);
    assert_eq!(rc["childrenTotal"], 1);
    assert!(rc.get("availableOperations").is_none());
    assert!(rc.get("checkpoints").is_none());
    assert!(rc.get("checkpointCount").is_some());
    assert!(rc.get("recentTranscript").is_none());
    assert!(rc.get("accountedDeliverySources").is_none());
    assert!(rc.get("consumedDeliveryIds").is_none());
    assert!(rc.get("proseUpdates").is_none());
    assert!(rc["directive"].as_str().unwrap().chars().count() <= 1503);
    assert!(rc["children"][0].get("availableOperations").is_none());
    assert!(rc["children"][0].get("interactiveMode").is_none());
    assert!(rc["children"][0].get("boardLane").is_none());
    assert_eq!(rc["children"][0]["taskId"], child.snapshot.task_id);

    // swarm.read compact=false restores full shape
    let read_full = rt
        .handle_kernel_tool(
            &root.snapshot.task_id,
            &root.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "sr-2".into(),
                name: "swarm.read".into(),
                arguments: mk_args(json!({ "taskId": root.snapshot.task_id, "compact": false })),
            },
            &[],
        )
        .await
        .expect("swarm.read full");
    let rf: Value = serde_json::from_str(&read_full.output).unwrap();
    assert!(rf.get("availableOperations").is_some());
    assert!(rf.get("checkpoints").is_some());
    assert!(rf["children"][0].get("availableOperations").is_some());
    assert!(rf["liveObservation"].get("children").is_some());

    // Create 16 terminal children (total = 1 active + 16 terminal = 17)
    for idx in 0..16 {
        let tc = rt
            .create_task(
                TaskCreateInput {
                    title: format!("Terminal child {idx}"),
                    directive: "done".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(explicit_key.clone()),
                    parent_task_id: Some(root.snapshot.task_id.clone()),
                    subagent_role: Some(ha_types::SubagentRole::Worker),
                    workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create terminal child");
        let close_res = rt
            .handle_kernel_tool(
                &root.snapshot.task_id,
                &root.snapshot,
                &explicit_key,
                &ha_types::ToolCall {
                    call_id: format!("tc-close-{idx}"),
                    name: "task.close".into(),
                    arguments: mk_args(json!({
                        "taskId": tc.snapshot.task_id,
                        "outcome": "stopped",
                        "summary": "closed for compact cap test",
                    })),
                },
                &[],
            )
            .await
            .expect("close terminal child");
        assert!(close_res.ok, "close terminal child {idx} failed: {}", close_res.output);
    }

    let read_capped = rt
        .handle_kernel_tool(
            &root.snapshot.task_id,
            &root.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "sr-3".into(),
                name: "swarm.read".into(),
                arguments: mk_args(json!({ "taskId": root.snapshot.task_id })),
            },
            &[],
        )
        .await
        .expect("swarm.read capped compact");
    let rcap: Value = serde_json::from_str(&read_capped.output).unwrap();
    assert_eq!(rcap["childrenTotal"], 17);
    assert_eq!(rcap["liveObservation"]["childrenTotal"], 17);
    assert!(rcap["liveObservation"].get("children").is_none());
    let capped_kids = rcap["children"].as_array().unwrap();
    assert_eq!(capped_kids.len(), 9, "compact must keep 1 active + 8 terminal children");
    assert!(
        capped_kids.iter().any(|k| k["taskId"] == child.snapshot.task_id),
        "compact must retain active child"
    );

    let read_uncapped = rt
        .handle_kernel_tool(
            &root.snapshot.task_id,
            &root.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "sr-4".into(),
                name: "swarm.read".into(),
                arguments: mk_args(json!({ "taskId": root.snapshot.task_id, "compact": false })),
            },
            &[],
        )
        .await
        .expect("swarm.read uncapped full");
    let rfull: Value = serde_json::from_str(&read_uncapped.output).unwrap();
    assert_eq!(rfull["children"].as_array().unwrap().len(), 17);
    assert_eq!(rfull["liveObservation"]["children"].as_array().unwrap().len(), 17);
}

#[tokio::test]
async fn checkpoint_read_defaults_to_compact_and_strips_workspace_fingerprint() {
    let tmp = TempRunDir::new("ckpt_read_compact");
    std::fs::write(tmp.ws_dir.join("a.txt"), "hello").expect("write a.txt");
    std::fs::write(tmp.ws_dir.join("b.txt"), "world").expect("write b.txt");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let proj_id = "proj-ckpt-compact".to_string();
    let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
    let task = rt
        .create_task(
            TaskCreateInput {
                title: "Checkpoint compact test".into(),
                directive: "save checkpoints and inspect compact read".into(),
                project_id: Some(proj_id),
                agent_key: Some(explicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");

    let mk_args = |v: Value| -> BTreeMap<String, Value> {
        v.as_object()
            .unwrap()
            .iter()
            .map(|(k, val)| (k.clone(), val.clone()))
            .collect()
    };

    let mut saved_ids = Vec::new();
    for idx in 0..6 {
        let save_res = rt
            .handle_kernel_tool(
                &task.snapshot.task_id,
                &task.snapshot,
                &explicit_key,
                &ha_types::ToolCall {
                    call_id: format!("cs-{idx}"),
                    name: "checkpoint.save".into(),
                    arguments: mk_args(json!({
                        "title": format!("Milestone {idx}"),
                        "conclusion": format!("Verified milestone {idx}"),
                    })),
                },
                &[],
            )
            .await
            .expect("checkpoint.save");
        assert!(save_res.ok, "checkpoint.save {idx} failed: {}", save_res.output);
        let sv: Value = serde_json::from_str(&save_res.output).unwrap();
        saved_ids.push(sv["checkpointId"].as_str().unwrap().to_string());
    }

    // Default compact read: checkpointCount=6, capped to latest 5, workspaceFingerprint stripped
    let compact_res = rt
        .handle_kernel_tool(
            &task.snapshot.task_id,
            &task.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "cr-compact".into(),
                name: "checkpoint.read".into(),
                arguments: mk_args(json!({ "taskId": task.snapshot.task_id })),
            },
            &[],
        )
        .await
        .expect("checkpoint.read compact");
    assert!(compact_res.ok, "{}", compact_res.output);
    let rc: Value = serde_json::from_str(&compact_res.output).unwrap();
    assert_eq!(rc["checkpointCount"], 6);
    let c_arr = rc["checkpoints"].as_array().unwrap();
    assert_eq!(c_arr.len(), 5);
    assert!(c_arr.iter().all(|c| c.get("workspaceFingerprint").is_none()));
    assert!(c_arr.iter().any(|c| c.get("hasWorkspaceFingerprint") == Some(&Value::Bool(true))));

    // Targeted checkpointId read in compact mode returns that single checkpoint, still compact
    let first_cid = &saved_ids[0];
    let target_res = rt
        .handle_kernel_tool(
            &task.snapshot.task_id,
            &task.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "cr-target".into(),
                name: "checkpoint.read".into(),
                arguments: mk_args(json!({
                    "taskId": task.snapshot.task_id,
                    "checkpointId": first_cid,
                })),
            },
            &[],
        )
        .await
        .expect("checkpoint.read target");
    assert!(target_res.ok, "{}", target_res.output);
    let rtgt: Value = serde_json::from_str(&target_res.output).unwrap();
    assert_eq!(rtgt["checkpointCount"], 6);
    let t_arr = rtgt["checkpoints"].as_array().unwrap();
    assert_eq!(t_arr.len(), 1);
    assert_eq!(t_arr[0]["checkpointId"], first_cid.as_str());
    assert!(t_arr[0].get("workspaceFingerprint").is_none());

    // compact=false restores all 6 checkpoints including workspaceFingerprint
    let full_res = rt
        .handle_kernel_tool(
            &task.snapshot.task_id,
            &task.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "cr-full".into(),
                name: "checkpoint.read".into(),
                arguments: mk_args(json!({
                    "taskId": task.snapshot.task_id,
                    "compact": false,
                })),
            },
            &[],
        )
        .await
        .expect("checkpoint.read full");
    assert!(full_res.ok, "{}", full_res.output);
    let rf: Value = serde_json::from_str(&full_res.output).unwrap();
    assert_eq!(rf["checkpointCount"], 6);
    let f_arr = rf["checkpoints"].as_array().unwrap();
    assert_eq!(f_arr.len(), 6);
    assert!(f_arr.iter().any(|c| c.get("workspaceFingerprint").is_some_and(|v| !v.is_null())));
}

#[tokio::test]
async fn bug_search_defaults_to_compact_and_caps_evidence_and_tickets() {
    let tmp = TempRunDir::new("bug_search_compact");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("WS", tmp.ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "BugCompactProj").unwrap();
    let proj_id = proj.id;
    let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
    let task = rt
        .create_task(
            TaskCreateInput {
                title: "Bug compact test".into(),
                directive: "test compact bug.search".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");

    let mk_args = |v: Value| -> BTreeMap<String, Value> {
        v.as_object()
            .unwrap()
            .iter()
            .map(|(k, val)| (k.clone(), val.clone()))
            .collect()
    };

    let long_ev: Vec<String> = (0..6).map(|i| format!("ev-{i}-{}", "e".repeat(480))).collect();
    let create_res = rt
        .handle_kernel_tool(
            &task.snapshot.task_id,
            &task.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "bc-1".into(),
                name: "bug.create".into(),
                arguments: mk_args(json!({
                    "projectId": proj_id,
                    "kind": "bug",
                    "title": "Oversized bug payload",
                    "description": "d".repeat(600),
                    "severity": "p1",
                    "evidence": long_ev,
                })),
            },
            &[],
        )
        .await
        .expect("bug.create");
    assert!(create_res.ok, "bug.create failed: {}", create_res.output);
    let cv: Value = serde_json::from_str(&create_res.output).unwrap();
    let bug_id = cv["bug"]["bugId"].as_str().unwrap().to_string();

    for i in 0..7 {
        let upd_res = rt
            .handle_kernel_tool(
                &task.snapshot.task_id,
                &task.snapshot,
                &explicit_key,
                &ha_types::ToolCall {
                    call_id: format!("bu-{i}"),
                    name: "bug.update".into(),
                    arguments: mk_args(json!({
                        "bugId": bug_id,
                        "linkedTicketId": format!("tkt-{i}"),
                    })),
                },
                &[],
            )
            .await
            .expect("bug.update");
        assert!(upd_res.ok, "bug.update {i} failed: {}", upd_res.output);
    }

    // Default compact=true
    let compact_res = rt
        .handle_kernel_tool(
            &task.snapshot.task_id,
            &task.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "bs-compact".into(),
                name: "bug.search".into(),
                arguments: mk_args(json!({ "projectId": proj_id })),
            },
            &[],
        )
        .await
        .expect("bug.search compact");
    assert!(compact_res.ok, "{}", compact_res.output);
    let bc: Value = serde_json::from_str(&compact_res.output).unwrap();
    assert_eq!(bc["total"], 1);
    let b0 = &bc["bugs"][0];
    assert!(b0.get("availableOperations").is_none());
    assert!(b0["description"].as_str().unwrap().chars().count() <= 303);
    assert!(b0["evidence"].as_array().unwrap().len() <= 3);
    assert!(b0["evidenceCount"].as_u64().unwrap() >= 6);
    assert_eq!(b0["linkedTicketIds"].as_array().unwrap().len(), 5);
    assert_eq!(b0["linkedTicketCount"], 7);

    // compact=false restores full shape
    let full_res = rt
        .handle_kernel_tool(
            &task.snapshot.task_id,
            &task.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "bs-full".into(),
                name: "bug.search".into(),
                arguments: mk_args(json!({ "projectId": proj_id, "compact": false })),
            },
            &[],
        )
        .await
        .expect("bug.search full");
    assert!(full_res.ok, "{}", full_res.output);
    let bf: Value = serde_json::from_str(&full_res.output).unwrap();
    let f0 = &bf["bugs"][0];
    assert!(f0.get("availableOperations").is_some());
    assert!(f0["evidence"].as_array().unwrap().len() >= 6);
    assert_eq!(f0["linkedTicketIds"].as_array().unwrap().len(), 7);
}

#[tokio::test]
async fn checkpoint_read_include_trace_compact_stays_under_inline_limit() {
    let tmp = TempRunDir::new("ckpt_trace_compact");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("WS", tmp.ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "CkptTraceProj").unwrap();
    let proj_id = proj.id;
    let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
    let task = rt
        .create_task(
            TaskCreateInput {
                title: "Checkpoint trace compact".into(),
                directive: "test compact checkpoint.read includeTrace".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let tid = task.snapshot.task_id.clone();
    let jp = rt.store.journal_path(&tid);

    let big_output = "o".repeat(2500);
    let big_content = "c".repeat(1500);
    for idx in 0..25 {
        let kind = if idx % 2 == 0 { "tool.result" } else { "tool.call" };
        let mut data = BTreeMap::new();
        data.insert("marker".into(), json!(format!("entry-{idx}")));
        data.insert("modelTiming".into(), json!({ "durationMs": 1234, "ttftMs": 500 }));
        if kind == "tool.result" {
            data.insert("output".into(), json!(format!("entry-{idx}-{big_output}")));
        } else {
            data.insert("arguments".into(), json!({ "content": format!("entry-{idx}-{big_content}") }));
        }
        rt.store.append(&jp, kind, data).expect("append journal entry");
    }
    let mk_args = |v: Value| -> BTreeMap<String, Value> {
        v.as_object()
            .unwrap()
            .iter()
            .map(|(k, val)| (k.clone(), val.clone()))
            .collect()
    };
    let save_res = rt
        .handle_kernel_tool(
            &tid,
            &task.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "cs-trace".into(),
                name: "checkpoint.save".into(),
                arguments: mk_args(json!({
                    "title": "ckpt-trace",
                    "conclusion": "Verified trace compaction bounds tool outputs and argument payloads under the inline limit while preserving newest journal entries.",
                    "verifiedFacts": [
                        "tool.result output clipped to at most 403 chars",
                        "tool.call arguments content clipped to at most 243 chars"
                    ]
                })),
            },
            &[],
        )
        .await
        .expect("checkpoint.save");
    assert!(save_res.ok, "checkpoint.save failed: {}", save_res.output);

    let compact_res = rt
        .handle_kernel_tool(
            &tid,
            &task.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "cr-trace-compact".into(),
                name: "checkpoint.read".into(),
                arguments: mk_args(json!({
                    "taskId": tid,
                    "includeTrace": true,
                })),
            },
            &[],
        )
        .await
        .expect("checkpoint.read compact includeTrace");
    assert!(compact_res.ok, "{}", compact_res.output);
    assert!(
        compact_res.output.chars().count() < 12_000,
        "compact checkpoint.read(includeTrace=true) exceeded 12k chars: {}",
        compact_res.output.chars().count()
    );
    let rc: Value = serde_json::from_str(&compact_res.output).unwrap();
    let entries = rc["traceEntries"].as_array().unwrap();
    assert_eq!(entries.len(), 12);
    assert_eq!(rc["traceTruncated"], Value::Bool(true));
    assert!(rc["totalTraceEntries"].as_u64().unwrap() >= 25);
    assert!(
        compact_res.output.contains("entry-24"),
        "compact trace must include newest entries"
    );
    for e in entries {
        assert!(e["data"].get("modelTiming").is_none());
        if let Some(out) = e["data"].get("output").and_then(Value::as_str) {
            assert!(out.chars().count() <= 403, "output not clipped: {}", out.chars().count());
        }
        if let Some(content) = e["data"]
            .get("arguments")
            .and_then(|a| a.get("content"))
            .and_then(Value::as_str)
        {
            assert!(
                content.chars().count() <= 243,
                "arguments.content not clipped: {}",
                content.chars().count()
            );
        }
    }

    let full_res = rt
        .handle_kernel_tool(
            &tid,
            &task.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "cr-trace-full".into(),
                name: "checkpoint.read".into(),
                arguments: mk_args(json!({
                    "taskId": tid,
                    "includeTrace": true,
                    "compact": false,
                })),
            },
            &[],
        )
        .await
        .expect("checkpoint.read full includeTrace");
    assert!(full_res.ok, "{}", full_res.output);
    let rf: Value = serde_json::from_str(&full_res.output).unwrap();
    assert!(rf["totalTraceEntries"].as_u64().unwrap() >= 25);
    assert_eq!(rf["traceTruncated"], Value::Bool(true));
    assert!(!rf["traceEntries"].as_array().unwrap().is_empty());
    assert!(
        rf["traceEntries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["data"]
                .get("output")
                .and_then(Value::as_str)
                .is_some_and(|s| s.chars().count() > 2000)),
        "compact=false must keep unclipped outputs"
    );
}

#[tokio::test]
async fn swarm_read_include_transcript_compact_stays_under_inline_limit() {
    let tmp = TempRunDir::new("swarm_read_transcript_compact");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("WS", tmp.ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "SwarmTranscriptProj").unwrap();
    let proj_id = proj.id;
    let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
    let task = rt
        .create_task(
            TaskCreateInput {
                title: "Swarm transcript compact".into(),
                directive: "test compact swarm.read includeTranscript".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let tid = task.snapshot.task_id.clone();
    let jp = rt.store.journal_path(&tid);

    let big_body = "x".repeat(3000);
    for idx in 0..25 {
        let mut data = BTreeMap::new();
        data.insert("modelTiming".into(), json!({ "durationMs": 555 }));
        let kind = if idx % 2 == 0 {
            data.insert("output".into(), json!(format!("tr-{idx}-{big_body}")));
            "tool.result"
        } else {
            data.insert("text".into(), json!(format!("tr-{idx}-{big_body}")));
            "model.text"
        };
        rt.store.append(&jp, kind, data).expect("append transcript event");
    }

    let mk_args = |v: Value| -> BTreeMap<String, Value> {
        v.as_object()
            .unwrap()
            .iter()
            .map(|(k, val)| (k.clone(), val.clone()))
            .collect()
    };
    let compact_res = rt
        .handle_kernel_tool(
            &tid,
            &task.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "sr-tr-compact".into(),
                name: "swarm.read".into(),
                arguments: mk_args(json!({
                    "taskId": tid,
                    "includeTranscript": true,
                })),
            },
            &[],
        )
        .await
        .expect("swarm.read compact includeTranscript");
    assert!(compact_res.ok, "{}", compact_res.output);
    assert!(
        compact_res.output.chars().count() < 12_000,
        "compact swarm.read(includeTranscript=true) exceeded 12k chars: {}",
        compact_res.output.chars().count()
    );
    let rc: Value = serde_json::from_str(&compact_res.output).unwrap();
    let tr = rc["recentTranscript"].as_array().unwrap();
    assert!(!tr.is_empty());
    assert_eq!(rc["transcriptTruncated"], Value::Bool(true));
    assert!(rc["transcriptTotal"].as_u64().unwrap() >= 25);
    for e in tr {
        assert!(e["data"].get("modelTiming").is_none());
        for f in ["output", "text"] {
            if let Some(s) = e["data"].get(f).and_then(Value::as_str) {
                assert!(s.chars().count() <= 303, "{f} not clipped: {}", s.chars().count());
            }
        }
    }

    let full_res = rt
        .handle_kernel_tool(
            &tid,
            &task.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "sr-tr-full".into(),
                name: "swarm.read".into(),
                arguments: mk_args(json!({
                    "taskId": tid,
                    "includeTranscript": true,
                    "compact": false,
                })),
            },
            &[],
        )
        .await
        .expect("swarm.read full includeTranscript");
    assert!(full_res.ok, "{}", full_res.output);
    let rf: Value = serde_json::from_str(&full_res.output).unwrap();
    let tr_full = rf["recentTranscript"].as_array().unwrap();
    assert!(
        tr_full.iter().any(|e| {
            e["data"]
                .get("output")
                .or_else(|| e["data"].get("text"))
                .and_then(Value::as_str)
                .is_some_and(|s| s.chars().count() > 2000)
        }),
        "compact=false must restore unclipped transcript"
    );
}

#[tokio::test]
async fn swarm_list_compact_clamps_limit_and_caps_bugs_under_inline_limit() {
    let tmp = TempRunDir::new("swarm_list_clamp");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("WS", tmp.ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "SwarmClampProj").unwrap();
    let proj_id = proj.id;
    let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Parent task".into(),
                directive: "manage many children".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create parent");
    let parent_id = parent.snapshot.task_id.clone();

    let long_title = "t".repeat(180);
    let long_summary = "s".repeat(260);
    for idx in 0..30 {
        let child = rt
            .create_task(
                TaskCreateInput {
                    title: format!("child-{idx}-{long_title}"),
                    directive: format!("child work {idx}"),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(explicit_key.clone()),
                    parent_task_id: Some(parent_id.clone()),
                    workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create child");
        let _ = ha_operators::checkpoint_op::commit_checkpoint_with_task_status(
            &rt.store,
            &child.snapshot.task_id,
            ha_operators::checkpoint_op::CommitCheckpointInput {
                outcome: "succeeded".into(),
                summary: format!("sum-{idx}-{long_summary}"),
                turn_count: 1,
                compressed: None,
                recovery_state: None,
            },
            Some(ha_types::TaskStatus::Succeeded),
        )
        .expect("commit child checkpoint");
        let rebuilt = rt
            .store
            .rebuild_task_snapshot(&child.snapshot.task_id)
            .expect("rebuild child");
        rt.cache_task_snapshot(&child.snapshot.task_id, rebuilt);
    }

    let mk_args = |v: Value| -> BTreeMap<String, Value> {
        v.as_object()
            .unwrap()
            .iter()
            .map(|(k, val)| (k.clone(), val.clone()))
            .collect()
    };
    for idx in 0..20 {
        let bres = rt
            .handle_kernel_tool(
                &parent_id,
                &parent.snapshot,
                &explicit_key,
                &ha_types::ToolCall {
                    call_id: format!("bc-{idx}"),
                    name: "bug.create".into(),
                    arguments: mk_args(json!({
                        "projectId": proj_id,
                        "title": format!("bug-{idx}-{long_title}"),
                        "description": "repro",
                        "severity": "p2",
                    })),
                },
                &[],
            )
            .await
            .expect("bug.create");
        assert!(bres.ok, "bug.create {idx} failed: {}", bres.output);
    }

    let compact_res = rt
        .handle_kernel_tool(
            &parent_id,
            &parent.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "sl-compact-40".into(),
                name: "swarm.list".into(),
                arguments: mk_args(json!({
                    "compact": true,
                    "limit": 40,
                    "includeTickets": true,
                })),
            },
            &[],
        )
        .await
        .expect("swarm.list compact limit=40");
    assert!(compact_res.ok, "{}", compact_res.output);
    assert!(
        compact_res.output.chars().count() < 12_000,
        "compact swarm.list(limit=40, includeTickets=true) exceeded 12k chars: {}",
        compact_res.output.chars().count()
    );
    let lc: Value = serde_json::from_str(&compact_res.output).unwrap();
    let subs = lc["subagents"].as_array().unwrap();
    assert_eq!(subs.len(), 25);
    assert!(lc["subagentTotal"].as_u64().unwrap() >= 30);
    assert!(lc["openBugs"].as_array().unwrap().len() <= 15);
    assert!(lc["openBugTotal"].as_u64().unwrap() >= 20);
    assert!(subs[0].get("availableOperations").is_none());
    assert!(subs[0].get("persistedStatus").is_none());
    assert!(subs[0]["title"].as_str().unwrap().chars().count() <= 103);

    let full_res = rt
        .handle_kernel_tool(
            &parent_id,
            &parent.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "sl-full-40".into(),
                name: "swarm.list".into(),
                arguments: mk_args(json!({
                    "compact": false,
                    "limit": 40,
                    "includeTickets": false,
                })),
            },
            &[],
        )
        .await
        .expect("swarm.list full limit=40");
    assert!(full_res.ok, "{}", full_res.output);
    let lf: Value = serde_json::from_str(&full_res.output).unwrap();
    assert_eq!(lf["subagents"].as_array().unwrap().len(), 30);
    assert!(lf["subagents"][0].get("availableOperations").is_some());
    assert!(lf["subagents"][0].get("persistedStatus").is_some());
}

#[tokio::test]
async fn swarm_list_include_history_compact_omits_raw_tasks_and_stays_under_inline_limit() {
    let tmp = TempRunDir::new("swarm_list_history_compact");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("WS", tmp.ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "SwarmHistoryProj").unwrap();
    let proj_id = proj.id;
    let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);

    let long_text = "h".repeat(1600);
    let mut root_snap = None;
    for idx in 0..15 {
        let t = rt
            .create_task(
                TaskCreateInput {
                    title: format!("hist-{idx}-{}", "t".repeat(140)),
                    directive: format!("dir-{idx}-{long_text}"),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(explicit_key.clone()),
                    workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create hist task");
        let _ = ha_operators::checkpoint_op::commit_checkpoint_with_task_status(
            &rt.store,
            &t.snapshot.task_id,
            ha_operators::checkpoint_op::CommitCheckpointInput {
                outcome: "succeeded".into(),
                summary: format!("sum-{idx}-{}", "s".repeat(300)),
                turn_count: 1,
                compressed: None,
                recovery_state: None,
            },
            Some(ha_types::TaskStatus::Succeeded),
        )
        .expect("commit hist checkpoint");
        let rebuilt = rt
            .store
            .rebuild_task_snapshot(&t.snapshot.task_id)
            .expect("rebuild hist");
        rt.cache_task_snapshot(&t.snapshot.task_id, rebuilt.clone());
        if root_snap.is_none() {
            root_snap = Some(rebuilt);
        }
    }
    let root = root_snap.expect("root snapshot");
    let mk_args = |v: Value| -> BTreeMap<String, Value> {
        v.as_object()
            .unwrap()
            .iter()
            .map(|(k, val)| (k.clone(), val.clone()))
            .collect()
    };

    let compact_res = rt
        .handle_kernel_tool(
            &root.task_id,
            &root,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "sl-hist-compact".into(),
                name: "swarm.list".into(),
                arguments: mk_args(json!({
                    "compact": true,
                    "includeHistory": true,
                    "limit": 20,
                })),
            },
            &[],
        )
        .await
        .expect("swarm.list compact includeHistory");
    assert!(compact_res.ok, "{}", compact_res.output);
    assert!(
        compact_res.output.chars().count() < 12_000,
        "compact swarm.list(includeHistory=true) exceeded 12k chars: {}",
        compact_res.output.chars().count()
    );
    let lc: Value = serde_json::from_str(&compact_res.output).unwrap();
    let sess = &lc["sessions"];
    assert!(sess.get("tasks").is_none(), "compact includeHistory must omit raw tasks array");
    assert!(sess["sessions"].as_array().unwrap().len() <= 10);
    assert!(sess["taskTotal"].as_u64().unwrap() >= 15);
    for s_item in sess["sessions"].as_array().unwrap() {
        if let Some(title) = s_item.get("title").and_then(Value::as_str) {
            assert!(title.chars().count() <= 63, "session title not truncated: {}", title.chars().count());
        }
    }

    let full_res = rt
        .handle_kernel_tool(
            &root.task_id,
            &root,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "sl-hist-full".into(),
                name: "swarm.list".into(),
                arguments: mk_args(json!({
                    "compact": false,
                    "includeHistory": true,
                    "limit": 20,
                })),
            },
            &[],
        )
        .await
        .expect("swarm.list full includeHistory");
    assert!(full_res.ok, "{}", full_res.output);
    let lf: Value = serde_json::from_str(&full_res.output).unwrap();
    assert!(
        lf["sessions"].get("tasks").and_then(Value::as_array).is_some_and(|a| a.len() >= 15),
        "compact=false includeHistory=true must preserve full tasks array"
    );
}

#[tokio::test]
async fn checkpoint_read_include_trace_compact_enforces_char_budget_with_large_checkpoint() {
    let tmp = TempRunDir::new("ckpt_trace_char_budget");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("WS", tmp.ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "CkptBudgetProj").unwrap();
    let proj_id = proj.id;
    let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
    let task = rt
        .create_task(
            TaskCreateInput {
                title: "Checkpoint char budget".into(),
                directive: "test compact char budget".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let tid = task.snapshot.task_id.clone();
    let jp = rt.store.journal_path(&tid);

    let big_field = "b".repeat(1200);
    for idx in 0..20 {
        let mut data = BTreeMap::new();
        data.insert("output".into(), json!(format!("out-{idx}-{big_field}")));
        data.insert("text".into(), json!(format!("txt-{idx}-{big_field}")));
        data.insert("summary".into(), json!(format!("sum-{idx}-{big_field}")));
        rt.store.append(&jp, "tool.result", data).expect("append big trace entry");
    }

    let ckpt = ha_operators::checkpoint_op::commit_checkpoint_with_task_status(
        &rt.store,
        &tid,
        ha_operators::checkpoint_op::CommitCheckpointInput {
            outcome: "succeeded".into(),
            summary: format!("ckpt-sum-{}", "s".repeat(1200)),
            turn_count: 1,
            compressed: Some(ha_types::CompressedCheckpoint {
                summary: format!("comp-sum-{}", "m".repeat(1200)),
                purpose: None,
                process: Some(format!("comp-proc-{}", "p".repeat(1200))),
                result: None,
                key_facts: Vec::new(),
                artifacts: Vec::new(),
                file_changes: Vec::new(),
            }),
            recovery_state: None,
        },
        Some(ha_types::TaskStatus::Waiting),
    )
    .expect("commit large checkpoint");

    let mut rebuilt = rt.store.rebuild_task_snapshot(&tid).expect("rebuild snap");
    for c in &mut rebuilt.checkpoints {
        if c.checkpoint_id == ckpt.checkpoint_id {
            c.detail = format!("big-detail-{}", "d".repeat(3200));
        }
    }
    rt.cache_task_snapshot(&tid, rebuilt.clone());

    let mk_args = |v: Value| -> BTreeMap<String, Value> {
        v.as_object()
            .unwrap()
            .iter()
            .map(|(k, val)| (k.clone(), val.clone()))
            .collect()
    };
    let compact_res = rt
        .handle_kernel_tool(
            &tid,
            &rebuilt,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "cr-budget".into(),
                name: "checkpoint.read".into(),
                arguments: mk_args(json!({
                    "taskId": tid,
                    "checkpointId": ckpt.checkpoint_id,
                    "includeTrace": true,
                })),
            },
            &[],
        )
        .await
        .expect("checkpoint.read compact budget");
    assert!(compact_res.ok, "{}", compact_res.output);
    assert!(
        compact_res.output.chars().count() < 12_000,
        "compact checkpoint.read exceeded 12k chars: {}",
        compact_res.output.chars().count()
    );
    let rc: Value = serde_json::from_str(&compact_res.output).unwrap();
    assert_eq!(rc["traceTruncated"], Value::Bool(true));
    assert!(
        rc["checkpoints"][0]["detail"].as_str().unwrap().chars().count() <= 603,
        "checkpoint detail not clipped"
    );
}

#[tokio::test]
async fn swarm_read_compact_caps_children_output_and_guides_bug_id_in_ticket_param() {
    let tmp = TempRunDir::new("swarm_read_caps_and_bug_hint");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("WS", tmp.ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "SwarmReadCapProj").unwrap();
    let proj_id = proj.id;
    let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);

    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Parent read cap".into(),
                directive: "d".repeat(3000),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create parent");
    let parent_id = parent.snapshot.task_id.clone();
    let mut parent_snap = parent.snapshot.clone();
    parent_snap.output = "o".repeat(3000);
    rt.cache_task_snapshot(&parent_id, parent_snap.clone());

    let mk_args = |v: Value| -> BTreeMap<String, Value> {
        v.as_object()
            .unwrap()
            .iter()
            .map(|(k, val)| (k.clone(), val.clone()))
            .collect()
    };
    let long_title = "t".repeat(160);
    let long_summary = "s".repeat(260);
    for idx in 0..16 {
        let tc = rt
            .create_task(
                TaskCreateInput {
                    title: format!("kid-{idx}-{long_title}"),
                    directive: "done".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(explicit_key.clone()),
                    parent_task_id: Some(parent_id.clone()),
                    subagent_role: Some(ha_types::SubagentRole::Worker),
                    workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create child");
        let close_res = rt
            .handle_kernel_tool(
                &parent_id,
                &parent_snap,
                &explicit_key,
                &ha_types::ToolCall {
                    call_id: format!("close-{idx}"),
                    name: "task.close".into(),
                    arguments: mk_args(json!({
                        "taskId": tc.snapshot.task_id,
                        "outcome": "stopped",
                        "summary": format!("sum-{idx}-{long_summary}"),
                    })),
                },
                &[],
            )
            .await
            .expect("close child");
        assert!(close_res.ok, "close child {idx} failed: {}", close_res.output);
    }

    let read_res = rt
        .handle_kernel_tool(
            &parent_id,
            &parent_snap,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "sr-cap-check".into(),
                name: "swarm.read".into(),
                arguments: mk_args(json!({ "taskId": parent_id })),
            },
            &[],
        )
        .await
        .expect("swarm.read compact");
    assert!(read_res.ok, "{}", read_res.output);
    assert!(
        read_res.output.chars().count() < 12_000,
        "compact swarm.read exceeded 12k chars: {}",
        read_res.output.chars().count()
    );
    let rv: Value = serde_json::from_str(&read_res.output).unwrap();
    assert_eq!(rv["childrenTotal"], 16);
    assert_eq!(rv["children"].as_array().unwrap().len(), 8);
    assert!(rv["output"].as_str().unwrap().chars().count() <= 1003);
    assert!(rv["directive"].as_str().unwrap().chars().count() <= 1003);
    assert!(rv.get("deliveryVersion").is_some());

    let bug_hint = rt
        .handle_kernel_tool(
            &parent_id,
            &parent_snap,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "sr-bug-hint".into(),
                name: "swarm.read".into(),
                arguments: mk_args(json!({ "ticketId": "BUG-proj-0047" })),
            },
            &[],
        )
        .await
        .expect("swarm.read bug id hint");
    assert!(!bug_hint.ok);
    assert!(bug_hint.output.contains("HA-ERR-INPUT-003"), "got: {}", bug_hint.output);
    assert!(
        bug_hint.output.contains("bug.read(bugId=\"BUG-proj-0047\")"),
        "got: {}",
        bug_hint.output
    );
}

#[tokio::test]
async fn sub_worker_can_read_swarm_board_and_output_is_bounded_under_inline_limit() {
    let tmp = TempRunDir::new("swarm_board_worker_access_and_cap");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("WS", tmp.ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "SwarmBoardProj").unwrap();
    let proj_id = proj.id;
    let implicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Implicit);

    let root = rt
        .create_task(
            TaskCreateInput {
                title: "Swarm Board Root".into(),
                directive: "coordinate workers".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create root task");
    let root_id = root.snapshot.task_id.clone();

    let worker_a = rt
        .create_task(
            TaskCreateInput {
                title: format!("worker-a-{}", "t".repeat(120)),
                directive: "post to board".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit_key.clone()),
                parent_task_id: Some(root_id.clone()),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create worker_a");
    let worker_b = rt
        .create_task(
            TaskCreateInput {
                title: format!("worker-b-{}", "u".repeat(120)),
                directive: "read from board".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit_key.clone()),
                parent_task_id: Some(root_id.clone()),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create worker_b");

    let mk_args = |v: Value| -> BTreeMap<String, Value> {
        v.as_object()
            .unwrap()
            .iter()
            .map(|(k, val)| (k.clone(), val.clone()))
            .collect()
    };

    let post_call = ha_types::ToolCall {
        call_id: "sb-post-1".into(),
        name: "swarm.post".into(),
        arguments: mk_args(json!({
            "kind": "handoff",
            "text": "worker-a exact board payload for worker-b",
            "mentions": [worker_b.snapshot.task_id],
        })),
    };
    let post_res = rt
        .handle_kernel_tool(
            &worker_a.snapshot.task_id,
            &worker_a.snapshot,
            &implicit_key,
            &post_call,
            &[],
        )
        .await
        .expect("worker_a swarm.post");
    assert!(post_res.ok, "{}", post_res.output);
    let post_val: Value = serde_json::from_str(&post_res.output).unwrap();
    let seq = post_val["seq"].as_u64().expect("post seq");

    // Verify SUB_WORKER authorization admits swarm.board and reads the exact message body.
    let policy = ha_operators::fsm::turn_tool_policy_op::resolve_turn_tool_policy(
        &ha_operators::fsm::turn_tool_policy_op::TurnToolPolicyInput {
            role: ConsoleAgentRole::Implicit,
            subagent_role: Some(ha_types::SubagentRole::Worker),
            is_design_agent: false,
            write_scope: &[],
            is_active_ceo_node: true,
            project_has_inflight_execution: false,
            has_enabled_mcp_servers: false,
        },
    );
    assert!(
        policy.allowed_names.contains(&"swarm.board"),
        "SUB_WORKER authorized tool surface must retain Layer-2 swarm.board"
    );
    let read_call = ha_types::ToolCall {
        call_id: "sb-read-1".into(),
        name: "swarm.board".into(),
        arguments: mk_args(json!({ "seqs": [seq] })),
    };
    let read_res = rt
        .handle_kernel_tool(
            &worker_b.snapshot.task_id,
            &worker_b.snapshot,
            &implicit_key,
            &read_call,
            &[],
        )
        .await
        .expect("worker_b swarm.board(seqs=[seq])");
    assert!(read_res.ok, "{}", read_res.output);
    let rv: Value = serde_json::from_str(&read_res.output).unwrap();
    assert_eq!(rv["messages"].as_array().unwrap().len(), 1);
    assert_eq!(
        rv["messages"][0]["text"].as_str(),
        Some("worker-a exact board payload for worker-b")
    );

    // Flood the board with many large messages and verify swarm.board stays < 12k chars.
    let big_body = "x".repeat(3_500);
    for idx in 0..15 {
        let p = ha_types::ToolCall {
            call_id: format!("sb-flood-{idx}"),
            name: "swarm.post".into(),
            arguments: mk_args(json!({
                "kind": "progress",
                "text": format!("msg-{idx}-{big_body}"),
            })),
        };
        let r = rt
            .handle_kernel_tool(
                &worker_a.snapshot.task_id,
                &worker_a.snapshot,
                &implicit_key,
                &p,
                &[],
            )
            .await
            .expect("flood swarm.post");
        assert!(r.ok, "flood {idx}: {}", r.output);
    }

    let capped_res = rt
        .handle_kernel_tool(
            &worker_b.snapshot.task_id,
            &worker_b.snapshot,
            &implicit_key,
            &ha_types::ToolCall {
                call_id: "sb-capped".into(),
                name: "swarm.board".into(),
                arguments: mk_args(json!({
                    "limit": 50,
                    "includeRoster": true,
                })),
            },
            &[],
        )
        .await
        .expect("capped swarm.board");
    assert!(capped_res.ok, "{}", capped_res.output);
    assert!(
        capped_res.output.chars().count() < 12_000,
        "swarm.board exceeded 12k chars: {}",
        capped_res.output.chars().count()
    );
    let cv: Value = serde_json::from_str(&capped_res.output).unwrap();
    assert_eq!(cv["truncated"], Value::Bool(true));
    assert!(cv["returnedMessages"].as_u64().unwrap() >= 1);
    assert!(
        cv["messages"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["text"].as_str().unwrap_or("").chars().count() <= 2_003),
        "message text not clipped to 2000 chars"
    );
}

#[tokio::test]
async fn swarm_read_compact_include_transcript_stays_under_inline_limit_with_heavy_payload() {
    let tmp = TempRunDir::new("swarm_read_compact_transcript_budget");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("WS", tmp.ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "SwarmReadTranscriptProj").unwrap();
    let proj_id = proj.id;
    let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);

    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Heavy Parent Transcript".into(),
                directive: "d".repeat(2_000),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create heavy parent");
    let parent_id = parent.snapshot.task_id.clone();
    let mut parent_snap = parent.snapshot.clone();
    parent_snap.output = "o".repeat(2_000);
    rt.cache_task_snapshot(&parent_id, parent_snap.clone());

    let mk_args = |v: Value| -> BTreeMap<String, Value> {
        v.as_object()
            .unwrap()
            .iter()
            .map(|(k, val)| (k.clone(), val.clone()))
            .collect()
    };

    for idx in 0..8 {
        let tc = rt
            .create_task(
                TaskCreateInput {
                    title: format!("heavy-kid-{idx}-{}", "k".repeat(140)),
                    directive: "done".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(explicit_key.clone()),
                    parent_task_id: Some(parent_id.clone()),
                    subagent_role: Some(ha_types::SubagentRole::Worker),
                    workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create heavy child");
        let close_res = rt
            .handle_kernel_tool(
                &parent_id,
                &parent_snap,
                &explicit_key,
                &ha_types::ToolCall {
                    call_id: format!("close-heavy-{idx}"),
                    name: "task.close".into(),
                    arguments: mk_args(json!({
                        "taskId": tc.snapshot.task_id,
                        "outcome": "stopped",
                        "summary": format!("summary-{idx}-{}", "s".repeat(240)),
                    })),
                },
                &[],
            )
            .await
            .expect("close heavy child");
        assert!(close_res.ok, "{}", close_res.output);
    }

    let jp = rt.store.journal_path(&parent_id);
    let big = "z".repeat(1_200);
    for idx in 0..20 {
        let mut data = BTreeMap::new();
        data.insert("name".into(), json!("exec_command"));
        data.insert("output".into(), json!(format!("out-{idx}-{big}")));
        data.insert("text".into(), json!(format!("txt-{idx}-{big}")));
        data.insert("summary".into(), json!(format!("sum-{idx}-{big}")));
        rt.store.append(&jp, "tool.result", data).expect("append transcript entry");
    }

    let read_res = rt
        .handle_kernel_tool(
            &parent_id,
            &parent_snap,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "sr-heavy-transcript".into(),
                name: "swarm.read".into(),
                arguments: mk_args(json!({
                    "taskId": parent_id,
                    "compact": true,
                    "includeTranscript": true,
                    "transcriptLimit": 20,
                })),
            },
            &[],
        )
        .await
        .expect("swarm.read compact includeTranscript");
    assert!(read_res.ok, "{}", read_res.output);
    assert!(
        read_res.output.chars().count() < 12_000,
        "swarm.read(compact=true, includeTranscript=true) exceeded 12k chars: {}",
        read_res.output.chars().count()
    );
    let rv: Value = serde_json::from_str(&read_res.output).unwrap();
    assert_eq!(rv["transcriptTruncated"], Value::Bool(true));
}

#[tokio::test]
async fn inbox_list_and_comm_inbox_support_batch_read_search_and_pagination() {
    let tmp = TempRunDir::new("inbox_batch_read_search");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("WS", tmp.ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "InboxBatchProj").unwrap();
    let proj_id = proj.id;
    let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);

    let caller = rt
        .create_task(
            TaskCreateInput {
                title: "Inbox batch caller".into(),
                directive: "verify inbox.list / inbox.read / comm.inbox".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create caller");
    let tid = caller.snapshot.task_id.clone();
    let snap = caller.snapshot.clone();

    let (item_long, _) = rt
        .enqueue_inbox_item(ha_runtime::inbox::InboxEnqueueInput {
            target_agent_key: explicit_key.clone(),
            project_id: Some(proj_id.clone()),
            category: ha_types::InboxCategory::Task,
            priority: ha_types::InboxPriority::P1,
            title: "Alpha long summary".into(),
            summary: format!("needle-alpha {}", "x".repeat(450)),
            source: "proj:implicit".into(),
            dedupe_key: None,
            ref_task_id: Some("task-ref-1".into()),
            ref_ticket_id: None,
        })
        .expect("enqueue item 1");
    let (item_done, _) = rt
        .enqueue_inbox_item(ha_runtime::inbox::InboxEnqueueInput {
            target_agent_key: explicit_key.clone(),
            project_id: Some(proj_id.clone()),
            category: ha_types::InboxCategory::Approval,
            priority: ha_types::InboxPriority::P2,
            title: "Beta archived".into(),
            summary: "needle-beta done detail".into(),
            source: "proj:implicit".into(),
            dedupe_key: None,
            ref_task_id: Some("task-ref-2".into()),
            ref_ticket_id: None,
        })
        .expect("enqueue item 2");
    rt.complete_inbox_items(&explicit_key, &[item_done.id.clone()], false)
        .expect("complete item 2");

    let mk_args = |v: Value| -> BTreeMap<String, Value> {
        v.as_object()
            .unwrap()
            .iter()
            .map(|(k, val)| (k.clone(), val.clone()))
            .collect()
    };

    // 1. Default compact list truncates long summary and excludes done
    let compact_res = rt
        .handle_kernel_tool(
            &tid,
            &snap,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "ibx-compact".into(),
                name: "inbox.list".into(),
                arguments: mk_args(json!({ "limit": 10 })),
            },
            &[],
        )
        .await
        .expect("inbox.list compact");
    assert!(compact_res.ok, "{}", compact_res.output);
    let cv: Value = serde_json::from_str(&compact_res.output).unwrap();
    assert_eq!(cv["total"], 1);
    assert_eq!(cv["items"][0]["id"], item_long.id);
    assert_eq!(cv["items"][0]["summaryTruncated"], Value::Bool(true));

    // 2. Batch read via alias `inbox.read` with ids includes done item, returns full text, reports missingIds
    let batch_res = rt
        .handle_kernel_tool(
            &tid,
            &snap,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "ibx-batch".into(),
                name: "inbox.read".into(),
                arguments: mk_args(json!({
                    "ids": [item_long.id, item_done.id, "ibx-missing"],
                    "charOffset": 0,
                    "charLimit": 250,
                })),
            },
            &[],
        )
        .await
        .expect("inbox.read batch");
    assert!(batch_res.ok, "{}", batch_res.output);
    let bv: Value = serde_json::from_str(&batch_res.output).unwrap();
    assert_eq!(bv["total"], 2);
    assert_eq!(bv["compact"], Value::Bool(false));
    assert_eq!(bv["missingIds"], json!(["ibx-missing"]));
    let long_hit = bv["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == item_long.id)
        .unwrap();
    assert_eq!(long_hit["summaryHasMore"], Value::Bool(true));
    assert_eq!(long_hit["summaryNextCharOffset"], 250);

    // 3. Keyword + status=done filter finds done item
    let kw_res = rt
        .handle_kernel_tool(
            &tid,
            &snap,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "ibx-kw".into(),
                name: "inbox.list".into(),
                arguments: mk_args(json!({ "status": "done", "keyword": "needle-beta" })),
            },
            &[],
        )
        .await
        .expect("inbox.list kw done");
    assert!(kw_res.ok, "{}", kw_res.output);
    let kv: Value = serde_json::from_str(&kw_res.output).unwrap();
    assert_eq!(kv["total"], 1);
    assert_eq!(kv["items"][0]["id"], item_done.id);

    // 4. comm.inbox targeted seqs query does NOT advance unread cursor
    let safe_ak: String = explicit_key
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    let inbox_path = tmp.path.join("agents").join(safe_ak).join("inbox.jsonl");
    let mut d1 = BTreeMap::new();
    d1.insert("fromAgentKey".into(), json!("global:ceo"));
    d1.insert("subject".into(), json!("First note"));
    d1.insert("message".into(), json!(format!("alpha-msg {}", "m".repeat(400))));
    let e1 = rt.store.append(&inbox_path, "comm.message", d1).unwrap();
    let mut d2 = BTreeMap::new();
    d2.insert("fromAgentKey".into(), json!("proj:implicit"));
    d2.insert("subject".into(), json!("Second note"));
    d2.insert("message".into(), json!("beta-msg unread"));
    let _e2 = rt.store.append(&inbox_path, "comm.message", d2).unwrap();

    let targeted = rt
        .handle_kernel_tool(
            &tid,
            &snap,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "ci-seq".into(),
                name: "comm.inbox".into(),
                arguments: mk_args(json!({ "seqs": [e1.seq], "full": true })),
            },
            &[],
        )
        .await
        .expect("comm.inbox seqs");
    assert!(targeted.ok, "{}", targeted.output);
    let tv: Value = serde_json::from_str(&targeted.output).unwrap();
    assert_eq!(tv["total"], 1);
    assert_eq!(tv["messages"][0]["seq"], e1.seq);
    assert_eq!(tv["messages"][0]["data"]["message"].as_str().unwrap().len(), 410);

    // Subsequent plain comm.inbox() still sees BOTH unread messages because targeted query did not advance cursor
    let unread = rt
        .handle_kernel_tool(
            &tid,
            &snap,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "ci-unread".into(),
                name: "comm.inbox".into(),
                arguments: mk_args(json!({ "compact": true })),
            },
            &[],
        )
        .await
        .expect("comm.inbox unread");
    assert!(unread.ok, "{}", unread.output);
    let uv: Value = serde_json::from_str(&unread.output).unwrap();
    assert_eq!(uv["total"], 2);
    assert_eq!(uv["messages"][0]["data"]["messageTruncated"], Value::Bool(true));
}
