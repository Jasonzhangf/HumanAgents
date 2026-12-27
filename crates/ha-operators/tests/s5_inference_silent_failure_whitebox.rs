use ha_operators::fsm::{TurnOp, TurnStepCounters, TurnStepDecision};
use ha_operators::subjects::s5_stream_step_adjudicator::{
    s5_stream_attempt_adjudicator, s5_stream_step_error_adjudicator,
    s5_stream_step_output_adjudicator, StreamAttemptEventFold, StreamAttemptSettlementContext,
    StreamAttemptSettlementOutcome, StreamAttemptSettlementRequest, StreamStepErrorContext,
    StreamStepErrorRequest, StreamStepOutputContext, StreamStepOutputRequest,
    DEFAULT_STREAM_STEP_POLICY_TABLE,
};
use ha_types::{ModelEvent, ModelUsage};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;

#[test]
fn empty_stream_output_marks_usage_ledger_failed_instead_of_ok() {
    let usage = ModelUsage {
        input_tokens: Some(120),
        output_tokens: Some(0),
        cached_input_tokens: Some(0),
        total_tokens: Some(120),
    };
    let round_timing = json!({ "durationMs": 50 });
    let decision = TurnStepDecision::RetryEmptyResponse {
        next_empty_count: 1,
        delay_secs: 2,
        append_nudge: true,
        nudge_text: "nudge",
    };
    let ctx = StreamStepOutputContext {
        policy: &DEFAULT_STREAM_STEP_POLICY_TABLE,
        task_id: "task-empty-wb",
        holder: "proj-x:explicit",
        stat_project_id: "proj-x",
        stat_agent_cat: "explicit",
        stat_work_role: "explicit",
        resolved_provider_id: "rcc",
        resolved_key_id: "k1",
        model_name: "gpt-5.4",
        text: "",
        cleaned_text: "",
        reasoning: "",
        tool_calls: &[],
        pending_rotation_active: false,
        usage: Some(&usage),
        round_model_timing: &round_timing,
        save_success_logs_enabled: false,
        debug_request_id: None,
        messages: &[],
        tools: &[],
        turn_tool_trace: &[],
        resolved_decision: Some(&decision),
        failover_target: None,
    };
    let plan = s5_stream_step_output_adjudicator()
        .run(
            &ctx,
            StreamStepOutputRequest {
                step_index: 0,
                call_latency_ms: 50,
                now_epoch_ms: 1_798_400_000_000,
                pending_rotation_active: false,
                is_user_facing_holder: true,
            },
        )
        .expect("output adjudicator succeeds");

    assert!(!plan.has_valid_response, "empty response must not be valid");
    assert!(
        !plan.usage_record.ok,
        "empty upstream response must record usage_record.ok = false, not silently ok = true"
    );
    assert_eq!(
        plan.usage_record.error_code.as_deref(),
        Some("UPSTREAM_EMPTY_RESPONSE")
    );
}

#[test]
fn stream_attempt_adjudicator_rejects_missing_terminal_even_after_partial_text_delta() {
    let mut fold = StreamAttemptEventFold::default();
    fold.observe(
        ModelEvent::TextDelta {
            delta: "partial text before drop".into(),
        },
        12,
    );
    let outcome = s5_stream_attempt_adjudicator()
        .run(
            &StreamAttemptSettlementContext { fold: &fold },
            StreamAttemptSettlementRequest { duration_ms: 42 },
        )
        .expect("attempt adjudicator succeeds");
    match outcome {
        StreamAttemptSettlementOutcome::Failed {
            code,
            message,
            retryable,
        } => {
            assert_eq!(code, "provider.missing_terminal");
            assert!(message.contains("without Completed or Error"));
            assert!(retryable);
        }
        StreamAttemptSettlementOutcome::Settled { .. } => {
            panic!("missing terminal event must never settle as Ok")
        }
    }
}

#[test]
fn stream_attempt_adjudicator_accepts_completed_and_surfaces_provider_error() {
    let mut ok_fold = StreamAttemptEventFold::default();
    ok_fold.observe(
        ModelEvent::TextDelta {
            delta: "streamed body".into(),
        },
        5,
    );
    ok_fold.observe(
        ModelEvent::Completed {
            text: String::new(),
            tool_calls: Vec::new(),
            usage: Some(ModelUsage {
                input_tokens: Some(10),
                output_tokens: Some(5),
                cached_input_tokens: None,
                total_tokens: Some(15),
            }),
            finish_reason: Some("completed".into()),
        },
        20,
    );
    match s5_stream_attempt_adjudicator()
        .run(
            &StreamAttemptSettlementContext { fold: &ok_fold },
            StreamAttemptSettlementRequest { duration_ms: 20 },
        )
        .expect("completed attempt succeeds")
    {
        StreamAttemptSettlementOutcome::Settled { text, .. } => {
            assert_eq!(text, "streamed body");
        }
        StreamAttemptSettlementOutcome::Failed { code, .. } => {
            panic!("expected Settled, got Failed({code})")
        }
    }

    let mut err_fold = StreamAttemptEventFold::default();
    err_fold.observe(
        ModelEvent::Completed {
            text: "should not win over error".into(),
            tool_calls: Vec::new(),
            usage: None,
            finish_reason: None,
        },
        10,
    );
    err_fold.observe(
        ModelEvent::Error {
            code: "provider.503".into(),
            message: "upstream overloaded".into(),
            retryable: true,
        },
        15,
    );
    let err_res = s5_stream_attempt_adjudicator()
        .run(
            &StreamAttemptSettlementContext { fold: &err_fold },
            StreamAttemptSettlementRequest { duration_ms: 15 },
        )
        .expect("error attempt succeeds");
    match err_res {
        StreamAttemptSettlementOutcome::Failed {
            code,
            message,
            retryable,
        } => {
            assert_eq!(code, "provider.503");
            assert_eq!(message, "upstream overloaded");
            assert!(retryable);
        }
        StreamAttemptSettlementOutcome::Settled { .. } => {
            panic!("provider error must take precedence over Completed")
        }
    }
}

#[test]
fn stream_error_adjudicator_honors_custom_tunables_retry_and_failover_thresholds() {
    let mut counters = TurnStepCounters {
        phase: ha_operators::fsm::TurnLoopState::CallingModel,
        step_retries: 1,
        ..Default::default()
    };
    assert_eq!(counters.retry_budget.admit(true), Some(1));
    let ctx = StreamStepErrorContext {
        policy: &DEFAULT_STREAM_STEP_POLICY_TABLE,
        counters_before: counters,
        is_design_member: false,
        error_code: "provider.503",
        error_message: "temporary overload",
        error_retryable: true,
        task_id: "task-err-tunables",
        holder: "proj-x:explicit",
        stat_project_id: "proj-x",
        stat_agent_cat: "explicit",
        stat_work_role: "explicit",
        resolved_provider_id: "primary",
        resolved_key_id: "k1",
        model_name: "gpt-5.4",
        base_url: "http://127.0.0.1:1/v1",
        message_count: 2,
        tools: &[],
        tried_providers_after_insert: &["primary".into(), "backup".into()],
        sample_id_suffix: "abc123",
        failover_target: Some(("backup", "gpt-5.4-mini")),
        max_transient_retries: 2,
        transient_retries_before_failover: 1,
    };
    let plan = s5_stream_step_error_adjudicator()
        .run(
            &ctx,
            StreamStepErrorRequest {
                call_latency_ms: 100,
                now_epoch_ms: 1_798_400_000_000,
                has_backup_candidate: true,
                aborted: false,
            },
        )
        .expect("error adjudicator succeeds with custom tunables");
    assert_eq!(
        plan.turn_op,
        TurnOp::Failover,
        "transient_retries_before_failover=1 after 1 consumed retry must trigger Failover"
    );
}
