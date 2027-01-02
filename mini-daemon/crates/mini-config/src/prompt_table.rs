//! Declarative prompt item table, 9-role composition table, kernel token substitution,
//! BP1 `core_identity` split, and legacy-aligned `tool-schema-v2` role tool whitelists.
//!
//! Pure zero-I/O data tables compiled directly into `mini-config` via `include_str!`.

use appsdk_table_engine::find_rule;

/// Single-source kernel numeric tokens substituted inside compiled prompts.
// @table:decisions object=MiniPromptKernelToken module=prompt_table
pub const MINI_PROMPT_KERNEL_TOKEN_TABLE: &[(&str, usize)] = &[
    ("{{RETRY_MAX_ATTEMPTS}}", 10),
    ("{{REVIEW_MAX_REJECT_ROUNDS}}", 10),
    ("{{REVIEW_TIER_L0_MAX_FILES}}", 3),
    ("{{ROLE_BUDGET_EXPLICIT_MICRO_EDIT_MAX_FILES}}", 2),
];

/// Atomic prompt item table embedded at compile time `(item_id, content)`.
// @table:protocols id=mini_config.prompt_items direction=req_in protocol=prompt_item
pub const MINI_PROMPT_ITEM_TABLE: &[(&str, &str)] = &[
    ("core_identity", include_str!("../prompts/items/core_identity.md")),
    ("engineering_discipline", include_str!("../prompts/items/engineering_discipline.md")),
    ("tools_intel_read", include_str!("../prompts/items/tools_intel_read.md")),
    ("tools_workspace_write", include_str!("../prompts/items/tools_workspace_write.md")),
    ("ticket_manage_issuer", include_str!("../prompts/items/ticket_manage_issuer.md")),
    ("ticket_execute_implicit", include_str!("../prompts/items/ticket_execute_implicit.md")),
    ("board_triage_issuer", include_str!("../prompts/items/board_triage_issuer.md")),
    ("board_monitor_implicit", include_str!("../prompts/items/board_monitor_implicit.md")),
    ("problem_explicit_ceo", include_str!("../prompts/items/problem_explicit_ceo.md")),
    ("problem_implicit", include_str!("../prompts/items/problem_implicit.md")),
    ("problem_leaf", include_str!("../prompts/items/problem_leaf.md")),
    ("problem_tech_master", include_str!("../prompts/items/problem_tech_master.md")),
    ("user_relation_explicit_ceo", include_str!("../prompts/items/user_relation_explicit_ceo.md")),
    ("user_relation_isolated", include_str!("../prompts/items/user_relation_isolated.md")),
    ("user_relation_tech_master", include_str!("../prompts/items/user_relation_tech_master.md")),
    ("dispatch_dag", include_str!("../prompts/items/dispatch_dag.md")),
    ("role_ceo", include_str!("../prompts/items/role_ceo.md")),
    ("role_explicit", include_str!("../prompts/items/role_explicit.md")),
    ("role_implicit", include_str!("../prompts/items/role_implicit.md")),
    ("role_memory", include_str!("../prompts/items/role_memory.md")),
    ("role_patrol", include_str!("../prompts/items/role_patrol.md")),
    ("role_auditor", include_str!("../prompts/items/role_auditor.md")),
    ("role_worker", include_str!("../prompts/items/role_worker.md")),
    ("role_reviewer", include_str!("../prompts/items/role_reviewer.md")),
    ("role_tech_master", include_str!("../prompts/items/role_tech_master.md")),
];

const TOOLS_ALL_21: &[&str] = &[
    "read_file",
    "read_image",
    "write_file",
    "edit_file",
    "fs.op",
    "exec_command",
    "exec.op",
    "schedule.op",
    "tool.call",
    "ask.user",
    "user.reply",
    "user.present",
    "turn.end",
    "swarm.spawn",
    "swarm.send",
    "swarm.stop",
    "swarm.op",
    "task.op",
    "checkpoint.op",
    "ledger.op",
    "code.op",
];

const TOOLS_CEO: &[&str] = &[
    "read_file",
    "read_image",
    "fs.op",
    "exec_command",
    "exec.op",
    "schedule.op",
    "tool.call",
    "ask.user",
    "user.reply",
    "user.present",
    "turn.end",
    "swarm.spawn",
    "swarm.send",
    "swarm.stop",
    "swarm.op",
    "task.op",
    "checkpoint.op",
    "ledger.op",
    "code.op",
];

const TOOLS_ORCH_NO_USER: &[&str] = &[
    "read_file",
    "read_image",
    "write_file",
    "edit_file",
    "fs.op",
    "exec_command",
    "exec.op",
    "schedule.op",
    "tool.call",
    "turn.end",
    "swarm.spawn",
    "swarm.send",
    "swarm.stop",
    "swarm.op",
    "task.op",
    "checkpoint.op",
    "ledger.op",
    "code.op",
];

const TOOLS_WORKER: &[&str] = &[
    "read_file",
    "read_image",
    "write_file",
    "edit_file",
    "fs.op",
    "exec_command",
    "exec.op",
    "schedule.op",
    "tool.call",
    "turn.end",
    "swarm.send",
    "swarm.op",
    "task.op",
    "checkpoint.op",
    "code.op",
];

const TOOLS_REVIEWER: &[&str] = &[
    "read_file",
    "read_image",
    "fs.op",
    "exec_command",
    "exec.op",
    "tool.call",
    "turn.end",
    "swarm.send",
    "swarm.op",
    "task.op",
    "checkpoint.op",
    "code.op",
];

const TOOLS_AUDITOR: &[&str] = &[
    "read_file",
    "read_image",
    "fs.op",
    "exec_command",
    "exec.op",
    "tool.call",
    "user.reply",
    "user.present",
    "turn.end",
    "swarm.send",
    "swarm.op",
    "task.op",
    "checkpoint.op",
    "ledger.op",
    "code.op",
];

const TOOLS_MEMORY: &[&str] = &[
    "read_file",
    "read_image",
    "fs.op",
    "turn.end",
    "swarm.op",
    "task.op",
    "ledger.op",
    "code.op",
];

/// Declarative composition specification for one canonical role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MiniPromptRoleRow {
    pub role_id: &'static str,
    pub title: &'static str,
    pub read_only: bool,
    pub global_bp1_only: bool,
    pub include_persona_profile: bool,
    pub item_ids: &'static [&'static str],
    pub routed_skills: &'static [&'static str],
    pub allowed_tools: &'static [&'static str],
}

// @table:config object=MiniPromptRoleComposition module=prompt_table
pub const MINI_PROMPT_ROLE_COMPOSITION_TABLE: &[MiniPromptRoleRow] = &[
    MiniPromptRoleRow {
        role_id: "ceo",
        title: "Top-Level Governance Supervisor (CEO)",
        read_only: false,
        global_bp1_only: true,
        include_persona_profile: true,
        item_ids: &[
            "core_identity",
            "engineering_discipline",
            "tools_intel_read",
            "user_relation_explicit_ceo",
            "ticket_manage_issuer",
            "board_triage_issuer",
            "problem_explicit_ceo",
            "dispatch_dag",
            "role_ceo",
        ],
        routed_skills: &[
            "in-your-own-words",
            "grill-me",
            "internal-collaboration-ticket",
            "internal-tools",
            "web-search",
            "image-generation",
            "zterm-file-delivery",
            "multi-machine-ota",
            "proactive-progress-drive",
        ],
        allowed_tools: TOOLS_CEO,
    },
    MiniPromptRoleRow {
        role_id: "explicit",
        title: "Front-Stage Interaction Coordinator",
        read_only: false,
        global_bp1_only: false,
        include_persona_profile: true,
        item_ids: &[
            "core_identity",
            "engineering_discipline",
            "tools_intel_read",
            "tools_workspace_write",
            "user_relation_explicit_ceo",
            "ticket_manage_issuer",
            "board_triage_issuer",
            "problem_explicit_ceo",
            "dispatch_dag",
            "role_explicit",
        ],
        routed_skills: &[
            "in-your-own-words",
            "grill-me",
            "internal-collaboration-ticket",
            "internal-tools",
            "web-search",
            "image-generation",
            "zterm-file-delivery",
            "nn-code",
            "nn-browser",
            "proactive-progress-drive",
        ],
        allowed_tools: TOOLS_ALL_21,
    },
    MiniPromptRoleRow {
        role_id: "implicit",
        title: "Back-Stage DAG Orchestrator",
        read_only: false,
        global_bp1_only: false,
        include_persona_profile: false,
        item_ids: &[
            "core_identity",
            "engineering_discipline",
            "tools_intel_read",
            "tools_workspace_write",
            "user_relation_isolated",
            "ticket_execute_implicit",
            "board_monitor_implicit",
            "problem_implicit",
            "dispatch_dag",
            "role_implicit",
        ],
        routed_skills: &[
            "internal-collaboration-ticket",
            "internal-tools",
            "fsm-operator-architecture",
            "operator-driven-coding",
            "table-first-debugging",
            "proactive-progress-drive",
            "web-search",
            "nn-code",
            "nn-browser",
        ],
        allowed_tools: TOOLS_ORCH_NO_USER,
    },
    MiniPromptRoleRow {
        role_id: "worker",
        title: "Scoped Leaf Execution Worker",
        read_only: false,
        global_bp1_only: false,
        include_persona_profile: false,
        item_ids: &[
            "core_identity",
            "engineering_discipline",
            "tools_intel_read",
            "user_relation_isolated",
            "tools_workspace_write",
            "problem_leaf",
            "role_worker",
        ],
        routed_skills: &[
            "internal-tools",
            "fsm-operator-architecture",
            "operator-driven-coding",
            "table-first-debugging",
            "web-search",
            "mcp",
            "cua",
            "nn-code",
            "nn-browser",
        ],
        allowed_tools: TOOLS_WORKER,
    },
    MiniPromptRoleRow {
        role_id: "reviewer",
        title: "Independent Read-Only Verification Reviewer",
        read_only: true,
        global_bp1_only: false,
        include_persona_profile: false,
        item_ids: &[
            "core_identity",
            "engineering_discipline",
            "tools_intel_read",
            "user_relation_isolated",
            "problem_leaf",
            "role_reviewer",
        ],
        routed_skills: &[
            "internal-collaboration-ticket",
            "internal-tools",
            "fsm-operator-architecture",
            "operator-driven-coding",
            "table-first-debugging",
            "mcp",
            "nn-code",
            "nn-browser",
        ],
        allowed_tools: TOOLS_REVIEWER,
    },
    MiniPromptRoleRow {
        role_id: "auditor",
        title: "Independent Read-Only Deep Audit Agent",
        read_only: true,
        global_bp1_only: false,
        include_persona_profile: false,
        item_ids: &[
            "core_identity",
            "engineering_discipline",
            "tools_intel_read",
            "user_relation_isolated",
            "problem_leaf",
            "role_auditor",
        ],
        routed_skills: &[
            "internal-tools",
            "operator-driven-coding",
            "table-first-debugging",
            "mcp",
            "nn-code",
            "nn-browser",
        ],
        allowed_tools: TOOLS_AUDITOR,
    },
    MiniPromptRoleRow {
        role_id: "tech_master",
        title: "Autonomous Specialist Mode (TechMaster)",
        read_only: false,
        global_bp1_only: false,
        include_persona_profile: false,
        item_ids: &[
            "core_identity",
            "engineering_discipline",
            "tools_intel_read",
            "tools_workspace_write",
            "user_relation_tech_master",
            "problem_tech_master",
            "dispatch_dag",
            "role_tech_master",
        ],
        routed_skills: &[
            "tech-master-workbench",
            "hot-override-evolution",
            "fsm-operator-architecture",
            "operator-driven-coding",
            "table-first-debugging",
            "proactive-progress-drive",
            "reverse-engineer-anything",
            "craft-anything",
            "reverse-workbench",
            "apk-reverse",
            "ghidra-cli",
            "binary-reverse-engineering",
            "internal-tools",
            "web-search",
            "multi-machine-ota",
            "mcp",
            "cua",
            "nn-code",
            "nn-browser",
        ],
        allowed_tools: TOOLS_ALL_21,
    },
    MiniPromptRoleRow {
        role_id: "memory",
        title: "Offline Episodic-to-Semantic Memory Consolidator",
        read_only: true,
        global_bp1_only: true,
        include_persona_profile: false,
        item_ids: &[
            "core_identity",
            "tools_intel_read",
            "user_relation_isolated",
            "problem_leaf",
            "role_memory",
        ],
        routed_skills: &["memory-curation", "internal-tools"],
        allowed_tools: TOOLS_MEMORY,
    },
    MiniPromptRoleRow {
        role_id: "patrol",
        title: "Dual-Track Reconciliation Sentinel",
        read_only: false,
        global_bp1_only: false,
        include_persona_profile: false,
        item_ids: &[
            "core_identity",
            "tools_intel_read",
            "user_relation_isolated",
            "tools_workspace_write",
            "problem_leaf",
            "role_patrol",
        ],
        routed_skills: &[
            "patrol-sentinel-scripts",
            "internal-tools",
            "web-search",
            "mcp",
            "nn-code",
            "nn-browser",
        ],
        allowed_tools: TOOLS_ORCH_NO_USER,
    },
];

/// Lookup a role composition row via `appsdk_table_engine::find_rule`.
pub fn lookup_prompt_role(role_id: &str) -> Option<&'static MiniPromptRoleRow> {
    find_rule(MINI_PROMPT_ROLE_COMPOSITION_TABLE, |r| r.role_id == role_id)
        .ok()
        .flatten()
}

/// Lookup an atomic prompt item via `appsdk_table_engine::find_rule`.
pub fn lookup_prompt_item(item_id: &str) -> Option<&'static str> {
    find_rule(MINI_PROMPT_ITEM_TABLE, |r| r.0 == item_id)
        .ok()
        .flatten()
        .map(|r| r.1)
}

fn render_kernel_tokens(raw: &str) -> String {
    MINI_PROMPT_KERNEL_TOKEN_TABLE
        .iter()
        .fold(raw.to_string(), |acc, (token, value)| {
            acc.replace(*token, &value.to_string())
        })
}

/// Compile a role's full system prompt from `MINI_PROMPT_ROLE_COMPOSITION_TABLE`.
pub fn compile_role_prompt(role_id: &str) -> Option<String> {
    let row = lookup_prompt_role(role_id)?;
    let mut parts = Vec::with_capacity(row.item_ids.len() + 1);
    for item_id in row.item_ids {
        let body = lookup_prompt_item(item_id)?;
        parts.push(render_kernel_tokens(body.trim()));
    }
    let triggers = crate::prompt_triggers::render_ontology_triggers_for_role(row.role_id);
    if !triggers.is_empty() {
        parts.push(triggers);
    }
    parts.push(format!(
        "<!-- compiled-prompt: role={} title=\"{}\" items=[{}] skills=[{}] -->",
        row.role_id,
        row.title,
        row.item_ids.join(","),
        row.routed_skills.join(",")
    ));
    Some(parts.join("\n\n"))
}

/// Split a compiled prompt into `(core_identity_block0, role_specific_body)` so
/// BP1 block 0 stays byte-identical across all roles and projects.
pub fn split_core_identity_and_role_body(compiled: &str) -> (&str, &str) {
    let trimmed = compiled.trim();
    let Some(core_raw) = lookup_prompt_item("core_identity") else {
        return ("", trimmed);
    };
    let core = core_raw.trim();
    if let Some(rest) = trimmed.strip_prefix(core) {
        (core, rest.trim_start())
    } else {
        ("", trimmed)
    }
}

/// Return routed skill names for a role ID.
pub fn routed_skills_for_role_id(role_id: &str) -> &'static [&'static str] {
    lookup_prompt_role(role_id)
        .map(|r| r.routed_skills)
        .unwrap_or(&[])
}

/// Return canonical `tool-schema-v2` allowed tool names for a role ID.
pub fn allowed_tools_for_role_id(role_id: &str) -> &'static [&'static str] {
    lookup_prompt_role(role_id)
        .map(|r| r.allowed_tools)
        .unwrap_or(&[])
}

/// Global roles (`ceo`, `memory`) keep BP1 strictly global and receive project `AGENTS.md`
/// in the dynamic tail so BP1 stays cache-hot across workspaces.
pub fn is_global_bp1_role(role_id: &str) -> bool {
    lookup_prompt_role(role_id).is_some_and(|r| r.global_bp1_only)
}

/// Returns true iff `role_id` loads `<persona-and-user-profile>` (`SOUL.md` / `USER.md`).
pub fn role_includes_persona_profile(role_id: &str) -> bool {
    lookup_prompt_role(role_id).is_some_and(|r| r.include_persona_profile)
}

/// Canonical terminal `turn.end` completion status whitelist (SSOT shared across
/// `turn_settlement` and `context_assembly`).
pub const TURN_END_TERMINAL_STATUSES: &[&str] = &[
    "completed",
    "completion",
    "succeeded",
    "done",
    "ok",
    "closed",
    "resolved",
    "finished",
];

/// Returns true iff `status` represents a clean terminal completion on `turn.end`.
pub fn is_terminal_complete_turn_end_status(status: &str) -> bool {
    let norm = status.trim().to_ascii_lowercase();
    TURN_END_TERMINAL_STATUSES.iter().any(|s| *s == norm)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tables::TOOL_SCHEMA_V2_MANIFEST;

    #[test]
    fn all_25_items_and_9_roles_compile_cleanly_with_valid_tools() {
        assert_eq!(MINI_PROMPT_ITEM_TABLE.len(), 25);
        assert_eq!(MINI_PROMPT_ROLE_COMPOSITION_TABLE.len(), 9);
        assert_eq!(TOOL_SCHEMA_V2_MANIFEST.len(), 21);

        let core = lookup_prompt_item("core_identity").expect("core_identity").trim();
        for role in MINI_PROMPT_ROLE_COMPOSITION_TABLE {
            let compiled = compile_role_prompt(role.role_id).expect("compile role");
            assert!(
                !compiled.contains("{{RETRY_") && !compiled.contains("{{REVIEW_") && !compiled.contains("{{ROLE_BUDGET_"),
                "role {} has unresolved kernel token",
                role.role_id
            );
            let (bp0, body) = split_core_identity_and_role_body(&compiled);
            assert_eq!(bp0, core, "role {} must start with byte-identical core_identity", role.role_id);
            assert!(!body.is_empty(), "role {} must have role body", role.role_id);
            for tool in role.allowed_tools {
                assert!(
                    TOOL_SCHEMA_V2_MANIFEST.iter().any(|s| s.name == *tool),
                    "role {} references unknown tool {}",
                    role.role_id,
                    tool
                );
            }
        }
        assert!(is_global_bp1_role("ceo"));
        assert!(is_global_bp1_role("memory"));
        assert!(!is_global_bp1_role("explicit"));
    }

    #[test]
    fn prompts_have_zero_schema_drift_and_include_ontology_triggers() {
        let forbidden = [
            "desktop.op",
            "mcp.op",
            "escalate.op",
            "swarm.op(action=",
            "checkpoint.op(action=",
            "task.op(action=",
            "ledger.op(action=",
            "schedule.op(action=",
            "code.op(action=",
            "exec.op(action=",
            "swarm.spawn(role=",
            "shards=",
            "wakePolicy=",
            "dependsOn=",
            "cloneContext=",
            "tool.call(name=",
            "<charter-exploration-nudge>",
            "<task-portfolio-ledger>",
            "<goal-patch-pointer>",
            "<project-swarm-concurrency>",
        ];
        for (item_id, content) in MINI_PROMPT_ITEM_TABLE {
            for pat in forbidden {
                assert!(
                    !content.contains(pat),
                    "prompt item `{item_id}` contains drifted token `{pat}`"
                );
            }
        }
        for role in MINI_PROMPT_ROLE_COMPOSITION_TABLE {
            let compiled = compile_role_prompt(role.role_id).expect("compile role");
            assert!(
                compiled.contains("## Action Selection (Ontology Triggers)"),
                "role `{}` missing Ontology trigger table",
                role.role_id
            );
            assert!(
                compiled.contains("Sole Owner & Default to Action"),
                "role `{}` missing Sole Owner & Default to Action principle",
                role.role_id
            );
            assert!(
                compiled.contains("[Ownership]"),
                "role `{}` missing [Ownership] Ontology trigger",
                role.role_id
            );
            assert!(
                compiled.contains("[Code]"),
                "role `{}` missing [Code] Ontology trigger",
                role.role_id
            );
            assert!(
                compiled.contains("if omitting it will not collapse or break the system"),
                "role `{}` missing bright-line defensive/SHA ban",
                role.role_id
            );
            assert!(
                compiled.contains("SHA"),
                "role `{}` missing SHA ban",
                role.role_id
            );
            if matches!(role.role_id, "explicit" | "ceo") {
                assert!(
                    compiled.contains("Wake-Up Drive Loop"),
                    "role `{}` missing Wake-Up Drive Loop",
                    role.role_id
                );
            }
            for pat in forbidden {
                assert!(
                    !compiled.contains(pat),
                    "compiled role `{}` contains drifted token `{pat}`",
                    role.role_id
                );
            }
        }
        for mem_role in ["ceo", "explicit", "memory"] {
            let compiled = compile_role_prompt(mem_role).expect("compile memory-aware role");
            assert!(
                compiled.contains("[Memory]"),
                "role `{mem_role}` missing [Memory] Ontology trigger"
            );
            assert!(
                compiled.contains("memory.upsert"),
                "role `{mem_role}` missing memory.upsert guidance"
            );
            assert!(
                compiled.contains("L1") && compiled.contains("L2"),
                "role `{mem_role}` missing L1-L2 tiered memory guidance"
            );
        }
        let reviewer = compile_role_prompt("reviewer").expect("compile reviewer role");
        assert!(
            reviewer.contains("Junk Code, Redundant Flows & Unnecessary Validations"),
            "reviewer prompt missing mandatory primary audit focus"
        );
        assert!(
            reviewer.contains("STRICTLY FORBIDDEN from silently passing redundant flows"),
            "reviewer prompt missing explicit anti-silent-pass prohibition"
        );
        assert!(
            reviewer.contains("REWORK_REQUIRED")
                && reviewer.contains("file:line")
                && reviewer.contains("dead/ceremony wrapper"),
            "reviewer prompt missing mandatory REWORK_REQUIRED/file:line/dead-wrapper enforcement"
        );
        for board_role in ["ceo", "explicit", "implicit", "worker", "reviewer", "tech_master"] {
            let compiled = compile_role_prompt(board_role).expect("compile board-aware role");
            assert!(
                compiled.contains("[Board]"),
                "role `{board_role}` missing [Board] Ontology trigger"
            );
            assert!(
                compiled.contains("board.post"),
                "role `{board_role}` missing board.post guidance"
            );
        }
    }
}
