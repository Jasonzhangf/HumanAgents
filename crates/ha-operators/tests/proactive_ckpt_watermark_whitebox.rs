use ha_config::RoleSurfaceMask;
use ha_operators::tool_ops::core_tool_definitions_for_mask;
use ha_operators::checkpoint_op::{
    slice_agent_save_retained_tail, ACTIVE_GOAL_ANCHOR_TAG, AGENT_SAVE_DEFAULT_KEEP_RECENT_STEPS,
};
use ha_operators::fsm::{
    evaluate_proactive_compaction_nudge, format_context_watermark_segment,
    format_tool_round_execution_footer_with_context, ContextWatermarkTelemetry,
    CONTEXT_WATERMARK_SUGGEST_PERCENT, CONTEXT_WATERMARK_URGENT_PERCENT,
    WORKER_PROACTIVE_SAVE_STEP_NUDGE, WORKER_PROACTIVE_SAVE_STEP_THRESHOLD,
};
use ha_types::{ConsoleAgentRole, MessageRole, ModelMessage, SubagentRole, ToolCall};

fn user_msg(content: &str) -> ModelMessage {
    ModelMessage {
        role: MessageRole::User,
        content: content.to_string(),
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
    }
}

fn assistant_tool_msg(call_id: &str, name: &str) -> ModelMessage {
    ModelMessage {
        role: MessageRole::Assistant,
        content: format!("calling {name} ({call_id})"),
        images: Vec::new(),
        tool_calls: vec![ToolCall {
            call_id: call_id.to_string(),
            name: name.to_string(),
            arguments: Default::default(),
        }],
        tool_call_id: None,
    }
}

fn tool_result_msg(call_id: &str, content: &str) -> ModelMessage {
    ModelMessage {
        role: MessageRole::Tool,
        content: content.to_string(),
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: Some(call_id.to_string()),
    }
}

#[test]
fn watermark_segment_formats_exact_utilization_and_threshold() {
    let seg = format_context_watermark_segment(ContextWatermarkTelemetry {
        estimated_tokens: 118_000,
        window_tokens: 262_144,
        auto_rotate_percent: 75,
        can_proactive_save: true,
    });
    assert_eq!(seg, "上下文=45%(118k/262k, 75%自动压缩)");
}

#[test]
fn proactive_compaction_nudge_respects_thresholds_and_masks_readonly_roles() {
    let mk = |pct: usize, can_save: bool| ContextWatermarkTelemetry {
        estimated_tokens: pct * 1_000,
        window_tokens: 100_000,
        auto_rotate_percent: 75,
        can_proactive_save: can_save,
    };

    // Normal (<45%) emits no nudge for short worker or orchestrator turns.
    assert_eq!(
        evaluate_proactive_compaction_nudge(mk(20, true), Some(SubagentRole::Worker), 5),
        None
    );
    assert_eq!(
        evaluate_proactive_compaction_nudge(mk(44, true), None, 12),
        None
    );

    // Worker long-chain step threshold emits proactive save nudge at >=15 steps and >=30%.
    assert_eq!(
        evaluate_proactive_compaction_nudge(
            mk(29, true),
            Some(SubagentRole::Worker),
            WORKER_PROACTIVE_SAVE_STEP_THRESHOLD
        ),
        None
    );
    assert_eq!(
        evaluate_proactive_compaction_nudge(
            mk(30, true),
            Some(SubagentRole::Worker),
            WORKER_PROACTIVE_SAVE_STEP_THRESHOLD
        ),
        Some(WORKER_PROACTIVE_SAVE_STEP_NUDGE)
    );

    // Suggest (45..62) and Urgent (>=62) emit distinct nudges for writers.
    let suggest = evaluate_proactive_compaction_nudge(
        mk(CONTEXT_WATERMARK_SUGGEST_PERCENT, true),
        None,
        3,
    )
    .expect("suggest nudge");
    assert!(suggest.contains("checkpoint.op(action=\"save\""));
    assert!(suggest.contains("保留项目目标与最近几步"));

    let urgent = evaluate_proactive_compaction_nudge(
        mk(CONTEXT_WATERMARK_URGENT_PERCENT, true),
        Some(SubagentRole::Worker),
        2,
    )
    .expect("urgent nudge");
    assert!(urgent.contains("接近被动压缩阈值"));
    assert_ne!(urgent, suggest);

    // High watermark (75%) still suppresses nudge when role cannot call checkpoint.save.
    for sub in [
        Some(SubagentRole::Reviewer),
        Some(SubagentRole::Auditor),
        None,
    ] {
        assert_eq!(
            evaluate_proactive_compaction_nudge(mk(75, false), sub, 40),
            None
        );
    }

    let footer = format_tool_round_execution_footer_with_context(
        "proj-a:implicit/worker",
        "2026-12-26T00:40:00-08:00",
        "2026-12-26T08:40:00Z",
        ConsoleAgentRole::Implicit,
        Some(SubagentRole::Worker),
        false,
        16,
        None,
        Some(mk(50, true)),
    );
    assert!(footer.contains("上下文=50%(50k/100k, 75%自动压缩)"));
    assert!(footer.contains("checkpoint.op(action=\"save\""));

    let ro_footer = format_tool_round_execution_footer_with_context(
        "proj-a:implicit/reviewer",
        "2026-12-26T00:40:00-08:00",
        "2026-12-26T08:40:00Z",
        ConsoleAgentRole::Implicit,
        Some(SubagentRole::Reviewer),
        false,
        16,
        None,
        Some(mk(70, false)),
    );
    assert!(ro_footer.contains("上下文=70%(70k/100k, 75%自动压缩)"));
    assert!(!ro_footer.contains("checkpoint.op(action=\"save\""));
}

#[test]
fn checkpoint_op_l1_schema_exposes_proactive_compaction_and_param_descriptions() {
    let defs = core_tool_definitions_for_mask(RoleSurfaceMask::SUB_WORKER);
    let def = defs
        .iter()
        .find(|d| d.name == "checkpoint.op")
        .expect("checkpoint.op wire tool definition");
    assert!(def.description.contains("Save stage progress"));
    assert!(!def.description.to_ascii_lowercase().contains("handoff"));
    assert!(def.description.contains("lookup history"));
    assert!(def.description.contains("trace/read inspect"));

    let props = def.parameters["properties"].as_object().expect("properties");
    for required_param in [
        "action",
        "checkpointId",
        "title",
        "conclusion",
        "verifiedFacts",
        "nextGoal",
        "goalId",
        "tags",
        "tagMatch",
        "onlyCompleted",
        "sort",
        "reason",
        "lessonLearned",
        "reclaimChildren",
        "includeTrace",
        "keyword",
    ] {
        let desc = props
            .get(required_param)
            .and_then(|v| v.get("description"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        assert!(
            !desc.trim().is_empty(),
            "checkpoint.op L1 param `{required_param}` must have a non-empty description"
        );
    }
    for (param, needle) in [
        ("tags", "OR"),
        ("tagMatch", "all=AND"),
        ("onlyCompleted", "cold"),
        ("sort", "asc|desc"),
        ("goalId", "goal:A"),
    ] {
        let desc = props
            .get(param)
            .and_then(|v| v.get("description"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        assert!(
            desc.contains(needle),
            "checkpoint.op L1 param `{param}` description must expose `{needle}`, got: {desc}"
        );
    }
}

#[test]
fn slice_agent_save_retained_tail_keeps_last_steps_pairs_tools_and_preserves_goal() {
    let mut messages = vec![
        user_msg("Initial system-like frozen directive"),
        user_msg("Follow-up user goal: keep auth tokens compatible"),
    ];
    for idx in 1..=12 {
        let cid = format!("c{idx}");
        let name = if idx == 3 {
            "edit_file"
        } else if idx == 4 {
            "exec_command"
        } else {
            "read_file"
        };
        messages.push(assistant_tool_msg(&cid, name));
        messages.push(tool_result_msg(&cid, &format!("step {idx} result")));
    }
    // Unpaired dangling call (e.g. in-flight save) must never enter retained tail.
    messages.push(assistant_tool_msg("c13", "checkpoint.op"));

    let retained = slice_agent_save_retained_tail(
        &messages,
        1,
        messages.len(),
        AGENT_SAVE_DEFAULT_KEEP_RECENT_STEPS,
        64_000,
        Some("Follow-up user goal: keep auth tokens compatible"),
        "Initial system-like frozen directive",
    );
    assert_eq!(retained.retained_steps, 10);
    assert!(retained.goal_anchor_preserved);
    assert_eq!(retained.messages[0].role, MessageRole::User);
    assert!(retained.messages[0].content.starts_with(ACTIVE_GOAL_ANCHOR_TAG));
    assert!(retained.messages[0]
        .content
        .contains("keep auth tokens compatible"));

    let expected_ids: Vec<String> = (3..=12).map(|i| format!("c{i}")).collect();
    let assistant_call_ids: Vec<String> = retained
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::Assistant)
        .flat_map(|m| m.tool_calls.iter().map(|tc| tc.call_id.clone()))
        .collect();
    assert_eq!(assistant_call_ids, expected_ids);

    let tool_ids: Vec<String> = retained
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::Tool)
        .filter_map(|m| m.tool_call_id.clone())
        .collect();
    assert_eq!(tool_ids, expected_ids);

    // If the goal is already present inside a retained user message, do not duplicate an anchor.
    messages.insert(10, user_msg("Follow-up user goal: keep auth tokens compatible"));
    let deduped = slice_agent_save_retained_tail(
        &messages,
        1,
        messages.len() - 1,
        AGENT_SAVE_DEFAULT_KEEP_RECENT_STEPS,
        64_000,
        Some("Follow-up user goal: keep auth tokens compatible"),
        "Initial system-like frozen directive",
    );
    assert!(deduped.goal_anchor_preserved);
    assert!(!deduped
        .messages
        .iter()
        .any(|m| m.content.starts_with(ACTIVE_GOAL_ANCHOR_TAG)));
    assert_eq!(
        deduped
            .messages
            .iter()
            .filter(|m| m.role == MessageRole::User && m.content.contains("keep auth tokens compatible"))
            .count(),
        1
    );

    // Token cap trims oldest groups down to at least 1 group.
    let big_messages = vec![
        assistant_tool_msg("b1", "read_file"),
        tool_result_msg("b1", &"x".repeat(4_000)),
        assistant_tool_msg("b2", "read_file"),
        tool_result_msg("b2", &"y".repeat(4_000)),
        assistant_tool_msg("b3", "read_file"),
        tool_result_msg("b3", &"z".repeat(120)),
    ];
    let capped = slice_agent_save_retained_tail(&big_messages, 0, big_messages.len(), 3, 500, None, "dir");
    assert_eq!(capped.retained_steps, 1);
    assert_eq!(capped.messages[0].tool_calls[0].call_id, "b3");
}

#[test]
fn atomic_save_step_budget_retains_latest_10_paired_steps_excluding_save_trigger() {
    use ha_operators::context_op::budget::{Budget, TokenCursor};
    use ha_operators::subjects::s5_turn_context_plan::{
        s5_step_context_budget_plan, AdmittedStepContextBudgetOutcome, StepBudgetPlan,
        StepContextBudgetContext, StepContextBudgetRequest, TurnLayout,
        DEFAULT_TURN_CONTEXT_POLICY_TABLE,
    };
    use ha_types::{ModelEndpointConfig, ProviderProtocol, TaskSnapshot};
    use pipeline_runtime::ontology::CompositeChip;
    use std::collections::BTreeMap;

    let mut messages = vec![
        user_msg("System prefix"),
        user_msg("Root directive: finish refactor safely"),
    ];
    for idx in 1..=12 {
        let cid = format!("s{idx}");
        messages.push(assistant_tool_msg(&cid, "read_file"));
        messages.push(tool_result_msg(&cid, &format!("result-{idx}")));
    }
    // Trailing pure checkpoint.op(action="save") trigger step.
    messages.push(ModelMessage {
        role: MessageRole::Assistant,
        content: "saving milestone checkpoint".to_string(),
        images: Vec::new(),
        tool_calls: vec![ToolCall {
            call_id: "save-trigger".to_string(),
            name: "checkpoint.op".to_string(),
            arguments: BTreeMap::from([
                ("action".to_string(), serde_json::json!("save")),
                ("reason".to_string(), serde_json::json!("sub-phase done")),
            ]),
        }],
        tool_call_id: None,
    });
    messages.push(tool_result_msg(
        "save-trigger",
        r#"{"atomicCompactionScheduled":true,"mode":"atomic_llm_summarize_and_compact"}"#,
    ));

    let endpoint = ModelEndpointConfig {
        protocol: ProviderProtocol::Responses,
        base_url: String::new(),
        api_key: None,
        model: "gpt-5.4".into(),
        extra_headers: BTreeMap::new(),
        reasoning_effort: None,
        timeout_ms: Some(10_000),
        first_response_timeout_ms: 10_000,
        max_tokens: 4_096,
        send_prompt_cache_key: None,
        prompt_cache_retention: None,
        anthropic_cache_ttl: None,
    };
    let budget = Budget::new_with_tunables(
        262_144,
        75,
        &endpoint,
        &[],
        &ha_types::ContextTunables::default(),
    );
    let snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
        "taskId": "task-atomic-10",
        "title": "Atomic retain 10",
        "directive": "Root directive: finish refactor safely",
        "ownerEpoch": 1,
        "status": "running",
        "createdAt": "2026-12-30T00:00:00Z",
        "updatedAt": "2026-12-30T00:00:00Z"
    }))
    .expect("construct TaskSnapshot");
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
        latest_instruction: "Root directive: finish refactor safely".into(),
    };

    let outcome = s5_step_context_budget_plan()
        .run(
            &StepContextBudgetContext {
                policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
                task_id: "task-atomic-10",
                snap: &snap,
                budget: &budget,
                initial_layout: &layout,
                initial_messages: &messages,
                prompt: None,
                preloaded_inputs: &[],
                tail_last_seq: None,
                atomic_save_prompt: Some("summarize"),
                server_calibrated_extra_tokens: 0,
            },
            StepContextBudgetRequest {
                checkpoint_interval_steps: 0,
                keep_recent_steps: 20,
                force_rotate: true,
            },
        )
        .expect("atomic save step budget plan");

    let rot = match outcome {
        AdmittedStepContextBudgetOutcome::Admitted {
            plan: StepBudgetPlan::RotateCheckpoint(rot),
            ..
        } => rot,
        other => panic!("expected RotateCheckpoint, got {other:?}"),
    };
    assert!(
        rot.compacted_span
            .iter()
            .any(|m| m.tool_calls.iter().any(|tc| tc.call_id == "s1")),
        "compacted_span must cover early work step s1"
    );
    assert!(
        rot.compacted_span
            .iter()
            .any(|m| m.tool_calls.iter().any(|tc| tc.call_id == "s12")),
        "compacted_span must cover latest work step s12"
    );
    assert_eq!(
        rot.retained_steps, 10,
        "atomic checkpoint.save must retain latest 10 complete execution steps"
    );
    let expected: Vec<String> = (3..=12).map(|i| format!("s{i}")).collect();
    let assistant_ids: Vec<String> = rot
        .retained
        .iter()
        .filter(|m| m.role == MessageRole::Assistant)
        .flat_map(|m| m.tool_calls.iter().map(|tc| tc.call_id.clone()))
        .collect();
    let tool_ids: Vec<String> = rot
        .retained
        .iter()
        .filter(|m| m.role == MessageRole::Tool)
        .filter_map(|m| m.tool_call_id.clone())
        .collect();
    assert_eq!(assistant_ids, expected);
    assert_eq!(tool_ids, expected);
}

#[test]
fn slice_atomic_save_retained_tail_preserves_mixed_batch_and_allows_step_zero_save() {
    use ha_operators::checkpoint_op::slice_atomic_save_retained_tail;
    use std::collections::BTreeMap;

    // 1. Mixed batch `[read_file, checkpoint.op(action="save")]`: checkpoint control
    // call/result is stripped while the normal work call/result stays paired.
    let mixed = vec![
        user_msg("System"),
        assistant_tool_msg("r1", "read_file"),
        tool_result_msg("r1", "ok 1"),
        ModelMessage {
            role: MessageRole::Assistant,
            content: "read and save".to_string(),
            images: Vec::new(),
            tool_calls: vec![
                ToolCall {
                    call_id: "r2".to_string(),
                    name: "read_file".to_string(),
                    arguments: Default::default(),
                },
                ToolCall {
                    call_id: "s2".to_string(),
                    name: "checkpoint.op".to_string(),
                    arguments: BTreeMap::from([("action".to_string(), serde_json::json!("save"))]),
                },
            ],
            tool_call_id: None,
        },
        tool_result_msg("r2", "ok 2"),
        tool_result_msg("s2", "scheduled"),
    ];
    let mixed_tail = slice_atomic_save_retained_tail(&mixed, 1, mixed.len(), 10, 64_000, None, "System");
    assert_eq!(mixed_tail.retained_steps, 2);
    let mixed_ids: Vec<&str> = mixed_tail
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::Assistant)
        .flat_map(|m| m.tool_calls.iter().map(|tc| tc.call_id.as_str()))
        .collect();
    assert_eq!(mixed_ids, vec!["r1", "r2"]);

    // 2. Step-0 immediate pure checkpoint.save yields 0 retained steps cleanly.
    let step_zero = vec![
        user_msg("System"),
        ModelMessage {
            role: MessageRole::Assistant,
            content: "immediate save".to_string(),
            images: Vec::new(),
            tool_calls: vec![ToolCall {
                call_id: "save-0".to_string(),
                name: "checkpoint.op".to_string(),
                arguments: BTreeMap::from([("action".to_string(), serde_json::json!("save"))]),
            }],
            tool_call_id: None,
        },
        tool_result_msg("save-0", "scheduled"),
    ];
    let zero_tail =
        slice_atomic_save_retained_tail(&step_zero, 1, step_zero.len(), 10, 64_000, Some("System"), "System");
    assert_eq!(zero_tail.retained_steps, 0);
    assert!(zero_tail.messages.is_empty());
}
