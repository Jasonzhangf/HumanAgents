//! Whitebox behavioral regression tests for Z3F `@chip:circuit-pure` context/planning circuits:
//! - `crates/ha-operators/src/context_op/browser.rs`
//! - `crates/ha-operators/src/context_op/static_prompt.rs`
//! - `crates/ha-operators/src/subjects/s4_swarm_spawn/mod.rs`
//! - `crates/ha-operators/src/subjects/s7_watchdog_repair_plan/mod.rs`

use ha_operators::context_op::{
    s5_static_system_prompt_plan, AgentsMdItem, LocalBrowserCapabilities,
    RawWorkspaceInstructionsScan, RoleWorkspaceInstructionPolicyRow, SkillSummaryItem,
    resolve_local_browser_strategy, StaticPromptAssembleRequest, WorkspaceInstructionPolicyTable,
    DEFAULT_LOCAL_BROWSER_STRATEGY_TABLE, SKILL_SCOPE_ADMISSION_TABLE,
};
use pipeline_runtime::ontology::CompositeChip;

const TEST_POLICY_ROWS: &[RoleWorkspaceInstructionPolicyRow] = &[RoleWorkspaceInstructionPolicyRow {
    role_id: "test_role",
    inject_global_agents_md: true,
    inject_project_agents_md: true,
    inject_local_browser_env: true,
    agents_md_max_chars: 16_000,
    filter_global_skills_by_routed: false,
    max_skills: 16,
    inject_mcp_catalog: false,
    max_mcp_servers: 0,
}];

fn read_operator_source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read ha-operators source file")
}

fn has_circuit_pure_header(src: &str) -> bool {
    src.lines().take(5).any(|line| line.trim() == "// @chip:circuit-pure")
}

#[test]
fn z3f_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/context_op/browser.rs",
        "src/context_op/static_prompt.rs",
        "src/subjects/s4_swarm_spawn/mod.rs",
        "src/subjects/s7_watchdog_repair_plan/mod.rs",
    ] {
        let src = read_operator_source(rel);
        assert!(
            has_circuit_pure_header(&src),
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

fn sample_scan() -> RawWorkspaceInstructionsScan {
    RawWorkspaceInstructionsScan {
        tracked_stamps: vec![],
        global_agents: Some(("GLOBAL.md".into(), "GLOBAL RULES".into())),
        project_agents: Some(("PROJECT.md".into(), "PROJECT RULES".into())),
        all_skills: vec![
            SkillSummaryItem {
                name: "global-skill".into(),
                scope: "global".into(),
                description: "Global skill".into(),
                path: "/skills/global".into(),
                tokens: 12,
                disable_model_invocation: false,
                user_invocable: true,
            },
            SkillSummaryItem {
                name: "workspace-skill".into(),
                scope: "workspace".into(),
                description: "Workspace skill".into(),
                path: "/skills/workspace".into(),
                tokens: 8,
                disable_model_invocation: false,
                user_invocable: true,
            },
        ],
        local_browser_caps: LocalBrowserCapabilities {
            nn_browser_bin: Some("/bin/nn-browser".into()),
            ego_browser_bin: Some("/bin/ego-browser".into()),
            system_chrome_bin: None,
            nn_browser_ego_profile_alias: Some("iso-search".into()),
        },
        mcp_servers: vec![],
    }
}

#[test]
fn static_prompt_plan_renders_precedence_skills_and_browser_env() {
    let scan = sample_scan();
    let table = WorkspaceInstructionPolicyTable {
        rows: TEST_POLICY_ROWS,
        skill_admission_rows: SKILL_SCOPE_ADMISSION_TABLE,
        browser_strategy_table: DEFAULT_LOCAL_BROWSER_STRATEGY_TABLE,
    };
    let rendered = s5_static_system_prompt_plan()
        .run(
            &table,
            StaticPromptAssembleRequest {
                role_id: "test_role",
                role_prompt: "ROLE PREFIX",
                raw_scan: &scan,
                routed_skills: None,
            },
        )
        .expect("static prompt circuit must assemble");
    assert!(rendered.starts_with("ROLE PREFIX"));
    assert_eq!(rendered.matches("## Workspace Instructions Precedence").count(), 1);
    assert!(rendered.contains("GLOBAL RULES"));
    assert!(rendered.contains("PROJECT RULES"));
    assert!(rendered.contains("## Available Skills"));
    assert!(rendered.contains("global-skill"));
    assert!(rendered.contains("## Workspace Skills"));
    assert!(rendered.contains("workspace-skill"));
    assert!(rendered.contains("## Local Browser & Web Search Environment"));
    assert!(rendered.contains("iso-search"));
    assert!(rendered.contains("nn_browser_over_ego"));
}

#[test]
fn static_prompt_default_policy_omits_browser_env_and_empty_parts() {
    let scan = sample_scan();
    let rendered = ha_operators::context_op::assemble_static_system_prompt_from_scan(
        "worker",
        "  ROLE PREFIX  ",
        &scan,
        None,
    )
    .expect("default static prompt circuit must assemble");
    assert!(rendered.starts_with("ROLE PREFIX"));
    assert!(!rendered.contains("## Local Browser & Web Search Environment"));
    assert!(rendered.contains("PROJECT RULES"));
    assert!(!rendered.contains("GLOBAL RULES"));
}

#[test]
fn local_browser_strategy_selection_preserves_all_capability_combinations() {
    let cases = [
        (
            LocalBrowserCapabilities {
                nn_browser_bin: Some("/bin/nn".into()),
                ego_browser_bin: Some("/bin/ego".into()),
                system_chrome_bin: None,
                nn_browser_ego_profile_alias: Some("iso-search".into()),
            },
            "nn_browser_over_ego",
        ),
        (
            LocalBrowserCapabilities {
                nn_browser_bin: Some("/bin/nn".into()),
                ego_browser_bin: None,
                system_chrome_bin: Some("/bin/chrome".into()),
                nn_browser_ego_profile_alias: None,
            },
            "nn_browser_over_system_chrome",
        ),
        (
            LocalBrowserCapabilities {
                nn_browser_bin: Some("/bin/nn".into()),
                ego_browser_bin: None,
                system_chrome_bin: None,
                nn_browser_ego_profile_alias: None,
            },
            "nn_browser_missing_backend",
        ),
        (
            LocalBrowserCapabilities {
                nn_browser_bin: None,
                ego_browser_bin: Some("/bin/ego".into()),
                system_chrome_bin: None,
                nn_browser_ego_profile_alias: None,
            },
            "ego_browser_direct",
        ),
        (
            LocalBrowserCapabilities {
                nn_browser_bin: None,
                ego_browser_bin: None,
                system_chrome_bin: Some("/bin/chrome".into()),
                nn_browser_ego_profile_alias: None,
            },
            "system_chrome_or_bridge",
        ),
        (
            LocalBrowserCapabilities::default(),
            "no_local_browser_fallback",
        ),
    ];
    for (caps, expected) in cases {
        let resolved = resolve_local_browser_strategy(&caps).expect("strategy lookup must succeed");
        assert_eq!(resolved.strategy_id, expected);
        assert!(resolved.rendered_section.contains(expected));
    }
}

#[test]
fn static_prompt_agents_md_order_and_precedence_are_preserved() {
    // Build a scan with only project agents, verifying precedence injection still occurs once.
    let scan = sample_scan();
    let table = WorkspaceInstructionPolicyTable {
        rows: TEST_POLICY_ROWS,
        skill_admission_rows: SKILL_SCOPE_ADMISSION_TABLE,
        browser_strategy_table: DEFAULT_LOCAL_BROWSER_STRATEGY_TABLE,
    };
    let mut global_agent = scan;
    global_agent.project_agents = None;
    global_agent.all_skills.clear();
    let rendered = s5_static_system_prompt_plan()
        .run(
            &table,
            StaticPromptAssembleRequest {
                role_id: "test_role",
                role_prompt: "",
                raw_scan: &global_agent,
                routed_skills: None,
            },
        )
        .expect("static prompt circuit must assemble");
    assert_eq!(rendered.matches("## Workspace Instructions Precedence").count(), 1);
    assert!(rendered.contains("## Global AGENTS.md"));
    assert!(rendered.find("## Workspace Instructions Precedence").unwrap() < rendered.find("## Global AGENTS.md").unwrap());
    // AgentsMdItem is part of the public contract; keep an explicit construction check.
    let _item = AgentsMdItem {
        scope: "Global AGENTS.md".into(),
        path: "GLOBAL.md".into(),
        content: "GLOBAL RULES".into(),
        tokens: 3,
    };
}
