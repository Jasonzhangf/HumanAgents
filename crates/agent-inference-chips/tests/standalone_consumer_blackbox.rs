//! Blackbox consumer test proving `agent-inference-chips` runs standalone with zero HumanAgent coupling.

use agent_inference_chips::context::{
    checkpoint_rotate_chip, context_assemble_chip, step_budget_gate_chip, Budget,
    BudgetAction, BudgetStage, CachedLiveContext, CheckpointRotateInput, ContextAssembleInput,
    ContextAssemblePolicy, ResumeMode, RotationReason, StepBudgetInput, StepBudgetOutcome,
    StepBudgetPolicy, DEFAULT_CHECKPOINT_ROTATE_POLICY, DEFAULT_CONTEXT_ASSEMBLE_POLICY,
    DEFAULT_STEP_BUDGET_POLICY,
};
use agent_inference_chips::inference::{
    plan_tool_batch, route_step_entry, step_output_adjudicate_chip, tool_result_reduce_chip,
    ExecutedToolItem, ExitContractPolicy, OutputAdjudicatePolicy, StepEntryPlan,
    StepOutputAdjudicateInput, StepOutputDecision, ToolBatchCandidate, ToolBatchExecutionMode,
    ToolReducePolicy, ToolResultReduceInput, TurnCounters, TurnPhase,
    DEFAULT_OUTPUT_ADJUDICATE_POLICY, DEFAULT_TOOL_REDUCE_POLICY,
};
use agent_inference_chips::protocol::{
    decode_sse_batch_chip, encode_anthropic_request_chip, encode_model_request,
    encode_responses_request_chip, ModelRequestEncodeInput, ProtocolEncodePolicy,
    ResponsesEncodePolicy, SseDecodeBatchInput, DEFAULT_ANTHROPIC_ENCODE_POLICY,
    DEFAULT_PROTOCOL_DECODE_POLICY, DEFAULT_RESPONSES_ENCODE_POLICY,
};
use agent_inference_chips::{
    all_inference_chip_inspections, export_inference_chip_catalog_json, EndpointSpec,
    HistoryItem, Message, Protocol, Role, SlotContent, SlotSpec, ToolCall, ToolResult,
    ToolSchema,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;
use std::collections::BTreeMap;

const SAMPLE_SLOTS: &[SlotSpec] = &[
    SlotSpec {
        slot_id: "system",
        role: Role::System,
        dedup_tail: 0,
        in_frozen_prefix: true,
    },
    SlotSpec {
        slot_id: "memory",
        role: Role::User,
        dedup_tail: 0,
        in_frozen_prefix: true,
    },
    SlotSpec {
        slot_id: "directive",
        role: Role::User,
        dedup_tail: 0,
        in_frozen_prefix: true,
    },
    SlotSpec {
        slot_id: "history",
        role: Role::User,
        dedup_tail: 0,
        in_frozen_prefix: true,
    },
    SlotSpec {
        slot_id: "active",
        role: Role::User,
        dedup_tail: 0,
        in_frozen_prefix: false,
    },
    SlotSpec {
        slot_id: "inbox",
        role: Role::User,
        dedup_tail: 0,
        in_frozen_prefix: false,
    },
];

#[test]
fn catalog_exports_all_9_typed_chips_with_complete_steps() {
    let entries = all_inference_chip_inspections();
    assert_eq!(entries.len(), 9);
    for entry in &entries {
        assert!(
            !entry.inspection.graph.nodes.is_empty(),
            "chip {} must have nodes",
            entry.inspection.graph.id
        );
        assert_eq!(
            entry.inspection.execution.len(),
            entry.inspection.graph.nodes.len(),
            "chip {} execution steps must match graph nodes",
            entry.inspection.graph.id
        );
    }
    let exported = export_inference_chip_catalog_json();
    assert_eq!(exported["chipCount"], 9);

    // Zero-copy borrowed input structs must stay compact in stack footprint.
    assert!(std::mem::size_of::<StepBudgetInput<'_>>() <= 128);
    assert!(std::mem::size_of::<ModelRequestEncodeInput<'_>>() <= 160);
    assert!(std::mem::size_of::<SseDecodeBatchInput<'_>>() <= 96);
}

#[test]
fn context_assemble_chip_preserves_frozen_prefix_and_sanitizes_tool_pairs() {
    let policy = ContextAssemblePolicy {
        slot_specs: SAMPLE_SLOTS,
        ..DEFAULT_CONTEXT_ASSEMBLE_POLICY
    };

    let base_input = |cached: Option<CachedLiveContext>, prefix_memory: &str| ContextAssembleInput {
        prefix_slots: vec![
            SlotContent {
                slot_id: "system".into(),
                role: Role::System,
                content: "SYSTEM PROMPT".into(),
                images: vec![],
                dedup_tail: 0,
            },
            SlotContent {
                slot_id: "memory".into(),
                role: Role::User,
                content: prefix_memory.into(),
                images: vec![],
                dedup_tail: 0,
            },
            SlotContent {
                slot_id: "directive".into(),
                role: Role::User,
                content: "Analyze logs".into(),
                images: vec![],
                dedup_tail: 0,
            },
        ],
        tail_slots: vec![SlotContent {
            slot_id: "inbox".into(),
            role: Role::User,
            content: "1 unread item".into(),
            images: vec![],
            dedup_tail: 0,
        }],
        history_items: vec![HistoryItem {
            id: "ckpt-1".into(),
            created_at: "2026-12-15T01:00:00Z".into(),
            outcome: "succeeded".into(),
            title: "First run".into(),
            summary: "Inspected configs".into(),
            detail: "Full detail".into(),
        }],
        folded_boundary: 0,
        active_handoff_id: None,
        is_terminal_or_closed: false,
        archived: false,
        cached_live: cached,
        restored_handoff_tail: vec![],
        unconsumed_journal_live_messages: vec![],
        drop_call_ids: vec![],
    };

    // 1. Cold rebuild
    let rebuilt = context_assemble_chip()
        .run(&policy, base_input(None, "MEM V1"))
        .unwrap();
    assert_eq!(rebuilt.resume_mode, ResumeMode::Rebuild);
    assert_eq!(rebuilt.frozen_prefix_len, 4);
    assert_eq!(rebuilt.messages.len(), 5);

    // 2. Continue with matching prefix + balanced tool call/result
    let mut warm = rebuilt.messages[..4].to_vec();
    warm.push(Message {
        role: Role::Assistant,
        content: "".into(),
        images: vec![],
        tool_calls: vec![ToolCall {
            call_id: "call_1".into(),
            name: "fs.read".into(),
            arguments: BTreeMap::new(),
        }],
        tool_call_id: None,
    });
    let continued = context_assemble_chip()
        .run(
            &policy,
            base_input(
                Some(CachedLiveContext {
                    identity_matches: true,
                    frozen_prefix_len: 4,
                    messages: warm.clone(),
                    completed_since_cached: false,
                }),
                "MEM V1",
            ),
        )
        .unwrap();
    assert_eq!(continued.resume_mode, ResumeMode::Continue);
    assert_eq!(continued.synthesized_tool_pairs, 1);
    assert!(continued
        .messages
        .iter()
        .any(|m| m.role == Role::Tool && m.tool_call_id.as_deref() == Some("call_1")));

    // 3. Refresh when frozen prefix slot updates while retaining live tail
    let refreshed = context_assemble_chip()
        .run(
            &policy,
            base_input(
                Some(CachedLiveContext {
                    identity_matches: true,
                    frozen_prefix_len: 4,
                    messages: warm,
                    completed_since_cached: false,
                }),
                "MEM V2 UPDATED",
            ),
        )
        .unwrap();
    assert_eq!(refreshed.resume_mode, ResumeMode::Refresh);
    assert_eq!(refreshed.messages[1].content, "MEM V2 UPDATED");
    assert_eq!(refreshed.synthesized_tool_pairs, 1);

    // 4. Cold-policy swap: swap header & missing tool note without changing Chip code.
    let custom_policy = ContextAssemblePolicy {
        history_header: "## Custom Policy History",
        missing_tool_note: "[CUSTOM_SYNTHETIC_NOTE]",
        ..policy
    };
    let custom_out = context_assemble_chip()
        .run(&custom_policy, base_input(None, "MEM V1"))
        .unwrap();
    assert!(custom_out.messages[3].content.contains("## Custom Policy History"));
}

#[test]
fn budget_gate_and_checkpoint_rotate_chips_enforce_window_limits() {
    let ep = EndpointSpec {
        protocol: Protocol::Anthropic,
        base_url: "https://api.anthropic.com".into(),
        model: "claude-sonnet-4".into(),
        api_key: None,
        reasoning_effort: Some("low".into()),
        extra_headers: BTreeMap::new(),
        timeout_ms: None,
    };
    let budget = Budget::for_window_with_threshold(10_000, 80, 0, &[]);
    assert_eq!(budget.trigger, 5904.min(8000));

    let large_messages = vec![
        Message::text(Role::System, "SYS"),
        Message::text(Role::Assistant, "A ".repeat(14_000)),
        Message::text(Role::Assistant, "step 2 recent work"),
    ];

    let first_check = step_budget_gate_chip()
        .run(
            &DEFAULT_STEP_BUDGET_POLICY,
            StepBudgetInput {
                budget,
                messages: &large_messages,
                extra_prompt: None,
                resume_prompt: None,
                deferred_tokens: 0,
                already_folded_tokens: None,
                steps_since_checkpoint: 1,
                interval_steps: 25,
                premeasured_tokens: None,
            },
        )
        .unwrap();
    assert_eq!(first_check.outcome, StepBudgetOutcome::NeedsFoldThenRecheck);

    let after_fold_rot = step_budget_gate_chip()
        .run(
            &DEFAULT_STEP_BUDGET_POLICY,
            StepBudgetInput {
                budget,
                messages: &large_messages,
                extra_prompt: None,
                resume_prompt: None,
                deferred_tokens: 0,
                already_folded_tokens: Some(budget.trigger + 500),
                steps_since_checkpoint: 1,
                interval_steps: 25,
                premeasured_tokens: None,
            },
        )
        .unwrap();
    assert_eq!(
        after_fold_rot.outcome,
        StepBudgetOutcome::RotateCheckpoint(RotationReason::ContextThresholdExceeded)
    );

    // Cold-policy swap: changing threshold clamps changes budget without modifying Chip code.
    let tight_policy = StepBudgetPolicy {
        max_threshold_percent: 50,
        ..DEFAULT_STEP_BUDGET_POLICY
    };
    let tight_budget = Budget::new_with_policy(&tight_policy, 20_000, 80, &ep, &[]);
    assert_eq!(tight_budget.trigger, 10_000);

    assert_eq!(budget.decide(BudgetStage::Final, 100), BudgetAction::Send);

    let rot = checkpoint_rotate_chip()
        .run(
            &DEFAULT_CHECKPOINT_ROTATE_POLICY,
            CheckpointRotateInput {
                messages: large_messages,
                frozen_prefix_len: 1,
                live_base_len: 3,
                keep_recent_steps: 1,
                reason: RotationReason::ContextThresholdExceeded,
                window_tokens: 10_000,
                threshold_percent: 80,
                endpoint: ep,
                base_tokens_for_split: 200,
                directed_positions: vec![],
                compaction_instruction: "Summarize now".into(),
            },
        )
        .unwrap();
    assert!(!rot.proceed_as_normal_step);
    assert_eq!(rot.retained_steps, 1);
    assert_eq!(rot.summarized_steps, 1);
    assert_eq!(rot.retained_tail.len(), 1);
    assert!(rot.summary_messages.last().unwrap().content.contains("Summarize now"));
}

#[test]
fn protocol_encode_and_decode_chips_support_responses_and_anthropic() {
    let tools = vec![ToolSchema {
        name: "fs.read".into(),
        description: "Read file".into(),
        parameters: json!({ "type": "object" }),
    }];
    let messages = vec![
        Message::text(Role::System, "SYS"),
        Message::text(Role::User, "hi"),
        Message {
            role: Role::Assistant,
            content: "".into(),
            images: vec![],
            tool_calls: vec![
                ToolCall {
                    call_id: "c1".into(),
                    name: "fs.read".into(),
                    arguments: BTreeMap::new(),
                },
                ToolCall {
                    call_id: "c2".into(),
                    name: "fs.read".into(),
                    arguments: BTreeMap::new(),
                },
            ],
            tool_call_id: None,
        },
        Message {
            role: Role::Tool,
            content: "r1".into(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: Some("c1".into()),
        },
        Message {
            role: Role::Tool,
            content: "r2".into(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: Some("c2".into()),
        },
    ];

    // 1. Anthropic merges adjacent tool_results and sets 4 cache breakpoints into direct bytes.
    let anth_ep = EndpointSpec {
        protocol: Protocol::Anthropic,
        base_url: "https://api.anthropic.com".into(),
        model: "claude-sonnet-4".into(),
        api_key: Some("sk-ant".into()),
        reasoning_effort: Some("low".into()),
        extra_headers: BTreeMap::new(),
        timeout_ms: None,
    };
    let anth = encode_anthropic_request_chip()
        .run(
            &DEFAULT_ANTHROPIC_ENCODE_POLICY,
            ModelRequestEncodeInput {
                endpoint: &anth_ep,
                messages: &messages,
                tools: &tools,
                stream: true,
                cache_key: None,
                session_id: None,
                sticky_turn_state: None,
                codex_instructions: None,
                anthropic_version: None,
            },
        )
        .unwrap();
    assert_eq!(anth.url, "https://api.anthropic.com/v1/messages");
    let anth_body = anth.body_json_value().unwrap();
    assert_eq!(anth_body["thinking"]["budget_tokens"], 2048);
    assert_eq!(anth_body["messages"][2]["content"].as_array().unwrap().len(), 2);

    // 2. Codex Responses encodes cleanly without vendor defaults, plus cold-policy header injection.
    let codex_ep = EndpointSpec {
        protocol: Protocol::CodexResponses,
        base_url: "".into(),
        model: "gpt-5.4".into(),
        api_key: None,
        reasoning_effort: Some("xhigh".into()),
        extra_headers: BTreeMap::new(),
        timeout_ms: None,
    };
    const CUSTOM_RESP_POLICY: ResponsesEncodePolicy = ResponsesEncodePolicy {
        codex_static_headers: &[("originator", "custom-harness")],
        session_header_name: Some("x-custom-session"),
        ..DEFAULT_RESPONSES_ENCODE_POLICY
    };
    let codex = encode_responses_request_chip()
        .run(
            &CUSTOM_RESP_POLICY,
            ModelRequestEncodeInput {
                endpoint: &codex_ep,
                messages: &messages,
                tools: &tools,
                stream: true,
                cache_key: Some("cache-1"),
                session_id: Some("sess-1"),
                sticky_turn_state: Some("sticky-val"),
                codex_instructions: Some("Custom Agent"),
                anthropic_version: None,
            },
        )
        .unwrap();
    assert_eq!(codex.url, "https://chatgpt.com/backend-api/codex/responses");
    let codex_body = codex.body_json_value().unwrap();
    assert_eq!(codex_body["instructions"], "Custom Agent");
    assert_eq!(codex_body["reasoning"]["effort"], "xhigh");
    assert!(codex
        .headers
        .iter()
        .any(|(k, v)| k == "x-codex-turn-state" && v == "sticky-val"));
    assert!(codex
        .headers
        .iter()
        .any(|(k, v)| k == "originator" && v == "custom-harness"));

    // 3. encode_model_request + decode_sse_batch_chip zero-copy round-trip
    let resp_ep = EndpointSpec {
        protocol: Protocol::Responses,
        base_url: "http://127.0.0.1:4444".into(),
        model: "gpt-5.4".into(),
        api_key: None,
        reasoning_effort: None,
        extra_headers: BTreeMap::new(),
        timeout_ms: None,
    };
    let simple_msg = vec![Message::text(Role::User, "hello")];
    const CUSTOM_PROTO_POLICY: ProtocolEncodePolicy = ProtocolEncodePolicy {
        responses: &CUSTOM_RESP_POLICY,
        anthropic: &DEFAULT_ANTHROPIC_ENCODE_POLICY,
    };
    let dispatched = encode_model_request(
        &CUSTOM_PROTO_POLICY,
        ModelRequestEncodeInput {
            endpoint: &resp_ep,
            messages: &simple_msg,
            tools: &tools,
            stream: true,
            cache_key: None,
            session_id: Some("sess-resp"),
            sticky_turn_state: None,
            codex_instructions: None,
            anthropic_version: None,
        },
    )
    .unwrap();
    assert!(dispatched
        .headers
        .iter()
        .any(|(k, v)| k == "x-custom-session" && v == "sess-resp"));

    let l1 = json!({"type":"response.reasoning_text.delta","delta":"thinking..."}).to_string();
    let l2 = json!({"type":"response.output_text.delta","delta":"Hello world"}).to_string();
    let l3 = json!({"type":"response.output_item.added","item":{"type":"function_call","id":"item_1","call_id":"call_9","name":"fs__read","arguments":"{}"}}).to_string();
    let l4 = json!({"type":"response.function_call_arguments.done","item_id":"item_1","call_id":"call_9","name":"fs__read","arguments":"{\"path\":\"a.txt\"}"}).to_string();
    let l5 = json!({"type":"response.completed","response":{"status":"completed","usage":{"input_tokens":100,"output_tokens":20,"total_tokens":120}}}).to_string();
    let sse_lines = [l1.as_str(), l2.as_str(), l3.as_str(), l4.as_str(), l5.as_str()];
    let step_out = decode_sse_batch_chip()
        .run(
            &DEFAULT_PROTOCOL_DECODE_POLICY,
            SseDecodeBatchInput {
                protocol: Protocol::Responses,
                model: "gpt-5.4",
                sse_data_lines: &sse_lines,
                wire_to_internal_tools: &dispatched.wire_to_internal_tools,
                duration_ms: 500,
                first_token_ms: Some(100),
            },
        )
        .unwrap();
    assert_eq!(step_out.reasoning, "thinking...");
    assert_eq!(step_out.text, "Hello world");
    assert_eq!(step_out.tool_calls.len(), 1);
    assert_eq!(step_out.tool_calls[0].name, "fs.read");
    assert_eq!(step_out.timing.output_tokens, 20);
}

#[test]
fn retired_helpers_and_cold_policies_work_deterministically() {
    assert_eq!(
        route_step_entry(TurnPhase::Preparing, false, false, true).unwrap(),
        StepEntryPlan::Abort
    );
    assert_eq!(
        route_step_entry(TurnPhase::Preparing, false, false, false).unwrap(),
        StepEntryPlan::PrepareHttpAndCallModel
    );

    let mixed = plan_tool_batch(vec![
        ToolBatchCandidate {
            index: 0,
            call: ToolCall {
                call_id: "a".into(),
                name: "read".into(),
                arguments: BTreeMap::new(),
            },
            allowed: true,
            readonly: true,
            denial_message: None,
        },
        ToolBatchCandidate {
            index: 1,
            call: ToolCall {
                call_id: "b".into(),
                name: "write".into(),
                arguments: BTreeMap::new(),
            },
            allowed: true,
            readonly: false,
            denial_message: None,
        },
        ToolBatchCandidate {
            index: 2,
            call: ToolCall {
                call_id: "c".into(),
                name: "bad".into(),
                arguments: BTreeMap::new(),
            },
            allowed: false,
            readonly: false,
            denial_message: Some("no permission".into()),
        },
    ])
    .unwrap();
    assert_eq!(mixed.mode, ToolBatchExecutionMode::Sequential);
    assert_eq!(mixed.authorized_calls.len(), 2);
    assert_eq!(mixed.denied_results.len(), 1);
    assert_eq!(mixed.denied_results[0].1.output, "no permission");

    // Cold policy controls authority nudge limits without code edits.
    let strict_out = OutputAdjudicatePolicy {
        max_authority_nudges: 0,
        ..DEFAULT_OUTPUT_ADJUDICATE_POLICY
    };
    let dec = step_output_adjudicate_chip()
        .run(
            &strict_out,
            StepOutputAdjudicateInput {
                counters: TurnCounters::default(),
                has_tool_calls: false,
                has_text: true,
                allow_failover_switch: false,
                exit_policy: ExitContractPolicy::RequireContract {
                    nudge_text: "confirm".into(),
                    contract_tag: 1,
                },
                empty_nudge_text: None,
            },
        )
        .unwrap();
    assert_eq!(
        dec,
        StepOutputDecision::FailMissingExitContract { contract_tag: 1 }
    );

    // ToolReducePolicy custom threshold controls spin breaker.
    let custom_reduce = ToolReducePolicy {
        default_spin_failure_threshold: 1,
        spin_error_prefix: "CUSTOM_SPIN",
        ..DEFAULT_TOOL_REDUCE_POLICY
    };
    let red = tool_result_reduce_chip()
        .run(
            &custom_reduce,
            ToolResultReduceInput {
                results: vec![ExecutedToolItem {
                    index: 0,
                    call: ToolCall {
                        call_id: "t1".into(),
                        name: "shell".into(),
                        arguments: BTreeMap::new(),
                    },
                    result: ToolResult {
                        call_id: "t1".into(),
                        name: "shell".into(),
                        ok: false,
                        output: "boom".into(),
                    },
                    duration_ms: 10,
                    spill_path: None,
                }],
                prev_failed_tool: None,
                prev_consecutive_failures: 0,
                max_model_chars: None,
                spin_failure_threshold: None,
            },
        )
        .unwrap();
    assert!(red
        .runaway_spin_reason
        .unwrap()
        .starts_with("CUSTOM_SPIN"));
}

#[cfg(feature = "async-driver")]
mod async_driver_tests {
    use super::*;
    use agent_inference_chips::inference::StepOutputAdjudicateInput;
    use agent_inference_chips::{
        EncodedHttpRequest, EngineEvent, FinalDisposition, HostFuture, HostToolAuth,
        InferenceEngine, InferenceHost, ModelStepOutput, ModelTiming, TurnRunConfig, Usage,
    };
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use tokio::sync::watch;

    #[derive(Clone)]
    enum MockReply {
        Output(ModelStepOutput),
        Err(agent_inference_chips::StepError),
    }

    struct MockHost {
        replies: Mutex<VecDeque<MockReply>>,
        events: Mutex<Vec<String>>,
        concurrent_active: AtomicUsize,
        max_concurrent_observed: AtomicUsize,
    }

    impl InferenceHost for MockHost {
        fn load_context(&self) -> HostFuture<'_, ContextAssembleInput> {
            Box::pin(async {
                Ok(ContextAssembleInput {
                    prefix_slots: vec![
                        SlotContent {
                            slot_id: "system".into(),
                            role: Role::System,
                            content: "SYS".into(),
                            images: vec![],
                            dedup_tail: 0,
                        },
                        SlotContent {
                            slot_id: "directive".into(),
                            role: Role::User,
                            content: "Inspect and report".into(),
                            images: vec![],
                            dedup_tail: 0,
                        },
                    ],
                    tail_slots: vec![],
                    history_items: vec![],
                    folded_boundary: 0,
                    active_handoff_id: None,
                    is_terminal_or_closed: false,
                    archived: false,
                    cached_live: None,
                    restored_handoff_tail: vec![],
                    unconsumed_journal_live_messages: vec![],
                    drop_call_ids: vec![],
                })
            })
        }

        fn resolve_endpoint(
            &self,
            is_failover: bool,
            _tried: &[String],
        ) -> HostFuture<'_, (String, EndpointSpec, Vec<ToolSchema>, bool)> {
            Box::pin(async move {
                let id = if is_failover { "backup" } else { "primary" }.to_string();
                let ep = EndpointSpec {
                    protocol: Protocol::Responses,
                    base_url: "http://mock.local".into(),
                    model: "mock-model".into(),
                    api_key: None,
                    reasoning_effort: None,
                    extra_headers: BTreeMap::new(),
                    timeout_ms: None,
                };
                let tools = vec![
                    ToolSchema {
                        name: "read".into(),
                        description: "ro".into(),
                        parameters: json!({}),
                    },
                    ToolSchema {
                        name: "write".into(),
                        description: "rw".into(),
                        parameters: json!({}),
                    },
                ];
                Ok((id, ep, tools, !is_failover))
            })
        }

        fn invoke_model<'a>(
            &'a self,
            _encoded: EncodedHttpRequest,
            _abort_rx: &'a mut watch::Receiver<bool>,
        ) -> HostFuture<'a, ModelStepOutput> {
            Box::pin(async move {
                match self.replies.lock().unwrap().pop_front().unwrap() {
                    MockReply::Output(out) => Ok(out),
                    MockReply::Err(err) => Err(err),
                }
            })
        }

        fn authorize_tool(&self, call: &ToolCall) -> HostToolAuth {
            HostToolAuth {
                allowed: call.name != "forbidden",
                readonly: call.name == "read",
                denial_message: None,
            }
        }

        fn execute_tool<'a>(
            &'a self,
            call: &'a ToolCall,
            _abort_rx: &'a mut watch::Receiver<bool>,
        ) -> HostFuture<'a, (ToolResult, Option<String>)> {
            Box::pin(async move {
                let now_active = self.concurrent_active.fetch_add(1, Ordering::SeqCst) + 1;
                self.max_concurrent_observed
                    .fetch_max(now_active, Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(40)).await;
                self.concurrent_active.fetch_sub(1, Ordering::SeqCst);
                Ok((
                    ToolResult {
                        call_id: call.call_id.clone(),
                        name: call.name.clone(),
                        ok: true,
                        output: format!("ok:{}", call.call_id),
                    },
                    None,
                ))
            })
        }

        fn exit_contract_policy(&self) -> ExitContractPolicy {
            ExitContractPolicy::RequireContract {
                nudge_text: "must finish or confirm".into(),
                contract_tag: 0,
            }
        }

        fn on_event(&self, event: EngineEvent) -> HostFuture<'_, ()> {
            Box::pin(async move {
                let tag = match event {
                    EngineEvent::StepStarted { step_index } => format!("start:{step_index}"),
                    EngineEvent::ModelCompleted { step_index, .. } => format!("model:{step_index}"),
                    EngineEvent::CheckpointRotated { .. } => "rotated".to_string(),
                    EngineEvent::ToolBatchCompleted { trace_labels, .. } => {
                        format!("tools:{}", trace_labels.join(","))
                    }
                    EngineEvent::TurnEnded { .. } => "ended".to_string(),
                };
                self.events.lock().unwrap().push(tag);
                Ok(())
            })
        }
    }

    fn step_reply(text: &str, calls: Vec<ToolCall>) -> MockReply {
        MockReply::Output(ModelStepOutput {
            text: text.to_string(),
            reasoning: String::new(),
            tool_calls: calls,
            usage: Some(Usage {
                input_tokens: Some(50),
                output_tokens: Some(10),
                cached_input_tokens: None,
                total_tokens: Some(60),
            }),
            timing: ModelTiming {
                model: "mock-model".into(),
                duration_ms: 10,
                first_token_ms: Some(2),
                output_tokens: 10,
                tokens_per_sec: 100.0,
                estimated: false,
                cached_input_tokens: None,
                input_tokens: Some(50),
                cache_hit_rate: None,
            },
        })
    }

    #[tokio::test]
    async fn inference_engine_drives_parallel_readonly_tools_exit_nudge_and_completion() {
        let host = Arc::new(MockHost {
            replies: Mutex::new(VecDeque::from([
                MockReply::Err(agent_inference_chips::StepError::new(
                    "provider.503",
                    "temporary overloaded",
                    true,
                )),
                step_reply(
                    "",
                    vec![
                        ToolCall {
                            call_id: "r1".into(),
                            name: "read".into(),
                            arguments: BTreeMap::new(),
                        },
                        ToolCall {
                            call_id: "r2".into(),
                            name: "read".into(),
                            arguments: BTreeMap::new(),
                        },
                    ],
                ),
                step_reply(
                    "",
                    vec![ToolCall {
                        call_id: "w1".into(),
                        name: "write".into(),
                        arguments: BTreeMap::new(),
                    }],
                ),
                step_reply("draft text before close", vec![]),
                step_reply("second draft", vec![]),
                step_reply("third draft fails contract", vec![]),
            ])),
            events: Mutex::new(Vec::new()),
            concurrent_active: AtomicUsize::new(0),
            max_concurrent_observed: AtomicUsize::new(0),
        });

        let engine = InferenceEngine::from_arc(Arc::clone(&host));
        let (_tx, mut rx) = watch::channel(false);
        let err = engine
            .run_turn(&TurnRunConfig::default(), &mut rx)
            .await
            .expect_err("exhausted exit contract nudges must fail closed explicitly");
        assert_eq!(err.code, "turn.failed");
        assert!(err.message.contains("missing_exit_contract"));
        assert_eq!(
            host.max_concurrent_observed.load(Ordering::SeqCst),
            2,
            "readonly calls must run concurrently"
        );
        // Keep clippy/compiler happy about StepOutputAdjudicateInput import sanity
        let _ = std::mem::size_of::<StepOutputAdjudicateInput>();
    }

    struct PlainTextHost;

    impl InferenceHost for PlainTextHost {
        fn load_context(&self) -> HostFuture<'_, ContextAssembleInput> {
            Box::pin(async {
                Ok(ContextAssembleInput {
                    prefix_slots: vec![SlotContent {
                        slot_id: "directive".into(),
                        role: Role::User,
                        content: "Say hello".into(),
                        images: vec![],
                        dedup_tail: 0,
                    }],
                    tail_slots: vec![],
                    history_items: vec![],
                    folded_boundary: 0,
                    active_handoff_id: None,
                    is_terminal_or_closed: false,
                    archived: false,
                    cached_live: None,
                    restored_handoff_tail: vec![],
                    unconsumed_journal_live_messages: vec![],
                    drop_call_ids: vec![],
                })
            })
        }

        fn resolve_endpoint(
            &self,
            _is_failover: bool,
            _tried: &[String],
        ) -> HostFuture<'_, (String, EndpointSpec, Vec<ToolSchema>, bool)> {
            Box::pin(async {
                Ok((
                    "default".into(),
                    EndpointSpec {
                        protocol: Protocol::Anthropic,
                        base_url: "https://api.anthropic.com".into(),
                        model: "claude-sonnet-4".into(),
                        api_key: None,
                        reasoning_effort: None,
                        extra_headers: BTreeMap::new(),
                        timeout_ms: None,
                    },
                    vec![],
                    false,
                ))
            })
        }

        fn invoke_model<'a>(
            &'a self,
            encoded: EncodedHttpRequest,
            _abort_rx: &'a mut watch::Receiver<bool>,
        ) -> HostFuture<'a, ModelStepOutput> {
            assert_eq!(encoded.protocol, Protocol::Anthropic);
            Box::pin(async {
                Ok(ModelStepOutput {
                    text: "Hello from generic chip engine!".into(),
                    reasoning: String::new(),
                    tool_calls: vec![],
                    usage: None,
                    timing: ModelTiming {
                        model: "claude-sonnet-4".into(),
                        duration_ms: 5,
                        first_token_ms: Some(1),
                        output_tokens: 6,
                        tokens_per_sec: 100.0,
                        estimated: true,
                        cached_input_tokens: None,
                        input_tokens: None,
                        cache_hit_rate: None,
                    },
                })
            })
        }

        fn authorize_tool(&self, _call: &ToolCall) -> HostToolAuth {
            HostToolAuth {
                allowed: false,
                readonly: false,
                denial_message: None,
            }
        }

        fn execute_tool<'a>(
            &'a self,
            _call: &'a ToolCall,
            _abort_rx: &'a mut watch::Receiver<bool>,
        ) -> HostFuture<'a, (ToolResult, Option<String>)> {
            unreachable!("no tools requested")
        }

        fn exit_contract_policy(&self) -> ExitContractPolicy {
            ExitContractPolicy::AllowPlainText
        }
    }

    #[tokio::test]
    async fn inference_engine_completes_plain_text_turn_cleanly() {
        let engine = InferenceEngine::new(PlainTextHost);
        let (_tx, mut rx) = watch::channel(false);
        let out = engine
            .run_turn(&TurnRunConfig::default(), &mut rx)
            .await
            .unwrap();
        assert_eq!(out.plan.disposition, FinalDisposition::Completed);
        assert_eq!(out.plan.final_text, "Hello from generic chip engine!");
        assert_eq!(out.counters.step_index, 1);
    }
}
