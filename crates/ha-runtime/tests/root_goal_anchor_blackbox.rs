use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime, PendingContextReset};
use ha_types::{ConsoleAgentRole, MessageRole, ToolCall};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

const IDLE_DIRECTIVE: &str =
    "主会话待命容器：当前无置顶进行中任务，请仅处理下方最新会话输入或回调通知。";

fn make_temp_runtime(tag: &str) -> (Arc<KernelRuntime>, PathBuf) {
    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir().join("humanagent")
    };
    let dir = temp_root.join(format!(
        "ha-root-goal-bb-{tag}-{}",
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

#[tokio::test]
async fn shared_main_session_preserves_root_goal_across_mid_task_answer_and_steer() {
    let (rt, dir) = make_temp_runtime("answer-steer");
    let ws = rt.create_workspace_with_machine("RG WS", dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "RG Proj").expect("create project");
    let holder = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Explicit);
    let root_goal = "构建每日新闻生产入口并完成正式预演报告";
    let answer_reply = "都是打开的，但是版本太多";
    let steer_text = "python 3.15有这个Documents权限";

    let created = rt
        .create_task(
            TaskCreateInput {
                title: "每日新闻生产入口".into(),
                directive: root_goal.into(),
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
    let jp = rt.store.journal_path(&tid);

    let snap0 = rt.store.rebuild_task_snapshot(&tid).expect("snap0");
    let save_call = ToolCall {
        call_id: "call-save-rg".into(),
        name: "checkpoint.op".into(),
        arguments: [
            ("action".into(), json!("save")),
            ("title".into(), json!("Permission check pending")),
            (
                "conclusion".into(),
                json!("Waiting for user to verify macOS Documents permission."),
            ),
            ("verifiedFacts".into(), json!(["launchd plist inspected"])),
            ("nextGoal".into(), json!("Run full 08:00/20:00 preview after reply")),
        ]
        .into_iter()
        .collect(),
    };
    let save_res = rt
        .handle_kernel_tool_with_save_tail(&tid, &snap0, &holder, &save_call, &[], Some(vec![]))
        .await
        .expect("checkpoint save");
    assert!(save_res.ok, "save failed: {}", save_res.output);
    let save_json: Value = serde_json::from_str(&save_res.output).expect("valid json");
    let ckpt_id = save_json["checkpointId"].as_str().unwrap().to_string();

    rt.store
        .append(
            &jp,
            "task.input",
            BTreeMap::from([
                ("source".into(), json!("answer")),
                ("isHumanOrigin".into(), json!(true)),
                ("isAnswer".into(), json!(true)),
                ("text".into(), json!(answer_reply)),
            ]),
        )
        .expect("append answer");

    let reset = PendingContextReset {
        reason: "checkpoint.save",
        target_checkpoint_id: ckpt_id.clone(),
        reminder_message: None,
    };
    let (msgs_after_answer, _) = rt
        .rebuild_context_after_checkpoint_branch_for_plugin(
            &tid,
            &holder,
            ConsoleAgentRole::Explicit,
            &[],
            &reset,
        )
        .expect("assemble after answer");
    let joined_answer = msgs_after_answer
        .iter()
        .filter(|m| m.role == MessageRole::User)
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n---\n");

    assert!(
        joined_answer.contains(IDLE_DIRECTIVE),
        "BP3 must preserve idle directive invariant"
    );
    assert!(
        joined_answer.contains("<active-round-root-goal>") && joined_answer.contains(root_goal),
        "context after mid-task answer must anchor <active-round-root-goal> with real Root Goal; got:\n{joined_answer}"
    );
    assert!(
        !joined_answer.contains("<goal-update-check>"),
        "context solely after source=answer must NOT emit <goal-update-check>; got:\n{joined_answer}"
    );

    rt.store
        .append(
            &jp,
            "task.input",
            BTreeMap::from([
                ("source".into(), json!("steer")),
                ("isHumanOrigin".into(), json!(true)),
                ("text".into(), json!(steer_text)),
            ]),
        )
        .expect("append steer");
    let (msgs_after_steer, _) = rt
        .rebuild_context_after_checkpoint_branch_for_plugin(
            &tid,
            &holder,
            ConsoleAgentRole::Explicit,
            &[],
            &reset,
        )
        .expect("assemble after steer");
    let joined_steer = msgs_after_steer
        .iter()
        .filter(|m| m.role == MessageRole::User)
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n---\n");

    assert!(
        joined_steer.contains("<goal-update-check>"),
        "source=steer must emit <goal-update-check>; got:\n{joined_steer}"
    );
    assert!(
        joined_steer.contains(&format!("原始大目标锚点 (Root Goal): {root_goal}")),
        "<goal-update-check> Root Goal must show real active-round Root Goal, NOT idle directive; got:\n{joined_steer}"
    );

    let saved_snap = rt.store.rebuild_task_snapshot(&tid).expect("saved snap");
    let ckpt_detail = &saved_snap.checkpoints.last().expect("ckpt").detail;
    assert!(
        ckpt_detail.contains("<task-target-spec") && ckpt_detail.contains(root_goal),
        "checkpoint detail must embed <task-target-spec> at tail; got:\n{ckpt_detail}"
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn unconfirmed_replace_demotes_to_append_and_update_goal_accepts_summary_alias() {
    let (rt, dir) = make_temp_runtime("demote-alias");
    let ws = rt.create_workspace_with_machine("RG WS2", dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "RG Proj2").expect("create project");
    let holder = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Explicit);
    let root_goal = "实现完整报表导出与调度监控";

    let created = rt
        .create_task(
            TaskCreateInput {
                title: "报表导出与监控".into(),
                directive: root_goal.into(),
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
    let snap = rt.store.rebuild_task_snapshot(&tid).expect("snap");

    // 1. Unconfirmed unscoped replace demotes to append (preserves Primary Clause).
    let unconfirmed_call = ToolCall {
        call_id: "call-unconf-replace".into(),
        name: "task.update_goal".into(),
        arguments: [
            ("mode".into(), json!("replace")),
            ("goal".into(), json!("顺手修一下日志格式")),
        ]
        .into_iter()
        .collect(),
    };
    let res1 = rt
        .handle_kernel_tool(&tid, &snap, &holder, &unconfirmed_call, &[])
        .await
        .expect("unconfirmed replace");
    assert!(res1.ok, "must stay non-blocking: {}", res1.output);
    let v1: Value = serde_json::from_str(&res1.output).expect("json");
    assert_eq!(v1["demotedToAppend"], true);
    assert!(v1["pivotReviewAdvisory"].as_str().is_some());
    let snap_after = rt.store.rebuild_task_snapshot(&tid).expect("snap_after");
    assert_eq!(
        snap_after.goal_patches[0].mode,
        ha_types::GoalPatchMode::Append,
        "unconfirmed replace must be stored as Append"
    );

    // 2. Summary alias works without `goal`.
    let alias_call = ToolCall {
        call_id: "call-summary-alias".into(),
        name: "task.update_goal".into(),
        arguments: [
            ("goalId".into(), json!("goal:csv")),
            ("goalStatus".into(), json!("active")),
            ("mode".into(), json!("append")),
            ("summary".into(), json!("CSV 导出增加 UTF-8 BOM")),
        ]
        .into_iter()
        .collect(),
    };
    let res2 = rt
        .handle_kernel_tool(&tid, &snap_after, &holder, &alias_call, &[])
        .await
        .expect("summary alias");
    assert!(res2.ok, "summary alias must succeed: {}", res2.output);

    // 3. goalId + goalStatus without goal/summary succeeds automatically.
    let status_only_call = ToolCall {
        call_id: "call-status-only".into(),
        name: "task.update_goal".into(),
        arguments: [
            ("goalId".into(), json!("goal:csv")),
            ("goalStatus".into(), json!("done")),
        ]
        .into_iter()
        .collect(),
    };
    let snap_after2 = rt.store.rebuild_task_snapshot(&tid).expect("snap_after2");
    let res3 = rt
        .handle_kernel_tool(&tid, &snap_after2, &holder, &status_only_call, &[])
        .await
        .expect("status only");
    assert!(res3.ok, "goalId+goalStatus must succeed: {}", res3.output);

    // 4. stop_task enriches checkpoint key_facts & attaches <task-target-spec>.
    rt.store
        .with_task_journal(&tid, |j| {
            j.append(
                &j.journal_path(&tid),
                "task.started",
                BTreeMap::from([("holder".into(), json!(holder))]),
            )
            .expect("start");
        })
        .expect("journal lock");
    let _stopped = rt.stop_task(&tid, "user_paused").await.expect("stop task");
    let snap_stopped = rt.store.rebuild_task_snapshot(&tid).expect("snap_stopped");
    let last_ckpt = snap_stopped.checkpoints.last().expect("stopped ckpt");
    let facts = last_ckpt
        .compressed
        .as_ref()
        .map(|c| c.key_facts.as_slice())
        .unwrap_or(&[]);
    assert!(!facts.is_empty(), "stopped checkpoint must have non-empty key_facts");
    assert!(
        last_ckpt.detail.contains("<task-target-spec") && last_ckpt.detail.contains(root_goal),
        "stopped checkpoint must embed <task-target-spec>; got:\n{}",
        last_ckpt.detail
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn live_checkpoint_save_below_60k_structured_payload_takes_archive_only() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let (_dummy, dir) = make_temp_runtime("live-low-water");
    drop(_dummy);
    std::fs::write(
        dir.join("node.json"),
        r#"{"nodeId":"local-node","role":"active_ceo","leaseEpoch":1}"#,
    )
    .expect("seed node.json");
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).expect("mkdir ws");

    let sse_tool = |call_id: &str, name: &str, args: Value, resp_id: &str| -> String {
        let args_str = serde_json::to_string(&args).unwrap();
        format!(
            "event: response.output_item.done\ndata: {}\n\nevent: response.completed\ndata: {}\n\n",
            json!({
                "type": "response.output_item.done",
                "item": { "type": "function_call", "call_id": call_id, "name": name, "arguments": args_str }
            }),
            json!({
                "type": "response.completed",
                "response": { "id": resp_id, "status": "completed", "usage": { "input_tokens": 2000, "output_tokens": 40, "total_tokens": 2040 } }
            })
        )
    };

    let step = Arc::new(AtomicUsize::new(0));
    let step_bg = Arc::clone(&step);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let captured = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let captured_bg = Arc::clone(&captured);
    let srv = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else { break };
            let step_c = Arc::clone(&step_bg);
            let cap_c = Arc::clone(&captured_bg);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut header_end: Option<usize> = None;
                let mut content_len: usize = 0;
                loop {
                    let Ok(n) = socket.read(&mut tmp).await else { return };
                    if n == 0 { break; }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = Some(pos + 4);
                            for line in String::from_utf8_lossy(&buf[..pos]).lines().skip(1) {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(hend) = header_end {
                        if buf.len() >= hend + content_len { break; }
                    }
                }
                let Some(hend) = header_end else { return };
                let body = String::from_utf8_lossy(&buf[hend..(hend + content_len).min(buf.len())]).to_string();
                let sse = if !body.contains("LOW-WATER-SAVE-GATE") {
                    sse_tool("other-end", "turn.end", json!({ "outcome": "succeeded", "deliveryOutcome": "investigated_only", "summary": "idle" }), "r-other")
                } else {
                    cap_c.lock().unwrap().push(body);
                    match step_c.fetch_add(1, Ordering::SeqCst) {
                        0 => sse_tool(
                            "call-save-low",
                            "checkpoint.op",
                            json!({
                                "action": "save",
                                "title": "Low water milestone",
                                "conclusion": "Archived directly below 60K without extra LLM summarize turn",
                                "verifiedFacts": ["token count = 2000 < 60000"],
                                "nextGoal": "Finish turn cleanly"
                            }),
                            "r-low-1",
                        ),
                        _ => sse_tool(
                            "call-end-low",
                            "turn.end",
                            json!({ "outcome": "succeeded", "deliveryOutcome": "investigated_only", "summary": "completed" }),
                            "r-low-2",
                        ),
                    }
                };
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

    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("rcc".into()),
        rcc_base_url: Some(format!("http://{addr}")),
        model: Some("gpt-5.4".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let ws = rt.create_workspace_with_machine("LW WS", ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "LW Proj").expect("create proj");
    let holder = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Implicit);
    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Low water save gate".into(),
                directive: "LOW-WATER-SAVE-GATE: verify archive-only save below 60K".into(),
                project_id: Some(proj.id.clone()),
                creator_id: Some(ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Explicit)),
                initial_owner: Some(holder.clone()),
                agent_key: Some(holder.clone()),
                session_id: Some("lw-s1".into()),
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
        if matches!(
            snap.status,
            ha_types::TaskStatus::Succeeded
                | ha_types::TaskStatus::Failed
                | ha_types::TaskStatus::Waiting
                | ha_types::TaskStatus::ReadyForReview
        ) {
            break snap;
        }
        assert!(tokio::time::Instant::now() < deadline, "timed out, status={:?}", snap.status);
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    };
    srv.abort();

    let reqs = captured.lock().unwrap().clone();
    assert!(
        reqs.len() >= 2,
        "below-60K structured checkpoint.save must skip AtomicLlmSummarizeAndCompact (expected at least 2 LLM calls, got {})",
        reqs.len()
    );
    let tool_out = reqs
        .iter()
        .skip(1)
        .filter_map(|raw| {
            let req_json: Value = serde_json::from_str(raw).expect("valid captured request json");
            req_json["input"]
                .as_array()
                .and_then(|arr| {
                    arr.iter().find(|it| {
                        it.get("type").and_then(Value::as_str) == Some("function_call_output")
                    })
                })
                .and_then(|it| it.get("output"))
                .and_then(Value::as_str)
                .map(ToString::to_string)
        })
        .find(|out| out.contains("belowCompactWatermark"))
        .expect("checkpoint.save function_call_output text");
    let start = tool_out
        .find('{')
        .unwrap_or_else(|| panic!("no JSON object start in tool output: {tool_out}"));
    let end = tool_out
        .rfind('}')
        .unwrap_or_else(|| panic!("no JSON object end in tool output: {tool_out}"));
    let json_slice = &tool_out[start..=end];
    let save_out: Value = serde_json::from_str(json_slice)
        .unwrap_or_else(|e| panic!("save output json parse failed ({e}): {tool_out}"));
    assert_eq!(
        save_out["belowCompactWatermark"], true,
        "save output must report belowCompactWatermark=true; got: {save_out}"
    );
    assert_eq!(
        save_out["liveContextResetScheduled"], false,
        "save output must report liveContextResetScheduled=false; got: {save_out}"
    );
    assert!(
        final_snap
            .checkpoints
            .iter()
            .any(|c| c.kind == ha_types::CheckpointKind::AgentSave
                && c.detail.contains("<task-target-spec")),
        "saved checkpoint must carry <task-target-spec> tail"
    );

    drop(std::fs::remove_dir_all(&dir));
}
