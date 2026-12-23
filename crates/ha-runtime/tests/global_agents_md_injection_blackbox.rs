//! Blackbox tests for BUG-2026-1223-INJECT-GLOBAL-AGENTS-MD:
//! - Anthropic wire encoding splits `system[0]` (shared BP1: role prompt + Global AGENTS.md)
//!   and `system[1]` (BP2: Workspace Instructions Precedence + Project AGENTS.md) so a project
//!   with `Project AGENTS.md` and a project without it share byte-identical `system[0]`.
//! - Real disk scan picks up `~/.agents/AGENTS.md` for `ceo`, `explicit`, `implicit`, and `worker`
//!   when present on the host.

use ha_operators::context_op::{
    assemble_static_system_prompt_from_scan, inspect_workspace_instructions_for_role,
    RawWorkspaceInstructionsScan, ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE,
};
use ha_operators::wasm_chips::wire_encode::encode_wire_request_wasm;
use ha_types::{
    MessageRole, ModelEndpointConfig, ModelMessage, ModelRequest, ProviderProtocol, ToolDefinition,
};
use serde_json::Value;
use std::collections::BTreeMap;

#[test]
fn anthropic_wire_bp1_shares_global_agents_md_across_projects() {
    let scan_a = RawWorkspaceInstructionsScan {
        global_agents: Some(("/home/.agents/AGENTS.md".into(), "GLOBAL_RULE_V1".into())),
        project_agents: Some(("/repo-a/AGENTS.md".into(), "PROJ_A_ONLY".into())),
        ..Default::default()
    };
    let scan_b = RawWorkspaceInstructionsScan {
        global_agents: Some(("/home/.agents/AGENTS.md".into(), "GLOBAL_RULE_V1".into())),
        project_agents: None,
        ..Default::default()
    };
    let sys_a_text =
        assemble_static_system_prompt_from_scan("implicit", "Frozen Implicit Role", &scan_a, None)
            .expect("sys A");
    let sys_b_text =
        assemble_static_system_prompt_from_scan("implicit", "Frozen Implicit Role", &scan_b, None)
            .expect("sys B");

    let endpoint = ModelEndpointConfig {
        protocol: ProviderProtocol::Anthropic,
        base_url: "http://127.0.0.1:4444".into(),
        api_key: Some("secret-key".into()),
        model: "claude-sonnet-4".into(),
        timeout_ms: Some(10_000),
        first_response_timeout_ms: 10_000,
        max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
        extra_headers: BTreeMap::new(),
        reasoning_effort: None,
    };
    let make_req = |sys_text: String| ModelRequest {
        endpoint: endpoint.clone(),
        messages: vec![
            ModelMessage {
                role: MessageRole::System,
                content: sys_text,
                tool_calls: Vec::new(),
                tool_call_id: None,
                images: Vec::new(),
            },
            ModelMessage {
                role: MessageRole::User,
                content: "Check worktree".into(),
                tool_calls: Vec::new(),
                tool_call_id: None,
                images: Vec::new(),
            },
        ],
        tools: vec![ToolDefinition {
            name: "read_file".into(),
            description: "Read file".into(),
            parameters: serde_json::json!({"type": "object"}),
        }],
        stream: true,
        cache_key: Some("k".into()),
        session_id: Some("s".into()),
    };

    let env_a = encode_wire_request_wasm(&make_req(sys_a_text), None, None).expect("encode A");
    let env_b = encode_wire_request_wasm(&make_req(sys_b_text), None, None).expect("encode B");
    let body_a: Value = serde_json::from_str(env_a.body.get()).expect("json A");
    let body_b: Value = serde_json::from_str(env_b.body.get()).expect("json B");
    let blocks_a = body_a["system"].as_array().expect("system A");
    let blocks_b = body_b["system"].as_array().expect("system B");

    assert_eq!(blocks_b.len(), 1, "no Project AGENTS.md -> single BP1 block");
    assert_eq!(blocks_a.len(), 2, "with Project AGENTS.md -> BP1 + BP2 blocks");
    assert_eq!(
        blocks_a[0]["text"], blocks_b[0]["text"],
        "cross-project BP1 system[0] including Global AGENTS.md must stay byte-identical"
    );
    assert!(blocks_a[0]["text"].as_str().unwrap().contains("GLOBAL_RULE_V1"));
    assert!(blocks_a[1]["text"]
        .as_str()
        .unwrap()
        .starts_with("## Workspace Instructions Precedence"));
    assert!(blocks_a[1]["text"].as_str().unwrap().contains("PROJ_A_ONLY"));
}

#[test]
fn host_global_agents_md_loads_for_orchestrators_and_workers() {
    let home = std::env::var("HOME").unwrap_or_default();
    let global_path = std::path::PathBuf::from(&home).join(".agents").join("AGENTS.md");
    if !global_path.exists() {
        return;
    }
    for role in ["ceo", "explicit", "implicit", "worker"] {
        let bd = inspect_workspace_instructions_for_role(
            ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE,
            role,
            None,
            None,
        );
        assert!(
            bd.agents_md.iter().any(|item| item.scope == "Global AGENTS.md"),
            "role `{role}` must load host ~/.agents/AGENTS.md when present"
        );
    }
}
