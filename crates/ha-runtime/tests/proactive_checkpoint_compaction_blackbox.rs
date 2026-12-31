use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime, PendingContextReset};
use ha_types::{ConsoleAgentRole, MessageRole, ModelMessage, ToolCall};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

fn make_temp_runtime(tag: &str) -> (Arc<KernelRuntime>, PathBuf) {
    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir().join("humanagent")
    };
    let dir = temp_root.join(format!(
        "ha-proactive-ckpt-{tag}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).expect("create temp data root");
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    (KernelRuntime::new(cfg, false), dir)
}

fn runtime_at_dir(dir: PathBuf) -> Arc<KernelRuntime> {
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    KernelRuntime::new(cfg, false)
}

fn assistant_step(call_id: &str, tool: &str, text: &str) -> (ModelMessage, ModelMessage) {
    (
        ModelMessage {
            role: MessageRole::Assistant,
            content: text.to_string(),
            images: Vec::new(),
            tool_calls: vec![ToolCall {
                call_id: call_id.to_string(),
                name: tool.to_string(),
                arguments: BTreeMap::new(),
            }],
            tool_call_id: None,
        },
        ModelMessage {
            role: MessageRole::Tool,
            content: format!("output for {call_id}"),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: Some(call_id.to_string()),
        },
    )
}

#[tokio::test]
async fn checkpoint_save_retains_recent_steps_and_project_goal_across_reset_and_restart() {
    let (rt, dir) = make_temp_runtime("retain");
    let holder = "proj-ckpt:implicit";
    let base_directive = "Implement dual-track proactive checkpoint compaction for the runtime.";
    let followup_goal = "Remember to keep existing rollback semantics zero-tail.";
    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Proactive compaction task".into(),
                directive: base_directive.into(),
                project_id: Some("proj-ckpt".into()),
                creator_id: Some(holder.into()),
                initial_owner: Some(holder.into()),
                agent_key: Some(holder.into()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let tid = created.snapshot.task_id;
    let jp = rt.store.journal_path(&tid);

    // Append a human-origin follow-up goal earlier in the turn so it falls outside the last 3 steps.
    rt.store
        .append(
            &jp,
            "task.input",
            BTreeMap::from([
                ("source".into(), json!("user")),
                ("isHumanOrigin".into(), json!(true)),
                ("text".into(), json!(followup_goal)),
            ]),
        )
        .expect("append human task.input");

    // Append a goal patch that lives in Layer::Directive.
    rt.store
        .append(
            &jp,
            "task.goal_amended",
            BTreeMap::from([
                ("patchSeq".into(), json!(1)),
                ("text".into(), json!("Also verify crash recovery reloads tail.")),
            ]),
        )
        .expect("append goal patch");

    let mut live_messages = vec![ModelMessage {
        role: MessageRole::User,
        content: followup_goal.to_string(),
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
    }];
    for idx in 1..=12 {
        let (a, t) = assistant_step(
            &format!("call-{idx}"),
            "read_file",
            &format!("step-{idx}-assistant"),
        );
        live_messages.push(a);
        live_messages.push(t);
    }

    let snap = rt.store.rebuild_task_snapshot(&tid).expect("rebuild snap");
    let save_call = ToolCall {
        call_id: "call-save".into(),
        name: "checkpoint.op".into(),
        arguments: [
            ("action".into(), json!("save")),
            ("title".into(), json!("Investigation complete")),
            ("conclusion".into(), json!("Found all 3 wiring points")),
            ("verifiedFacts".into(), json!(["tool_exec.rs footer verified"])),
            ("nextGoal".into(), json!("Apply patch and run tests")),
        ]
        .into_iter()
        .collect(),
    };
    let save_res = rt
        .handle_kernel_tool_with_save_tail(
            &tid,
            &snap,
            holder,
            &save_call,
            &[],
            Some(live_messages),
        )
        .await
        .expect("checkpoint.op must resolve");
    assert!(save_res.ok, "checkpoint.save failed: {}", save_res.output);
    let save_payload: Value = serde_json::from_str(&save_res.output).expect("valid json");
    assert_eq!(save_payload["saved"], true);
    assert_eq!(save_payload["retainedSteps"], 10);
    assert_eq!(save_payload["goalAnchorPreserved"], true);
    let saved_ckpt_id = save_payload["checkpointId"]
        .as_str()
        .expect("checkpointId")
        .to_string();

    // 1. In-turn rebuild after checkpoint.save preserves directive, handoff, goal anchor, and last 3 steps.
    let reset = PendingContextReset {
        reason: "checkpoint.save",
        target_checkpoint_id: saved_ckpt_id.clone(),
        reminder_message: None,
    };
    let (rebuilt_msgs, layout) = rt
        .rebuild_context_after_checkpoint_branch_for_plugin(
            &tid,
            &holder.to_string(),
            ConsoleAgentRole::Implicit,
            &[],
            &reset,
        )
        .expect("rebuild after checkpoint.save");
    assert_eq!(layout.retained_steps, 10);
    let joined = rebuilt_msgs
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n---\n");
    assert!(joined.contains(base_directive), "directive missing: {joined}");
    assert!(
        joined.contains("Also verify crash recovery reloads tail."),
        "goal patch missing: {joined}"
    );
    assert!(
        joined.contains("Found all 3 wiring points"),
        "handoff conclusion missing: {joined}"
    );
    assert!(
        joined.contains("<active-goal-anchor>") && joined.contains(followup_goal),
        "latest user goal anchor missing: {joined}"
    );
    let expected_call_ids: Vec<String> = (3..=12).map(|i| format!("call-{i}")).collect();
    let retained_call_ids: Vec<String> = rebuilt_msgs
        .iter()
        .filter(|m| m.role == MessageRole::Assistant)
        .flat_map(|m| m.tool_calls.iter().map(|tc| tc.call_id.clone()))
        .collect();
    assert_eq!(retained_call_ids, expected_call_ids);

    // 2. Fresh KernelRuntime simulating restart/OTA reloads the exact same goal + last 10 steps.
    let restarted = runtime_at_dir(dir.clone());
    let (restarted_msgs, restarted_layout) = restarted
        .rebuild_context_after_checkpoint_branch_for_plugin(
            &tid,
            &holder.to_string(),
            ConsoleAgentRole::Implicit,
            &[],
            &reset,
        )
        .expect("assemble after restart");
    assert_eq!(restarted_layout.retained_steps, 10);
    let restarted_call_ids: Vec<String> = restarted_msgs
        .iter()
        .filter(|m| m.role == MessageRole::Assistant)
        .flat_map(|m| m.tool_calls.iter().map(|tc| tc.call_id.clone()))
        .collect();
    assert_eq!(restarted_call_ids, expected_call_ids);
    assert!(restarted_msgs.iter().any(|m| m.content.contains(followup_goal)));

    // 3. Branch rollback (checkpoint.load) onto an earlier active checkpoint keeps 0 abandoned steps.
    let base_ckpt_call = ToolCall {
        call_id: "call-save-2".into(),
        name: "checkpoint.op".into(),
        arguments: [
            ("action".into(), json!("save")),
            ("title".into(), json!("Wrong branch")),
            ("conclusion".into(), json!("Dead end attempt")),
        ]
        .into_iter()
        .collect(),
    };
    let snap2 = rt.store.rebuild_task_snapshot(&tid).expect("snap2");
    let (bad_a, bad_t) = assistant_step("bad-1", "read_file", "abandoned step");
    let res2 = rt
        .handle_kernel_tool_with_save_tail(
            &tid,
            &snap2,
            holder,
            &base_ckpt_call,
            &[],
            Some(vec![bad_a, bad_t]),
        )
        .await
        .expect("second save");
    assert!(res2.ok);

    let snap3 = rt.store.rebuild_task_snapshot(&tid).expect("snap3");
    let load_call = ToolCall {
        call_id: "call-load".into(),
        name: "checkpoint.op".into(),
        arguments: [
            ("action".into(), json!("load")),
            ("checkpointId".into(), json!(saved_ckpt_id)),
            ("reason".into(), json!("Wrong path")),
            ("lessonLearned".into(), json!("Do not go down dead end")),
        ]
        .into_iter()
        .collect(),
    };
    let load_res = rt
        .handle_kernel_tool(&tid, &snap3, holder, &load_call, &[])
        .await
        .expect("load call");
    assert!(load_res.ok, "checkpoint.load failed: {}", load_res.output);
    let load_reset = PendingContextReset {
        reason: "checkpoint.load",
        target_checkpoint_id: saved_ckpt_id,
        reminder_message: Some("rolled back".into()),
    };
    let (rolled_msgs, _) = rt
        .rebuild_context_after_checkpoint_branch_for_plugin(
            &tid,
            &holder.to_string(),
            ConsoleAgentRole::Implicit,
            &[],
            &load_reset,
        )
        .expect("rebuild after rollback");
    assert!(
        !rolled_msgs
            .iter()
            .any(|m| m.tool_calls.iter().any(|tc| tc.call_id == "bad-1")),
        "abandoned branch tool call must NOT leak after rollback"
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn checkpoint_save_below_watermark_is_archive_only_unless_compact_or_high_water() {
    let (rt, dir) = make_temp_runtime("archive-only");
    let holder = "proj-ckpt:implicit";
    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Archive-only save".into(),
                directive: "Save milestone without dropping KV cache below 45%.".into(),
                project_id: Some("proj-ckpt".into()),
                creator_id: Some(holder.into()),
                initial_owner: Some(holder.into()),
                agent_key: Some(holder.into()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let tid = created.snapshot.task_id;
    let live_ctx = ha_runtime::LiveTurnContext::sample_for_test(
        holder,
        0,
        vec![ModelMessage {
            role: MessageRole::User,
            content: "warm context".into(),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }],
    );
    rt.save_live_turn_context(&tid, live_ctx.clone());
    rt.set_latest_task_usage_input_tokens_for_test(&tid, holder, 32_000);

    // 1. Default save (compact omitted) below 45% -> resets live context (milestone-driven compact default).
    let snap1 = rt.store.rebuild_task_snapshot(&tid).expect("snap1");
    let save_default = ToolCall {
        call_id: "call-save-default".into(),
        name: "checkpoint.op".into(),
        arguments: [
            ("action".into(), json!("save")),
            ("title".into(), json!("Milestone compact default")),
            ("conclusion".into(), json!("Default save compacts live context independently of watermark")),
        ]
        .into_iter()
        .collect(),
    };
    let res1 = rt
        .handle_kernel_tool_with_save_tail(&tid, &snap1, holder, &save_default, &[], Some(vec![]))
        .await
        .expect("save default");
    assert!(res1.ok, "save failed: {}", res1.output);
    let payload1: Value = serde_json::from_str(&res1.output).expect("json");
    assert_eq!(payload1["saved"], true);
    assert_eq!(
        payload1["liveContextResetScheduled"], true,
        "default save without compact=false must reset live context"
    );
    assert!(!rt.has_live_turn_context(&tid));
    assert!(rt.take_pending_context_reset_for_plugin(&tid).is_some());

    // 2. Explicit compact=false below 45% -> archive-only (keeps live context warm).
    rt.save_live_turn_context(&tid, live_ctx.clone());
    let snap2 = rt.store.rebuild_task_snapshot(&tid).expect("snap2");
    let save_archive = ToolCall {
        call_id: "call-save-archive".into(),
        name: "checkpoint.op".into(),
        arguments: [
            ("action".into(), json!("save")),
            ("compact".into(), json!(false)),
            ("title".into(), json!("Explicit archive-only")),
            ("conclusion".into(), json!("Archived without resetting live context")),
        ]
        .into_iter()
        .collect(),
    };
    let res2 = rt
        .handle_kernel_tool_with_save_tail(&tid, &snap2, holder, &save_archive, &[], Some(vec![]))
        .await
        .expect("save archive");
    assert!(res2.ok, "save archive failed: {}", res2.output);
    let payload2: Value = serde_json::from_str(&res2.output).expect("json");
    assert_eq!(payload2["liveContextResetScheduled"], false);
    assert!(rt.has_live_turn_context(&tid));
    assert!(rt.take_pending_context_reset_for_plugin(&tid).is_none());

    // 3. Above 45% without compact=false -> resets live context automatically.
    rt.save_live_turn_context(&tid, live_ctx);
    let high_tokens = ((rt.config.context_window_tokens * 45) / 100) as u64 + 1_000;
    rt.set_latest_task_usage_input_tokens_for_test(&tid, holder, high_tokens);
    let snap3 = rt.store.rebuild_task_snapshot(&tid).expect("snap3");
    let save_high = ToolCall {
        call_id: "call-save-high".into(),
        name: "checkpoint.op".into(),
        arguments: [
            ("action".into(), json!("save")),
            ("title".into(), json!("High-water save")),
            ("conclusion".into(), json!("High watermark triggers context reset")),
        ]
        .into_iter()
        .collect(),
    };
    let res3 = rt
        .handle_kernel_tool_with_save_tail(&tid, &snap3, holder, &save_high, &[], Some(vec![]))
        .await
        .expect("save high");
    assert!(res3.ok, "save high failed: {}", res3.output);
    let payload3: Value = serde_json::from_str(&res3.output).expect("json");
    assert_eq!(payload3["liveContextResetScheduled"], true);
    assert!(!rt.has_live_turn_context(&tid));

    drop(std::fs::remove_dir_all(&dir));
}

fn mock_responses_tool_sse(call_id: &str, name: &str, args: Value, resp_id: &str) -> String {
    let args_str = serde_json::to_string(&args).unwrap();
    format!(
        "event: response.output_item.done\ndata: {}\n\nevent: response.completed\ndata: {}\n\n",
        json!({
            "type": "response.output_item.done",
            "item": {
                "type": "function_call",
                "call_id": call_id,
                "name": name,
                "arguments": args_str,
            }
        }),
        json!({
            "type": "response.completed",
            "response": {
                "id": resp_id,
                "status": "completed",
                "usage": { "input_tokens": 500, "output_tokens": 50, "total_tokens": 550 }
            }
        })
    )
}

fn mock_responses_text_sse(text: &str, resp_id: &str) -> String {
    format!(
        "event: response.output_text.delta\ndata: {}\n\nevent: response.completed\ndata: {}\n\n",
        json!({ "type": "response.output_text.delta", "delta": text }),
        json!({
            "type": "response.completed",
            "response": {
                "id": resp_id,
                "status": "completed",
                "usage": { "input_tokens": 500, "output_tokens": 80, "total_tokens": 580 }
            }
        })
    )
}

async fn spawn_mock_responses_server(
    handler: impl Fn(usize, &Value) -> String + Send + Sync + 'static,
) -> (String, Arc<std::sync::Mutex<Vec<Value>>>, tokio::task::JoinHandle<()>) {
    use std::sync::atomic::{AtomicUsize, Ordering};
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
                let sse = (handler)(idx, &body);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                drop(socket.write_all(resp.as_bytes()).await);
                drop(socket.shutdown().await);
            });
        }
    });

    (format!("http://{addr}"), captured, handle)
}

#[tokio::test]
async fn atomic_checkpoint_save_runs_llm_summary_persists_structured_ckpt_and_resumes_in_same_turn() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (_dummy_rt, dir) = make_temp_runtime("atomic-save");
    drop(_dummy_rt);
    std::fs::write(
        dir.join("node.json"),
        r#"{"nodeId":"local-node","role":"active_ceo","leaseEpoch":1}"#,
    )
    .expect("seed node.json");
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).expect("create ws");

    let step = Arc::new(AtomicUsize::new(0));
    let (base_url, captured, srv) = spawn_mock_responses_server(move |_idx, body| {
        let s = body.to_string();
        if !s.contains("ATOMIC-SAVE-TEST-GOAL") {
            return mock_responses_tool_sse(
                "other-end",
                "turn.end",
                json!({ "outcome": "succeeded", "deliveryOutcome": "investigated_only", "summary": "idle" }),
                "resp-other",
            );
        }
        match step.fetch_add(1, Ordering::SeqCst) {
            0 => mock_responses_tool_sse(
                "call-save-atomic",
                "checkpoint.op",
                json!({ "action": "save", "reason": "phase 1 complete", "tags": ["m1"] }),
                "resp-atomic-1",
            ),
            1 => {
                assert!(
                    s.contains("verifiedFacts") && s.contains("JSON"),
                    "step 2 must receive atomic structured-JSON summary instruction, got: {}",
                    &s[..s.len().min(600)]
                );
                mock_responses_text_sse(
                    r#"{"title":"Phase 1 Milestone","conclusion":"Verified core flow","verifiedFacts":["src/foo.rs:42 verified"],"artifacts":["report.md"],"nextGoal":"Start phase 2"}"#,
                    "resp-atomic-2",
                )
            }
            _ => mock_responses_tool_sse(
                "call-end-atomic",
                "turn.end",
                json!({ "outcome": "succeeded", "deliveryOutcome": "investigated_only", "summary": "done after atomic save" }),
                "resp-atomic-3",
            ),
        }
    })
    .await;

    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("rcc".into()),
        rcc_base_url: Some(base_url.clone()),
        model: Some("gpt-5.4".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let ws = rt.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "AtomicProj").expect("create proj");
    let holder = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Implicit);

    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Atomic Save Task".into(),
                directive: "ATOMIC-SAVE-TEST-GOAL: verify atomic checkpoint.save".into(),
                project_id: Some(proj.id.clone()),
                creator_id: Some(ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Explicit)),
                initial_owner: Some(holder.clone()),
                agent_key: Some(holder.clone()),
                session_id: Some("atomic-s1".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let tid = created.snapshot.task_id;
    rt.enqueue(&tid).expect("enqueue");

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    let final_snap = loop {
        let snap = rt.get_task(&tid).expect("task exists").snapshot;
        if !snap.checkpoints.is_empty()
            && matches!(
                snap.status,
                ha_types::TaskStatus::Succeeded
                    | ha_types::TaskStatus::Failed
                    | ha_types::TaskStatus::Waiting
                    | ha_types::TaskStatus::ReadyForReview
            )
        {
            break snap;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for atomic save turn, status={:?}, ckpts={}",
            snap.status,
            snap.checkpoints.len()
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    };
    srv.abort();

    let reqs = captured.lock().unwrap().clone();
    let test_reqs: Vec<&Value> = reqs
        .iter()
        .filter(|b| b.to_string().contains("ATOMIC-SAVE-TEST-GOAL"))
        .collect();
    let journal_diag = std::fs::read_to_string(rt.store.journal_path(&tid)).unwrap_or_default();
    assert!(
        test_reqs.len() >= 3,
        "expected >= 3 LLM requests (save -> atomic summarize -> resume), got {} (total reqs={}, status={:?}, ckpts={}, journal_tail={})",
        test_reqs.len(),
        reqs.len(),
        final_snap.status,
        final_snap.checkpoints.len(),
        &journal_diag[journal_diag.len().saturating_sub(1000)..]
    );
    let resumed_body = test_reqs[2].to_string();
    assert!(
        resumed_body.contains("Verified core flow")
            && resumed_body.contains("src/foo.rs:42 verified")
            && resumed_body.contains("report.md"),
        "resumed turn must carry structured checkpoint handoff; input={:?}",
        test_reqs[2].get("input")
    );

    let agent_save = final_snap
        .checkpoints
        .iter()
        .find(|c| c.kind == ha_types::CheckpointKind::AgentSave)
        .expect("must persist AgentSave checkpoint");
    assert_eq!(agent_save.title, "Phase 1 Milestone");
    assert!(
        agent_save.tags.iter().any(|t| t == "goal:m1"),
        "expected normalized tag goal:m1, got {:?}",
        agent_save.tags
    );
    let comp = agent_save.compressed.as_ref().expect("compressed");
    assert!(comp.key_facts.iter().any(|f| f == "src/foo.rs:42 verified"));
    assert!(comp.artifacts.iter().any(|a| a == "report.md"));

    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn steer_above_watermark_clears_live_turn_context_while_below_preserves() {
    let (rt, dir) = make_temp_runtime("steer-watermark");
    let holder = "proj-steer:explicit";
    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Steer watermark task".into(),
                directive: "Test steer high-water clearing".into(),
                project_id: Some("proj-steer".into()),
                creator_id: Some("user".into()),
                initial_owner: Some(holder.into()),
                agent_key: Some(holder.into()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let tid = created.snapshot.task_id;
    let live_ctx = ha_runtime::LiveTurnContext::sample_for_test(
        holder,
        0,
        vec![ModelMessage {
            role: MessageRole::User,
            content: "warm steer context".into(),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }],
    );

    // Below 45% watermark -> steer preserves live-turn-context.json
    rt.save_live_turn_context(&tid, live_ctx.clone());
    rt.set_latest_task_usage_input_tokens_for_test(&tid, holder, 32_000);
    rt.steer_task_with_delivery_id(&tid, "minor steer below watermark", vec![], None)
        .await
        .expect("steer below");
    assert!(
        rt.has_live_turn_context(&tid),
        "steer below 45% watermark must preserve live-turn-context.json"
    );

    // At/above 45% watermark -> steer clears live-turn-context.json
    rt.save_live_turn_context(&tid, live_ctx);
    let high_tokens = ((rt.config.context_window_tokens * 45) / 100) as u64 + 1_000;
    rt.set_latest_task_usage_input_tokens_for_test(&tid, holder, high_tokens);
    rt.steer_task_with_delivery_id(&tid, "steer above watermark", vec![], None)
        .await
        .expect("steer above");
    assert!(
        !rt.has_live_turn_context(&tid),
        "steer at/above 45% watermark must clear live-turn-context.json"
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn mandatory_human_reply_gate_allows_one_fast_check_then_blocks_silent_exec() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (_dummy_rt, dir) = make_temp_runtime("human-reply-gate");
    drop(_dummy_rt);
    std::fs::write(
        dir.join("node.json"),
        r#"{"nodeId":"local-node","role":"active_ceo","leaseEpoch":1}"#,
    )
    .expect("seed node.json");
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).expect("create ws");

    let step = Arc::new(AtomicUsize::new(0));
    let (base_url, captured, srv) = spawn_mock_responses_server(move |_idx, body| {
        let s = body.to_string();
        if !s.contains("REPLY-GATE-TEST-GOAL") {
            return mock_responses_tool_sse(
                "other-end",
                "turn.end",
                json!({ "outcome": "succeeded", "deliveryOutcome": "investigated_only", "summary": "idle", "userSummary": "idle" }),
                "resp-other",
            );
        }
        match step.fetch_add(1, Ordering::SeqCst) {
            0 => mock_responses_tool_sse(
                "call-fast-check",
                "exec_command",
                json!({ "command": "echo fast-check" }),
                "resp-gate-1",
            ),
            1 => {
                assert!(
                    s.contains("[交互提醒]"),
                    "step 2 must receive [交互提醒] after 1 silent fast-check step"
                );
                mock_responses_tool_sse(
                    "call-silent-2",
                    "exec_command",
                    json!({ "command": "echo silent-2" }),
                    "resp-gate-2",
                )
            }
            2 => {
                assert!(
                    s.contains("[交互提醒]") && !s.contains("交互必回门禁"),
                    "step 3 must keep emitting non-blocking [交互提醒] without hard-skipping tools"
                );
                assert!(
                    s.contains("silent-2"),
                    "step 3 must observe that exec_command executed (not hard-skipped)"
                );
                mock_responses_tool_sse(
                    "call-user-reply",
                    "user.reply",
                    json!({ "message": "收到，我已核查完毕", "needsUserCorrection": false }),
                    "resp-gate-3",
                )
            }
            _ => mock_responses_tool_sse(
                "call-end-gate",
                "turn.end",
                json!({ "outcome": "succeeded", "deliveryOutcome": "investigated_only", "summary": "replied", "userSummary": "已核查并回复用户", "needsUserCorrection": false }),
                "resp-gate-4",
            ),
        }
    })
    .await;

    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("rcc".into()),
        rcc_base_url: Some(base_url.clone()),
        model: Some("gpt-5.4".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let ws = rt.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "GateProj").expect("create proj");
    let holder = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Explicit);

    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Reply Gate Task".into(),
                directive: "REPLY-GATE-TEST-GOAL: verify mandatory human reply gate".into(),
                project_id: Some(proj.id.clone()),
                creator_id: Some("user".into()),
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
    let updated = rt
        .deliver_followup_input_with_delivery_id(
            &tid,
            "REPLY-GATE-TEST-GOAL: status?",
            vec![],
            None,
        )
        .await
        .expect("deliver human followup input");
    assert!(
        updated.snapshot.last_input_is_human_origin,
        "deliver_followup_input_with_delivery_id must mark last_input_is_human_origin"
    );

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let snap = rt.get_task(&tid).expect("task exists").snapshot;
        if matches!(
            snap.status,
            ha_types::TaskStatus::Succeeded
                | ha_types::TaskStatus::Failed
                | ha_types::TaskStatus::Waiting
                | ha_types::TaskStatus::ReadyForReview
        ) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for reply-gate turn, status={:?}",
            snap.status
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    srv.abort();

    let reqs = captured.lock().unwrap().clone();
    let test_reqs: Vec<&Value> = reqs
        .iter()
        .filter(|b| b.to_string().contains("REPLY-GATE-TEST-GOAL"))
        .collect();
    let journal_text = std::fs::read_to_string(rt.store.journal_path(&tid)).unwrap_or_default();
    assert!(
        test_reqs.len() >= 4,
        "expected >= 4 LLM requests (fast-check -> blocked exec -> user.reply -> turn.end), got {} (total reqs={}, journal_tail={})",
        test_reqs.len(),
        reqs.len(),
        &journal_text[journal_text.len().saturating_sub(1000)..]
    );
    assert!(
        !journal_text.contains("交互必回门禁"),
        "journal must NOT record a hard-skip 交互必回门禁 rejection"
    );
    assert!(
        journal_text.contains("收到，我已核查完毕"),
        "journal must record the user.reply message"
    );

    drop(std::fs::remove_dir_all(&dir));
}

fn mock_responses_tool_sse_with_usage(
    call_id: &str,
    name: &str,
    args: Value,
    resp_id: &str,
    input_tokens: u64,
    output_tokens: u64,
) -> String {
    let args_str = serde_json::to_string(&args).unwrap();
    format!(
        "event: response.output_item.done\ndata: {}\n\nevent: response.completed\ndata: {}\n\n",
        json!({
            "type": "response.output_item.done",
            "item": {
                "type": "function_call",
                "call_id": call_id,
                "name": name,
                "arguments": args_str,
            }
        }),
        json!({
            "type": "response.completed",
            "response": {
                "id": resp_id,
                "status": "completed",
                "usage": {
                    "input_tokens": input_tokens,
                    "output_tokens": output_tokens,
                    "total_tokens": input_tokens + output_tokens
                }
            }
        })
    )
}

fn mock_responses_text_sse_with_usage(
    text: &str,
    resp_id: &str,
    input_tokens: u64,
    output_tokens: u64,
) -> String {
    format!(
        "event: response.output_text.delta\ndata: {}\n\nevent: response.completed\ndata: {}\n\n",
        json!({ "type": "response.output_text.delta", "delta": text }),
        json!({
            "type": "response.completed",
            "response": {
                "id": resp_id,
                "status": "completed",
                "usage": {
                    "input_tokens": input_tokens,
                    "output_tokens": output_tokens,
                    "total_tokens": input_tokens + output_tokens
                }
            }
        })
    )
}

#[tokio::test]
async fn atomic_checkpoint_compaction_with_inflated_summary_usage_and_cold_reopen_succeeds() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (_dummy_rt, dir) = make_temp_runtime("inflated-summary-usage");
    drop(_dummy_rt);
    std::fs::write(
        dir.join("node.json"),
        r#"{"nodeId":"local-node","role":"active_ceo","leaseEpoch":1}"#,
    )
    .expect("seed node.json");
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).expect("create ws");

    let step = Arc::new(AtomicUsize::new(0));
    let (base_url, captured, srv) = spawn_mock_responses_server(move |_idx, body| {
        let s = body.to_string();
        if s.contains("COLD-REOPEN-STALE-GOAL") {
            return mock_responses_tool_sse_with_usage(
                "call-reopen-end",
                "turn.end",
                json!({ "outcome": "succeeded", "deliveryOutcome": "investigated_only", "summary": "reopened ok" }),
                "resp-reopen-1",
                37_500,
                120,
            );
        }
        if !s.contains("INFLATED-SUMMARY-TEST-GOAL") {
            return mock_responses_tool_sse(
                "other-end",
                "turn.end",
                json!({ "outcome": "succeeded", "deliveryOutcome": "investigated_only", "summary": "idle" }),
                "resp-other",
            );
        }
        match step.fetch_add(1, Ordering::SeqCst) {
            0 => mock_responses_tool_sse_with_usage(
                "call-save-inflated",
                "checkpoint.op",
                json!({ "action": "save", "title": "mid-run", "conclusion": "checkpoint saved" }),
                "resp-inf-1",
                164_199,
                200,
            ),
            1 => mock_responses_text_sse_with_usage(
                r#"{"title":"Mid-Run Checkpoint","conclusion":"Progress saved","verifiedFacts":["step 1 done"],"artifacts":[],"nextGoal":"Finish run"}"#,
                "resp-inf-2",
                334_302,
                500,
            ),
            _ => mock_responses_tool_sse_with_usage(
                "call-end-inflated",
                "turn.end",
                json!({ "outcome": "succeeded", "deliveryOutcome": "investigated_only", "summary": "done after inflated summary" }),
                "resp-inf-3",
                37_200,
                150,
            ),
        }
    })
    .await;

    let mut cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("rcc".into()),
        rcc_base_url: Some(base_url.clone()),
        model: Some("gpt-5.4".into()),
        ..Default::default()
    }));
    cfg.context_window_tokens = 262_144;
    cfg.compact_threshold_percent = 75;
    let rt = KernelRuntime::new(cfg, false);
    let ws = rt.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "InflatedProj").expect("create proj");
    let holder = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Implicit);

    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Inflated Summary Task".into(),
                directive: "INFLATED-SUMMARY-TEST-GOAL: verify post-compaction continuation".into(),
                project_id: Some(proj.id.clone()),
                creator_id: Some(ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Explicit)),
                initial_owner: Some(holder.clone()),
                agent_key: Some(holder.clone()),
                session_id: Some("inflated-s1".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let tid = created.snapshot.task_id;
    rt.enqueue(&tid).expect("enqueue");

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    let final_snap = loop {
        let snap = rt.get_task(&tid).expect("task exists").snapshot;
        if (!snap.checkpoints.is_empty()
            && matches!(
                snap.status,
                ha_types::TaskStatus::Succeeded
                    | ha_types::TaskStatus::Failed
                    | ha_types::TaskStatus::Waiting
                    | ha_types::TaskStatus::ReadyForReview
            ))
            || snap.status == ha_types::TaskStatus::Failed
        {
            break snap;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for inflated-summary turn, status={:?}, ckpts={}",
            snap.status,
            snap.checkpoints.len()
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    };

    let journal_text = std::fs::read_to_string(rt.store.journal_path(&tid)).unwrap_or_default();
    let req_count = captured
        .lock()
        .unwrap()
        .iter()
        .filter(|b| b.to_string().contains("INFLATED-SUMMARY-TEST-GOAL"))
        .count();
    assert!(
        req_count >= 3,
        "expected >= 3 LLM requests (save -> summary@334k -> continue), got {req_count}; status={:?}, journal_tail={}",
        final_snap.status,
        &journal_text[journal_text.len().saturating_sub(1200)..]
    );
    assert!(
        journal_text.contains("\"checkpoint\""),
        "journal must record the committed checkpoint; tail={}",
        &journal_text[journal_text.len().saturating_sub(1200)..]
    );
    assert!(
        !journal_text.contains("context.budget"),
        "journal must not fail with context.budget after compaction; tail={}",
        &journal_text[journal_text.len().saturating_sub(1200)..]
    );

    // Cold-boot reopen simulation: stale 334,302 record already persisted in usage.jsonl
    // + committed checkpoint + no LiveTurnContext on a fresh KernelRuntime.
    drop(rt);
    let mut cfg2 = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("rcc".into()),
        rcc_base_url: Some(base_url.clone()),
        model: Some("gpt-5.4".into()),
        ..Default::default()
    }));
    cfg2.context_window_tokens = 262_144;
    cfg2.compact_threshold_percent = 75;
    let rt2 = KernelRuntime::new(cfg2, false);
    let created2 = rt2
        .create_task(
            TaskCreateInput {
                title: "Cold Reopen Task".into(),
                directive: "COLD-REOPEN-STALE-GOAL: recover with stale usage.jsonl".into(),
                project_id: Some(proj.id.clone()),
                creator_id: Some(ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Explicit)),
                initial_owner: Some(holder.clone()),
                agent_key: Some(holder.clone()),
                session_id: Some("cold-reopen-s1".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create cold reopen task");
    let tid2 = created2.snapshot.task_id;
    ha_operators::checkpoint_op::commit_checkpoint(
        &rt2.store,
        &tid2,
        ha_operators::checkpoint_op::CommitCheckpointInput {
            outcome: "continued".into(),
            summary: "Prior checkpoint before crash".into(),
            turn_count: 1,
            compressed: None,
            recovery_state: None,
        },
    )
    .expect("commit checkpoint");
    let now_ms = chrono::Utc::now().timestamp_millis();
    rt2.record_model_usage(&ha_operators::stats_op::UsageLedgerRecord {
        ts: chrono::Utc::now().to_rfc3339(),
        ts_ms: now_ms,
        provider_id: "rcc".into(),
        key_id: "no-key".into(),
        model: "gpt-5.4".into(),
        project_id: proj.id.clone(),
        agent_key: holder.clone(),
        agent_category: "subagent".into(),
        work_role: "worker".into(),
        task_id: Some(tid2.clone()),
        ok: true,
        error_code: None,
        input_tokens: 334_302,
        output_tokens: 1_885,
        cached_input_tokens: 330_517,
        total_tokens: 336_187,
        latency_ms: 59_714,
        cache_slot: None,
        sticky_turn_state_hit: None,
    });
    // Simulate a fresh daemon boot where only disk usage.jsonl exists (in-memory cache empty).
    drop(rt2);
    let mut cfg3 = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("rcc".into()),
        rcc_base_url: Some(base_url),
        model: Some("gpt-5.4".into()),
        ..Default::default()
    }));
    cfg3.context_window_tokens = 262_144;
    cfg3.compact_threshold_percent = 75;
    let rt3 = KernelRuntime::new(cfg3, false);
    rt3.enqueue(&tid2).expect("enqueue cold reopen task");
    let deadline2 = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    let reopen_snap = loop {
        let snap = rt3.get_task(&tid2).expect("reopen task exists").snapshot;
        if matches!(
            snap.status,
            ha_types::TaskStatus::Succeeded
                | ha_types::TaskStatus::Failed
                | ha_types::TaskStatus::Waiting
                | ha_types::TaskStatus::ReadyForReview
        ) {
            break snap;
        }
        assert!(
            tokio::time::Instant::now() < deadline2,
            "timed out waiting for cold-reopen turn, status={:?}",
            snap.status
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    };
    let reopen_journal = std::fs::read_to_string(rt3.store.journal_path(&tid2)).unwrap_or_default();
    let reopen_reqs = captured
        .lock()
        .unwrap()
        .iter()
        .filter(|b| b.to_string().contains("COLD-REOPEN-STALE-GOAL"))
        .count();
    assert!(
        reopen_reqs >= 1,
        "expected cold-reopen task to reach mock server without budget crash; status={:?}, journal_tail={}",
        reopen_snap.status,
        &reopen_journal[reopen_journal.len().saturating_sub(1200)..]
    );
    assert!(
        !reopen_journal.contains("context.budget"),
        "cold-reopen task must not fail with context.budget; tail={}",
        &reopen_journal[reopen_journal.len().saturating_sub(1200)..]
    );
    srv.abort();
    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn atomic_checkpoint_save_retains_latest_10_paired_steps_and_excludes_save_trigger() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (_dummy_rt, dir) = make_temp_runtime("atomic-retain-10");
    drop(_dummy_rt);
    std::fs::write(
        dir.join("node.json"),
        r#"{"nodeId":"local-node","role":"active_ceo","leaseEpoch":1}"#,
    )
    .expect("seed node.json");
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).expect("create ws");
    for idx in 1..=12 {
        std::fs::write(
            ws_dir.join(format!("note-{idx}.txt")),
            format!("FACT-MARKER-{idx}"),
        )
        .expect("write fixture file");
    }

    let step = Arc::new(AtomicUsize::new(0));
    let (base_url, captured, srv) = spawn_mock_responses_server(move |_idx, body| {
        let s = body.to_string();
        if !s.contains("ATOMIC-RETAIN-10-GOAL") {
            return mock_responses_tool_sse(
                "other-end",
                "turn.end",
                json!({ "outcome": "succeeded", "deliveryOutcome": "investigated_only", "summary": "idle" }),
                "resp-other",
            );
        }
        let n = step.fetch_add(1, Ordering::SeqCst);
        match n {
            0..=11 => {
                let idx = n + 1;
                mock_responses_tool_sse(
                    &format!("call-{idx}"),
                    "read_file",
                    json!({ "path": format!("note-{idx}.txt") }),
                    &format!("resp-read-{idx}"),
                )
            }
            12 => mock_responses_tool_sse(
                "call-save",
                "checkpoint.op",
                json!({ "action": "save", "reason": "sub-phase complete", "tags": ["p1"] }),
                "resp-save-10",
            ),
            13 => mock_responses_text_sse(
                r#"{"title":"Sub-phase 10","conclusion":"Read all 12 note files","verifiedFacts":["note-1..note-12 verified"],"artifacts":["note-12.txt"],"nextGoal":"Finalize turn"}"#,
                "resp-summary-10",
            ),
            _ => mock_responses_tool_sse(
                "call-end-10",
                "turn.end",
                json!({ "outcome": "succeeded", "deliveryOutcome": "investigated_only", "summary": "done after retaining 10 steps" }),
                "resp-end-10",
            ),
        }
    })
    .await;

    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("rcc".into()),
        rcc_base_url: Some(base_url.clone()),
        model: Some("gpt-5.4".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let ws = rt.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "Retain10Proj").expect("create proj");
    let holder = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Implicit);

    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Atomic Retain 10 Task".into(),
                directive: "ATOMIC-RETAIN-10-GOAL: read 12 files, save checkpoint, retain 10".into(),
                project_id: Some(proj.id.clone()),
                creator_id: Some(ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Explicit)),
                initial_owner: Some(holder.clone()),
                agent_key: Some(holder.clone()),
                session_id: Some("atomic-10-s1".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let tid = created.snapshot.task_id;
    rt.enqueue(&tid).expect("enqueue");

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    let final_snap = loop {
        let snap = rt.get_task(&tid).expect("task exists").snapshot;
        if !snap.checkpoints.is_empty()
            && matches!(
                snap.status,
                ha_types::TaskStatus::Succeeded
                    | ha_types::TaskStatus::Failed
                    | ha_types::TaskStatus::Waiting
                    | ha_types::TaskStatus::ReadyForReview
            )
        {
            break snap;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for atomic retain-10 turn, status={:?}, ckpts={}",
            snap.status,
            snap.checkpoints.len()
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    };
    srv.abort();

    let agent_save = final_snap
        .checkpoints
        .iter()
        .find(|c| c.kind == ha_types::CheckpointKind::AgentSave)
        .expect("must persist AgentSave checkpoint");
    let retained_steps = agent_save
        .recovery_state
        .as_ref()
        .and_then(|v| v.get("compactTail"))
        .and_then(|v| v.get("retainedSteps"))
        .and_then(Value::as_u64);
    assert_eq!(
        retained_steps,
        Some(10),
        "AgentSave checkpoint must record compactTail.retainedSteps == 10, got {:?}",
        agent_save.recovery_state
    );

    let reqs = captured.lock().unwrap().clone();
    let test_reqs: Vec<&Value> = reqs
        .iter()
        .filter(|b| b.to_string().contains("ATOMIC-RETAIN-10-GOAL"))
        .collect();
    assert!(
        test_reqs.len() >= 15,
        "expected >= 15 requests (12 reads + save + summary + resume), got {}",
        test_reqs.len()
    );
    let resumed_body = test_reqs[14].to_string();
    assert!(
        resumed_body.contains("Read all 12 note files")
            && resumed_body.contains("note-1..note-12 verified"),
        "resumed turn must carry structured checkpoint handoff"
    );
    for idx in 3..=12 {
        let needle = format!("\"call_id\":\"call-{idx}\"");
        assert!(
            resumed_body.contains(&needle),
            "resumed turn must retain paired tool call {needle}"
        );
        let marker = format!("FACT-MARKER-{idx}");
        assert!(
            resumed_body.contains(&marker),
            "resumed turn must retain paired tool result {marker}"
        );
    }
    for evicted in 1..=2 {
        let needle = format!("\"call_id\":\"call-{evicted}\"");
        assert!(
            !resumed_body.contains(&needle),
            "resumed turn must NOT retain evicted live tool call {needle}"
        );
    }
    assert!(
        !resumed_body.contains("\"call_id\":\"call-save\"")
            && !resumed_body.contains("atomicCompactionScheduled"),
        "resumed turn must NOT retain trailing checkpoint.save trigger call or result"
    );

    drop(std::fs::remove_dir_all(&dir));
}
