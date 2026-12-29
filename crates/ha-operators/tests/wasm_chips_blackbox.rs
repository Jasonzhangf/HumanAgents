use ha_operators::context_op::budget::{eval_messages_with_cursor, BudgetMessagesEvalInput, PlanAction, TokenCursor};
use ha_operators::wasm_chips::budget::{
    eval_budget_wasm, ha_budget_policy, BudgetEvalInputRef, BudgetMessageRef, BudgetStage,
    BUDGET_CHIP_ID, BUDGET_CHIP_VERSION,
};
use ha_operators::wasm_chips::hygiene::{
    ha_hygiene_policy, reduce_tool_batch_with_policy_wasm,
    sanitize_pairing_wasm, HYGIENE_CHIP_ID, HYGIENE_CHIP_VERSION, ToolBatchItem,
};
use ha_operators::wasm_chips::runtime::{SealedChipModule, WasmChipError};
use ha_operators::wasm_chips::sse_decode::{
    decode_raw_json_response_via_wasm, decode_sse_batch_wasm, SSE_DECODE_CHIP_ID, SSE_DECODE_CHIP_VERSION,
};
use ha_operators::wasm_chips::wire_encode::{
    encode_wire_request_wasm, WIRE_ENCODE_CHIP_ID, WIRE_ENCODE_CHIP_VERSION,
};
use ha_types::{
    ImageAttachment, MessageRole, ModelEndpointConfig, ModelMessage, ModelRequest,
    ProviderProtocol, ToolCall, ToolDefinition,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;

const CHIPS: &[(&str, &str)] = &[
    (BUDGET_CHIP_ID, BUDGET_CHIP_VERSION),
    (WIRE_ENCODE_CHIP_ID, WIRE_ENCODE_CHIP_VERSION),
    (SSE_DECODE_CHIP_ID, SSE_DECODE_CHIP_VERSION),
    (HYGIENE_CHIP_ID, HYGIENE_CHIP_VERSION),
];

#[test]
fn sealed_wasm_modules_load_pure_with_v1_abi_and_fail_closed_boundaries() {
    for &(chip_id, version) in CHIPS {
        let module = SealedChipModule::load(chip_id, version)
            .unwrap_or_else(|e| panic!("failed to load {chip_id}@{version}: {e}"));

        // -1: corrupt out-of-bounds linear memory pointer
        let err_ptr = module
            .eval_ad_hoc(&[], b"{}", None, Some((0x7fff_fff0, 32)))
            .expect_err("corrupt pointer must fail closed with InvalidPointer");
        assert_eq!(
            err_ptr,
            WasmChipError::InvalidPointer,
            "{chip_id} expected -1 InvalidPointer"
        );

        // -2: malformed/empty cold rule table
        let err_table = module
            .eval_ad_hoc(b"{not-json", b"{}", None, None)
            .expect_err("invalid cold table must fail closed with InvalidTable");
        assert_eq!(
            err_table,
            WasmChipError::InvalidTable,
            "{chip_id} expected -2 InvalidTable"
        );
    }

    // -3 InvalidInput, -4 OutputTooSmall, -5 RuleRefused on budget chip
    let budget_mod =
        SealedChipModule::load(BUDGET_CHIP_ID, BUDGET_CHIP_VERSION).expect("load budget chip");
    let valid_policy = serde_json::to_vec(&ha_budget_policy(128_000, 90, 0, 0, 10, true)).unwrap();

    let err_input = budget_mod
        .eval_ad_hoc(&valid_policy, b"{bad-input", None, None)
        .expect_err("malformed hot input must fail closed with InvalidInput");
    assert_eq!(err_input, WasmChipError::InvalidInput);

    let ok_input = serde_json::to_vec(&BudgetEvalInputRef {
        stage: BudgetStage::Live,
        cursor: TokenCursor::default(),
        force_rescan: true,
        frozen_len: 1,
        steps_since_checkpoint: 0,
        new_fold_boundary: 0,
        tools_tokens: Some(128),
        tools: Vec::new(),
        messages: vec![BudgetMessageRef {
            role: "user",
            content: "hello",
            image_count: 0,
            tool_calls: Vec::new(),
            tool_call_id: None,
        }],
        transient_prompt: None,
    })
    .unwrap();

    let err_small = budget_mod
        .eval_ad_hoc(&valid_policy, &ok_input, Some(4), None)
        .expect_err("tiny output cap without host growth must return OutputTooSmall (-4)");
    assert_eq!(err_small, WasmChipError::OutputTooSmall);

    // -5 RuleRefused when fail_closed_on_reject = true and tokens exceed trigger
    let tight_policy = serde_json::to_vec(&ha_budget_policy(5000, 50, 0, 0, 10, true)).unwrap();
    let over_input = serde_json::to_vec(&BudgetEvalInputRef {
        stage: BudgetStage::Final,
        cursor: TokenCursor::default(),
        force_rescan: true,
        frozen_len: 0,
        steps_since_checkpoint: 0,
        new_fold_boundary: 0,
        tools_tokens: Some(4000),
        tools: Vec::new(),
        messages: Vec::new(),
        transient_prompt: None,
    })
    .unwrap();
    let err_refused = budget_mod
        .eval_ad_hoc(&tight_policy, &over_input, None, None)
        .expect_err("fail_closed_on_reject must fail closed with RuleRefused (-5)");
    assert_eq!(err_refused, WasmChipError::RuleRefused);
}

#[test]
fn cold_table_swap_changes_behavior_and_cursor_matches_full_rescan() {
    let msgs = vec![
        ModelMessage {
            role: MessageRole::System,
            content: "system prompt".into(),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        },
        ModelMessage {
            role: MessageRole::User,
            content: "x".repeat(80_000),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        },
    ];

    // Identical hot input, swapped cold policy threshold_percent
    let permissive = ha_budget_policy(32_000, 95, 0, 0, 4, false);
    let strict = ha_budget_policy(32_000, 50, 0, 0, 4, false);

    let p1 = eval_messages_with_cursor(BudgetMessagesEvalInput { policy: &permissive, stage: BudgetStage::Live, cursor: TokenCursor::default(), force_rescan: false, frozen_len: 1, steps_since_checkpoint: 0, tools_tokens: 100, messages: &msgs, prompt: None })
    .expect("permissive eval");
    let p2 = eval_messages_with_cursor(BudgetMessagesEvalInput { policy: &strict, stage: BudgetStage::Live, cursor: TokenCursor::default(), force_rescan: false, frozen_len: 1, steps_since_checkpoint: 0, tools_tokens: 100, messages: &msgs, prompt: None })
    .expect("strict eval");
    assert_eq!(p1.action, PlanAction::Send);
    assert_eq!(p2.action, PlanAction::FoldHistory);

    // Incremental O(delta) TokenCursor parity against force_rescan = true
    let mut seq = vec![msgs[0].clone()];
    let step1 = eval_messages_with_cursor(BudgetMessagesEvalInput { policy: &permissive, stage: BudgetStage::Live, cursor: TokenCursor::default(), force_rescan: false, frozen_len: 1, steps_since_checkpoint: 0, tools_tokens: 50, messages: &seq, prompt: None })
    .expect("step1");
    seq.push(msgs[1].clone());
    let inc = eval_messages_with_cursor(BudgetMessagesEvalInput { policy: &permissive, stage: BudgetStage::Live, cursor: step1.next_cursor, force_rescan: false, frozen_len: 1, steps_since_checkpoint: 0, tools_tokens: 50, messages: &seq, prompt: None })
    .expect("incremental");
    let full = eval_messages_with_cursor(BudgetMessagesEvalInput { policy: &permissive, stage: BudgetStage::Live, cursor: TokenCursor::default(), force_rescan: true, frozen_len: 1, steps_since_checkpoint: 0, tools_tokens: 50, messages: &seq, prompt: None })
    .expect("full rescan");
    assert_eq!(inc.estimated_tokens, full.estimated_tokens);
    assert_eq!(inc.next_cursor, full.next_cursor);

    // Also test eval_budget_wasm direct Fail-Closed reject behavior
    let strict_fc = ha_budget_policy(32_000, 50, 0, 0, 4, true);
    let res = eval_budget_wasm(
        &strict_fc,
        &BudgetEvalInputRef {
            stage: BudgetStage::Final,
            cursor: TokenCursor::default(),
            force_rescan: true,
            frozen_len: 0,
            steps_since_checkpoint: 0,
            new_fold_boundary: 0,
            tools_tokens: Some(20_000),
            tools: Vec::new(),
            messages: Vec::new(),
            transient_prompt: None,
        },
    );
    assert_eq!(res, Err(WasmChipError::RuleRefused));
}

#[test]
fn zero_dom_wire_encode_covers_anthropic_cache_breakpoints_and_codex_routing() {
    let tools = vec![ToolDefinition {
        name: "task.search".into(),
        description: "search".into(),
        parameters: json!({"type":"object","properties":{"q":{"type":"string"}}}),
    }];
    let ant_req = ModelRequest {
        endpoint: ModelEndpointConfig {
            protocol: ProviderProtocol::Anthropic,
            base_url: "https://api.anthropic.com".into(),
            api_key: Some("secret-ant-key".into()),
            model: "claude-sonnet-4".into(),
            timeout_ms: Some(10_000),
            first_response_timeout_ms: 10_000,
            max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
            extra_headers: BTreeMap::new(),
            reasoning_effort: Some("medium".into()),
            send_prompt_cache_key: None,
            prompt_cache_retention: None,
            anthropic_cache_ttl: None,
        },
        messages: vec![
            ModelMessage {
                role: MessageRole::System,
                content: "Global prompt\n\n<!-- ha:system_prefix_boundary -->\n\nScope prompt".into(),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::User,
                content: "inspect workspace".into(),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            },
        ],
        tools: tools.clone(),
        stream: true,
        cache_key: Some("cache-1".into()),
        session_id: Some("sess-1".into()),
        conversation_id: None,
    };

    let ant_env = encode_wire_request_wasm(&ant_req, None, None).expect("anthropic encode");
    assert_eq!(ant_env.url, "https://api.anthropic.com/v1/messages");
    assert!(ant_env.breakpoint_count >= 2 && ant_env.breakpoint_count <= 4);
    assert!(ant_env
        .headers
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("x-api-key") && v == "secret-ant-key"));
    let ant_body: Value = serde_json::from_str(ant_env.body.get()).expect("valid anthropic JSON");
    assert_eq!(ant_body["model"], "claude-sonnet-4");
    assert!(ant_body["thinking"]["budget_tokens"].as_u64().is_some());

    let codex_req = ModelRequest {
        endpoint: ModelEndpointConfig {
            protocol: ProviderProtocol::CodexResponses,
            base_url: "https://chatgpt.com/backend-api/codex".into(),
            api_key: Some("oauth-tok".into()),
            model: "gpt-6.3-astra".into(),
            timeout_ms: Some(10_000),
            first_response_timeout_ms: 10_000,
            max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
            extra_headers: BTreeMap::new(),
            reasoning_effort: Some("high".into()),
            send_prompt_cache_key: None,
            prompt_cache_retention: None,
            anthropic_cache_ttl: None,
        },
        messages: vec![ModelMessage {
            role: MessageRole::User,
            content: "go".into(),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }],
        tools,
        stream: true,
        cache_key: Some("ck".into()),
        session_id: Some("sid".into()),
        conversation_id: None,
    };
    let codex_env =
        encode_wire_request_wasm(&codex_req, Some("turn-state-1"), None).expect("codex encode");
    assert_eq!(
        codex_env.url,
        "https://chatgpt.com/backend-api/codex/responses"
    );
    assert!(codex_env
        .headers
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("originator") && v == "pi"));
    assert!(codex_env
        .headers
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("x-codex-turn-state") && v == "turn-state-1"));
    assert_eq!(
        codex_env
            .wire_to_internal_tools
            .values()
            .next()
            .map(String::as_str),
        Some("task.search")
    );
}

#[test]
fn sse_decode_and_hygiene_chips_operate_end_to_end() {
    let mut tool_map = BTreeMap::new();
    tool_map.insert("task_search".into(), "task.search".into());
    let frames = vec![
        r#"{"type":"response.output_text.delta","delta":"hello "}"#.to_string(),
        r#"{"type":"response.output_item.done","item":{"type":"function_call","call_id":"c1","name":"task_search","arguments":"{\"q\":\"abc\"}"}}"#.to_string(),
        r#"{"type":"response.completed","response":{"status":"completed","usage":{"input_tokens":100,"output_tokens":20,"input_tokens_details":{"cached_tokens":60}}}}"#.to_string(),
    ];
    let decoded = decode_sse_batch_wasm(
        ProviderProtocol::Responses,
        "gpt-6.3-astra",
        &frames,
        &tool_map,
        1000,
        Some(120),
    )
    .expect("sse decode");
    assert_eq!(decoded.text, "hello ");
    assert_eq!(decoded.tool_calls.len(), 1);
    assert_eq!(decoded.tool_calls[0].name, "task.search");
    assert_eq!(decoded.timing.cache_hit_rate, Some(60.0));

    // Hygiene pairing repair must preserve User images while synthesizing missing tool output
    let img = ImageAttachment {
        id: Some("img1".into()),
        name: Some("screen.png".into()),
        mime_type: "image/png".into(),
        data_url: "data:image/png;base64,AAAA".into(),
        local_path: None,
        size_bytes: Some(4),
    };
    let mut convo = vec![
        ModelMessage {
            role: MessageRole::User,
            content: "look at this".into(),
            images: vec![img.clone()],
            tool_calls: Vec::new(),
            tool_call_id: None,
        },
        ModelMessage {
            role: MessageRole::Assistant,
            content: String::new(),
            images: Vec::new(),
            tool_calls: vec![ToolCall {
                call_id: "lost".into(),
                name: "shell".into(),
                arguments: BTreeMap::new(),
            }],
            tool_call_id: None,
        },
    ];
    let (syn, dropped, _) = sanitize_pairing_wasm(&mut convo, &[]).expect("sanitize pairing");
    assert_eq!(syn, 1);
    assert_eq!(dropped, 0);
    assert_eq!(convo.len(), 3);
    assert_eq!(convo[0].images.len(), 1);
    assert_eq!(convo[0].images[0].data_url, img.data_url);
    assert_eq!(convo[2].tool_call_id.as_deref(), Some("lost"));

    let spin_policy = ha_hygiene_policy(2000, 2);
    let batch1 = reduce_tool_batch_with_policy_wasm(
        &spin_policy,
        vec![ToolBatchItem {
            index: 0,
            call_id: "c1".into(),
            name: "shell".into(),
            ok: false,
            output: "err".into(),
            duration_ms: 10,
            spill_path: None,
        }],
        Some("shell".into()),
        1,
    )
    .expect("spin breaker");
    assert_eq!(batch1.consecutive_failures, 2);
    assert!(batch1
        .runaway_spin_reason
        .as_deref()
        .is_some_and(|r| r.contains("shell") && r.contains("2")));

    // Direct zero-DOM RawValue json_response decoding (Responses output_text mismatch must fail closed)
    let mut wire_map = BTreeMap::new();
    wire_map.insert("shell_exec".to_string(), "shell.exec".to_string());
    let raw_mismatch = serde_json::value::RawValue::from_string(
        json!({
            "status": "completed",
            "output_text": "tampered",
            "output": [{
                "type": "message",
                "role": "assistant",
                "content": [{ "type": "output_text", "text": "actual" }]
            }]
        })
        .to_string(),
    )
    .unwrap();
    let err = decode_raw_json_response_via_wasm(
        ProviderProtocol::Responses,
        "gpt-5.4",
        &raw_mismatch,
        &wire_map,
    )
    .expect_err("output_text mismatch must fail closed inside chip");
    assert_eq!(err.code, "provider.parse");
}

#[test]
fn wire_encode_covers_four_protocol_headers_body_retention_and_anthropic_ttl() {
    let header_val = |headers: &[(String, String)], key: &str| -> Option<String> {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.clone())
    };
    let make_req = |protocol: ProviderProtocol, base_url: &str| ModelRequest {
        endpoint: ModelEndpointConfig {
            protocol,
            base_url: base_url.into(),
            api_key: None,
            model: "test-model".into(),
            timeout_ms: Some(10_000),
            first_response_timeout_ms: 10_000,
            max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
            extra_headers: BTreeMap::new(),
            reasoning_effort: None,
            send_prompt_cache_key: None,
            prompt_cache_retention: None,
            anthropic_cache_ttl: None,
        },
        messages: vec![
            ModelMessage {
                role: MessageRole::System,
                content: "Global\n## Workspace Instructions Precedence\nProject".into(),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::User,
                content: "hi".into(),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            },
        ],
        tools: Vec::new(),
        stream: true,
        cache_key: Some("ha-slot-proj-worker-s0".into()),
        session_id: Some("ha-task-123".into()),
        conversation_id: Some("ha-conv-root".into()),
    };

    // Responses: retention opt-in, previous_response_id omitted, extra_headers precedence
    let mut resp_req = make_req(ProviderProtocol::Responses, "https://api.openai.com");
    let resp_default = encode_wire_request_wasm(&resp_req, Some("ts-1"), None).expect("resp");
    let resp_default_body: Value = serde_json::from_str(resp_default.body.get()).unwrap();
    assert_eq!(header_val(&resp_default.headers, "session-id").as_deref(), Some("ha-task-123"));
    assert_eq!(header_val(&resp_default.headers, "x-session-id").as_deref(), Some("ha-task-123"));
    assert_eq!(header_val(&resp_default.headers, "x-conversation-id").as_deref(), Some("ha-conv-root"));
    assert_eq!(header_val(&resp_default.headers, "x-routecodex-session-id").as_deref(), Some("ha-slot-proj-worker-s0"));
    assert_eq!(header_val(&resp_default.headers, "x-codex-turn-state").as_deref(), Some("ts-1"));
    assert!(resp_default_body.get("prompt_cache_retention").is_none());
    assert!(resp_default_body.get("previous_response_id").is_none());
    assert_eq!(resp_default_body["prompt_cache_key"], "ha-slot-proj-worker-s0");

    resp_req.endpoint.prompt_cache_retention = Some("24h".into());
    resp_req
        .endpoint
        .extra_headers
        .insert("x-routecodex-session-id".into(), "caller-override".into());
    let resp_opt = encode_wire_request_wasm(&resp_req, None, None).expect("resp opt");
    let resp_opt_body: Value = serde_json::from_str(resp_opt.body.get()).unwrap();
    assert_eq!(resp_opt_body["prompt_cache_retention"], "24h");
    assert_eq!(header_val(&resp_opt.headers, "x-routecodex-session-id").as_deref(), Some("caller-override"));

    // CodexResponses: session-id=cache_key, thread-id=conversation_id, fresh UUID x-client-request-id,
    // store=false, previous_response_id omitted, prompt_cache_retention NOT emitted.
    let mut codex_req = make_req(ProviderProtocol::CodexResponses, "https://chatgpt.com/backend-api/codex");
    codex_req.endpoint.prompt_cache_retention = Some("24h".into());
    let c1 = encode_wire_request_wasm(&codex_req, Some("ts-codex"), None).expect("codex1");
    let c2 = encode_wire_request_wasm(&codex_req, Some("ts-codex"), None).expect("codex2");
    let c1_body: Value = serde_json::from_str(c1.body.get()).unwrap();
    assert_eq!(header_val(&c1.headers, "session-id").as_deref(), Some("ha-slot-proj-worker-s0"));
    assert_eq!(header_val(&c1.headers, "thread-id").as_deref(), Some("ha-conv-root"));
    let rid1 = header_val(&c1.headers, "x-client-request-id").expect("rid1");
    let rid2 = header_val(&c2.headers, "x-client-request-id").expect("rid2");
    assert_ne!(rid1, rid2);
    assert!(uuid::Uuid::parse_str(&rid1).is_ok());
    assert!(uuid::Uuid::parse_str(&rid2).is_ok());
    assert_eq!(c1_body["store"], false);
    assert!(c1_body.get("previous_response_id").is_none());
    assert!(c1_body.get("prompt_cache_retention").is_none());

    // Codex fallbacks when cache_key and conversation_id are None
    codex_req.cache_key = None;
    codex_req.conversation_id = None;
    let c_fb = encode_wire_request_wasm(&codex_req, None, None).expect("codex fallback");
    assert_eq!(header_val(&c_fb.headers, "session-id").as_deref(), Some("ha-task-123"));
    assert_eq!(header_val(&c_fb.headers, "thread-id").as_deref(), Some("ha-task-123"));

    // OpenAiChat: prompt_cache_key default-on (clamped <= 64 chars), opt-out, retention opt-in
    let long_key = format!("ha-slot-{}-worker-s0", "x".repeat(80));
    let mut chat_req = make_req(ProviderProtocol::OpenAiChat, "https://api.openai.com");
    chat_req.cache_key = Some(long_key.clone());
    let chat_on = encode_wire_request_wasm(&chat_req, None, None).expect("chat on");
    let chat_on_body: Value = serde_json::from_str(chat_on.body.get()).unwrap();
    let sent_key = chat_on_body["prompt_cache_key"].as_str().expect("default-on prompt_cache_key");
    assert!(sent_key.len() <= 64);
    assert_eq!(sent_key, ha_operators::context_op::clamp_prompt_cache_key(&long_key));
    assert!(chat_on_body.get("prompt_cache_retention").is_none());

    chat_req.endpoint.send_prompt_cache_key = Some(false);
    chat_req.endpoint.prompt_cache_retention = Some("24h".into());
    let chat_off = encode_wire_request_wasm(&chat_req, None, None).expect("chat off");
    let chat_off_body: Value = serde_json::from_str(chat_off.body.get()).unwrap();
    assert!(chat_off_body.get("prompt_cache_key").is_none());
    assert_eq!(chat_off_body["prompt_cache_retention"], "24h");

    // Anthropic: affinity headers + default 5m ephemeral vs opt-in 1h TTL
    let mut ant_req = make_req(ProviderProtocol::Anthropic, "https://api.anthropic.com");
    let ant_5m = encode_wire_request_wasm(&ant_req, None, None).expect("ant 5m");
    let ant_5m_body: Value = serde_json::from_str(ant_5m.body.get()).unwrap();
    assert_eq!(header_val(&ant_5m.headers, "x-session-id").as_deref(), Some("ha-task-123"));
    assert_eq!(header_val(&ant_5m.headers, "x-conversation-id").as_deref(), Some("ha-conv-root"));
    assert_eq!(header_val(&ant_5m.headers, "x-routecodex-session-id").as_deref(), Some("ha-slot-proj-worker-s0"));
    assert_eq!(ant_5m_body["system"][0]["cache_control"], json!({"type": "ephemeral"}));

    ant_req.endpoint.anthropic_cache_ttl = Some("1h".into());
    let ant_1h = encode_wire_request_wasm(&ant_req, None, None).expect("ant 1h");
    let ant_1h_body: Value = serde_json::from_str(ant_1h.body.get()).unwrap();
    assert_eq!(
        ant_1h_body["system"][0]["cache_control"],
        json!({"type": "ephemeral", "ttl": "1h"})
    );
    assert_eq!(
        ant_1h_body["system"][1]["cache_control"],
        json!({"type": "ephemeral", "ttl": "1h"})
    );

    // Anthropic BP1/BP2 split at "\n## Role Instructions" when Project AGENTS.md is absent
    let mut ant_no_proj = make_req(ProviderProtocol::Anthropic, "https://api.anthropic.com");
    ant_no_proj.messages[0].content = "Core\n\nGlobal AGENTS\n\n## Role Instructions\nWorker body".into();
    let ant_no_proj_env = encode_wire_request_wasm(&ant_no_proj, None, None).expect("ant no proj");
    let ant_no_proj_body: Value = serde_json::from_str(ant_no_proj_env.body.get()).unwrap();
    let sys_arr = ant_no_proj_body["system"].as_array().expect("system blocks");
    assert_eq!(sys_arr.len(), 2, "{sys_arr:?}");
    assert_eq!(sys_arr[0]["text"], "Core\n\nGlobal AGENTS");
    assert_eq!(sys_arr[1]["text"], "## Role Instructions\nWorker body");
}

#[test]
fn wire_encode_adapts_reasoning_effort_for_deepseek_and_responses_models() {
    let encode_effort = |protocol: ProviderProtocol, model: &str, effort: Option<&str>| -> Value {
        let req = ModelRequest {
            endpoint: ModelEndpointConfig {
                protocol,
                base_url: "http://127.0.0.1:4444".into(),
                api_key: None,
                model: model.into(),
                timeout_ms: Some(10_000),
                first_response_timeout_ms: 10_000,
                max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
                extra_headers: BTreeMap::new(),
                reasoning_effort: effort.map(ToString::to_string),
                send_prompt_cache_key: None,
                prompt_cache_retention: None,
                anthropic_cache_ttl: None,
            },
            messages: vec![ModelMessage {
                role: MessageRole::User,
                content: "hi".into(),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            }],
            tools: Vec::new(),
            stream: true,
            cache_key: None,
            session_id: None,
            conversation_id: None,
        };
        let env = encode_wire_request_wasm(&req, None, None).expect("wire encode");
        serde_json::from_str(env.body.get()).expect("valid json body")
    };

    // DeepSeek on Responses & OpenAiChat: off->none, low/medium/high preserved, xhigh->high, minimal->low.
    for proto in [ProviderProtocol::Responses, ProviderProtocol::OpenAiChat] {
        for model in [
            "omlx.DeepSeek-V4.1-Flash-1214-abliterated-oQ4e-ngram-mtp",
            "deepseek-v4.1-flash",
        ] {
            let field = |v: &Value| {
                if proto == ProviderProtocol::Responses {
                    v["reasoning"]["effort"].as_str().map(ToString::to_string)
                } else {
                    v["reasoning_effort"].as_str().map(ToString::to_string)
                }
            };
            assert_eq!(field(&encode_effort(proto, model, Some("off"))).as_deref(), Some("none"));
            assert_eq!(field(&encode_effort(proto, model, Some("low"))).as_deref(), Some("low"));
            assert_eq!(field(&encode_effort(proto, model, Some("medium"))).as_deref(), Some("medium"));
            assert_eq!(field(&encode_effort(proto, model, Some("high"))).as_deref(), Some("high"));
            assert_eq!(field(&encode_effort(proto, model, Some("xhigh"))).as_deref(), Some("high"));
            assert_eq!(field(&encode_effort(proto, model, Some("minimal"))).as_deref(), Some("low"));
            assert_eq!(field(&encode_effort(proto, model, None)), None);
        }
    }

    // Responses ChatGPT GPT-5.2+ / GPT-6 / Codex: off->none, minimal->minimal, xhigh->xhigh.
    for model in ["gpt-5.4", "gpt-6.2-sol", "gpt-5.3-codex"] {
        assert_eq!(encode_effort(ProviderProtocol::Responses, model, Some("off"))["reasoning"]["effort"], "none");
        assert_eq!(encode_effort(ProviderProtocol::Responses, model, Some("minimal"))["reasoning"]["effort"], "minimal");
        assert_eq!(encode_effort(ProviderProtocol::Responses, model, Some("low"))["reasoning"]["effort"], "low");
        assert_eq!(encode_effort(ProviderProtocol::Responses, model, Some("medium"))["reasoning"]["effort"], "medium");
        assert_eq!(encode_effort(ProviderProtocol::Responses, model, Some("high"))["reasoning"]["effort"], "high");
        assert_eq!(encode_effort(ProviderProtocol::Responses, model, Some("xhigh"))["reasoning"]["effort"], "xhigh");
    }

    // GPT-5.1: off->none, minimal->minimal, xhigh degrades to high.
    assert_eq!(encode_effort(ProviderProtocol::Responses, "gpt-5.1", Some("off"))["reasoning"]["effort"], "none");
    assert_eq!(encode_effort(ProviderProtocol::Responses, "gpt-5.1", Some("minimal"))["reasoning"]["effort"], "minimal");
    assert_eq!(encode_effort(ProviderProtocol::Responses, "gpt-5.1", Some("xhigh"))["reasoning"]["effort"], "high");

    // o3: off omits reasoning entirely, xhigh degrades to high.
    let o3_off = encode_effort(ProviderProtocol::Responses, "o3", Some("off"));
    assert!(o3_off.get("reasoning").is_none(), "{o3_off}");
    assert_eq!(encode_effort(ProviderProtocol::Responses, "o3", Some("xhigh"))["reasoning"]["effort"], "high");
}

#[test]
fn anthropic_cache_places_breakpoint_on_tools_tail_and_skips_ephemeral_digests() {
    let tools = vec![
        ToolDefinition {
            name: "read_file".into(),
            description: "Read file".into(),
            parameters: json!({"type":"object","properties":{"path":{"type":"string"}}}),
        },
        ToolDefinition {
            name: "code.op".into(),
            description: "Code intelligence".into(),
            parameters: json!({"type":"object","properties":{"action":{"type":"string"}}}),
        },
    ];
    let req = ModelRequest {
        endpoint: ModelEndpointConfig {
            protocol: ProviderProtocol::Anthropic,
            base_url: "https://api.anthropic.com".into(),
            api_key: Some("ant-key".into()),
            model: "claude-sonnet-4".into(),
            timeout_ms: Some(10_000),
            first_response_timeout_ms: 10_000,
            max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
            extra_headers: BTreeMap::new(),
            reasoning_effort: None,
            send_prompt_cache_key: None,
            prompt_cache_retention: None,
            anthropic_cache_ttl: None,
        },
        messages: vec![
            ModelMessage {
                role: MessageRole::System,
                content: "Global identity\n\n## Role Instructions\nExplicit coordinator".into(),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::User,
                content: "# 全局核心常驻记忆 (memory.md)\nStable memory".into(),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::User,
                content: "Primary task directive: audit context cache".into(),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::Assistant,
                content: String::new(),
                images: Vec::new(),
                tool_calls: vec![ToolCall {
                    call_id: "c-1".into(),
                    name: "read_file".into(),
                    arguments: BTreeMap::from([("path".into(), json!("Cargo.toml"))]),
                }],
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::Tool,
                content: "[workspace]\nmembers = [\"crates/*\"]".into(),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: Some("c-1".into()),
            },
            ModelMessage {
                role: MessageRole::User,
                content: "<inflight-project-tasks count=\"1\">\n- t-1 [running] Worker\n</inflight-project-tasks>\n\n<charter-exploration-nudge projectId=\"proj-1\" path=\"/tmp/CHARTER.md\" frequency=\"max_once_per_24h\">\nnudge\n</charter-exploration-nudge>".into(),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            },
        ],
        tools,
        stream: true,
        cache_key: Some("ha-slot-proj-explicit".into()),
        session_id: Some("ha-task-exp-1".into()),
        conversation_id: Some("ha-conv-exp-1".into()),
    };

    let env = encode_wire_request_wasm(&req, None, None).expect("anthropic encode");
    assert_eq!(env.breakpoint_count, 4, "expected 4 Anthropic cache breakpoints");
    let body: Value = serde_json::from_str(env.body.get()).expect("valid anthropic body");

    // BP1: tools tail MUST carry cache_control even when system splits into 2 blocks.
    assert!(body["tools"][0].get("cache_control").is_none());
    assert_eq!(
        body["tools"][1]["cache_control"],
        json!({"type": "ephemeral"}),
        "tools.last() must hold Anthropic BP1 so large tool schemas stay cached"
    );

    // BP2: only the last system block carries cache_control when tools are non-empty.
    assert_eq!(body["system"].as_array().map(Vec::len), Some(2));
    assert!(
        body["system"][0].get("cache_control").is_none(),
        "system[0] must omit redundant breakpoint when tools.last() holds BP1"
    );
    assert_eq!(
        body["system"][1]["cache_control"],
        json!({"type": "ephemeral"}),
        "system.last() must hold Anthropic BP2"
    );

    // BP3: stable User prefix tail (messages[1] in Anthropic wire messages after System strip).
    let wire_msgs = body["messages"].as_array().expect("messages array");
    assert_eq!(
        wire_msgs[1]["content"][0]["cache_control"],
        json!({"type": "ephemeral"}),
        "stable User directive tail must hold BP3: {:?}",
        wire_msgs[1]
    );

    // BP4: skips ephemeral dynamic tail digests (<inflight-project-tasks / <charter-exploration-nudge)
    // and lands on the preceding tool_result message.
    let last_wire = wire_msgs.last().expect("last wire message");
    assert!(
        last_wire["content"].is_string(),
        "ephemeral dynamic tail digest must not consume BP4: {last_wire:?}"
    );
    assert_eq!(
        wire_msgs[3]["content"][0]["cache_control"],
        json!({"type": "ephemeral"}),
        "tool_result preceding ephemeral tail digest must hold BP4: {:?}",
        wire_msgs[3]
    );
}

