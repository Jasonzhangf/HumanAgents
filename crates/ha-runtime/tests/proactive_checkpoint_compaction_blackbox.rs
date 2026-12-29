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
    for idx in 1..=6 {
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
    assert_eq!(save_payload["retainedSteps"], 3);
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
    assert_eq!(layout.retained_steps, 3);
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
    let retained_call_ids: Vec<&str> = rebuilt_msgs
        .iter()
        .filter(|m| m.role == MessageRole::Assistant)
        .flat_map(|m| m.tool_calls.iter().map(|tc| tc.call_id.as_str()))
        .collect();
    assert_eq!(retained_call_ids, vec!["call-4", "call-5", "call-6"]);

    // 2. Fresh KernelRuntime simulating restart/OTA reloads the exact same goal + last 3 steps.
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
    assert_eq!(restarted_layout.retained_steps, 3);
    let restarted_call_ids: Vec<&str> = restarted_msgs
        .iter()
        .filter(|m| m.role == MessageRole::Assistant)
        .flat_map(|m| m.tool_calls.iter().map(|tc| tc.call_id.as_str()))
        .collect();
    assert_eq!(restarted_call_ids, vec!["call-4", "call-5", "call-6"]);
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

    // 1. Below 45% without compact=true -> archive-only (keeps live context warm).
    let snap1 = rt.store.rebuild_task_snapshot(&tid).expect("snap1");
    let save_archive = ToolCall {
        call_id: "call-save-archive".into(),
        name: "checkpoint.op".into(),
        arguments: [
            ("action".into(), json!("save")),
            ("title".into(), json!("Mid-phase archive")),
            ("conclusion".into(), json!("Phase 1 findings recorded without reset")),
        ]
        .into_iter()
        .collect(),
    };
    let res1 = rt
        .handle_kernel_tool_with_save_tail(&tid, &snap1, holder, &save_archive, &[], Some(vec![]))
        .await
        .expect("save archive");
    assert!(res1.ok, "save failed: {}", res1.output);
    let payload1: Value = serde_json::from_str(&res1.output).expect("json");
    assert_eq!(payload1["saved"], true);
    assert_eq!(
        payload1["liveContextResetScheduled"], false,
        "below-watermark save without compact=true must NOT reset live context"
    );
    assert!(rt.has_live_turn_context(&tid));
    assert!(rt.take_pending_context_reset_for_plugin(&tid).is_none());

    // 2. Below 45% WITH compact=true -> resets live context.
    let snap2 = rt.store.rebuild_task_snapshot(&tid).expect("snap2");
    let save_compact = ToolCall {
        call_id: "call-save-compact".into(),
        name: "checkpoint.op".into(),
        arguments: [
            ("action".into(), json!("save")),
            ("compact".into(), json!(true)),
            ("title".into(), json!("Explicit compact")),
            ("conclusion".into(), json!("Explicitly requested compaction reset")),
        ]
        .into_iter()
        .collect(),
    };
    let res2 = rt
        .handle_kernel_tool_with_save_tail(&tid, &snap2, holder, &save_compact, &[], Some(vec![]))
        .await
        .expect("save compact");
    assert!(res2.ok, "save compact failed: {}", res2.output);
    let payload2: Value = serde_json::from_str(&res2.output).expect("json");
    assert_eq!(payload2["liveContextResetScheduled"], true);
    assert!(!rt.has_live_turn_context(&tid));
    assert!(rt.take_pending_context_reset_for_plugin(&tid).is_some());

    // 3. Above 45% without compact=true -> resets live context automatically.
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
