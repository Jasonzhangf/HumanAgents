//! Whitebox exhaustive truth-table tests for the four high-priority DSH-inspired policies:
//! 1. `repeat_tool_guard_op`: exact canonical repeat tool call advisory reminder.
//! 2. `tool_output_inline_limit`: normal-run spill policy (skipping read tools).
//! 3. `compaction_hygiene_op`: checkpoint `<recent-messages>` quote, tool-pair-safe omission,
//!    and compaction pressure failure backoff.
//! 4. `output_cap_policy_op`: fitted output cap, finish reason truncation detection, and
//!    truncation recovery policy + `codec_transport::extract_finish_reason_from_frames`.

use std::collections::BTreeMap;

use ha_operators::fsm::{
    classify_repeat_tool, compose_checkpoint_result_with_recent_quote,
    evaluate_compaction_pressure_backoff, evaluate_fitted_output_cap, evaluate_repeat_tool_call,
    evaluate_truncation_recovery, is_max_tokens_finish_reason,
    omit_oldest_tool_pair_safe_messages, render_recent_messages_quote_pure,
    update_compaction_pressure_state, CompactionPressureDisposition, CompactionPressureEvent,
    CompactionPressureState, RepeatToolChain, RepeatToolClass, TruncationRecoveryAction,
    TruncationRecoveryFacts, COMPACTION_PRESSURE_BACKOFF_TABLE, FINISH_REASON_TRUNCATION_TABLE,
    MAX_COMPACTION_PRESSURE_FAILURES, MIN_FITTED_OUTPUT_TOKENS, OUTPUT_CAP_FIT_POLICY_TABLE,
    REPEAT_TOOL_CLASS_TABLE, REPEAT_TOOL_THRESHOLD_TABLE, REPEAT_TOOL_TRANSITION_TABLE,
    SUMMARY_TOOL_RESULT_THRESHOLD_CHARS, TRUNCATION_RECOVERY_POLICY_TABLE,
};
use ha_operators::tool_ops::{
    evaluate_tool_output_spill_policy, ToolSpillDisposition, TOOL_OUTPUT_SPILL_POLICY_TABLE,
};
use ha_types::{MessageRole, ModelMessage, ProviderProtocol, ToolCall};
use serde_json::{json, Value};

#[test]
fn repeat_tool_guard_tables_and_chain_behavior() {
    assert!(!REPEAT_TOOL_CLASS_TABLE.is_empty());
    assert!(!REPEAT_TOOL_THRESHOLD_TABLE.is_empty());
    assert!(!REPEAT_TOOL_TRANSITION_TABLE.is_empty());

    assert_eq!(classify_repeat_tool("todo.write"), RepeatToolClass::Exclude);
    assert_eq!(
        classify_repeat_tool("timer.schedule"),
        RepeatToolClass::RestartAfterSuccess
    );
    assert_eq!(
        classify_repeat_tool("exec_command"),
        RepeatToolClass::Track
    );

    // Same arguments, different insertion order -> identical canonical key.
    let mut a1 = BTreeMap::new();
    a1.insert("cmd".into(), json!("gh run view 123"));
    a1.insert("nested".into(), json!({"z": 1, "a": 2}));
    let mut a2 = BTreeMap::new();
    a2.insert("nested".into(), json!({"a": 2, "z": 1}));
    a2.insert("cmd".into(), json!("gh run view 123"));
    let c1 = ha_operators::fsm::canonicalize_tool_arguments(&a1);
    let c2 = ha_operators::fsm::canonicalize_tool_arguments(&a2);
    assert_eq!(c1, c2);

    let mut chain = RepeatToolChain::default();
    assert!(evaluate_repeat_tool_call(&mut chain, "exec_command", &c1, true).is_none());
    // Excluded tool is transparent and must not break the streak.
    assert!(evaluate_repeat_tool_call(&mut chain, "todo.write", "{}", true).is_none());
    assert!(evaluate_repeat_tool_call(&mut chain, "exec_command", &c2, true).is_none());
    // 3rd identical call -> Gentle reminder.
    let gentle = evaluate_repeat_tool_call(&mut chain, "exec_command", &c1, true)
        .expect("3rd repeat must emit gentle reminder");
    assert!(gentle.contains("重复"), "unexpected gentle text: {gentle}");
    assert!(evaluate_repeat_tool_call(&mut chain, "exec_command", &c1, true).is_none());
    // 5th identical call -> Detailed reminder.
    let detailed = evaluate_repeat_tool_call(&mut chain, "exec_command", &c1, true)
        .expect("5th repeat must emit detailed reminder");
    assert!(detailed.contains("exec_command"));
    assert!(detailed.contains("5"));

    // Successful RestartAfterSuccess clears the chain.
    assert!(evaluate_repeat_tool_call(&mut chain, "timer.schedule", "{}", true).is_none());
    assert_eq!(chain.count, 0);

    // Failed RestartAfterSuccess counts normally.
    assert!(evaluate_repeat_tool_call(&mut chain, "timer.schedule", "{}", false).is_none());
    assert_eq!(chain.count, 1);

    // Long argument preview is capped at 500 chars with `… (+N more chars)`.
    let mut long_args = BTreeMap::new();
    long_args.insert("cmd".into(), Value::String("x".repeat(700)));
    let long_canon = ha_operators::fsm::canonicalize_tool_arguments(&long_args);
    let mut long_chain = RepeatToolChain::default();
    for _ in 0..4 {
        let _reminder =
            evaluate_repeat_tool_call(&mut long_chain, "exec_command", &long_canon, true);
    }
    let long_detailed = evaluate_repeat_tool_call(&mut long_chain, "exec_command", &long_canon, true)
        .expect("5th long repeat emits detailed reminder");
    assert!(
        long_detailed.contains("… (+") && long_detailed.contains("more chars)"),
        "expected truncated preview marker in: {long_detailed}"
    );
}

#[test]
fn tool_output_spill_policy_skips_read_tools_and_spills_others() {
    assert!(!TOOL_OUTPUT_SPILL_POLICY_TABLE.is_empty());
    assert_eq!(
        evaluate_tool_output_spill_policy("exec_command", false),
        ToolSpillDisposition::NoSpillNeeded
    );
    assert_eq!(
        evaluate_tool_output_spill_policy("fs.read", true),
        ToolSpillDisposition::SkipReadTool
    );
    assert_eq!(
        evaluate_tool_output_spill_policy("file.read", true),
        ToolSpillDisposition::SkipReadTool
    );
    assert_eq!(
        evaluate_tool_output_spill_policy("read_file", true),
        ToolSpillDisposition::SkipReadTool
    );
    assert_eq!(
        evaluate_tool_output_spill_policy("exec_command", true),
        ToolSpillDisposition::PersistSpillFile
    );
    assert_eq!(
        evaluate_tool_output_spill_policy("fs.search", true),
        ToolSpillDisposition::PersistSpillFile
    );
}

#[test]
fn compaction_hygiene_backoff_omission_and_recent_quote() {
    assert!(!COMPACTION_PRESSURE_BACKOFF_TABLE.is_empty());

    let mut st = CompactionPressureState::default();
    assert_eq!(
        evaluate_compaction_pressure_backoff(&st),
        CompactionPressureDisposition::AllowSummary
    );
    // Repeated Other failures pause at MAX_COMPACTION_PRESSURE_FAILURES.
    for _ in 0..MAX_COMPACTION_PRESSURE_FAILURES {
        st = update_compaction_pressure_state(st, CompactionPressureEvent::FailedOther);
    }
    assert_eq!(
        evaluate_compaction_pressure_backoff(&st),
        CompactionPressureDisposition::PauseAutoSummary
    );
    // Model change resets backoff.
    st = update_compaction_pressure_state(st, CompactionPressureEvent::ModelChanged);
    assert_eq!(
        evaluate_compaction_pressure_backoff(&st),
        CompactionPressureDisposition::AllowSummary
    );
    // Single FailedTooLarge pauses immediately.
    st = update_compaction_pressure_state(st, CompactionPressureEvent::FailedTooLarge);
    assert_eq!(
        evaluate_compaction_pressure_backoff(&st),
        CompactionPressureDisposition::PauseAutoSummary
    );
    // Success resets backoff.
    st = update_compaction_pressure_state(st, CompactionPressureEvent::Succeeded);
    assert_eq!(
        evaluate_compaction_pressure_backoff(&st),
        CompactionPressureDisposition::AllowSummary
    );

    // Tool-pair-safe omission preserves frozen prefix and never splits Assistant tool_calls from Tool result.
    let mut msgs = vec![
        ModelMessage {
            role: MessageRole::System,
            content: "frozen sys".into(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
        },
        ModelMessage {
            role: MessageRole::Assistant,
            content: "calling tool 1".into(),
            images: vec![],
            tool_calls: vec![ToolCall {
                call_id: "c1".into(),
                name: "exec_command".into(),
                arguments: BTreeMap::new(),
            }],
            tool_call_id: None,
        },
        ModelMessage {
            role: MessageRole::Tool,
            content: "result 1".repeat(50),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: Some("c1".into()),
        },
        ModelMessage {
            role: MessageRole::User,
            content: "follow up question".into(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
        },
        ModelMessage {
            role: MessageRole::Assistant,
            content: "final answer".into(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
        },
    ];
    let mut summary_end = msgs.len();
    let omitted = omit_oldest_tool_pair_safe_messages(&mut msgs, 1, &mut summary_end);
    assert!(omitted >= 2, "must omit at least the full tool-call pair (omitted={omitted})");
    assert_eq!(msgs[0].content, "frozen sys");
    assert!(msgs[1].content.contains("已省略以适配摘要窗口"));
    assert_ne!(
        msgs[2].role,
        MessageRole::Tool,
        "must never leave an orphaned Tool message right after the omission notice"
    );

    // Recent quote renders dialogue, cuts long tool results, and omits failed tool calls.
    let huge_ok = "A".repeat(SUMMARY_TOOL_RESULT_THRESHOLD_CHARS + 500);
    let span = vec![
        ModelMessage {
            role: MessageRole::System,
            content: "skip system".into(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
        },
        ModelMessage {
            role: MessageRole::User,
            content: "please inspect build".into(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
        },
        ModelMessage {
            role: MessageRole::Assistant,
            content: "running checks".into(),
            images: vec![],
            tool_calls: vec![
                ToolCall {
                    call_id: "ok1".into(),
                    name: "exec_command".into(),
                    arguments: BTreeMap::new(),
                },
                ToolCall {
                    call_id: "fail1".into(),
                    name: "exec_command".into(),
                    arguments: BTreeMap::new(),
                },
            ],
            tool_call_id: None,
        },
        ModelMessage {
            role: MessageRole::Tool,
            content: huge_ok,
            images: vec![],
            tool_calls: vec![],
            tool_call_id: Some("ok1".into()),
        },
        ModelMessage {
            role: MessageRole::Tool,
            content: "[tool=exec_command ok=false] boom".into(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: Some("fail1".into()),
        },
    ];
    let quote = render_recent_messages_quote_pure(&span, 12_000).expect("quote produced");
    assert!(quote.starts_with("<recent-messages>"));
    assert!(quote.ends_with("</recent-messages>"));
    assert!(!quote.contains("skip system"));
    assert!(quote.contains("[User] please inspect build"));
    assert!(quote.contains("characters omitted"));
    assert!(!quote.contains("boom"));

    let composed_ok = compose_checkpoint_result_with_recent_quote(
        "Summary body",
        &span,
        12_000,
        10_000,
        |s| s.len() / 4,
    );
    assert!(composed_ok.contains("<recent-messages>"));

    let composed_tiny_budget = compose_checkpoint_result_with_recent_quote(
        "Summary body",
        &span,
        12_000,
        5,
        |s| s.len(),
    );
    assert_eq!(composed_tiny_budget, "Summary body");
}

#[test]
fn output_cap_fit_truncation_recovery_and_frame_extraction() {
    assert!(!OUTPUT_CAP_FIT_POLICY_TABLE.is_empty());
    assert!(!FINISH_REASON_TRUNCATION_TABLE.is_empty());
    assert!(!TRUNCATION_RECOVERY_POLICY_TABLE.is_empty());

    // Plenty of room -> unchanged.
    let fit_full = evaluate_fitted_output_cap(100_000, 10_000, 16_384);
    assert_eq!(fit_full.effective_max_tokens, 16_384);
    assert!(!fit_full.was_reduced);

    // Narrow room -> reduced, respecting MIN_FITTED_OUTPUT_TOKENS floor.
    let fit_reduced = evaluate_fitted_output_cap(10_000, 5_000, 16_384);
    assert!(fit_reduced.was_reduced);
    assert_eq!(fit_reduced.effective_max_tokens, 3_976);

    let fit_floor = evaluate_fitted_output_cap(10_000, 9_800, 16_384);
    assert!(fit_floor.was_reduced);
    assert_eq!(fit_floor.effective_max_tokens, MIN_FITTED_OUTPUT_TOKENS);

    assert!(is_max_tokens_finish_reason(Some("length")));
    assert!(is_max_tokens_finish_reason(Some("max_tokens")));
    assert!(is_max_tokens_finish_reason(Some("max_output_tokens")));
    assert!(!is_max_tokens_finish_reason(Some("stop")));
    assert!(!is_max_tokens_finish_reason(None));

    assert_eq!(
        evaluate_truncation_recovery(TruncationRecoveryFacts {
            was_cap_reduced: true,
            is_max_tokens_finish: true,
            is_pending_rotation: false,
            retries_used: 0,
            has_compactable_history: true,
        }),
        TruncationRecoveryAction::DiscardCompactAndRetry
    );
    assert_eq!(
        evaluate_truncation_recovery(TruncationRecoveryFacts {
            was_cap_reduced: false,
            is_max_tokens_finish: true,
            is_pending_rotation: false,
            retries_used: 0,
            has_compactable_history: true,
        }),
        TruncationRecoveryAction::KeepResponse
    );
    assert_eq!(
        evaluate_truncation_recovery(TruncationRecoveryFacts {
            was_cap_reduced: true,
            is_max_tokens_finish: true,
            is_pending_rotation: false,
            retries_used: 1,
            has_compactable_history: true,
        }),
        TruncationRecoveryAction::KeepResponse
    );

    // Frame extraction across all 3 protocols.
    let resp_sse = vec![json!({
        "type": "response.incomplete",
        "response": { "status": "incomplete", "incomplete_details": { "reason": "max_output_tokens" } }
    })
    .to_string()];
    assert_eq!(
        ha_operators::extract_finish_reason_from_frames(
            ProviderProtocol::Responses,
            Some(&resp_sse),
            None
        )
        .as_deref(),
        Some("max_output_tokens")
    );

    let chat_sse = vec![json!({
        "choices": [{ "finish_reason": "length" }]
    })
    .to_string()];
    assert_eq!(
        ha_operators::extract_finish_reason_from_frames(
            ProviderProtocol::OpenAiChat,
            Some(&chat_sse),
            None
        )
        .as_deref(),
        Some("length")
    );

    let anth_sse = vec![json!({
        "type": "message_delta",
        "delta": { "stop_reason": "max_tokens" }
    })
    .to_string()];
    assert_eq!(
        ha_operators::extract_finish_reason_from_frames(
            ProviderProtocol::Anthropic,
            Some(&anth_sse),
            None
        )
        .as_deref(),
        Some("max_tokens")
    );
}
