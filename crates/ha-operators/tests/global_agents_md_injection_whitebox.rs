//! Whitebox & wire-level blackbox tests for BUG-proj-787818a8-0141 / BUG-2026-1223-INJECT-GLOBAL-AGENTS-MD:
//! - Every role in `ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE` injects `Global AGENTS.md`
//!   with a non-zero `agents_md_max_chars` budget.
//! - `explicit` and `implicit` orchestrators also inject `Project AGENTS.md`, while `ceo`
//!   and `memory` keep `inject_project_agents_md == false`.
//! - `assemble_static_system_prompt_from_scan` layers static blocks in strict cross-role
//!   KV-cache sharing order:
//!     1. `core_identity` (Byte 0, shared across all roles & projects)
//!     2. `## Global AGENTS.md` (shared across all roles & projects)
//!     3. `## Workspace Instructions Precedence` + `## Project AGENTS.md` (when present)
//!     4. `## Role Instructions` + `role_body` (or raw `role_body` for legacy callers without `core_identity`)
//!     5. `## Available Skills` + `local_browser_env` + `## Workspace Skills`
//! - Across `Explicit`, `Implicit`, `Worker`, and `Reviewer`, Anthropic BP1 (`system[0]`) is
//!   byte-identical both within a project and across projects (with or without `Project AGENTS.md`),
//!   while role-scoped `tools[]` remain isolated.

use ha_config::{prompt_profile, routed_skills_for_agent, split_core_identity_and_role_body, CORE_IDENTITY_PROMPT};
use ha_operators::context_op::{
    assemble_static_system_prompt_from_scan, inspect_workspace_instructions_from_scan,
    RawWorkspaceInstructionsScan, SkillSummaryItem, ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE,
};
use ha_operators::wasm_chips::wire_encode::encode_wire_request_wasm;
use ha_types::{
    ConsoleAgentRole, MessageRole, ModelEndpointConfig, ModelMessage, ModelRequest,
    ProviderProtocol, SubagentRole,
};

fn scan_with(global_md: &str, project_md: Option<&str>) -> RawWorkspaceInstructionsScan {
    RawWorkspaceInstructionsScan {
        global_agents: Some(("/Users/test/.agents/AGENTS.md".into(), global_md.into())),
        project_agents: project_md
            .map(|body| ("/Volumes/extension/code/demo/AGENTS.md".into(), body.into())),
        all_skills: vec![
            SkillSummaryItem {
                name: "internal-tools".into(),
                scope: "humanagent".into(),
                description: "built-in tool index".into(),
                path: "/Users/test/.humanagent/skills/internal-tools/SKILL.md".into(),
                tokens: 8,
                disable_model_invocation: false,
                user_invocable: true,
            },
            SkillSummaryItem {
                name: "proj-custom".into(),
                scope: "workspace".into(),
                description: "project skill".into(),
                path: "/Volumes/extension/code/demo/.agents/skills/proj-custom/SKILL.md".into(),
                tokens: 8,
                disable_model_invocation: false,
                user_invocable: true,
            },
        ],
        ..Default::default()
    }
}

fn anthropic_request(system_prompt: String, role_tag: &str) -> ModelRequest {
    ModelRequest {
        endpoint: ModelEndpointConfig {
            base_url: "https://api.anthropic.test".into(),
            api_key: Some("test-key".into()),
            model: "claude-sonnet-4-5".into(),
            protocol: ProviderProtocol::Anthropic,
            timeout_ms: Some(5000),
            first_response_timeout_ms: ha_config::DEFAULT_FIRST_RESPONSE_TIMEOUT_MS,
            max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
            extra_headers: Default::default(),
            reasoning_effort: None,
            send_prompt_cache_key: None,
            prompt_cache_retention: None,
            anthropic_cache_ttl: None,
        },
        messages: vec![
            ModelMessage {
                role: MessageRole::System,
                content: system_prompt,
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::User,
                content: format!("ping {role_tag}"),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
        ],
        tools: vec![],
        stream: false,
        cache_key: Some(format!("ha-slot-demo-{role_tag}-s0")),
        session_id: Some(format!("ha-task-{role_tag}")),
        conversation_id: Some("ha-conv-root".into()),
    }
}

#[test]
fn every_role_injects_global_agents_md_and_project_orchestrators_inject_project_agents_md() {
    let raw = scan_with("GLOBAL_WORKTREE_RULE", Some("PROJECT_SPECIFIC_RULE"));
    for row in ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE {
        let breakdown = inspect_workspace_instructions_from_scan(
            ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE,
            row.role_id,
            &raw,
            None,
        )
        .expect("policy lookup");
        assert!(
            row.inject_global_agents_md && row.agents_md_max_chars > 0,
            "role {:?} must inject Global AGENTS.md with non-zero budget",
            row.role_id
        );
        assert!(
            breakdown
                .agents_md
                .iter()
                .any(|item| item.scope == "Global AGENTS.md"
                    && item.content.contains("GLOBAL_WORKTREE_RULE")),
            "role {:?} breakdown must include Global AGENTS.md",
            row.role_id
        );
        let expect_project = !matches!(row.role_id, "ceo" | "memory");
        let has_project = breakdown
            .agents_md
            .iter()
            .any(|item| item.scope == "Project AGENTS.md");
        assert_eq!(
            has_project, expect_project,
            "role {:?} project AGENTS.md injection mismatch",
            row.role_id
        );
    }
}

#[test]
fn global_agents_md_stays_in_shared_bp1_prefix_before_precedence_split_marker() {
    let scan_with_proj = scan_with("GLOBAL_RULE_MARKER", Some("PROJECT_A_RULE"));
    let scan_without_proj = scan_with("GLOBAL_RULE_MARKER", None);

    let worker_profile = prompt_profile(ConsoleAgentRole::Implicit, Some(SubagentRole::Worker));
    let (core, role_body) = split_core_identity_and_role_body(worker_profile.prompt);
    assert_eq!(core, CORE_IDENTITY_PROMPT.trim());
    assert!(!role_body.is_empty());

    let prompt_a = assemble_static_system_prompt_from_scan(
        "worker",
        worker_profile.prompt,
        &scan_with_proj,
        None,
    )
    .expect("assemble prompt A");
    let prompt_b = assemble_static_system_prompt_from_scan(
        "worker",
        worker_profile.prompt,
        &scan_without_proj,
        None,
    )
    .expect("assemble prompt B");

    assert!(prompt_a.starts_with(core), "core_identity must start at Byte 0");
    assert!(prompt_b.starts_with(core), "core_identity must start at Byte 0");
    assert!(prompt_b.contains("## Global AGENTS.md\nGLOBAL_RULE_MARKER"));
    assert!(
        !prompt_b.contains("## Workspace Instructions Precedence"),
        "project without Project AGENTS.md must not emit precedence marker: {prompt_b}"
    );
    let (prefix_a, tail_a) = prompt_a
        .split_once("\n\n## Workspace Instructions Precedence")
        .expect("project with Project AGENTS.md must split at precedence marker");
    let (prefix_b, tail_b) = prompt_b
        .split_once("\n\n## Role Instructions")
        .expect("project without Project AGENTS.md must split at Role Instructions marker");
    assert_eq!(
        prefix_a, prefix_b,
        "shared global prefix (core_identity + Global AGENTS.md) must be byte-identical across projects"
    );
    let idx_proj = tail_a
        .find("## Project AGENTS.md\nPROJECT_A_RULE")
        .expect("Project AGENTS.md in tail_a");
    let idx_role = tail_a
        .find("\n\n## Role Instructions\n")
        .expect("Role Instructions after Project AGENTS.md");
    let idx_avail_skills = tail_a
        .find("\n\n## Available Skills")
        .expect("Available Skills after Role Instructions");
    let idx_ws_skills = tail_a
        .find("\n\n## Workspace Skills")
        .expect("Workspace Skills after Available Skills");
    assert!(idx_proj < idx_role && idx_role < idx_avail_skills && idx_avail_skills < idx_ws_skills);
    assert!(tail_b.contains(role_body));
    assert!(tail_b.contains("## Available Skills"));

    // Legacy synthetic caller without core_identity omits `## Role Instructions` heading.
    let legacy = assemble_static_system_prompt_from_scan(
        "worker",
        "Frozen Role Prompt",
        &scan_with_proj,
        None,
    )
    .expect("assemble legacy prompt");
    assert!(legacy.starts_with("## Global AGENTS.md\nGLOBAL_RULE_MARKER"));
    assert!(!legacy.contains("## Role Instructions"));
    let legacy_proj = legacy.find("## Project AGENTS.md\nPROJECT_A_RULE").unwrap();
    let legacy_role = legacy.find("\n\nFrozen Role Prompt").unwrap();
    assert!(legacy_proj < legacy_role);
}

#[test]
fn explicit_implicit_worker_and_reviewer_share_byte_0_prefix_and_anthropic_bp1() {
    let scan_proj = scan_with("GLOBAL_SHARED_RULE", Some("DEMO_PROJECT_RULE"));
    let scan_no_proj = scan_with("GLOBAL_SHARED_RULE", None);
    let roles: &[(&str, ConsoleAgentRole, Option<SubagentRole>)] = &[
        ("explicit", ConsoleAgentRole::Explicit, None),
        ("implicit", ConsoleAgentRole::Implicit, None),
        ("worker", ConsoleAgentRole::Implicit, Some(SubagentRole::Worker)),
        ("reviewer", ConsoleAgentRole::Implicit, Some(SubagentRole::Reviewer)),
    ];

    let mut proj_prompts = Vec::new();
    let mut bp1_blocks = Vec::new();
    for (tag, role, sub) in roles {
        let profile = prompt_profile(*role, *sub);
        let routed = routed_skills_for_agent(*role, *sub);
        let p_with = assemble_static_system_prompt_from_scan(profile.id, profile.prompt, &scan_proj, routed)
            .expect("assemble with project AGENTS.md");
        let p_without = assemble_static_system_prompt_from_scan(profile.id, profile.prompt, &scan_no_proj, routed)
            .expect("assemble without project AGENTS.md");

        let env_with = encode_wire_request_wasm(&anthropic_request(p_with.clone(), tag), None, None)
            .expect("encode anthropic with project");
        let env_without = encode_wire_request_wasm(&anthropic_request(p_without.clone(), tag), None, None)
            .expect("encode anthropic without project");
        let body_with: serde_json::Value = serde_json::from_str(env_with.body.get()).unwrap();
        let body_without: serde_json::Value = serde_json::from_str(env_without.body.get()).unwrap();
        let sys_with = body_with["system"].as_array().unwrap();
        let sys_without = body_without["system"].as_array().unwrap();
        assert_eq!(sys_with.len(), 2, "role {tag} with project must split into 2 system blocks");
        assert_eq!(sys_without.len(), 2, "role {tag} without project must split into 2 system blocks");
        assert_eq!(sys_with[0]["cache_control"]["type"], "ephemeral");
        assert_eq!(sys_without[0]["cache_control"]["type"], "ephemeral");
        assert_eq!(
            sys_with[0]["text"], sys_without[0]["text"],
            "role {tag} BP1 must match with and without Project AGENTS.md"
        );
        bp1_blocks.push((*tag, sys_with[0]["text"].as_str().unwrap().to_string()));
        proj_prompts.push((*tag, p_with));
    }

    // All 4 roles share an identical Byte-0 prefix through Project AGENTS.md in the same project.
    let expected_proj_prefix = proj_prompts[0]
        .1
        .split_once("\n\n## Role Instructions")
        .expect("explicit prompt must contain Role Instructions boundary")
        .0;
    assert!(expected_proj_prefix.starts_with(CORE_IDENTITY_PROMPT.trim()));
    assert!(expected_proj_prefix.contains("## Global AGENTS.md\nGLOBAL_SHARED_RULE"));
    assert!(expected_proj_prefix.contains("## Workspace Instructions Precedence"));
    assert!(expected_proj_prefix.contains("## Project AGENTS.md\nDEMO_PROJECT_RULE"));
    for (tag, prompt) in &proj_prompts[1..] {
        let actual_prefix = prompt
            .split_once("\n\n## Role Instructions")
            .unwrap_or_else(|| panic!("role {tag} missing Role Instructions boundary"))
            .0;
        assert_eq!(
            actual_prefix, expected_proj_prefix,
            "role {tag} must share byte-identical core_identity + Global + Project prefix with explicit"
        );
    }

    // All 4 roles share an identical Anthropic BP1 block (core_identity + Global AGENTS.md) across projects.
    let expected_bp1 = &bp1_blocks[0].1;
    assert!(expected_bp1.starts_with(CORE_IDENTITY_PROMPT.trim()));
    assert!(expected_bp1.contains("## Global AGENTS.md\nGLOBAL_SHARED_RULE"));
    assert!(!expected_bp1.contains("DEMO_PROJECT_RULE"));
    for (tag, block) in &bp1_blocks[1..] {
        assert_eq!(
            block, expected_bp1,
            "role {tag} Anthropic BP1 must be byte-identical to explicit"
        );
    }

    // Role-scoped tools[] remain isolated (Invalid Action Masking preserved).
    assert!(ha_config::MODEL_TOOLS_EXPLICIT.contains(&"ask.user"));
    assert!(!ha_config::MODEL_TOOLS_IMPLICIT.contains(&"ask.user"));
    assert!(!ha_config::MODEL_TOOLS_SUB_WORKER.contains(&"ask.user"));
    assert!(!ha_config::MODEL_TOOLS_SUB_REVIEWER.contains(&"ask.user"));
    assert!(ha_config::MODEL_TOOLS_SUB_WORKER.contains(&"write_file"));
    assert!(!ha_config::MODEL_TOOLS_SUB_REVIEWER.contains(&"write_file"));
}
