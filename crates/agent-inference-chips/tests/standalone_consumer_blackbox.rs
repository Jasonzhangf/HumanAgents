//! Blackbox consumer test proving `agent-inference-chips` runs standalone with zero HumanAgent coupling.

use agent_inference_chips::context::{
    checkpoint_rotate_chip, context_assemble_chip, step_budget_gate_chip, Budget,
    BudgetAction, BudgetStage, CachedLiveContext, CheckpointRotateInput, ContextAssembleInput,
    HistoryPolicy, ResumeMode, RotationReason, StepBudgetInput, StepBudgetOutcome,
};
use agent_inference_chips::inference::{
    ExitContractPolicy, FinalDisposition, ToolBatchExecutionMode, tool_batch_plan_chip,
    ToolBatchCandidate, ToolBatchPlanInput,
};
use agent_inference_chips::protocol::{
    decode_sse_batch_chip, encode_anthropic_request_chip, encode_model_request_chip,
    encode_responses_request_chip, ModelRequestEncodeInput, SseDecodeBatchInput,
};
use agent_inference_chips::{
    all_inference_chip_inspections, export_inference_chip_catalog_json, EncodedHttpRequest,
    EndpointSpec, EngineEvent, HistoryItem, HostFuture, HostToolAuth, InferenceEngine,
    InferenceHost, Message, ModelStepOutput, ModelTiming, Protocol, Role, SlotContent, SlotSpec,
    StepError, ToolCall, ToolResult, ToolSchema, TurnRunConfig, Usage,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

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
fn catalog_exports_all_13_typed_chips_with_complete_steps() {
    let entries = all_inference_chip_inspections();
    assert_eq!(entries.len(), 13);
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
    assert_eq!(exported["chipCount"], 13);
}

#[test]
fn context_assemble_chip_preserves_frozen_prefix_and_sanitizes_tool_pairs() {
    let base_input = |cached: Option<CachedLiveContext>, prefix_memory: &str| ContextAssembleInput {
        slot_specs: SAMPLE_SLOTS.to_vec(),
        active_slot_id: "active".into(),
        history_slot_id: "history".into(),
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
        history_policy: HistoryPolicy::default(),
        is_terminal_or_closed: false,
        archived: false,
        cached_live: cached,
        restored_handoff_tail: vec![],
        unconsumed_journal_live_messages: vec![],
        drop_call_ids: vec![],
    };

    // 1. Cold rebuild
    let rebuilt = context_assemble_chip()
        .run(&(), base_input(None, "MEM V1"))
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
            &(),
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
            &(),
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
            &(),
            StepBudgetInput {
                budget,
                messages: large_messages.clone(),
                extra_prompt: None,
                resume_prompt: None,
                deferred_tokens: 0,
                already_folded_tokens: None,
                steps_since_checkpoint: 1,
                interval_steps: 25,
            },
        )
        .unwrap();
    assert_eq!(first_check.outcome, StepBudgetOutcome::NeedsFoldThenRecheck);

    let after_fold_rot = step_budget_gate_chip()
        .run(
            &(),
            StepBudgetInput {
                budget,
                messages: large_messages.clone(),
                extra_prompt: None,
                resume_prompt: None,
                deferred_tokens: 0,
                already_folded_tokens: Some(budget.trigger + 500),
                steps_since_checkpoint: 1,
                interval_steps: 25,
            },
        )
        .unwrap();
    assert_eq!(
        after_fold_rot.outcome,
        StepBudgetOutcome::RotateCheckpoint(RotationReason::ContextThresholdExceeded)
    );

    assert_eq!(budget.decide(BudgetStage::Final, 100), BudgetAction::Send);

    let rot = checkpoint_rotate_chip()
        .run(
            &(),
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

    // 1. Anthropic merges adjacent tool_results and sets 4 cache breakpoints
    let anth = encode_anthropic_request_chip()
        .run(
            &(),
            ModelRequestEncodeInput {
                endpoint: EndpointSpec {
                    protocol: Protocol::Anthropic,
                    base_url: "https://api.anthropic.com".into(),
                    model: "claude-sonnet-4".into(),
                    api_key: Some("sk-ant".into()),
                    reasoning_effort: Some("low".into()),
                    extra_headers: BTreeMap::new(),
                    timeout_ms: None,
                },
                messages: messages.clone(),
                tools: tools.clone(),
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
    assert_eq!(anth.body["thinking"]["budget_tokens"], 2048);
    assert_eq!(anth.body["messages"][2]["content"].as_array().unwrap().len(), 2);

    // 2. Codex Responses sets configured instructions and tool wire encoding
    let codex = encode_responses_request_chip()
        .run(
            &(),
            ModelRequestEncodeInput {
                endpoint: EndpointSpec {
                    protocol: Protocol::CodexResponses,
                    base_url: "".into(),
                    model: "gpt-5.4".into(),
                    api_key: None,
                    reasoning_effort: Some("xhigh".into()),
                    extra_headers: BTreeMap::new(),
                    timeout_ms: None,
                },
                messages: messages.clone(),
                tools: tools.clone(),
                stream: true,
                cache_key: Some("cache-1".into()),
                session_id: Some("sess-1".into()),
                sticky_turn_state: Some("sticky-val".into()),
                codex_instructions: Some("Custom Agent".into()),
                anthropic_version: None,
            },
        )
        .unwrap();
    assert_eq!(codex.url, "https://chatgpt.com/backend-api/codex/responses");
    assert_eq!(codex.body["instructions"], "Custom Agent");
    assert_eq!(codex.body["reasoning"]["effort"], "xhigh");
    assert!(codex
        .headers
        .iter()
        .any(|(k, v)| k == "x-codex-turn-state" && v == "sticky-val"));

    // 3. Generic encode_model_request_chip + decode_sse_batch_chip round-trip
    let dispatched = encode_model_request_chip()
        .run(
            &(),
            ModelRequestEncodeInput {
                endpoint: EndpointSpec {
                    protocol: Protocol::Responses,
                    base_url: "http://127.0.0.1:4444".into(),
                    model: "gpt-5.4".into(),
                    api_key: None,
                    reasoning_effort: None,
                    extra_headers: BTreeMap::new(),
                    timeout_ms: None,
                },
                messages: vec![Message::text(Role::User, "hello")],
                tools,
                stream: true,
                cache_key: None,
                session_id: None,
                sticky_turn_state: None,
                codex_instructions: None,
                anthropic_version: None,
            },
        )
        .unwrap();

    let sse_lines = vec![
        json!({"type":"response.reasoning_text.delta","delta":"thinking..."}).to_string(),
        json!({"type":"response.output_text.delta","delta":"Hello world"}).to_string(),
        json!({"type":"response.output_item.added","item":{"type":"function_call","id":"item_1","call_id":"call_9","name":"fs__read","arguments":"{}"}}).to_string(),
        json!({"type":"response.function_call_arguments.done","item_id":"item_1","call_id":"call_9","name":"fs__read","arguments":"{\"path\":\"a.txt\"}"}).to_string(),
        json!({"type":"response.completed","response":{"status":"completed","usage":{"input_tokens":100,"output_tokens":20,"total_tokens":120}}}).to_string(),
    ];
    let step_out = decode_sse_batch_chip()
        .run(
            &(),
            SseDecodeBatchInput {
                protocol: Protocol::Responses,
                model: "gpt-5.4".into(),
                sse_data_lines: sse_lines,
                wire_to_internal_tools: dispatched.wire_to_internal_tools,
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

#[derive(Clone)]
enum MockReply {
    Output(ModelStepOutput),
    Err(StepError),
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
                slot_specs: SAMPLE_SLOTS.to_vec(),
                active_slot_id: "active".into(),
                history_slot_id: "history".into(),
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
                history_policy: HistoryPolicy::default(),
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
            for_worker: false,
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
            // Step 0: transient retryable error triggers Retry before Step 1
            MockReply::Err(StepError::new("provider.503", "temporary overloaded", true)),
            // Step 1: 2 parallel readonly calls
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
            // Step 2: 1 sequential write call
            step_reply(
                "",
                vec![ToolCall {
                    call_id: "w1".into(),
                    name: "write".into(),
                    arguments: BTreeMap::new(),
                }],
            ),
            // Step 3: plain text triggers exit contract nudge once
            step_reply("draft text before close", vec![]),
            // Step 4: plain text triggers 2nd nudge or if AllowPlainText; wait - let's verify FailMissingExitContract?
            // Let's verify ToolBatchPlan directly too; here expect 3rd plain text fails unless allowed, wait: MAX_AUTHORITY_NUDGES = 2!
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

    // Check tool_batch_plan_chip directly for mixed/denied cases
    let mixed = tool_batch_plan_chip()
        .run(
            &(),
            ToolBatchPlanInput {
                candidates: vec![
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
                ],
            },
        )
        .unwrap();
    assert_eq!(mixed.mode, ToolBatchExecutionMode::Sequential);
    assert_eq!(mixed.authorized_calls.len(), 2);
    assert_eq!(mixed.denied_results.len(), 1);
    assert_eq!(mixed.denied_results[0].1.output, "no permission");
}

struct PlainTextHost;

impl InferenceHost for PlainTextHost {
    fn load_context(&self) -> HostFuture<'_, ContextAssembleInput> {
        Box::pin(async {
            Ok(ContextAssembleInput {
                slot_specs: SAMPLE_SLOTS.to_vec(),
                active_slot_id: "active".into(),
                history_slot_id: "history".into(),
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
                history_policy: HistoryPolicy::default(),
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
    assert_eq!(out.plan.summary, "Hello from generic chip engine!");
    assert_eq!(out.counters.step_index, 1);
}
