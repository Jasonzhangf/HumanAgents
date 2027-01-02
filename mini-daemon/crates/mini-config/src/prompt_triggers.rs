//! Ontology-triggered action selection lists and skill trigger hints.
//!
//! Plain-language `Object / When -> Do` decision tables compiled into each role prompt
//! after the role items (keeping byte-0 `core_identity` BP0 prefix 100% shared).

use appsdk_table_engine::find_rule;

/// One declarative Ontology trigger guiding tool and workflow selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptOntologyTriggerRow {
    pub trigger_id: &'static str,
    pub ontology_object: &'static str,
    pub applies_to_roles: &'static [&'static str],
    pub when: &'static str,
    pub action: &'static str,
}

/// Concise Ontology trigger hint describing when to load a routed skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkillOntologyTriggerRow {
    pub skill_name: &'static str,
    pub ontology_object: &'static str,
    pub when: &'static str,
}

// @table:decisions object=PromptOntologyTrigger module=prompt_triggers
pub const MINI_PROMPT_ONTOLOGY_TRIGGER_TABLE: &[PromptOntologyTriggerRow] = &[
    PromptOntologyTriggerRow {
        trigger_id: "sole_owner_autonomous",
        ontology_object: "Ownership",
        applies_to_roles: &[],
        when: "Facing an engineering choice, missing path/ID, or unstated implementation detail",
        action: "You are the sole responsible owner of your scope: look up facts yourself, pick the strongest default, and execute directly. Never invent missing approvers or ask the user.",
    },
    PromptOntologyTriggerRow {
        trigger_id: "forbid_unnecessary_defensive_and_sha",
        ontology_object: "Code",
        applies_to_roles: &[],
        when: "Considering adding a defensive check, fallback guard, or SHA/checksum/hash",
        action: "Apply the single rule: if omitting it will not collapse or break the system, DO NOT add it. Unnecessary defensive code and non-protocol SHA/SHA-256 digests or fingerprints are strictly forbidden.",
    },
    PromptOntologyTriggerRow {
        trigger_id: "code_read_first",
        ontology_object: "Workspace",
        applies_to_roles: &[],
        when: "Searching symbols, callers, or reading code",
        action: "Use `code.op(op=\"search\"|\"symbols\", query=\"...\")` and `read_file` before shell `grep`/`cat`.",
    },
    PromptOntologyTriggerRow {
        trigger_id: "small_task_direct",
        ontology_object: "Task",
        applies_to_roles: &["implicit", "tech_master"],
        when: "Change touches <= 3 low-risk files",
        action: "Edit, build, and verify directly; skip spawning extra worker or reviewer tasks.",
    },
    PromptOntologyTriggerRow {
        trigger_id: "parallel_writers_isolated",
        ontology_object: "Workspace",
        applies_to_roles: &["explicit", "implicit", "ceo", "tech_master"],
        when: "2+ workers edit or build at the same time",
        action: "Give each writer a separate Git worktree (`wt-new`, pass `workspaceCwd`); readers and reviewers share one read-only workspace.",
    },
    PromptOntologyTriggerRow {
        trigger_id: "swarm_stall_check",
        ontology_object: "Swarm",
        applies_to_roles: &["ceo", "explicit", "implicit", "tech_master"],
        when: "Waking on a child return or quiet reminder",
        action: "Check `swarm.op(op=\"status\"|\"children\")`. Active runners are not stalled; only act when all live children wait or stop with unfinished work.",
    },
    PromptOntologyTriggerRow {
        trigger_id: "failure_own_fault_first",
        ontology_object: "Task",
        applies_to_roles: &[],
        when: "A build, test, script, config, or child fails",
        action: "Check your own code, config, and command first; pivot across 2-3 distinct approaches before submitting `blocked_candidate` to `@<leader>`.",
    },
    PromptOntologyTriggerRow {
        trigger_id: "child_refusal_recovery",
        ontology_object: "Swarm",
        applies_to_roles: &["ceo", "explicit", "implicit", "tech_master"],
        when: "A child refuses an authorized step by mistake",
        action: "Steer once with `swarm.send(taskId=\"...\", message=\"...\", steer=true)`; if it refuses again, `swarm.stop` and respawn with a blank context.",
    },
    PromptOntologyTriggerRow {
        trigger_id: "long_wait_timer",
        ontology_object: "Task",
        applies_to_roles: &["ceo", "explicit", "implicit", "worker", "tech_master", "patrol"],
        when: "Waiting longer than 120 seconds",
        action: "Schedule `schedule.op(op=\"timers.create\", delayMs=..., title=\"...\")` and yield with `turn.end(status=\"handed_off\", summary=\"...\")`.",
    },
    PromptOntologyTriggerRow {
        trigger_id: "checkpoint_milestone",
        ontology_object: "Checkpoint",
        applies_to_roles: &["ceo", "explicit", "implicit", "worker", "tech_master"],
        when: "Finishing a stage or switching direction",
        action: "Save facts and next goal via `checkpoint.op(op=\"save\", summary=\"...\", purpose=\"...\", process=\"...\", result=\"...\")` then continue.",
    },
    PromptOntologyTriggerRow {
        trigger_id: "closeout_teardown",
        ontology_object: "Workspace",
        applies_to_roles: &["explicit", "implicit", "worker", "reviewer", "tech_master", "patrol"],
        when: "Ready to finish or close a task",
        action: "Merge and delete worktrees you created, remove temp dirs/procs/browser sessions, confirm RAII teardown in written code, then call `turn.end`.",
    },
    PromptOntologyTriggerRow {
        trigger_id: "user_reply_chinese",
        ontology_object: "User",
        applies_to_roles: &["ceo", "explicit", "tech_master", "auditor"],
        when: "Responding to the user directly",
        action: "Write concise Chinese via `user.reply` or `user.present` and keep executing without asking permission; call `ask.user` ONLY for human-only credentials/login/CAPTCHA/2FA, unauthorized destructive actions, or explicit user request for options.",
    },
    PromptOntologyTriggerRow {
        trigger_id: "independent_4d_review",
        ontology_object: "Review",
        applies_to_roles: &["reviewer"],
        when: "Verifying a multi-file delivery",
        action: "Stay read-only, check Architecture / Charter & Gates / Completeness / Evidence in 1 pass, actively hunt and report every redundant flow, unnecessary validation, dead/ceremony wrapper, and duplicated/junk code site with `file:line`, reject with `REWORK_REQUIRED` until physically removed, and end with `[done] PASS` or `REWORK_REQUIRED`.",
    },
    PromptOntologyTriggerRow {
        trigger_id: "memory_l1_read_on_demand",
        ontology_object: "Memory",
        applies_to_roles: &["ceo", "explicit", "tech_master", "memory"],
        when: "Starting work on a settled preference, architecture decision, or recurring pitfall",
        action: "Read the L1 tagged summary index (`index.md`) first, and expand L2 detail only on demand via `read_file` or `ledger.op(op=\"memory.read\", id=\"...\")`.",
    },
    PromptOntologyTriggerRow {
        trigger_id: "memory_persist_durable",
        ontology_object: "Memory",
        applies_to_roles: &["ceo", "explicit", "tech_master"],
        when: "Learning a durable user preference, correction, or verified cross-turn decision",
        action: "Persist immediately via `ledger.op(op=\"memory.upsert\", ...)` with concise L1 summary, `#tags`, and L2 detail because non-interactive tasks/chats expire after 7 days.",
    },
    PromptOntologyTriggerRow {
        trigger_id: "board_mention_collab",
        ontology_object: "Board",
        applies_to_roles: &["ceo", "explicit", "implicit", "worker", "reviewer", "tech_master"],
        when: "Dispatching, handing off, replying, flagging a blocker, or returning a review verdict",
        action: "Post on the Scoped Board tagging `@<target>` via `ledger.op(op=\"board.post\", kind=\"assign\"|\"handoff\"|\"progress\"|\"question\"|\"blocker\"|\"review_ok\", body=\"@<target> ...\")` (and inspect mentions via `ledger.op(op=\"board.list\")`).",
    },
];

// @table:config object=SkillOntologyTrigger module=prompt_triggers
pub const MINI_SKILL_TRIGGER_TABLE: &[SkillOntologyTriggerRow] = &[
    SkillOntologyTriggerRow { skill_name: "operator-driven-coding", ontology_object: "Code", when: "Writing or refactoring logic" },
    SkillOntologyTriggerRow { skill_name: "table-first-debugging", ontology_object: "Bug", when: "Debugging failures or wrong behavior" },
    SkillOntologyTriggerRow { skill_name: "fsm-operator-architecture", ontology_object: "State", when: "Editing multi-state transitions or workflows" },
    SkillOntologyTriggerRow { skill_name: "proactive-progress-drive", ontology_object: "Swarm", when: "Waking on child results, failures, or timers" },
    SkillOntologyTriggerRow { skill_name: "internal-collaboration-ticket", ontology_object: "Ticket", when: "Creating, reviewing, or closing cross-project tickets" },
    SkillOntologyTriggerRow { skill_name: "internal-tools", ontology_object: "Tool", when: "Choosing built-in vs CLI tools" },
    SkillOntologyTriggerRow { skill_name: "in-your-own-words", ontology_object: "User", when: "Only when user invokes /in-your-own-words" },
    SkillOntologyTriggerRow { skill_name: "grill-me", ontology_object: "User", when: "Only when user invokes /grill-me or asks to review options" },
    SkillOntologyTriggerRow { skill_name: "web-search", ontology_object: "External", when: "Looking up live docs or current facts" },
    SkillOntologyTriggerRow { skill_name: "nn-code", ontology_object: "Code", when: "AST search, call chains, value flow, or unused checks" },
    SkillOntologyTriggerRow { skill_name: "nn-browser", ontology_object: "External", when: "Structured web search or page text extraction" },
    SkillOntologyTriggerRow { skill_name: "zterm-file-delivery", ontology_object: "Artifact", when: "Sending files or builds across machines" },
    SkillOntologyTriggerRow { skill_name: "multi-machine-ota", ontology_object: "Release", when: "Building, signing, or rolling out releases across nodes" },
    SkillOntologyTriggerRow { skill_name: "image-generation", ontology_object: "Artifact", when: "Creating or editing images" },
    SkillOntologyTriggerRow { skill_name: "mcp", ontology_object: "Tool", when: "Calling external MCP servers" },
    SkillOntologyTriggerRow { skill_name: "cua", ontology_object: "Desktop", when: "Automating desktop or screen UI actions" },
    SkillOntologyTriggerRow { skill_name: "memory-curation", ontology_object: "Memory", when: "Consolidating durable facts from completed tasks" },
    SkillOntologyTriggerRow { skill_name: "patrol-sentinel-scripts", ontology_object: "Patrol", when: "Running scheduled health or drift checks" },
    SkillOntologyTriggerRow { skill_name: "tech-master-workbench", ontology_object: "Evolution", when: "Working on self-source architecture or upgrades" },
    SkillOntologyTriggerRow { skill_name: "hot-override-evolution", ontology_object: "Evolution", when: "Updating hot-reloadable overrides or tunables" },
    SkillOntologyTriggerRow { skill_name: "qqbot-channel", ontology_object: "Channel", when: "Replying to `[QQBot ...]` messages" },
    SkillOntologyTriggerRow { skill_name: "user-presentation", ontology_object: "User", when: "Formatting structured reports or visual outputs" },
];

/// Return concise Ontology trigger text describing when to load `skill_name`.
pub fn skill_trigger_hint(skill_name: &str) -> Option<&'static str> {
    find_rule(MINI_SKILL_TRIGGER_TABLE, |r| r.skill_name == skill_name)
        .ok()
        .flatten()
        .map(|r| r.when)
}

/// Render the concise `## Action Selection (Ontology Triggers)` block for `role_id`.
pub fn render_ontology_triggers_for_role(role_id: &str) -> String {
    let lines: Vec<String> = appsdk_table_engine::decide(
        MINI_PROMPT_ONTOLOGY_TRIGGER_TABLE,
        appsdk_table_engine::Mode::All,
        |row| row.applies_to_roles.is_empty() || row.applies_to_roles.contains(&role_id),
        |row| {
            Ok(format!(
                "- [{}] {} -> {}",
                row.ontology_object, row.when, row.action
            ))
        },
    )
    .unwrap_or_default();
    if lines.is_empty() {
        String::new()
    } else {
        format!(
            "## Action Selection (Ontology Triggers)\n{}",
            lines.join("\n")
        )
    }
}
