use ha_operators::context_op::budget::{eval_messages_with_cursor, PlanAction, TokenCursor};
use ha_operators::wasm_chips::budget::{
    eval_budget_wasm, ha_budget_policy, BudgetEvalInputRef, BudgetMessageRef, BudgetStage,
    BUDGET_CHIP_ID, BUDGET_CHIP_VERSION,
};
use ha_operators::wasm_chips::hygiene::{
    ha_hygiene_policy, prune_tool_result_wasm, reduce_tool_batch_with_policy_wasm,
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

    let p1 = eval_messages_with_cursor(
        &permissive,
        BudgetStage::Live,
        TokenCursor::default(),
        false,
        1,
        0,
        100,
        &msgs,
        None,
    )
    .expect("permissive eval");
    let p2 = eval_messages_with_cursor(
        &strict,
        BudgetStage::Live,
        TokenCursor::default(),
        false,
        1,
        0,
        100,
        &msgs,
        None,
    )
    .expect("strict eval");
    assert_eq!(p1.action, PlanAction::Send);
    assert_eq!(p2.action, PlanAction::FoldHistory);

    // Incremental O(delta) TokenCursor parity against force_rescan = true
    let mut seq = vec![msgs[0].clone()];
    let step1 = eval_messages_with_cursor(
        &permissive,
        BudgetStage::Live,
        TokenCursor::default(),
        false,
        1,
        0,
        50,
        &seq,
        None,
    )
    .expect("step1");
    seq.push(msgs[1].clone());
    let inc = eval_messages_with_cursor(
        &permissive,
        BudgetStage::Live,
        step1.next_cursor,
        false,
        1,
        0,
        50,
        &seq,
        None,
    )
    .expect("incremental");
    let full = eval_messages_with_cursor(
        &permissive,
        BudgetStage::Live,
        TokenCursor::default(),
        true,
        1,
        0,
        50,
        &seq,
        None,
    )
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
            extra_headers: BTreeMap::new(),
            reasoning_effort: Some("medium".into()),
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
            extra_headers: BTreeMap::new(),
            reasoning_effort: Some("high".into()),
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

    // Prune with HumanAgent cold policy banner + spin breaker threshold
    let pruned = prune_tool_result_wasm(
        "shell",
        true,
        42,
        &"a".repeat(30_000),
        1000,
        Some("/tmp/spill.txt"),
    )
    .expect("prune tool result");
    assert!(pruned.contains("read_file"));
    assert!(pruned.contains("/tmp/spill.txt"));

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
