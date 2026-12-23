//! Whitebox tests for BUG-2026-1223-INJECT-GLOBAL-AGENTS-MD:
//! - Every role in `ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE` injects `Global AGENTS.md`
//!   with a non-zero `agents_md_max_chars` budget.
//! - `explicit` and `implicit` orchestrators also inject `Project AGENTS.md`, while `ceo`
//!   and `memory` keep `inject_project_agents_md == false`.
//! - `assemble_static_system_prompt_from_scan` keeps `## Global AGENTS.md` inside the
//!   shared global prefix BEFORE `\n## Workspace Instructions Precedence` + `## Project AGENTS.md`.

use ha_operators::context_op::{
    assemble_static_system_prompt_from_scan, inspect_workspace_instructions_from_scan,
    RawWorkspaceInstructionsScan, ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE,
};

fn scan_with(global_md: &str, project_md: Option<&str>) -> RawWorkspaceInstructionsScan {
    RawWorkspaceInstructionsScan {
        global_agents: Some(("/Users/test/.agents/AGENTS.md".into(), global_md.into())),
        project_agents: project_md
            .map(|body| ("/Volumes/extension/code/demo/AGENTS.md".into(), body.into())),
        ..Default::default()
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

    let prompt_a = assemble_static_system_prompt_from_scan(
        "worker",
        "Frozen Role Prompt",
        &scan_with_proj,
        None,
    )
    .expect("assemble prompt A");
    let prompt_b = assemble_static_system_prompt_from_scan(
        "worker",
        "Frozen Role Prompt",
        &scan_without_proj,
        None,
    )
    .expect("assemble prompt B");

    assert!(prompt_b.contains("## Global AGENTS.md\nGLOBAL_RULE_MARKER"));
    assert!(
        !prompt_b.contains("## Workspace Instructions Precedence"),
        "project without Project AGENTS.md must not emit split marker: {prompt_b}"
    );
    let (prefix_a, tail_a) = prompt_a
        .split_once("\n\n## Workspace Instructions Precedence")
        .expect("project with Project AGENTS.md must split at precedence marker");
    assert_eq!(
        prefix_a, prompt_b,
        "shared global prefix including Global AGENTS.md must be byte-identical across projects"
    );
    assert!(tail_a.contains("## Project AGENTS.md\nPROJECT_A_RULE"));
}
