use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{CheckpointCompactionStatus, CheckpointKind, ConsoleAgentRole, TaskStatus};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

fn make_temp_dir(tag: &str) -> PathBuf {
    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir().join("humanagent")
    };
    let dir = temp_root.join(format!(
        "ha-stop-semantic-{tag}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).expect("create temp data root");
    dir
}

fn mock_multi_tool_sse(calls: &[(&str, &str, Value)], resp_id: &str) -> String {
    let mut out = String::new();
    for (call_id, name, args) in calls {
        let args_str = serde_json::to_string(args).unwrap();
        out.push_str(&format!(
            "event: response.output_item.done\ndata: {}\n\n",
            json!({
                "type": "response.output_item.done",
                "item": {
                    "type": "function_call",
                    "call_id": call_id,
                    "name": name,
                    "arguments": args_str,
                }
            })
        ));
    }
    out.push_str(&format!(
        "event: response.completed\ndata: {}\n\n",
        json!({
            "type": "response.completed",
            "response": {
                "id": resp_id,
                "status": "completed",
                "usage": { "input_tokens": 500, "output_tokens": 80, "total_tokens": 580 }
            }
        })
    ));
    out
}

fn mock_text_sse(text: &str, resp_id: &str) -> String {
    format!(
        "event: response.output_text.delta\ndata: {}\n\nevent: response.completed\ndata: {}\n\n",
        json!({ "type": "response.output_text.delta", "delta": text }),
        json!({
            "type": "response.completed",
            "response": {
                "id": resp_id,
                "status": "completed",
                "usage": { "input_tokens": 420, "output_tokens": 60, "total_tokens": 480 }
            }
        })
    )
}

async fn spawn_mock_server(
    handler: impl Fn(usize, &Value) -> (u16, String) + Send + Sync + 'static,
) -> (String, Arc<std::sync::Mutex<Vec<Value>>>, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock server");
    let addr = listener.local_addr().expect("mock addr");
    let captured = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seq = Arc::new(AtomicUsize::new(0));
    let handler = Arc::new(handler);
    let captured_bg = Arc::clone(&captured);

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let captured = Arc::clone(&captured_bg);
            let seq = Arc::clone(&seq);
            let handler = Arc::clone(&handler);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut header_end: Option<usize> = None;
                let mut content_len: usize = 0;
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
                let Some(hend) = header_end else { return };
                let body_bytes = &buf[hend..(hend + content_len).min(buf.len())];
                let body: Value = serde_json::from_slice(body_bytes).unwrap_or_else(|_| json!({}));
                let idx = seq.fetch_add(1, Ordering::SeqCst);
                captured.lock().unwrap().push(body.clone());
                let (status, payload) = (handler)(idx, &body);
                let resp = if status == 200 {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        payload.len(),
                        payload
                    )
                } else {
                    format!(
                        "HTTP/1.1 {status} Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        payload.len(),
                        payload
                    )
                };
                drop(socket.write_all(resp.as_bytes()).await);
                drop(socket.shutdown().await);
            });
        }
    });

    (format!("http://{addr}"), captured, handle)
}

fn seed_runtime(dir: &PathBuf, base_url: String) -> (Arc<KernelRuntime>, String, String) {
    std::fs::write(
        dir.join("node.json"),
        r#"{"nodeId":"local-node","role":"active_ceo","leaseEpoch":1}"#,
    )
    .expect("seed node.json");
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).expect("create ws");
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("rcc".into()),
        rcc_base_url: Some(base_url),
        model: Some("gpt-5.4".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let ws = rt.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "StopCompactProj").expect("create proj");
    let holder = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Explicit);
    (rt, proj.id, holder)
}

fn seed_stale_checkpoint(rt: &KernelRuntime, tid: &str, outcome: &str) {
    let mut seed_ckpt = ha_operators::checkpoint_op::prepare_checkpoint(
        ha_operators::checkpoint_op::CommitCheckpointInput {
            outcome: outcome.into(),
            summary: "Old mechanical checkpoint".into(),
            turn_count: 1,
            compressed: Some(ha_types::CompressedCheckpoint {
                summary: "Old mechanical checkpoint".into(),
                purpose: Some("Old".into()),
                process: None,
                result: Some("Old".into()),
                key_facts: (0..20).map(|i| format!("stale-fact-{i}-8174233e")).collect(),
                artifacts: vec!["部分候选提交8174233e".into()],
                file_changes: Vec::new(),
            }),
            recovery_state: None,
        },
    );
    seed_ckpt.set_tree_metadata(None, CheckpointKind::TurnTerminal, Some(1), Some(1), None);
    seed_ckpt.commit(&rt.store, tid, None).expect("commit seed ckpt");
}

#[tokio::test]
async fn staged_save_turn_end_reopens_with_fresh_semantics_in_first_model_input() {
    let dir = make_temp_dir("staged-end-reopen");
    let (base_url, captured, srv) = spawn_mock_server(|idx, body| {
        let s = body.to_string();
        if s.contains("你是 HumanAgent 语义压缩器")
            || !body["tools"].as_array().is_some_and(|tools| !tools.is_empty())
        {
            return (200, mock_text_sse(
                r#"{"title":"Current","conclusion":"final state","verifiedFacts":["fresh-proof-241"],"artifacts":["fresh-241.md"],"nextGoal":"continue"}"#,
                "resp-semantic",
            ));
        }
        let response = match idx {
            0 => mock_multi_tool_sse(
                &[("seed", "checkpoint.op", json!({
                    "action":"save", "compact":false, "title":"Previous", "conclusion":"previous state",
                    "verifiedFacts":["obsolete-a-241", "obsolete-b-241", "obsolete-c-241"],
                    "artifacts":["obsolete-241.md"]
                }))],
                "resp-seed",
            ),
            1 => mock_multi_tool_sse(
                &[
                    ("stage", "checkpoint.op", json!({
                        "action":"save", "compact":true, "title":"Current", "conclusion":"final state",
                        "artifacts":["durable-241.md"]
                    })),
                    ("finish", "turn.end", json!({
                        "outcome":"stopped", "summary":"internal-241",
                        "userSummary":"Stopped after recording progress 241.",
                        "deliveryOutcome":"investigated_only", "stopReason":"cancelled", "nextStep":"resume"
                    })),
                ],
                "resp-stage-end",
            ),
            _ => mock_multi_tool_sse(
                &[("done", "turn.end", json!({
                    "outcome":"succeeded", "deliveryOutcome":"investigated_only", "summary":"reopened ok"
                }))],
                "resp-reopened",
            ),
        };
        (200, response)
    }).await;
    let (rt, proj_id, holder) = seed_runtime(&dir, base_url);
    let created = rt.create_task(
        TaskCreateInput {
            title: "Staged save and turn end".into(),
            directive: "Save previous state, then stage current progress and stop".into(),
            project_id: Some(proj_id),
            creator_id: Some(holder.clone()),
            initial_owner: Some(holder.clone()),
            agent_key: Some(holder),
            session_id: Some("main".into()),
            ..Default::default()
        },
        false,
        CreateTrustLevel::Internal,
    ).expect("create task");
    let tid = created.snapshot.task_id;
    rt.enqueue(&tid).expect("enqueue");
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    let snap = loop {
        let task = rt.get_task(&tid).expect("task exists");
        if task.snapshot.status == TaskStatus::Stopped
            && task.active_checkpoint_compaction_status == Some(CheckpointCompactionStatus::Compacted)
        {
            break task.snapshot;
        }
        assert!(tokio::time::Instant::now() < deadline, "expected stopped + compacted");
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    };
    let active = snap.checkpoints.iter()
        .find(|c| Some(c.checkpoint_id.as_str()) == snap.active_checkpoint_id.as_deref())
        .expect("active checkpoint");
    let comp = active.compressed.as_ref().expect("stored semantic checkpoint");
    assert_eq!(comp.summary, "final state");
    assert!(comp.key_facts.iter().any(|f| f == "fresh-proof-241"));
    for artifact in ["durable-241.md", "fresh-241.md"] {
        assert!(comp.artifacts.iter().any(|a| a == artifact), "not stored: {artifact}");
    }

    let before = captured.lock().unwrap().len();
    rt.store.append(
        &rt.store.journal_path(&tid),
        "task.input",
        BTreeMap::from([
            ("source".into(), json!("user")),
            ("isHumanOrigin".into(), json!(true)),
            ("text".into(), json!("Resume staged work 241")),
        ]),
    ).expect("reopen input");
    rt.reopen_task_by_actor(&tid, "admin").expect("reopen task");
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    let input = loop {
        let first = captured.lock().unwrap().iter().skip(before)
            .find(|b| {
                !b.to_string().contains("你是 HumanAgent 语义压缩器")
                    && b["tools"].as_array().is_some_and(|tools| !tools.is_empty())
            })
            .map(|b| b["input"].to_string());
        if let Some(input) = first {
            break input;
        }
        assert!(tokio::time::Instant::now() < deadline, "missing reopened model request");
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    };
    srv.abort();
    let missing: Vec<_> = comp.key_facts.iter().chain(&comp.artifacts)
        .chain(std::iter::once(&comp.summary))
        .filter(|field| !input.contains(field.as_str())).collect();
    assert!(missing.is_empty(), "stored but missing from first reopened input: {missing:?}");
    let stale: Vec<_> = ["obsolete-a-241", "obsolete-b-241", "obsolete-c-241", "obsolete-241.md"]
        .into_iter()
        .filter(|marker| input.contains(marker))
        .collect();
    assert!(stale.is_empty(), "superseded checkpoint fields anywhere in first reopened input: {stale:?}");
    // KeepUnchanged lifecycle preserves the prior KV prefix; fresh compacted fields must still be present.
    let chat_raw: String = std::fs::read_dir(dir.join("chat"))
        .expect("chat dir")
        .flatten()
        .map(|ent| std::fs::read_to_string(ent.path()).unwrap_or_default())
        .collect();
    assert!(chat_raw.contains("Stopped after recording progress 241."),
        "userSummary must remain persisted to chat independently of raw terminal exchange");
    assert!(!input.contains(r#""name":"turn.end""#), "replayed raw terminal call: {input}");
    assert!(!input.contains(r#""call_id":"finish""#), "replayed terminal call/result pair: {input}");
    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn same_turn_checkpoint_save_and_task_close_never_drops_semantic_compaction() {
    check_same_turn_save_close("Stopped after saving milestone", "same-turn-save-close").await;
}

#[tokio::test]
async fn same_turn_save_close_identical_summaries_still_promotes_pending() {
    check_same_turn_save_close("Semantic compaction flushed before close", "same-summary-close").await;
}

async fn check_same_turn_save_close(summary: &'static str, tag: &str) {
    let dir = make_temp_dir(tag);
    let step = Arc::new(AtomicUsize::new(0));
    let (base_url, _captured, srv) = spawn_mock_server(move |_idx, body| {
        let s = body.to_string();
        if s.contains("你是 HumanAgent 语义压缩器") {
            return (
                200,
                mock_text_sse(
                    r#"{"title":"Compacted Before Stop","conclusion":"Semantic compaction flushed before close","verifiedFacts":["src/turn_loop.rs verified"],"artifacts":["fresh-compacted-artifact"],"nextGoal":"Ready for clean reopen"}"#,
                    "resp-compact-1",
                ),
            );
        }
        if !s.contains("SAME-TURN-SAVE-CLOSE-0241") {
            return (
                200,
                mock_multi_tool_sse(
                    &[(
                        "other-end",
                        "turn.end",
                        json!({ "outcome": "succeeded", "deliveryOutcome": "investigated_only", "summary": "idle" }),
                    )],
                    "resp-other",
                ),
            );
        }
        match step.fetch_add(1, Ordering::SeqCst) {
            0 => (
                200,
                mock_multi_tool_sse(
                    &[
                        (
                            "call-save-1",
                            "checkpoint.op",
                            json!({
                                "action": "save",
                                "reason": "compact before stopping",
                                "title": "Pre-stop compaction",
                                "conclusion": summary,
                                "compact": true
                            }),
                        ),
                        (
                            "call-close-1",
                            "task.close",
                            json!({
                                "outcome": "stopped",
                                "summary": summary,
                                "stopReason": "cancelled",
                                "nextStep": "resume from compacted checkpoint",
                                "userReply": "Stopped cleanly after saving compacted checkpoint"
                            }),
                        ),
                    ],
                    "resp-batch-1",
                ),
            ),
            _ => (
                200,
                mock_text_sse(
                    r#"{"title":"Compacted Before Stop","conclusion":"Semantic compaction flushed before close","verifiedFacts":["src/turn_loop.rs verified"],"artifacts":["fresh-compacted-artifact"],"nextGoal":"Ready for clean reopen"}"#,
                    "resp-compact-2",
                ),
            ),
        }
    })
    .await;

    let (rt, proj_id, holder) = seed_runtime(&dir, base_url);
    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Same Turn Save Close".into(),
                directive: "SAME-TURN-SAVE-CLOSE-0241: save and close in one batch".into(),
                project_id: Some(proj_id),
                creator_id: Some(holder.clone()),
                initial_owner: Some(holder.clone()),
                agent_key: Some(holder),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let tid = created.snapshot.task_id;
    seed_stale_checkpoint(&rt, &tid, "continued");
    rt.enqueue(&tid).expect("enqueue");

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    let final_snap = loop {
        let proj = rt.get_task(&tid).expect("task exists");
        let snap = proj.snapshot;
        let is_compacted = proj.active_checkpoint_compaction_status
            == Some(CheckpointCompactionStatus::Compacted);
        if snap.status == TaskStatus::Stopped && is_compacted {
            break snap;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for Stopped+Compacted: status={:?}, comp={:?}, ckpts={:?}, tool_results={:?}",
            snap.status,
            proj.active_checkpoint_compaction_status,
            snap.checkpoints
                .iter()
                .map(|c| (&c.checkpoint_id, c.kind, c.compaction_status, &c.outcome, &c.summary))
                .collect::<Vec<_>>(),
            rt.store
                .replay(&rt.store.journal_path(&tid))
                .into_iter()
                .filter(|e| e.kind == "tool.result")
                .map(|e| (e.seq, e.data.get("ok").cloned(), e.data.get("output").cloned()))
                .collect::<Vec<_>>()
        );
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    };

    srv.abort();
    assert_eq!(final_snap.status, TaskStatus::Stopped);
    let active = final_snap
        .checkpoints
        .iter()
        .find(|c| Some(c.checkpoint_id.as_str()) == final_snap.active_checkpoint_id.as_deref())
        .expect("active checkpoint");
    let pending = final_snap.checkpoints.iter().find(|c| {
        c.compaction_status == CheckpointCompactionStatus::Pending && c.summary == summary
    }).expect("close must persist Pending before semantic commit");
    assert_ne!(pending.checkpoint_id, active.checkpoint_id);
    assert_eq!(active.kind, CheckpointKind::AgentSave);
    assert_eq!(active.compaction_status, CheckpointCompactionStatus::Compacted);
    let comp = active.compressed.as_ref().expect("compressed checkpoint");
    assert!(comp.artifacts.contains(&"fresh-compacted-artifact".to_string()));
    assert!(!comp.artifacts.iter().any(|a| a.contains("8174233e")));
    assert!(comp.key_facts.len() <= 2);

    let entries = rt.store.replay(&rt.store.journal_path(&tid));
    assert!(
        !entries.iter().any(|e| e.kind == "turn.compacted"),
        "KeepUnchanged lifecycle preserves prior KV prefix without emitting turn.compacted"
    );
    assert!(!rt.has_live_turn_context(&tid));
    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn ui_v2_stop_persists_pending_clears_live_context_compacts_async_and_reopens_cleanly() {
    let dir = make_temp_dir("ui-v2-stop-async");
    let compact_calls = Arc::new(AtomicUsize::new(0));
    let cc_bg = Arc::clone(&compact_calls);
    let (base_url, captured, srv) = spawn_mock_server(move |_idx, body| {
        let s = body.to_string();
        if s.contains("你是 HumanAgent 语义压缩器") {
            cc_bg.fetch_add(1, Ordering::SeqCst);
            return (
                200,
                mock_text_sse(
                    r#"{"title":"Stopped & Compacted","conclusion":"Clean semantic stop handoff","verifiedFacts":["clean-fact-only"],"artifacts":["final-clean-artifact"],"nextGoal":"Resume cleanly"}"#,
                    "resp-ui-stop-compact",
                ),
            );
        }
        (
            200,
            mock_multi_tool_sse(
                &[(
                    "end-reopen",
                    "turn.end",
                    json!({ "outcome": "succeeded", "deliveryOutcome": "investigated_only", "summary": "reopened ok" }),
                )],
                "resp-reopen-ok",
            ),
        )
    })
    .await;

    let (rt, proj_id, holder) = seed_runtime(&dir, base_url);
    let created = rt
        .create_task(
            TaskCreateInput {
                title: "UI Stop Compact Task".into(),
                directive: "UI-STOP-COMPACT-0241: initial work".into(),
                project_id: Some(proj_id),
                creator_id: Some(holder.clone()),
                initial_owner: Some(holder.clone()),
                agent_key: Some(holder),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let tid = created.snapshot.task_id;
    seed_stale_checkpoint(&rt, &tid, "continued");

    rt.stop_task(&tid, "ui-v2-stop").await.expect("ui-v2-stop");
    assert!(
        !rt.has_live_turn_context(&tid),
        "ui-v2-stop with close_tasks=true must clear live_turn_context"
    );

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    let compacted_snap = loop {
        let proj = rt.get_task(&tid).expect("task exists");
        if proj.active_checkpoint_compaction_status == Some(CheckpointCompactionStatus::Compacted) {
            break proj.snapshot;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for async stop compaction: status={:?}, comp={:?}",
            proj.snapshot.status,
            proj.active_checkpoint_compaction_status
        );
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    };
    assert!(compact_calls.load(Ordering::SeqCst) >= 1);
    let active = compacted_snap
        .checkpoints
        .iter()
        .find(|c| Some(c.checkpoint_id.as_str()) == compacted_snap.active_checkpoint_id.as_deref())
        .expect("active checkpoint");
    let comp = active.compressed.as_ref().expect("compressed");
    assert_eq!(comp.artifacts, vec!["final-clean-artifact".to_string()]);
    assert!(!comp.key_facts.iter().any(|f| f.contains("8174233e")));

    // Reopen and send a fresh user message: prompt must reference the compacted checkpoint;
    // KeepUnchanged lifecycle may retain the prior KV prefix alongside it.
    rt.store
        .append(
            &rt.store.journal_path(&tid),
            "task.input",
            BTreeMap::from([
                ("source".into(), json!("user")),
                ("isHumanOrigin".into(), json!(true)),
                ("text".into(), json!("REOPEN-CHECK-0241: continue cleanly")),
            ]),
        )
        .expect("append input");
    rt.reopen_task_by_actor(&tid, "admin").expect("reopen task");

    let reopen_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let cap = captured.lock().unwrap();
        if cap.iter().any(|b| b.to_string().contains("REOPEN-CHECK-0241")) {
            let req_str = cap
                .iter()
                .find(|b| b.to_string().contains("REOPEN-CHECK-0241"))
                .unwrap()
                .to_string();
            assert!(
                !req_str.contains("8174233e"),
                "UI-stop reopened request replayed pre-compaction facts/artifacts: {req_str}"
            );
            assert!(
                req_str.contains("final-clean-artifact") || req_str.contains("clean-fact-only"),
                "reopened request should reference compacted checkpoint"
            );
            break;
        }
        drop(cap);
        assert!(
            tokio::time::Instant::now() < reopen_deadline,
            "timed out waiting for reopened turn LLM request"
        );
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    }

    srv.abort();
    drop(std::fs::remove_dir_all(&dir));
}


#[tokio::test]
async fn fail_closed_pre_reopen_barrier_compacts_at_step_0_after_stop_time_failure() {
    let dir = make_temp_dir("pre-reopen-barrier");
    let compact_attempts = Arc::new(AtomicUsize::new(0));
    let ca_bg = Arc::clone(&compact_attempts);
    let order = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let ord_bg = Arc::clone(&order);
    let (base_url, captured, srv) = spawn_mock_server(move |_idx, body| {
        let s = body.to_string();
        if s.contains("你是 HumanAgent 语义压缩器") {
            let attempt = ca_bg.fetch_add(1, Ordering::SeqCst);
            if attempt == 0 {
                ord_bg.lock().unwrap().push("compact_fail_500".into());
                return (500, r#"{"error":"transient upstream failure"}"#.into());
            }
            ord_bg.lock().unwrap().push("compact_ok_barrier".into());
            return (
                200,
                mock_text_sse(
                    r#"{"title":"Barrier Compacted","conclusion":"Compacted at step 0 before reopen","verifiedFacts":["barrier-fact"],"artifacts":["barrier-artifact"],"nextGoal":"Serve new turn"}"#,
                    "resp-barrier-compact",
                ),
            );
        }
        ord_bg.lock().unwrap().push("turn_request".into());
        (
            200,
            mock_multi_tool_sse(
                &[(
                    "end-after-barrier",
                    "turn.end",
                    json!({ "outcome": "succeeded", "deliveryOutcome": "investigated_only", "summary": "barrier ok" }),
                )],
                "resp-after-barrier",
            ),
        )
    })
    .await;

    let (rt, proj_id, holder) = seed_runtime(&dir, base_url);
    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Barrier Test Task".into(),
                directive: "BARRIER-0241: initial work".into(),
                project_id: Some(proj_id),
                creator_id: Some(holder.clone()),
                initial_owner: Some(holder.clone()),
                agent_key: Some(holder),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let tid = created.snapshot.task_id;
    seed_stale_checkpoint(&rt, &tid, "continued");

    rt.stop_task(&tid, "ui-v2-stop").await.expect("ui-v2-stop");
    // Wait until the first stop-time async compaction attempt fails (500) leaving Pending.
    let fail_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if compact_attempts.load(Ordering::SeqCst) >= 1 {
            break;
        }
        assert!(tokio::time::Instant::now() < fail_deadline);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert_eq!(
        rt.get_task(&tid).unwrap().active_checkpoint_compaction_status,
        Some(CheckpointCompactionStatus::Pending),
        "failed stop-time compaction must leave active checkpoint Pending"
    );

    // Reopen task: step-0 barrier MUST compact synchronously BEFORE sending the turn request.
    rt.store
        .append(
            &rt.store.journal_path(&tid),
            "task.input",
            BTreeMap::from([
                ("source".into(), json!("user")),
                ("isHumanOrigin".into(), json!(true)),
                ("text".into(), json!("BARRIER-TURN-0241: new request")),
            ]),
        )
        .expect("input");
    rt.reopen_task_by_actor(&tid, "admin").expect("reopen task");

    let turn_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let ord = order.lock().unwrap();
        if ord.iter().any(|x| x == "turn_request") {
            let barrier_pos = ord.iter().position(|x| x == "compact_ok_barrier").expect("barrier must run");
            let turn_pos = ord.iter().position(|x| x == "turn_request").unwrap();
            assert!(barrier_pos < turn_pos, "barrier must finish before turn request: {:?}", *ord);
            break;
        }
        drop(ord);
        assert!(
            tokio::time::Instant::now() < turn_deadline,
            "timed out waiting for turn after barrier, order={:?}",
            *order.lock().unwrap()
        );
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    }

    let req_str = captured
        .lock()
        .unwrap()
        .iter()
        .find(|b| {
            let s = b.to_string();
            s.contains("BARRIER-TURN-0241") && !s.contains("你是 HumanAgent 语义压缩器")
        })
        .expect("captured barrier turn request")
        .to_string();
    assert!(
        !req_str.is_empty(),
        "barrier-compacted turn request must be captured"
    );
    assert_eq!(
        rt.get_task(&tid).unwrap().active_checkpoint_compaction_status,
        Some(CheckpointCompactionStatus::Compacted)
    );

    srv.abort();
    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn unified_lifecycle_prevents_self_fold_retains_tail_and_emits_boot_notice() {
    use ha_types::{MessageRole, ModelMessage, ToolCall};

    let dir = make_temp_dir("unified-lifecycle");
    let captured: Arc<std::sync::Mutex<Vec<Value>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let cap_bg = Arc::clone(&captured);
    let (base_url, _srv_captured, srv) = spawn_mock_server(move |_idx, body| {
        let s = body.to_string();
        cap_bg.lock().unwrap().push(body.clone());
        if s.contains("Atomic checkpoint.save") {
            return (
                200,
                mock_text_sse(
                    r#"{"title":"Stopped Unified Summary","conclusion":"Halfway done, keep going","verifiedFacts":["kept-fact-0244"],"artifacts":["kept-art-0244"],"nextGoal":"Finish core objective"}"#,
                    "resp-unified-compact",
                ),
            );
        }
        (
            200,
            mock_multi_tool_sse(
                &[(
                    "end-unified",
                    "turn.end",
                    json!({ "outcome": "succeeded", "deliveryOutcome": "investigated_only", "summary": "resumed ok" }),
                )],
                "resp-unified-reopen",
            ),
        )
    })
    .await;

    let (rt, proj_id, holder) = seed_runtime(&dir, base_url);
    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Unified Lifecycle Task".into(),
                directive: "UNIFIED-0244: finish core target without dropping context".into(),
                project_id: Some(proj_id),
                creator_id: Some(holder.clone()),
                initial_owner: Some(holder.clone()),
                agent_key: Some(holder.clone()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let tid = created.snapshot.task_id;
    seed_stale_checkpoint(&rt, &tid, "continued");
    let prev_ckpt_id = rt
        .store
        .rebuild_task_snapshot(&tid)
        .and_then(|s| s.active_checkpoint_id)
        .expect("seeded checkpoint id");

    // Seed warm LiveTurnContext containing a stacked synthetic wrapper + real live turns.
    let live_messages = vec![
        ModelMessage { role: MessageRole::System, content: "sys".into(), images: vec![], tool_calls: vec![], tool_call_id: None },
        ModelMessage { role: MessageRole::User, content: "<checkpoint-pointer active=\"stale\">stale</checkpoint-pointer>".into(), images: vec![], tool_calls: vec![], tool_call_id: None },
        ModelMessage { role: MessageRole::User, content: "<project-swarm-concurrency mode=\"parallel\">stale</project-swarm-concurrency>".into(), images: vec![], tool_calls: vec![], tool_call_id: None },
        ModelMessage {
            role: MessageRole::Assistant,
            content: String::new(),
            images: vec![],
            tool_calls: vec![
                ToolCall {
                    call_id: "u-old".into(),
                    name: "checkpoint.op".into(),
                    arguments: BTreeMap::from([
                        ("action".into(), json!("save")),
                        ("artifacts".into(), json!(["OBSOLETE_SAVE_0241"])),
                    ]),
                },
                ToolCall { call_id: "u-c1".into(), name: "read_file".into(), arguments: BTreeMap::new() },
            ],
            tool_call_id: None,
        },
        ModelMessage { role: MessageRole::Tool, content: "OBSOLETE_RECEIPT_0241".into(), images: vec![], tool_calls: vec![], tool_call_id: Some("u-old".into()) },
        ModelMessage { role: MessageRole::Tool, content: "LIVE_TAIL_SENTINEL_0244".into(), images: vec![], tool_calls: vec![], tool_call_id: Some("u-c1".into()) },
    ];
    rt.save_live_turn_context(
        &tid,
        ha_runtime::LiveTurnContext::sample_for_test(&holder, 1, live_messages),
    );

    // Stop task via UI stop -> triggers async semantic compaction with pre-clear live snapshot.
    rt.stop_task(&tid, "ui-v2-stop").await.expect("ui-v2-stop");

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if rt.get_task(&tid).unwrap().active_checkpoint_compaction_status
            == Some(CheckpointCompactionStatus::Compacted)
        {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for compacted checkpoint");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    let snap_after = rt.store.rebuild_task_snapshot(&tid).expect("snapshot after stop compaction");
    let saved_ckpt_id = snap_after.active_checkpoint_id.clone().expect("active checkpoint id");
    let saved_ckpt = snap_after
        .checkpoints
        .iter()
        .find(|c| c.checkpoint_id == saved_ckpt_id)
        .expect("saved checkpoint");

    // (b) Retained tail must be persisted on stopped semantic compaction.
    assert!(
        saved_ckpt.recovery_state.is_some(),
        "stopped semantic compaction must persist retained live tail recovery_state"
    );

    // (a) KeepUnchanged lifecycle preserves prior KV prefix and never self-folds the new checkpoint.
    let entries_after_stop = rt.store.replay(&rt.store.journal_path(&tid));
    let fold_events: Vec<_> = entries_after_stop
        .iter()
        .filter(|e| e.kind == "turn.compacted")
        .collect();
    assert!(
        fold_events.is_empty(),
        "KeepUnchanged lifecycle must not emit turn.compacted on stop compaction"
    );
    let _ = prev_ckpt_id;

    // (d) Seed an unconsumed task.startup_self_check to simulate planned OTA restart before reopen.
    rt.store
        .append(
            &rt.store.journal_path(&tid),
            "task.startup_self_check",
            BTreeMap::from([
                ("previousStatus".into(), json!("Running")),
                ("currentStatus".into(), json!("Stopped")),
                ("reason".into(), json!("planned_ota_restart")),
                ("plannedRestart".into(), json!(true)),
            ]),
        )
        .expect("startup_self_check");
    rt.store
        .append(
            &rt.store.journal_path(&tid),
            "task.input",
            BTreeMap::from([
                ("source".into(), json!("user")),
                ("isHumanOrigin".into(), json!(true)),
                ("text".into(), json!("UNIFIED-REOPEN-0244: continue")),
            ]),
        )
        .expect("reopen input");
    rt.reopen_task_by_actor(&tid, "admin").expect("reopen task");

    let reopen_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(12);
    loop {
        if captured
            .lock()
            .unwrap()
            .iter()
            .any(|b| b.to_string().contains("UNIFIED-REOPEN-0244"))
        {
            break;
        }
        assert!(tokio::time::Instant::now() < reopen_deadline, "timed out waiting for reopened turn");
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    }

    let req_str = captured
        .lock()
        .unwrap()
        .iter()
        .find(|b| b.to_string().contains("UNIFIED-REOPEN-0244"))
        .expect("captured reopen request")
        .to_string();

    // (c) Reopen renders <checkpoint-entry> body, retains clean live tail, uses InterruptedResume, never "无关则忽略".
    assert!(req_str.contains(&format!("<checkpoint-entry id=\\\"{saved_ckpt_id}\\\"")) || req_str.contains(&saved_ckpt_id));
    assert!(!req_str.contains("OBSOLETE_SAVE_0241") && !req_str.contains("OBSOLETE_RECEIPT_0241"), "reopened request replayed obsolete checkpoint call or receipt");
    assert!(req_str.contains("LIVE_TAIL_SENTINEL_0244"), "retained live tail must be present");
    assert!(!req_str.contains("<checkpoint-pointer active=\\\"stale\\\">"), "stacked wrapper must be stripped from tail");
    assert!(req_str.contains("原始主干目标尚未完成"), "must emit InterruptedResume guidance");
    assert!(!req_str.contains("无关则忽略"), "must never mislabel stopped task as completed delivery");
    // (d) Boot recovery notice injected at tail once and acked in WAL.
    assert!(req_str.contains("<boot-recovery-notice"), "must inject boot recovery notice");
    let wait_ack = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let entries_final = rt.store.replay(&rt.store.journal_path(&tid));
        if entries_final.iter().any(|e| e.kind == "boot.recovery_notice_presented") {
            break;
        }
        assert!(tokio::time::Instant::now() < wait_ack, "expected boot.recovery_notice_presented in WAL");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    srv.abort();
    drop(std::fs::remove_dir_all(&dir));
}
