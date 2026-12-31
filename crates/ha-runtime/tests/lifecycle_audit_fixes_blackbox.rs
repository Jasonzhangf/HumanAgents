use ha_config::{resolve_kernel_config, ConfigOverrides, ProviderPoolEntry};
use ha_operators::stats_op::UsageLedgerRecord;
use ha_operators::context_op::budget::{Budget, TokenCursor};
use ha_operators::subjects::s5_turn_context_plan::{
    s5_step_context_budget_plan, AdmittedStepContextBudgetOutcome, StepBudgetPlan,
    StepContextBudgetContext, StepContextBudgetRequest, TurnLayout,
    DEFAULT_TURN_CONTEXT_POLICY_TABLE,
};
use ha_operators::subjects::s6_intake_settlement::IntakeSettlementAction;
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{
    CreateTrustLevel, KernelRuntime, LiveTurnContext, PrepareChatIntakeRequest,
    PreparedIntakeAction,
};
use ha_types::{InteractiveMode, MessageRole, ModelMessage, TaskSnapshot, ToolCall};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

struct TempDataRoot(PathBuf);
impl TempDataRoot {
    fn new(label: &str) -> Self {
        let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir().join("humanagent")
        };
        let dir = temp_root.join(format!(
            "lifecycle-audit-{label}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("create temp data root");
        std::fs::write(
            dir.join("node.json"),
            r#"{"nodeId":"local-node","role":"active_ceo","leaseEpoch":1}"#,
        )
        .expect("seed active_ceo node.json");
        Self(dir)
    }
}
impl Drop for TempDataRoot {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

fn build_offline_http_provider_runtime(root: &TempDataRoot) -> Arc<KernelRuntime> {
    let mut cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("http".into()),
        ..Default::default()
    }));
    cfg.provider_mode = "openai".to_string();
    let closed_loopback = format!(
        "{}://{}/v1",
        "http",
        std::net::SocketAddr::from(([127, 0, 0, 1], 9))
    );
    cfg.provider_pool.insert(
        "test-offline".to_string(),
        ProviderPoolEntry {
            id: "test-offline".to_string(),
            kind: "http".to_string(),
            label: Some("offline".to_string()),
            enabled: true,
            protocol: Some("openai-chat".to_string()),
            base_url: Some(closed_loopback),
            api_key: Some("test-key".to_string()),
            profile: None,
            model: Some("gpt-test".to_string()),
            models: vec!["gpt-test".to_string()],
            headers: BTreeMap::new(),
            effort: None,
            prompt_mode: None,
            custom_system_prompt: None,
            timeout_ms: Some(1_000),
            first_response_timeout_ms: 45_000,
            max_tokens: 1024,
            send_prompt_cache_key: None,
            prompt_cache_retention: None,
            anthropic_cache_ttl: None,
        },
    );
    cfg.default_provider_id = Some("test-offline".to_string());
    KernelRuntime::new(cfg, false)
}

#[tokio::test]
async fn utf8_goal_short_tag_and_default_main_session_intake_fastpath_regression() {
    assert_eq!(ha_types::normalize_goal_short_tag("面向"), "goal:面向");
    assert_eq!(ha_types::normalize_goal_short_tag("#开发"), "goal:开发");
    assert_eq!(
        ha_types::normalize_goal_short_tag("Goal:核心修复"),
        "goal:核心修复"
    );

    let root = TempDataRoot::new("default-main-fastpath");
    let rt = build_offline_http_provider_runtime(&root);
    let agent_key = "demo:explicit";

    let now = chrono::Utc::now().to_rfc3339();
    let snap: TaskSnapshot = serde_json::from_value(json!({
        "taskId": "task-main-1",
        "title": "Main session active task",
        "directive": "Initial goal",
        "projectId": "demo",
        "agentKey": agent_key,
        "sessionId": "main",
        "currentOwner": agent_key,
        "ownerEpoch": 1,
        "status": "running",
        "createdAt": now,
        "updatedAt": now
    }))
    .expect("deserialize seeded main-session root task");
    rt.insert_task_snapshot_for_test(snap);

    // Default HTTP/FIFO path passes `session_id: None`, resolving internally to `"main"`.
    // With 1 active steerable root task on `"main"`, intake asks the LLM to distinguish a
    // follow-up amend from a genuinely new parallel task; when offline it degrades to the
    // most recently updated active task instead of dropping user input.
    let future_cutoff = (10u64, "2099-01-01T00:00:00Z");
    let prepared = rt
        .prepare_chat_intake_in_session(PrepareChatIntakeRequest {
            text: "补充一下边界条件",
            agent_key: Some(agent_key),
            session_id: None,
            task_id: None,
            images: Vec::new(),
            provider_id: Some("test-offline"),
            model_override: None,
            mode: Some("classify"),
            interactive_mode: None,
            delivery_event_id: Some("ev-default-main-1"),
            cutoff: Some(future_cutoff),
            confirm_transfer_ingress: false,
        })
        .await
        .expect("default main session intake must degrade cleanly to main active task");
    match prepared.action {
        PreparedIntakeAction::Settlement(settled) => match &settled.0.action {
            IntakeSettlementAction::AmendExistingTask { task_id, .. } => {
                assert_eq!(task_id, "task-main-1");
            }
            other => panic!("expected AmendExistingTask, got {other:?}"),
        },
        _ => panic!("expected Settlement::AmendExistingTask"),
    }
    if let Some(g) = prepared.guard {
        g.fail("test cleanup");
    }

    // With 2 active steerable tasks on `"main"`, deterministic fastpath defers to LLM router;
    // when upstream is unreachable, intake MUST degrade deterministically to the most recently
    // updated active task instead of dropping user input.
    let root_fail = TempDataRoot::new("intake-upstream-fallback");
    let rt_fail = build_offline_http_provider_runtime(&root_fail);
    for (tid, updated) in [
        ("task-ambig-a", "2026-12-29T05:00:00Z"),
        ("task-ambig-b", "2026-12-29T06:00:00Z"),
    ] {
        let s: TaskSnapshot = serde_json::from_value(json!({
            "taskId": tid,
            "title": tid,
            "directive": "goal",
            "projectId": "demo",
            "agentKey": agent_key,
            "sessionId": "main",
            "currentOwner": agent_key,
            "ownerEpoch": 1,
            "status": "running",
            "createdAt": updated,
            "updatedAt": updated
        }))
        .unwrap();
        rt_fail.insert_task_snapshot_for_test(s);
    }
    let degraded = rt_fail
        .prepare_chat_intake_in_session(PrepareChatIntakeRequest {
            text: "请跟进最新进展",
            agent_key: Some(agent_key),
            session_id: None,
            task_id: None,
            images: Vec::new(),
            provider_id: Some("test-offline"),
            model_override: None,
            mode: Some("classify"),
            interactive_mode: None,
            delivery_event_id: Some("ev-degraded-1"),
            cutoff: Some(future_cutoff),
            confirm_transfer_ingress: false,
        })
        .await
        .expect("upstream intake failure must degrade deterministically instead of dropping user input");
    match degraded.action {
        PreparedIntakeAction::Settlement(settled) => match &settled.0.action {
            IntakeSettlementAction::AmendExistingTask { task_id, .. } => {
                assert_eq!(
                    task_id, "task-ambig-b",
                    "must route to most recently active task"
                );
            }
            other => panic!("expected degraded AmendExistingTask, got {other:?}"),
        },
        _ => panic!("expected degraded Settlement"),
    }
    if let Some(g) = degraded.guard {
        g.fail("test cleanup");
    }
}

#[test]
fn global_memory_cross_project_shares_byte_identical_system_prompt_without_workspace_contamination() {
    let tmp = TempDataRoot::new("global-memory-prefix");
    let ws_a = tmp.0.join("ws-alpha");
    let ws_b = tmp.0.join("ws-beta");
    std::fs::create_dir_all(&ws_a).unwrap();
    std::fs::create_dir_all(&ws_b).unwrap();
    std::fs::write(ws_a.join("AGENTS.md"), "# Alpha Workspace Rules\nAlpha only.").unwrap();
    std::fs::write(ws_b.join("AGENTS.md"), "# Beta Workspace Rules\nBeta only.").unwrap();

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let wsa = rt.create_workspace_with_machine("Alpha", ws_a.to_str().unwrap(), None, None);
    let wsb = rt.create_workspace_with_machine("Beta", ws_b.to_str().unwrap(), None, None);
    let proj_a = wsa.projects[0].id.clone();
    let proj_b = wsb.projects[0].id.clone();

    let mem_a = rt
        .create_task(
            TaskCreateInput {
                title: "Memory Audit Alpha".into(),
                directive: "MEM-AUDIT-ALPHA".into(),
                project_id: Some(proj_a),
                agent_key: Some("global:memory".into()),
                initial_owner: Some("global:memory".into()),
                creator_id: Some("system".into()),
                workspace_cwd: Some(ws_a.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let mem_b = rt
        .create_task(
            TaskCreateInput {
                title: "Memory Audit Beta".into(),
                directive: "MEM-AUDIT-BETA".into(),
                project_id: Some(proj_b),
                agent_key: Some("global:memory".into()),
                initial_owner: Some("global:memory".into()),
                creator_id: Some("system".into()),
                workspace_cwd: Some(ws_b.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    let proj_ctx_a = rt.debug_context_projection("global:memory", Some(&mem_a));
    let proj_ctx_b = rt.debug_context_projection("global:memory", Some(&mem_b));
    assert_eq!(
        proj_ctx_a.system_prompt, proj_ctx_b.system_prompt,
        "global:memory static Layer::System prompt must be byte-identical across workspaces"
    );
    assert!(
        !proj_ctx_a.system_prompt.contains("Alpha Workspace Rules")
            && !proj_ctx_b.system_prompt.contains("Beta Workspace Rules"),
        "global:memory static system prompt must never inject per-project workspace AGENTS.md"
    );
}

#[tokio::test]
async fn tech_master_live_turn_context_cold_disk_reload_preserves_mode_and_clones_worker_context() {
    let tmp = TempDataRoot::new("tm-live-ctx-disk");
    let ws_dir = tmp.0.join("self-repo");
    std::fs::create_dir_all(&ws_dir).unwrap();

    let (tm_tid, pid, exp_key) = {
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(tmp.0.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt1 = KernelRuntime::new(cfg, true);
        let ws = rt1.create_workspace_with_machine("SelfRepo", ws_dir.to_str().unwrap(), None, None);
        let pid = ws.projects[0].id.clone();
        rt1.set_self_source_repo_path(Some(&ws_dir.display().to_string()))
            .unwrap();
        let exp_key = ha_types::default_explicit_agent_for_project(&pid);

        let created = rt1
            .create_task(
                TaskCreateInput {
                    title: "TM Disk Roundtrip".into(),
                    directive: "Inspect parser and hand off to worker".into(),
                    project_id: Some(pid.clone()),
                    agent_key: Some(exp_key.clone()),
                    initial_owner: Some(exp_key.clone()),
                    creator_id: Some("user".into()),
                    interactive_mode: Some(InteractiveMode::TechMaster),
                    workspace_cwd: Some(ws_dir.display().to_string()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        let tid = created.snapshot.task_id;
        let live_ctx: LiveTurnContext = serde_json::from_value(json!({
            "holder": exp_key,
            "role": "explicit",
            "interactiveMode": "tech_master",
            "workspaceCwd": ws_dir.display().to_string(),
            "checkpointCount": 0,
            "seenJournalLen": 1,
            "seenGoalPatchSeq": 0,
            "foldedGoalPatchSeq": 0,
            "messages": [
                {
                    "role": "system",
                    "content": "TM system"
                },
                {
                    "role": "assistant",
                    "content": "Completed breakthrough read_file.",
                    "toolCalls": [{
                        "callId": "tm-read-1",
                        "name": "read_file",
                        "arguments": { "path": "src/parser.rs" }
                    }]
                },
                {
                    "role": "tool",
                    "content": "pub fn parse() -> bool { true }",
                    "toolCallId": "tm-read-1"
                }
            ]
        }))
        .expect("deserialize LiveTurnContext");
        rt1.save_live_turn_context(&tid, live_ctx);
        let disk_raw = std::fs::read_to_string(rt1.live_turn_context_path(&tid)).unwrap();
        let disk_json: Value = serde_json::from_str(&disk_raw).unwrap();
        assert_eq!(
            disk_json["interactiveMode"].as_str(),
            Some("tech_master"),
            "live-turn-context.json must persist interactiveMode"
        );
        (tid, pid, exp_key)
    };

    // Boot a brand-new KernelRuntime (empty RAM LRU -> forces cold disk reload of live-turn-context.json)
    let cfg2 = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt2 = KernelRuntime::new(cfg2, true);
    rt2.set_self_source_repo_path(Some(&ws_dir.display().to_string()))
        .unwrap();
    assert!(
        rt2.has_live_turn_context(&tm_tid),
        "cold runtime must recognize persisted TechMaster live-turn-context.json"
    );
    let tm_snap = rt2.get_task(&tm_tid).unwrap().snapshot;
    let spawn_call = ToolCall {
        call_id: "tm-sharded-spawn".into(),
        name: "swarm.spawn".into(),
        arguments: BTreeMap::from([
            ("role".into(), json!("worker")),
            ("title".into(), json!("Sharded Worker Handoff")),
            ("cloneContext".into(), json!(true)),
            ("autoDispatch".into(), json!(false)),
            (
                "shards".into(),
                json!([
                    { "title": "Slice A", "directive": "Finish parser slice A" },
                    { "title": "Slice B", "directive": "Finish parser slice B" }
                ]),
            ),
        ]),
    };
    let res = rt2
        .handle_kernel_tool(&tm_tid, &tm_snap, &exp_key, &spawn_call, &[])
        .await
        .expect("sharded swarm.spawn with cloneContext=true after cold disk reload");
    assert!(
        res.ok,
        "expected sharded cloneContext spawn to succeed after cold reload (pid={pid}): {}",
        res.output
    );
    let payload: Value = serde_json::from_str(&res.output).unwrap();
    assert_eq!(payload["sharded"].as_bool(), Some(true));
    assert_eq!(payload["count"].as_u64(), Some(2));
}

#[test]
fn server_calibrated_token_budget_triggers_75pct_rotation_when_local_underestimates() {
    let messages = vec![
        ModelMessage {
            role: MessageRole::System,
            content: "system prompt".into(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
        },
        ModelMessage {
            role: MessageRole::User,
            content: "紧凑中文指令".into(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
        },
        ModelMessage {
            role: MessageRole::Assistant,
            content: String::new(),
            images: vec![],
            tool_calls: vec![ToolCall {
                call_id: "c1".into(),
                name: "read_file".into(),
                arguments: BTreeMap::new(),
            }],
            tool_call_id: None,
        },
        ModelMessage {
            role: MessageRole::Tool,
            content: "紧凑返回 1".into(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: Some("c1".into()),
        },
        ModelMessage {
            role: MessageRole::Assistant,
            content: String::new(),
            images: vec![],
            tool_calls: vec![ToolCall {
                call_id: "c2".into(),
                name: "read_file".into(),
                arguments: BTreeMap::new(),
            }],
            tool_call_id: None,
        },
        ModelMessage {
            role: MessageRole::Tool,
            content: "紧凑返回 2".into(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: Some("c2".into()),
        },
    ];
    let snap: TaskSnapshot = serde_json::from_value(json!({
        "taskId": "task-cal",
        "title": "Calibrated budget",
        "directive": "紧凑中文指令",
        "ownerEpoch": 1,
        "status": "running",
        "createdAt": "2026-12-29T00:00:00Z",
        "updatedAt": "2026-12-29T00:00:00Z"
    }))
    .unwrap();
    let endpoint = ha_types::ModelEndpointConfig {
        protocol: ha_types::ProviderProtocol::Responses,
        base_url: String::new(),
        api_key: None,
        model: "gpt-5.4".into(),
        extra_headers: BTreeMap::new(),
        reasoning_effort: None,
        timeout_ms: Some(10_000),
        first_response_timeout_ms: 10_000,
        max_tokens: 1_024,
        send_prompt_cache_key: None,
        prompt_cache_retention: None,
        anthropic_cache_ttl: None,
    };
    let mut ctx_tunables = ha_types::ContextTunables::default();
    ctx_tunables.output_reserve_tokens = 1_024;
    let budget = Budget::new_with_tunables(10_000, 75, &endpoint, &[], &ctx_tunables);
    let layout = TurnLayout {
        inbox: Default::default(),
        journal_len: 1,
        checkpoint_count: 0,
        input_scan_seq: 0,
        seen_goal_patch_seq: 0,
        folded_goal_patch_seq: 0,
        frozen_len: 2,
        checkpoint_chain_start: 1,
        checkpoint_chain_len: 0,
        history_boundary: 0,
        has_handoff: false,
        token_cursor: TokenCursor::default(),
        retained_steps: 0,
        resume_prompt: None,
        boot_recovery_notice: None,
        latest_instruction: "紧凑中文指令".into(),
    };

    // Without server calibration, local chars/4 estimate is ~50 tokens (< 7,500 threshold) -> Normal.
    let uncalibrated = s5_step_context_budget_plan()
        .run(
            &StepContextBudgetContext {
                policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
                task_id: "task-cal",
                snap: &snap,
                budget: &budget,
                initial_layout: &layout,
                initial_messages: &messages,
                prompt: None,
                preloaded_inputs: &[],
                tail_last_seq: None,
                atomic_save_prompt: None,
                server_calibrated_extra_tokens: 0,
            },
            StepContextBudgetRequest {
                checkpoint_interval_steps: 0,
                keep_recent_steps: 1,
                force_rotate: false,
            },
        )
        .expect("uncalibrated budget plan");
    assert!(matches!(
        uncalibrated,
        AdmittedStepContextBudgetOutcome::Admitted {
            plan: StepBudgetPlan::Normal { .. },
            ..
        }
    ));

    // With server_calibrated_extra_tokens = 8,000 (server reported ~8,050 inputTokens > 7,500),
    // S5StepContextBudgetPlan MUST trigger RotateCheckpoint before hitting context_length_exceeded!
    let calibrated = s5_step_context_budget_plan()
        .run(
            &StepContextBudgetContext {
                policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
                task_id: "task-cal",
                snap: &snap,
                budget: &budget,
                initial_layout: &layout,
                initial_messages: &messages,
                prompt: None,
                preloaded_inputs: &[],
                tail_last_seq: None,
                atomic_save_prompt: None,
                server_calibrated_extra_tokens: 8_000,
            },
            StepContextBudgetRequest {
                checkpoint_interval_steps: 0,
                keep_recent_steps: 1,
                force_rotate: false,
            },
        )
        .expect("calibrated budget plan");
    assert!(
        matches!(
            calibrated,
            AdmittedStepContextBudgetOutcome::Admitted {
                plan: StepBudgetPlan::RotateCheckpoint(_),
                ..
            }
        ),
        "server_calibrated_extra_tokens crossing 75% window threshold must trigger RotateCheckpoint"
    );
}

#[test]
fn usage_ledger_boot_hydration_streams_incrementally_via_snapshot_and_compaction_resets() {
    let tmp = TempDataRoot::new("usage-snapshot-hydration");
    let stats_dir = tmp.0.join("stats");
    std::fs::create_dir_all(&stats_dir).unwrap();
    let ledger_path = stats_dir.join("usage.jsonl");

    let mk_rec = |ts: &str, ts_ms: i64, in_tok: u64, cached_tok: u64| UsageLedgerRecord {
        ts: ts.to_string(),
        ts_ms,
        provider_id: "rcc-responses".into(),
        key_id: "no-key".into(),
        model: "gpt-5.4".into(),
        project_id: "proj-a".into(),
        agent_key: "proj-a:implicit".into(),
        agent_category: "subagent".into(),
        work_role: "worker".into(),
        task_id: Some("task-hydrated-1".into()),
        ok: true,
        error_code: None,
        input_tokens: in_tok,
        output_tokens: 100,
        cached_input_tokens: cached_tok,
        total_tokens: in_tok + 100,
        latency_ms: 250,
        cache_slot: Some("ha-slot-proj-a-worker-s0".into()),
        sticky_turn_state_hit: Some(true),
    };

    ha_types::append_jsonl_line(
        &ledger_path,
        &mk_rec("2026-12-29T01:00:00Z", 1_798_506_000_000, 1_000, 800),
    )
    .unwrap();
    ha_types::append_jsonl_line(
        &ledger_path,
        &mk_rec("2026-12-29T01:01:00Z", 1_798_506_060_000, 2_000, 1_600),
    )
    .unwrap();
    let len_after_2 = std::fs::metadata(&ledger_path).unwrap().len();

    // Boot #1: streams 2 lines and writes stats/task_live_stats.snapshot.json
    let cfg1 = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt1 = KernelRuntime::new(cfg1, true);
    let snap_path = rt1.task_live_stats_snapshot_path();
    assert!(snap_path.exists(), "boot #1 must persist task_live_stats.snapshot.json");
    let snap_v1: Value =
        serde_json::from_str(&std::fs::read_to_string(&snap_path).unwrap()).unwrap();
    assert_eq!(snap_v1["consumedLen"].as_u64(), Some(len_after_2));
    assert_eq!(
        snap_v1["tasks"]["task-hydrated-1"]["stats"]["modelCalls"].as_u64(),
        Some(2)
    );
    assert_eq!(
        snap_v1["tasks"]["task-hydrated-1"]["stats"]["inputTokens"].as_u64(),
        Some(3_000)
    );
    drop(rt1);

    // Append 1 more line and Boot #2: must seek directly to `len_after_2` and fold delta
    ha_types::append_jsonl_line(
        &ledger_path,
        &mk_rec("2026-12-29T01:02:00Z", 1_798_506_120_000, 4_000, 3_600),
    )
    .unwrap();
    let len_after_3 = std::fs::metadata(&ledger_path).unwrap().len();

    let cfg2 = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt2 = KernelRuntime::new(cfg2, true);
    let snap_v2: Value =
        serde_json::from_str(&std::fs::read_to_string(&snap_path).unwrap()).unwrap();
    assert_eq!(snap_v2["consumedLen"].as_u64(), Some(len_after_3));
    assert_eq!(
        snap_v2["tasks"]["task-hydrated-1"]["stats"]["modelCalls"].as_u64(),
        Some(3)
    );
    assert_eq!(
        snap_v2["tasks"]["task-hydrated-1"]["stats"]["inputTokens"].as_u64(),
        Some(7_000)
    );
    assert_eq!(
        snap_v2["tasks"]["task-hydrated-1"]["stats"]["lastRequestInputTokens"].as_u64(),
        Some(4_000)
    );

    // Compaction invalidates snapshot cleanly
    rt2.run_compaction(30, None, false).expect("run compaction");
    assert!(
        !snap_path.exists(),
        "run_compaction must invalidate task_live_stats.snapshot.json"
    );
}
