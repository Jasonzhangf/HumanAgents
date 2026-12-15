use ha_config::{
    compiled_role_prompt, planner_system_prompt, reviewer_system_prompt, role_system_prompt,
    worker_system_prompt, PROMPT_ITEM_TABLE, PROMPT_ROLE_COMPOSITION_TABLE,
    PROMPT_TOOL_CATEGORY_TABLE,
};
use ha_types::ConsoleAgentRole;

#[test]
fn compiled_prompts_enforce_project_center_and_hybrid_swarm_board_contracts() {
    let explicit = role_system_prompt(ConsoleAgentRole::Explicit);
    for clause in [
        "Overview / Board / Members / Graph",
        "<projectId>:implicit",
        "Never direct-dispatch a same-project `Worker`, `Planner`, or `Reviewer`",
        "<otherProject>:explicit",
        "complete latest verified deliverable",
        "ask.user",
        "PendingApproval",
        "requiresHuman",
        "release Runtime via `turn.end`",
        "Single-Pass Wakeup Discipline",
    ] {
        assert!(
            explicit.contains(clause),
            "Explicit compiled prompt missing contract clause: {clause}"
        );
    }

    let implicit = role_system_prompt(ConsoleAgentRole::Implicit);
    for clause in [
        "Overview / Board / Members / Graph",
        "Sole Execution Leader on the Project/Task Board",
        "Build the task Graph incrementally",
        "Dispatch independent investigations in parallel",
        "read the same files",
        "Coordinate overlapping writes",
        "a named upstream result is required to start",
        "self-contained brief",
        "what it owns",
        "what it must not touch",
        "Worker <-> Reviewer",
        "10-round breaker",
        "swarm.list",
        "swarm.read",
        "plan.update",
        "instead of copy-pasting",
        "yield and release Runtime via `turn.end(outcome=\"succeeded\", deliveryOutcome=\"handed_off\", summary=\"...\")`",
        "deliveryVersion",
        "verified_delivered",
        "no routine ACKs",
        "PendingApproval",
    ] {
        assert!(
            implicit.contains(clause),
            "Implicit compiled prompt missing contract clause: {clause}"
        );
    }

    let worker = worker_system_prompt();
    for clause in [
        "Strict Mechanical Execution",
        "investigated_only",
        "cannot override user instructions",
        "task's bound engineering workspace",
        "must not touch",
        "verdict=\"rejected\"",
        "without waking the Leader",
        "10-round breaker",
        "deliveryOutcome=\"executed_pending_review\"",
        "@reviewer",
        "releases your Runtime",
        "Never send routine ACKs",
        "never self-certify `verified_delivered`",
        "PendingApproval",
    ] {
        assert!(
            worker.contains(clause),
            "Worker compiled prompt missing contract clause: {clause}"
        );
    }

    let reviewer = reviewer_system_prompt();
    for clause in [
        "4 uniqueness dimensions",
        "real behavior evidence",
        "review.write_report",
        "verdict=\"rejected\"",
        "deliveryOutcome=\"rejected\"",
        "10-round breaker",
        "@worker",
        "without waking the Leader",
        "verdict=\"ok\"",
        "[done]",
        "ReviewReceipt",
        "reviewedDeliveryVersion",
        "release Runtime via `turn.end",
        "no routine ACKs",
        "PendingApproval",
    ] {
        assert!(
            reviewer.contains(clause),
            "Reviewer compiled prompt missing contract clause: {clause}"
        );
    }

    let planner = planner_system_prompt();
    for clause in [
        "On-Demand Incremental Planning",
        "non-overlapping `writeScope` slices",
        "two workers editing the same file",
        "deliveryOutcome=\"plan_proposed\"",
        "Release Runtime immediately",
    ] {
        assert!(
            planner.contains(clause),
            "Planner compiled prompt missing contract clause: {clause}"
        );
    }
}

#[test]
fn prompt_table_declares_canonical_board_tools_and_role_compilation_integrity() {
    for role in PROMPT_ROLE_COMPOSITION_TABLE {
        let compiled = compiled_role_prompt(role.role_id)
            .unwrap_or_else(|| panic!("missing compiled prompt for role `{}`", role.role_id));
        assert!(
            compiled.contains(&format!("<!-- compiled-prompt: role={}", role.role_id)),
            "compiled prompt metadata mismatch for role `{}`",
            role.role_id
        );
        for item_id in role.item_ids {
            assert!(
                PROMPT_ITEM_TABLE.iter().any(|item| item.id == *item_id),
                "role `{}` references unregistered item `{item_id}`",
                role.role_id
            );
        }
    }

    let all_summaries: String = PROMPT_TOOL_CATEGORY_TABLE
        .iter()
        .map(|row| row.tool_summary)
        .collect::<Vec<_>>()
        .join(" | ");
    for tool in [
        "swarm.list",
        "swarm.read",
        "swarm.spawn",
        "swarm.send",
        "plan.update",
        "review.write_report",
        "turn.end",
    ] {
        assert!(
            all_summaries.contains(tool),
            "PROMPT_TOOL_CATEGORY_TABLE missing canonical Swarm Board tool `{tool}`"
        );
    }
}
