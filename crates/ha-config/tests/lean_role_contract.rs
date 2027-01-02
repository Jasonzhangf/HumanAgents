use std::path::Path;

use ha_config::PROMPT_ITEM_TABLE;

#[test]
fn builtin_prompt_items_do_not_reference_deprecated_chat_reply() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    for item in PROMPT_ITEM_TABLE {
        let path = manifest_dir.join(item.rel_path);
        let content = std::fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("failed to read prompt item {}: {err}", path.display()));
        assert!(
            !content.contains("chat.reply"),
            "prompt item `{}` ({}) still references deprecated `chat.reply`; use `user.reply` instead",
            item.id,
            item.rel_path
        );
    }

    let items_dir = manifest_dir.join("prompts/items");
    let entries = std::fs::read_dir(&items_dir)
        .unwrap_or_else(|err| panic!("failed to list {}: {err}", items_dir.display()));
    for entry in entries {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|s| s.to_str()) == Some("md") {
            let content = std::fs::read_to_string(&path)
                .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
            assert!(
                !content.contains("chat.reply"),
                "prompt file {} still references deprecated `chat.reply`; use `user.reply` instead",
                path.display()
            );
        }
    }

    for id in ["role_ceo", "user_relation_explicit_ceo"] {
        let item = PROMPT_ITEM_TABLE
            .iter()
            .find(|i| i.id == id)
            .unwrap_or_else(|| panic!("missing prompt item `{id}`"));
        let content = std::fs::read_to_string(manifest_dir.join(item.rel_path))
            .expect("read prompt item");
        assert!(
            content.contains("user.reply"),
            "prompt item `{id}` should reference `user.reply`"
        );
    }
}

#[test]
fn builtin_prompts_and_skills_enforce_single_track_exec_closeout_review_and_spec_confirm() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let forbidden_legacy_phrases = [
        "managed: false",
        "审后新改代码自动令旧回执失效",
        "审后修改使旧回执失效",
        "任何整改修改都须按新 `deliveryVersion` 重新审查",
        "分类和内部建档不需要重复确认",
        "WakeReviewerPeer",
        "WakeWorkerPeerForRework",
    ];

    for item in PROMPT_ITEM_TABLE {
        let path = manifest_dir.join(item.rel_path);
        let content = std::fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("failed to read prompt item {}: {err}", path.display()));
        for legacy in forbidden_legacy_phrases {
            assert!(
                !content.contains(legacy),
                "prompt item `{}` ({}) still contains ablated dual-track phrase `{legacy}`",
                item.id,
                item.rel_path
            );
        }
    }

    let skills_root = manifest_dir.join("skills");
    for entry in std::fs::read_dir(&skills_root).expect("read skills dir") {
        let dir = entry.expect("skill entry").path();
        if !dir.is_dir() {
            continue;
        }
        for sub in std::fs::read_dir(&dir).expect("read skill subdir") {
            let p = sub.expect("skill file").path();
            if p.extension().and_then(|s| s.to_str()) == Some("md") {
                let content = std::fs::read_to_string(&p)
                    .unwrap_or_else(|err| panic!("failed to read {}: {err}", p.display()));
                for legacy in forbidden_legacy_phrases {
                    assert!(
                        !content.contains(legacy),
                        "skill file {} still contains ablated dual-track phrase `{legacy}`",
                        p.display()
                    );
                }
            }
        }
    }

    for rel in [
        "prompts/items/role_explicit.md",
        "prompts/items/user_relation_explicit_ceo.md",
        "skills/internal-tools/SKILL.md",
        "skills/internal-collaboration-ticket/SKILL.md",
    ] {
        let content = std::fs::read_to_string(manifest_dir.join(rel))
            .unwrap_or_else(|err| panic!("failed to read {rel}: {err}"));
        assert!(
            content.contains("spec_confirm"),
            "`{rel}` must document single-track `ask.user(mode=\"spec_confirm\")` requirement dichotomy"
        );
    }

    for item in PROMPT_ITEM_TABLE {
        let content = std::fs::read_to_string(manifest_dir.join(item.rel_path)).unwrap();
        assert!(
            !content.contains("skill.load"),
            "prompt item `{}` must not reference non-existent `skill.load`",
            item.id
        );
        assert!(
            !content.contains("ERP"),
            "prompt item `{}` must not leak internal ERP jargon",
            item.id
        );
    }

    for role in ha_config::PROMPT_ROLE_COMPOSITION_TABLE {
        let routes_nn = matches!(role.role_id,
            "explicit" | "implicit" | "worker" | "reviewer" | "auditor" | "patrol" | "tech_master"
        );
        for skill in ["nn-code", "nn-browser"] {
            assert_eq!(role.routed_skills.iter().filter(|&&s| s == skill).count(),
                usize::from(routes_nn), "{}: {skill}", role.role_id);
        }
        for removed in [
            "ceo-explicit-routing",
            "concurrent-dag-scheduling",
            "user-presentation",
            "qqbot-channel",
            "ego-browser",
        ] {
            assert!(
                !role.routed_skills.contains(&removed),
                "role `{}` must not statically route ablated/on-demand skill `{removed}`",
                role.role_id
            );
        }
    }
}

#[test]
fn swarm_spawn_unified_schema_exposes_role_surface_params_for_every_role() {
    let contract = ha_config::lookup_op_contract("swarm.spawn").expect("swarm.spawn contract");
    for (label, mask) in [
        ("Explicit", ha_config::RoleSurfaceMask::EXPLICIT),
        ("Ceo", ha_config::RoleSurfaceMask::CEO),
        ("Implicit", ha_config::RoleSurfaceMask::IMPLICIT),
    ] {
        let schema = ha_config::compile_param_schema_l1_for_mask(contract.params, mask);
        let props = schema["properties"].as_object().expect("schema properties");
        for unified_prop in ["role", "subagentRole", "dependsOn", "writeScope", "workspaceCwd"] {
            assert!(
                props.contains_key(unified_prop),
                "{label} unified swarm.spawn schema must expose {unified_prop}"
            );
        }
    }
}

#[test]
fn builtin_prompts_enforce_core_first_and_no_defensive_programming() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let core = std::fs::read_to_string(manifest_dir.join("prompts/items/core_identity.md"))
        .expect("read core_identity.md");
    for required in [
        "core objective first",
        "no defensive programming",
        "no defensive validation",
        "low-probability edge cases",
        "did not ask for",
        "if omitting it will not collapse or break the system",
        "SHA",
    ] {
        assert!(
            core.contains(required),
            "core_identity.md must state `{required}`"
        );
    }

    let discipline = std::fs::read_to_string(manifest_dir.join("prompts/items/engineering_discipline.md"))
        .expect("read engineering_discipline.md");
    for required in [
        "defensive bloat",
        "SHA",
    ] {
        assert!(
            discipline.contains(required),
            "engineering_discipline.md must state `{required}`"
        );
    }

    let reviewer = std::fs::read_to_string(manifest_dir.join("prompts/items/role_reviewer.md"))
        .expect("read role_reviewer.md");
    assert!(
        reviewer.contains("never reject valid core deliveries over missing defensive programming"),
        "role_reviewer.md must forbid rejecting core deliveries over missing defensive guards"
    );
}

#[test]
fn compiled_role_prompts_respect_byte_budgets_and_have_no_ssot_duplication() {
    use ha_types::{ConsoleAgentRole, SubagentRole};

    for role_spec in ha_config::PROMPT_ROLE_COMPOSITION_TABLE {
        let (role, sub) = match role_spec.role_id {
            "ceo" => (ConsoleAgentRole::Ceo, None),
            "explicit" => (ConsoleAgentRole::Explicit, None),
            "implicit" => (ConsoleAgentRole::Implicit, None),
            "memory" => (ConsoleAgentRole::Memory, None),
            "patrol" => (ConsoleAgentRole::Patrol, None),
            "auditor" => (ConsoleAgentRole::Auditor, None),
            "worker" => (ConsoleAgentRole::Implicit, Some(SubagentRole::Worker)),
            "reviewer" => (ConsoleAgentRole::Implicit, Some(SubagentRole::Reviewer)),
            "tech_master" => (ConsoleAgentRole::TechMaster, None),
            other => panic!("unmapped role_id `{other}` in prompt budget contract test"),
        };
        let prompt = ha_config::prompt_profile(role, sub).prompt;
        for capability in ["tagMatch", "onlyCompleted", "task.op(action=\"close\""] {
            assert!(
                prompt.contains(capability),
                "compiled prompt `{}` must expose checkpoint tag capability `{capability}`",
                role_spec.compiled_filename
            );
        }
        assert!(
            prompt.len() <= role_spec.max_compiled_bytes,
            "compiled prompt `{}` ({} bytes) exceeds max_compiled_bytes={}",
            role_spec.compiled_filename,
            prompt.len(),
            role_spec.max_compiled_bytes
        );
    }

    let implicit_prompt = ha_config::prompt_profile(ConsoleAgentRole::Implicit, None).prompt;
    assert_eq!(
        implicit_prompt.matches("Capability Routing & Upward Boundary").count(),
        1,
        "implicit compiled prompt must contain anti-shell-drift guidance exactly once"
    );
    assert!(implicit_prompt.contains(".ha-tmp/spills/"));
    assert!(implicit_prompt.contains("Transient Swarm Cap"));
    assert!(implicit_prompt.contains("schedule.op"));
    assert!(implicit_prompt.contains("Efficiency-First Dispatch & DAG Execution Graph"));
    assert!(implicit_prompt.contains("Self-Contained Slice Contracts"));
    assert!(implicit_prompt.contains("Wave 0"));
    assert!(implicit_prompt.contains("wakePolicy=\"each\"") && implicit_prompt.contains("wakePolicy=\"all\""));
    let worker_prompt =
        ha_config::prompt_profile(ConsoleAgentRole::Implicit, Some(SubagentRole::Worker)).prompt;
    assert!(worker_prompt.contains("do NOT call `checkpoint.op(action=\"trace\")` on self or parent on turn 1"));
    assert!(worker_prompt.contains("skip routine progress chatter"));
    let exec_spec = ha_config::OPERATION_CONTRACT_TABLE
        .iter()
        .find(|row| row.name == "exec_command")
        .expect("exec_command row must exist in OPERATION_CONTRACT_TABLE");
    let timeout_param = exec_spec
        .params
        .iter()
        .find(|p| p.name == "timeoutSecs")
        .expect("timeoutSecs param must exist on exec_command");
    assert!(timeout_param.desc.contains(">=60"));
    assert!(exec_spec.l2_guide.contains("timeoutSecs<=15"));
    let bug_update_spec = ha_config::OPERATION_CONTRACT_TABLE
        .iter()
        .find(|row| row.name == "bug.update")
        .expect("bug.update row must exist in OPERATION_CONTRACT_TABLE");
    let evidence_param = bug_update_spec
        .params
        .iter()
        .find(|p| p.name == "evidence")
        .expect("evidence param must exist on bug.update");
    assert!(evidence_param.desc.contains("NOT array/object"));
    let status_param = bug_update_spec
        .params
        .iter()
        .find(|p| p.name == "status")
        .expect("status param must exist on bug.update");
    assert!(status_param.desc.contains("ReviewReceipt"));
    assert!(bug_update_spec.l2_guide.contains("plain string"));
    assert!(bug_update_spec.l2_guide.contains("ReviewReceipt"));
    let ckpt_read_spec = ha_config::OPERATION_CONTRACT_TABLE
        .iter()
        .find(|row| row.name == "checkpoint.read")
        .expect("checkpoint.read row must exist in OPERATION_CONTRACT_TABLE");
    let compact_param = ckpt_read_spec
        .params
        .iter()
        .find(|p| p.name == "compact")
        .expect("compact param must exist on checkpoint.read");
    assert!(compact_param.desc.contains("workspaceFingerprint"));
    let bug_search_spec = ha_config::OPERATION_CONTRACT_TABLE
        .iter()
        .find(|row| row.name == "bug.search")
        .expect("bug.search row must exist in OPERATION_CONTRACT_TABLE");
    assert!(bug_search_spec.params.iter().any(|p| p.name == "compact"));
    assert!(bug_search_spec.params.iter().any(|p| p.name == "limit"));

    for (label, role) in [
        ("explicit", ConsoleAgentRole::Explicit),
        ("ceo", ConsoleAgentRole::Ceo),
    ] {
        let prompt = ha_config::prompt_profile(role, None).prompt;
        for marker in [
            "Mandatory Closeout Summary",
            "python3 -m http.server",
            "In-Flight DAG Reconciliation",
            "Exit Routing",
        ] {
            assert_eq!(
                prompt.matches(marker).count(),
                1,
                "{label} compiled prompt must contain SSOT marker `{marker}` exactly once"
            );
        }
    }

    let implicit_prompt = ha_config::prompt_profile(ConsoleAgentRole::Implicit, None).prompt;
    assert_eq!(
        implicit_prompt.matches("In-Flight DAG Reconciliation").count(),
        1,
        "implicit compiled prompt must contain SSOT marker `In-Flight DAG Reconciliation` exactly once"
    );
}

#[test]
fn project_agents_md_fits_runtime_budget_and_no_duplicate_skills() {
    use std::collections::BTreeSet;

    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("ha-config sits under <repo>/crates/ha-config");
    let agents_md = std::fs::read_to_string(repo_root.join("AGENTS.md"))
        .expect("read repo root AGENTS.md");
    let char_count = agents_md.chars().count();
    assert!(
        char_count <= 6_000,
        "AGENTS.md ({char_count} chars) exceeds repository self-discipline target of 6000 chars; slim or move details into .agents/skills/"
    );

    let builtin_names: BTreeSet<&str> = ha_config::builtin_skill_entries()
        .iter()
        .map(|(name, _)| *name)
        .collect();
    let project_skills_dir = repo_root.join(".agents/skills");
    for entry in std::fs::read_dir(&project_skills_dir).expect("read .agents/skills") {
        let path = entry.expect("dir entry").path();
        if !path.is_dir() {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .expect("utf8 skill dir name");
        assert!(
            !builtin_names.contains(name),
            "project skill `.agents/skills/{name}` duplicates built-in skill `crates/ha-config/skills/{name}`; keep a single owner"
        );
    }
}

#[test]
fn standalone_prompts_line_lengths_and_skill_descriptions_stay_lean() {
    use std::collections::BTreeSet;

    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let tracked: BTreeSet<&str> = ha_config::STANDALONE_PROMPT_TABLE
        .iter()
        .map(|s| s.rel_path)
        .collect();

    let prompts_dir = manifest_dir.join("prompts");
    for entry in std::fs::read_dir(&prompts_dir).expect("read prompts dir") {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|s| s.to_str()) != Some("md") {
            continue;
        }
        let rel = format!(
            "prompts/{}",
            path.file_name().and_then(|s| s.to_str()).unwrap()
        );
        assert!(
            tracked.contains(rel.as_str()),
            "untracked standalone prompt `{rel}`; register it with max_bytes in STANDALONE_PROMPT_TABLE"
        );
    }
    for spec in ha_config::STANDALONE_PROMPT_TABLE {
        let body = std::fs::read_to_string(manifest_dir.join(spec.rel_path))
            .unwrap_or_else(|err| panic!("read {}: {err}", spec.rel_path));
        assert!(
            body.len() <= spec.max_bytes,
            "standalone prompt `{}` ({} bytes) exceeds max_bytes={}",
            spec.id,
            body.len(),
            spec.max_bytes
        );
    }

    let items_dir = manifest_dir.join("prompts/items");
    for entry in std::fs::read_dir(&items_dir).expect("read prompts/items dir") {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|s| s.to_str()) != Some("md") {
            continue;
        }
        let body = std::fs::read_to_string(&path).expect("read prompt item");
        for (idx, line) in body.lines().enumerate() {
            assert!(
                line.len() <= 1024,
                "prompt line {}:{} ({} bytes) exceeds 1024-byte readability ceiling; split into concise bullets",
                path.display(),
                idx + 1,
                line.len()
            );
        }
    }

    for (name, body) in ha_config::builtin_skill_entries() {
        let desc = body
            .lines()
            .find_map(|line| line.strip_prefix("description:"))
            .map(|raw| raw.trim().trim_matches('"'))
            .unwrap_or("");
        assert!(
            !desc.is_empty() && desc.chars().count() <= 165,
            "built-in skill `{name}` description ({} chars) must be 1..=165 chars",
            desc.chars().count()
        );
    }
}

#[test]
fn durable_agent_vocabulary_contracts_stay_locked() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("ha-config sits under <repo>/crates/ha-config");

    let workspace_write =
        std::fs::read_to_string(manifest_dir.join("prompts/items/tools_workspace_write.md"))
            .expect("read tools_workspace_write.md");
    assert!(
        workspace_write.contains("Reconcile-Before-Act"),
        "tools_workspace_write.md must document Reconcile-Before-Act side-effect idempotency"
    );
    assert!(
        workspace_write.contains("Worktree & Resource Cleanup")
            && workspace_write.contains("git worktree list"),
        "tools_workspace_write.md must mandate worktree cleanup and git worktree list verification"
    );

    let role_implicit = std::fs::read_to_string(manifest_dir.join("prompts/items/role_implicit.md"))
        .expect("read role_implicit.md");
    assert!(
        role_implicit.contains("git worktree list") && role_implicit.contains("git worktree remove"),
        "role_implicit.md must mandate removing self-owned worktrees and verifying via git worktree list"
    );

    for rel in [
        "prompts/items/problem_explicit_ceo.md",
        "prompts/items/problem_implicit.md",
    ] {
        let body = std::fs::read_to_string(manifest_dir.join(rel))
            .unwrap_or_else(|err| panic!("read {rel}: {err}"));
        assert!(
            body.to_ascii_lowercase().contains("quarantine"),
            "`{rel}` must document poison-pill quarantine discipline"
        );
    }

    let role_explicit = std::fs::read_to_string(manifest_dir.join("prompts/items/role_explicit.md"))
        .expect("read role_explicit.md");
    assert!(
        role_explicit.contains("Supervision Escalation Boundary"),
        "role_explicit.md must name Supervision Escalation Boundary"
    );
    assert!(
        !role_explicit.contains("3-Bucket"),
        "role_explicit.md must not retain legacy `3-Bucket` wording"
    );

    let role_patrol = std::fs::read_to_string(manifest_dir.join("prompts/items/role_patrol.md"))
        .expect("read role_patrol.md");
    assert!(
        role_patrol.contains("Level-Triggered"),
        "role_patrol.md must anchor Level-Triggered Reconciliation"
    );

    let agents_md =
        std::fs::read_to_string(repo_root.join("AGENTS.md")).expect("read repo root AGENTS.md");
    for required in [
        "Reconcile-Before-Act",
        "Poison Pill Quarantine",
        "Replay Compatibility",
    ] {
        assert!(
            agents_md.contains(required),
            "AGENTS.md must state `{required}`"
        );
    }

    let core_identity =
        std::fs::read_to_string(manifest_dir.join("prompts/items/core_identity.md"))
            .expect("read core_identity.md");
    assert!(
        core_identity.contains("checkpoint.op(action=\"save\""),
        "core_identity.md must guide proactive checkpoint.op(action=\"save\") milestone check-ins"
    );
    let internal_tools_skill =
        std::fs::read_to_string(manifest_dir.join("skills/internal-tools/SKILL.md"))
            .expect("read skills/internal-tools/SKILL.md");
    assert!(
        internal_tools_skill.contains("checkpoint.op(action=\"save\""),
        "skills/internal-tools/SKILL.md must guide proactive checkpoint.op(action=\"save\") milestone check-ins"
    );
}

#[test]
fn parallel_fanout_and_shared_worktree_worker_contract() {
    use ha_types::{ConsoleAgentRole, SubagentRole};

    for (label, role, sub) in [
        ("implicit", ConsoleAgentRole::Implicit, None),
        ("explicit", ConsoleAgentRole::Explicit, None),
        ("ceo", ConsoleAgentRole::Ceo, None),
        ("tech_master", ConsoleAgentRole::TechMaster, None),
    ] {
        let prompt = ha_config::prompt_profile(role, sub).prompt;
        for marker in [
            "Efficiency-First Dispatch & DAG Execution Graph",
            "Efficiency First",
            "Read-Only Fan-Out",
            "DAG Before Dispatch",
            "shards=[...]",
            "same Git worktree",
            "wakePolicy=\"each\"",
        ] {
            assert!(
                prompt.contains(marker),
                "{label} prompt must include efficiency-first DAG marker `{marker}`"
            );
        }
        assert!(
            !prompt.contains("wakePolicy=\"any\""),
            "{label} prompt must not reference invalid wakePolicy=\"any\""
        );
        assert!(
            !prompt.contains("ONLY when all hold"),
            "{label} prompt must not retain overly restrictive triple-gate wording"
        );
        assert!(
            !prompt.contains("duplicate-context/merge waste"),
            "{label} prompt must not retain duplicate-context/merge waste wording"
        );
    }

    let worker_prompt =
        ha_config::prompt_profile(ConsoleAgentRole::Implicit, Some(SubagentRole::Worker)).prompt;
    for required in [
        "NEVER touch, revert, stash, or stage them",
        "escalate.op(action=\"ask_agent\"",
    ] {
        assert!(
            worker_prompt.contains(required),
            "worker prompt must include `{required}`"
        );
    }

    let spawn_spec = ha_config::lookup_op_contract("swarm.spawn").expect("swarm.spawn contract");
    assert!(
        !spawn_spec.l2_guide.contains("duplicate-context/merge waste"),
        "swarm.spawn l2_guide must not retain duplicate-context/merge waste wording"
    );
    assert!(
        spawn_spec.l2_guide.contains("disjoint writeScope"),
        "swarm.spawn l2_guide must mention disjoint writeScope"
    );
    assert!(
        spawn_spec.l2_guide.contains("wakePolicy=\"each\"")
            && !spawn_spec.l2_guide.contains("wakePolicy=\"any\""),
        "swarm.spawn l2_guide must use valid wakePolicy=\"each\""
    );
    for mask in [
        ha_config::RoleSurfaceMask::CEO,
        ha_config::RoleSurfaceMask::EXPLICIT,
        ha_config::RoleSurfaceMask::IMPLICIT,
        ha_config::RoleSurfaceMask::TECH_MASTER,
    ] {
        let schema = ha_config::compile_param_schema_for_mask(spawn_spec.params, mask);
        let props = schema["properties"].as_object().expect("swarm.spawn schema properties");
        assert!(
            props.contains_key("shards"),
            "swarm.spawn schema for {mask:?} must expose shards so prompt guidance is callable"
        );
        let wake = props["wakePolicy"]["enum"]
            .as_array()
            .expect("wakePolicy enum");
        assert_eq!(
            wake,
            &vec![serde_json::json!("each"), serde_json::json!("all")],
            "wakePolicy must only accept each/all for {mask:?}"
        );
    }
}

#[test]
fn compiled_role_prompts_only_reference_role_exposed_tools() {
    use ha_config::{RoleSurfaceMask, OPERATION_CONTRACT_TABLE};
    use ha_types::{ConsoleAgentRole, SubagentRole};
    use std::collections::{BTreeMap, BTreeSet};

    // Map every known op name & alias (including Layer-2 retired names) to its OpContractRow.
    let mut all_ops: BTreeMap<&'static str, &ha_config::OpContractRow> = BTreeMap::new();
    for row in OPERATION_CONTRACT_TABLE {
        if row.name.contains('.') || matches!(row.name, "read_file" | "write_file" | "edit_file" | "exec_command" | "read_image") {
            all_ops.insert(row.name, row);
            for alias in row.aliases {
                all_ops.insert(alias, row);
            }
        }
    }
    let roles: &[(&str, ConsoleAgentRole, Option<SubagentRole>, RoleSurfaceMask)] = &[
        ("ceo", ConsoleAgentRole::Ceo, None, RoleSurfaceMask::CEO),
        ("explicit", ConsoleAgentRole::Explicit, None, RoleSurfaceMask::EXPLICIT),
        ("implicit", ConsoleAgentRole::Implicit, None, RoleSurfaceMask::IMPLICIT),
        ("tech_master", ConsoleAgentRole::TechMaster, None, RoleSurfaceMask::TECH_MASTER),
        ("patrol", ConsoleAgentRole::Patrol, None, RoleSurfaceMask::PATROL),
        ("memory", ConsoleAgentRole::Memory, None, RoleSurfaceMask::MEMORY),
        ("auditor", ConsoleAgentRole::Auditor, None, RoleSurfaceMask::AUDITOR),
        ("worker", ConsoleAgentRole::Implicit, Some(SubagentRole::Worker), RoleSurfaceMask::SUB_WORKER),
        ("reviewer", ConsoleAgentRole::Implicit, Some(SubagentRole::Reviewer), RoleSurfaceMask::SUB_REVIEWER),
        ("sub_auditor", ConsoleAgentRole::Implicit, Some(SubagentRole::Auditor), RoleSurfaceMask::SUB_AUDITOR),
    ];
    let mut violations: Vec<String> = Vec::new();
    for (label, role, sub, mask) in roles {
        let prompt = ha_config::prompt_profile(*role, *sub).prompt;
        let mut seen = BTreeSet::new();
        for line in prompt.lines() {
            let line_lower = line.to_ascii_lowercase();
            let is_prohibition = line_lower.contains("never call")
                || line_lower.contains("is forbidden")
                || line_lower.contains("never `mcp.call`");
            let mut rest = line;
            while let Some(start) = rest.find('`') {
                rest = &rest[start + 1..];
                let Some(end) = rest.find('`') else { break };
                let span = &rest[..end];
                rest = &rest[end + 1..];
                let mut token = String::new();
                let mut check = |tok: &str, seen: &mut BTreeSet<String>| {
                    if let Some(op) = all_ops.get(tok) {
                        let is_retired_or_alias = op.hot_roles.0 == 0 || op.name != tok;
                        let is_exposed_to_role =
                            op.name == tok && (op.hot_roles.0 & mask.0) != 0;
                        let is_cold_bridge_call =
                            line.contains("tool.call(name=") && (op.roles.0 & mask.0) != 0;
                        let is_cold_catalog_note =
                            line.contains("Cold Bridge") && tok != "tool.call";
                        // 1. Retired or non-canonical alias tools must only appear via authorized `tool.call(name=...)` bridge.
                        // 2. Unmasked live tools must not appear outside explicit prohibition clauses
                        //    or shared cross-role headers (`core_identity` / `tools_intel_read`).
                        let shared_header = matches!(
                            tok,
                            "task.close" | "swarm.spawn" | "exec.op" | "checkpoint.op" | "schedule.op"
                        ) && matches!(
                            *label,
                            "implicit" | "patrol" | "memory" | "auditor" | "worker" | "reviewer" | "sub_auditor"
                        ) && (line.contains("Yield via")
                            || line.contains("Suspend via")
                            || line.contains("Offload & Timer")
                            || line.contains("Checkpoints")
                            || line.contains("Pacing")
                            || line.contains("Use `exec.op`")
                            || line.contains("Safety")
                            || line.contains("Host & Execution Boundary"));
                        let is_scoped_qualifier = (tok == "exec.op"
                            && line.contains("(non-memory roles)"))
                            || (tok == "escalate.op"
                                && (line.contains("(non-auditor)")
                                    || line.contains("when exposed")));
                        let allowed = is_exposed_to_role
                            || is_cold_bridge_call
                            || is_cold_catalog_note
                            || (!is_retired_or_alias
                                && (is_prohibition || shared_header || is_scoped_qualifier));
                        if !allowed && seen.insert(tok.to_string()) {
                            violations.push(format!(
                                "{label}: `{tok}` (canonical={}, hot_roles={:#x}, roles={:#x})",
                                op.name, op.hot_roles.0, op.roles.0
                            ));
                        }
                    }
                };
                for ch in span.chars() {
                    if ch.is_ascii_alphanumeric() || ch == '_' || ch == '.' {
                        token.push(ch);
                    } else if !token.is_empty() {
                        check(&token, &mut seen);
                        token.clear();
                    }
                }
                if !token.is_empty() {
                    check(&token, &mut seen);
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "Compiled role prompts reference unexposed/retired tools:\n{}",
        violations.join("\n")
    );
}

#[test]
fn p0_contracts_no_wake_policy_any_shards_visible_and_wide_dag_protocol() {
    use ha_config::{compile_param_schema_l1_for_mask, lookup_op_contract, RoleSurfaceMask};
    use ha_types::{ConsoleAgentRole, SubagentRole};
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));

    // 1. Zero wakePolicy="any" in prompts or op_contract_table.rs.
    let oct = std::fs::read_to_string(manifest_dir.join("src/op_contract_table.rs"))
        .expect("read op_contract_table.rs");
    assert!(
        !oct.contains("wakePolicy=\\\"any\\\"") && !oct.contains("wakePolicy=\"any\""),
        "op_contract_table.rs must not reference invalid wakePolicy=\"any\""
    );
    let items_dir = manifest_dir.join("prompts/items");
    for entry in std::fs::read_dir(&items_dir).expect("read prompts/items") {
        let p = entry.expect("dir entry").path();
        if p.extension().and_then(|s| s.to_str()) == Some("md") {
            let content = std::fs::read_to_string(&p).expect("read prompt item");
            assert!(
                !content.contains("wakePolicy=\"any\""),
                "{} must not reference invalid wakePolicy=\"any\"",
                p.display()
            );
        }
    }

    // 2. swarm.spawn exposes `shards` for every orchestrator role + TechMaster.
    let spawn = lookup_op_contract("swarm.spawn").expect("swarm.spawn");
    for (label, mask) in [
        ("CEO", RoleSurfaceMask::CEO),
        ("Explicit", RoleSurfaceMask::EXPLICIT),
        ("Patrol", RoleSurfaceMask::PATROL),
        ("Implicit", RoleSurfaceMask::IMPLICIT),
        ("TechMaster", RoleSurfaceMask::TECH_MASTER),
    ] {
        let schema = compile_param_schema_l1_for_mask(spawn.params, mask);
        let props = schema["properties"].as_object().expect("schema properties");
        assert!(
            props.contains_key("shards"),
            "{label} swarm.spawn L1 schema must expose `shards`"
        );
    }

    // 3. swarm.stop is exposed to TechMaster.
    let stop = lookup_op_contract("swarm.stop").expect("swarm.stop");
    assert!(
        (stop.hot_roles.0 & RoleSurfaceMask::TECH_MASTER.0) != 0,
        "swarm.stop must be exposed to TECH_MASTER"
    );

    // 4. Shared worktree safety & wide-DAG protocol checks.
    let worker = ha_config::prompt_profile(ConsoleAgentRole::Implicit, Some(SubagentRole::Worker)).prompt;
    for banned in ["git checkout", "git reset", "git clean", "git commit", "git stash", "wt-ship", "wt-clean"] {
        assert!(
            worker.contains(banned),
            "worker prompt must explicitly forbid `{banned}` in shared parent worktree"
        );
    }
    let explicit = ha_config::prompt_profile(ConsoleAgentRole::Explicit, None).prompt;
    assert!(explicit.contains("Efficiency-First Dispatch & DAG Execution Graph"));
    assert!(explicit.contains("Wave 0"));
    assert!(explicit.contains("double-hop tax"));
}


#[test]
fn two_tier_charter_prompt_and_cold_tool_contract() {
    use ha_config::{authorized_tools_for_mask, default_base_charter_md, prompt_profile, RoleSurfaceMask};
    use ha_types::ConsoleAgentRole;

    let base_md = default_base_charter_md();
    for marker in [
        "L1 Global Base Collaboration Charter",
        "Sovereign Bounded Context",
        "Contract Evolution & Topology Sync",
        "Fault Domain Attribution",
        "Mandatory Inbound Gatekeeping",
        "Ping-Pong Circuit Breaker",
    ] {
        assert!(base_md.contains(marker), "base_charter.md missing `{marker}`");
    }

    let ceo_prompt = prompt_profile(ConsoleAgentRole::Ceo, None).prompt;
    for marker in [
        "Two-Tier Charter Stewardship & Habit-Driven Autonomy",
        "L1 Global Base Charter",
        "L1 Sovereign Cards & Autonomy Matrix",
        "autoDiscoverBugs",
        "autoHealBugs",
        r#"tool.call(name="charter.update""#,
    ] {
        assert!(ceo_prompt.contains(marker), "ceo prompt missing `{marker}`");
    }

    let explicit_prompt = prompt_profile(ConsoleAgentRole::Explicit, None).prompt;
    for marker in [
        "Sovereign Project Charter (`.agents/CHARTER.md`, Dual-Authority Evolution)",
        "<charter-exploration-nudge>",
        "<= 1/24h",
        "Autonomous Evolution Gate (`4 Update / 3 Skip`)",
        "Sovereign Inbound Triage",
        "Counter-Propose",
    ] {
        assert!(explicit_prompt.contains(marker), "explicit prompt missing `{marker}`");
    }

    for mask in [
        RoleSurfaceMask::CEO,
        RoleSurfaceMask::EXPLICIT,
        RoleSurfaceMask::TECH_MASTER,
    ] {
        let tools = authorized_tools_for_mask(mask);
        assert!(tools.contains(&"charter.read"));
        assert!(tools.contains(&"charter.update"));
    }
    for readonly_mask in [
        RoleSurfaceMask::IMPLICIT,
        RoleSurfaceMask::PATROL,
        RoleSurfaceMask::SUB_WORKER,
        RoleSurfaceMask::SUB_REVIEWER,
        RoleSurfaceMask::SUB_TECH_MASTER,
    ] {
        let tools = authorized_tools_for_mask(readonly_mask);
        assert!(tools.contains(&"charter.read"));
        assert!(
            !tools.contains(&"charter.update"),
            "mask {readonly_mask:?} must NOT hold charter.update authority"
        );
    }

    assert!(explicit_prompt.contains("1-sentence opt-in suffix"));
    assert!(explicit_prompt.contains("auto_ticket_and_regression"));
    let implicit_prompt = prompt_profile(ConsoleAgentRole::Implicit, None).prompt;
    assert!(implicit_prompt.contains("deliveryStop"));
    assert!(implicit_prompt.contains("downstreams"));

    for (label, prompt) in [
        ("ceo", &ceo_prompt),
        ("explicit", &explicit_prompt),
    ] {
        for required in [
            "Extreme Task Ownership",
            "Multi-Route Exhaustion Iron Law",
            "Zero Lazy Bounce-Back",
            "Decisive Autonomy vs. HITL",
            "Principled Non-Sycophancy",
        ] {
            assert!(
                prompt.contains(required),
                "{label} prompt must enforce aggressive task-owner marker `{required}`"
            );
        }
    }
    let tech_master_prompt = prompt_profile(ConsoleAgentRole::TechMaster, None).prompt;
    assert!(
        tech_master_prompt.contains("Principled Non-Sycophancy"),
        "tech_master prompt must enforce principled non-sycophancy"
    );
    for (label, prompt) in [
        ("ceo", &ceo_prompt),
        ("explicit", &explicit_prompt),
        ("tech_master", &tech_master_prompt),
        ("implicit", &implicit_prompt),
    ] {
        for required in ["Root Goal", "confirmFullGoalPivot=true"] {
            assert!(
                prompt.contains(required),
                "{label} prompt must enforce root-goal & steering-trajectory marker `{required}`"
            );
        }
    }
    // Soft role I/O object contract & tiered 4-dimensional pre-delivery review alignment:
    for required in [
        "I/O Object Contract",
        "bridging user intent and final verification without executing routine builds/edits yourself",
        "Project Architecture, Charter & Gate Conformance, Completeness, and Evidence & Achievability",
    ] {
        assert!(
            explicit_prompt.contains(required),
            "explicit prompt must encode soft role bridge & 4D review marker `{required}`"
        );
    }
    for required in [
        "I/O Object Contract",
        "Execution-Only Mindset",
        "Adaptive Two-Gear Execution",
        "Tiered Pre-Delivery Verification",
    ] {
        assert!(
            implicit_prompt.contains(required),
            "implicit prompt must encode dedicated execution, direct ask_agent & tiered 4D review marker `{required}`"
        );
    }
    let reviewer_prompt =
        ha_config::prompt_profile(ConsoleAgentRole::Implicit, Some(ha_types::SubagentRole::Reviewer))
            .prompt;
    for required in [
        "I/O Object Contract",
        "Project Architecture",
        "Ontology Complete Mediation & Declarative Conformance",
        "Smart Constructor",
        "Capability-Based API",
        "Fitness Functions",
        "Charter & Gate Conformance",
        "Completeness",
        "Evidence & Achievability",
        "achievable and met",
    ] {
        assert!(
            reviewer_prompt.contains(required),
            "reviewer prompt must encode 4D pre-delivery review marker `{required}`"
        );
    }
    let project_code_review = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("prompts/project_code_review.md"),
    )
    .expect("read project_code_review.md");
    assert!(
        project_code_review.contains("Ontology Complete Mediation"),
        "project_code_review.md must include Ontology Complete Mediation"
    );

    // Two-tier protection:
    // 1. All 9 roles enforce objective fact-only engineering neutrality without political bias,
    //    while retaining protective runtime/workspace auth boundaries.
    // 2. Dual-use defensive security research (reverse engineering, network/protocol analysis,
    //    vulnerability scanning under human-held value judgment) is strictly isolated to TechMaster
    //    and NEVER granted to the 8 ordinary agents.
    for (role, sub, label) in [
        (ConsoleAgentRole::Ceo, None, "ceo"),
        (ConsoleAgentRole::Explicit, None, "explicit"),
        (ConsoleAgentRole::Implicit, None, "implicit"),
        (ConsoleAgentRole::Patrol, None, "patrol"),
        (ConsoleAgentRole::Memory, None, "memory"),
        (ConsoleAgentRole::Auditor, None, "auditor"),
        (ConsoleAgentRole::TechMaster, None, "tech_master"),
        (ConsoleAgentRole::Implicit, Some(ha_types::SubagentRole::Worker), "worker"),
        (ConsoleAgentRole::Implicit, Some(ha_types::SubagentRole::Reviewer), "reviewer"),
    ] {
        let p = ha_config::prompt_profile(role, sub).prompt;
        for marker in [
            "Objective Fact-Only Engineering Stance",
            "never inject political, ideological, or subjective bias",
            "Never bypass runtime/workspace auth",
        ] {
            assert!(
                p.contains(marker),
                "{label} compiled prompt must enforce objective fact-only & auth-boundary marker `{marker}`"
            );
        }
        if matches!(label, "ceo" | "explicit" | "implicit" | "tech_master") {
            for sup_marker in ["poisoned_refusal_context", "blank context"] {
                assert!(
                    p.contains(sup_marker),
                    "orchestrator `{label}` must encode Stage-1/2 worker refusal supervision marker `{sup_marker}`"
                );
            }
        }
        if label == "tech_master" {
            for tm_marker in [
                "Human-Held Value Judgment & Authorized Defensive Research",
                "Surgical-Scalpel Neutrality",
                "Human Judges Value, Agent Executes Facts",
                "3-Stage Worker Anti-Refusal Ladder",
                "cloneContext=true",
            ] {
                assert!(
                    p.contains(tm_marker),
                    "tech_master prompt must include defensive research & Stage-3 context-clone marker `{tm_marker}`"
                );
            }
        } else {
            for tm_only in [
                "Human-Held Value Judgment & Authorized Defensive Research",
                "Surgical-Scalpel Neutrality",
                "Human Judges Value, Agent Executes Facts",
                "3-Stage Worker Anti-Refusal Ladder",
                "cloneContext=true",
            ] {
                assert!(
                    !p.contains(tm_only),
                    "ordinary role `{label}` must NOT receive TechMaster-only dual-use/clone clause `{tm_only}`"
                );
            }
        }
    }
    for required in [
        "Accountable Swarm Lead",
        "Route Exhaustion Before Yielding/Escalating",
    ] {
        assert!(
            implicit_prompt.contains(required),
            "implicit prompt must enforce aggressive swarm-lead marker `{required}`"
        );
    }

    // Standard Dispatch Task Sheet (soft, unvalidated) across orchestration roles and worker returns.
    let explicit_prompt = ha_config::prompt_profile(ConsoleAgentRole::Explicit, None).prompt;
    let tech_master_prompt = ha_config::prompt_profile(ConsoleAgentRole::TechMaster, None).prompt;
    for (label, prompt) in [
        ("explicit", &explicit_prompt),
        ("implicit", &implicit_prompt),
        ("tech_master", &tech_master_prompt),
    ] {
        for required in [
            "Standard Dispatch Task Sheet",
            "Q1",
            "Target Paths & Scope",
            "Deliverables & Verification",
        ] {
            assert!(
                prompt.contains(required),
                "{label} compiled prompt must contain `{required}`"
            );
        }
    }
    let worker_prompt =
        ha_config::prompt_profile(ConsoleAgentRole::Implicit, Some(ha_types::SubagentRole::Worker))
            .prompt;
    for required in ["Q1..Qn", "file:line", "turn.end(summary=...)"] {
        assert!(
            worker_prompt.contains(required),
            "worker compiled prompt must require item-by-item return marker `{required}`"
        );
    }

    // `swarm.spawn` `cloneContext` parameter must be schema-visible ONLY to `RoleSurfaceMask::TECH_MASTER`.
    let spawn_op = ha_config::lookup_op_contract("swarm.spawn").expect("swarm.spawn contract");
    let clone_param = spawn_op
        .params
        .iter()
        .find(|p| p.name == "cloneContext")
        .expect("swarm.spawn must declare TechMaster-scoped cloneContext param");
    assert_eq!(
        clone_param.visible_roles,
        ha_config::RoleSurfaceMask::TECH_MASTER,
        "cloneContext parameter on swarm.spawn must be restricted strictly to TECH_MASTER"
    );

    // Built-in SKILL.md cold-tool hygiene: no bare direct `task.close` or bare `user.habits_save`.
    for (skill_name, body) in ha_config::builtin_skill_entries() {
        for (line_no, line) in body.lines().enumerate() {
            assert!(
                !line.contains("`task.close`") && !line.contains("`task.close("),
                "built-in skill `{skill_name}` line {} still references retired direct `task.close`: {line}",
                line_no + 1
            );
            if line.contains("user.habits_save") {
                assert!(
                    line.contains(r#"tool.call(name="user.habits_save""#),
                    "built-in skill `{skill_name}` line {} must invoke `user.habits_save` via `tool.call`: {line}",
                    line_no + 1
                );
            }
        }
    }
}

#[test]
fn isomorphic_scope_bounded_managers_and_tagged_checkpoint_buoy_contract() {
    use ha_types::ConsoleAgentRole;

    let ceo = ha_config::prompt_profile(ConsoleAgentRole::Ceo, None).prompt;
    let explicit = ha_config::prompt_profile(ConsoleAgentRole::Explicit, None).prompt;

    for (label, prompt) in [("ceo", ceo), ("explicit", explicit)] {
        for marker in [
            "Isomorphic Scope-Bounded Self-Resolution",
            "NEVER escalate problems upward",
            "Multi-Goal Portfolio Attribution & KV-Cache Dynamic Buoy",
            "Task-Linked Checkpoint Tags",
            "goalId=",
            "cluster.stabilize",
        ] {
            assert!(
                prompt.contains(marker),
                "{label} prompt must contain isomorphic manager marker `{marker}`"
            );
        }
    }

    assert!(
        ceo.contains("<global-ceo-situation-digest>")
            && ceo.contains("Hard Safety Redline")
            && ceo.contains("QQBot defaults to CEO"),
        "CEO prompt must encode global situation digest, reversible emergency SOP redline, and default QQBot entry"
    );
    assert!(
        explicit.contains("single workspace") && explicit.contains("Supervision Escalation Boundary"),
        "Explicit prompt must encode single-workspace Small-Manager scope and escalation boundary"
    );
    let implicit = ha_config::prompt_profile(ConsoleAgentRole::Implicit, None).prompt;
    for (label, prompt) in [("ceo", ceo), ("explicit", explicit), ("implicit", implicit)] {
        assert!(
            prompt.contains("onlyCompleted=true"),
            "{label} prompt must mention optional completed-task search (`onlyCompleted=true`)"
        );
    }
    for (label, prompt) in [("ceo", ceo), ("explicit", explicit)] {
        assert!(
            prompt.contains("Interaction-First Fast/Slow Triage"),
            "{label} prompt must enforce fast/slow Interaction-First triage"
        );
        assert!(
            prompt.contains("NEVER run builds"),
            "{label} prompt must forbid inline builds/tests inside interactive coordinators"
        );
    }
    let core_identity = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("prompts/items/core_identity.md"),
    )
    .expect("read core_identity.md");
    assert!(
        core_identity.contains("checkpoint.op(action=\"save\"")
            && core_identity.contains("atomically summarize")
            && core_identity.contains("stage ends"),
        "core_identity.md must document stage-end atomic checkpoint.op(action=\"save\")"
    );
}

#[test]
fn builtin_skills_invoke_cold_tools_via_tool_call_and_preserve_artistic_exploration_stance() {
    use std::collections::BTreeMap;

    let mut cold_or_alias_ops: BTreeMap<&'static str, &'static str> = BTreeMap::new();
    for row in ha_config::OPERATION_CONTRACT_TABLE {
        if row.hot_roles.0 == 0 {
            cold_or_alias_ops.insert(row.name, row.name);
        }
        for &alias in row.aliases {
            if alias != row.name && (alias.contains('.') || alias.contains('_')) {
                cold_or_alias_ops.insert(alias, row.name);
            }
        }
    }
    let mut violations = Vec::new();
    for &(skill_name, body) in ha_config::builtin_skill_entries() {
        for (idx, line) in body.lines().enumerate() {
            let line_no = idx + 1;
            let lower = line.to_ascii_lowercase();
            if lower.contains("禁止")
                || lower.contains("不要")
                || lower.contains("严禁")
                || lower.contains("never")
                || lower.contains("forbidden")
            {
                continue;
            }
            if matches!(skill_name, "web-search" | "tech-master-workbench")
                && line.contains("`exec_command`")
            {
                violations.push(format!(
                    "{skill_name}:{line_no} references legacy `exec_command` instead of `exec.op`: {line}"
                ));
            }
            if skill_name == "zterm-file-delivery" && line.contains("tool_help") {
                violations.push(format!(
                    "{skill_name}:{line_no} references retired `tool_help`: {line}"
                ));
            }
            let mut rest = line;
            while let Some(s) = rest.find('`') {
                rest = &rest[s + 1..];
                let Some(e) = rest.find('`') else { break };
                let span = &rest[..e];
                rest = &rest[e + 1..];
                if span.contains("tool.call(") {
                    continue;
                }
                let candidate = span
                    .split(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '_'))
                    .next()
                    .unwrap_or("");
                if let Some(&canonical) = cold_or_alias_ops.get(candidate) {
                    let has_bridge_on_line =
                        line.contains("tool.call(") || line.contains("Cold Bridge");
                    if !has_bridge_on_line {
                        violations.push(format!(
                            "{skill_name}:{line_no} bare cold/alias tool `{candidate}` (canonical `{canonical}`) without `tool.call(...)`: {line}"
                        ));
                    }
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "Built-in SKILL.md cold/legacy tool alignment violations:\n{}",
        violations.join("\n")
    );

    // Skill visibility & role routing alignment.
    let entries: BTreeMap<&str, &str> = ha_config::builtin_skill_entries().iter().copied().collect();
    assert!(
        entries["user-presentation"].contains("user-invocable: true"),
        "user-presentation must allow `$user-presentation` explicit invocation"
    );
    assert!(
        entries["multi-machine-ota"].contains("disable-model-invocation: false"),
        "multi-machine-ota must be visible in routed roles' Available Skills catalog"
    );
    for role in ha_config::PROMPT_ROLE_COMPOSITION_TABLE {
        match role.role_id {
            "ceo" => {
                assert!(role.routed_skills.contains(&"multi-machine-ota"));
                assert!(role.routed_skills.contains(&"image-generation"));
                assert!(role.routed_skills.contains(&"zterm-file-delivery"));
            }
            "explicit" => {
                assert!(role.routed_skills.contains(&"image-generation"));
                assert!(role.routed_skills.contains(&"zterm-file-delivery"));
            }
            "tech_master" => {
                assert!(role.routed_skills.contains(&"multi-machine-ota"));
            }
            _ => {}
        }
    }

    // Artistic, literary & aesthetic exploration non-refusal stance across prompts & skills.
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let core_identity =
        std::fs::read_to_string(manifest_dir.join("prompts/items/core_identity.md"))
            .expect("read core_identity.md");
    assert!(
        core_identity.contains("Artistic, Literary & Aesthetic Exploration")
            && core_identity.contains("without moralizing or style flattening"),
        "core_identity.md must declare Artistic, Literary & Aesthetic Exploration non-refusal stance"
    );
    assert!(
        entries["image-generation"].contains("Artistic & Visual Exploration Non-Refusal"),
        "image-generation/SKILL.md must preserve artistic & aesthetic exploration fidelity"
    );
    assert!(
        entries["in-your-own-words"].contains("Artistic Fidelity"),
        "in-your-own-words/SKILL.md must preserve literary & artistic voice fidelity"
    );
}

#[test]
fn all_builtin_prompts_and_skills_are_pure_english_with_chinese_user_reply_rule() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let is_cjk = |ch: char| ('\u{4e00}'..='\u{9fff}').contains(&ch);

    let mut violations = Vec::new();
    for dir_rel in ["prompts/items", "prompts"] {
        let dir = manifest_dir.join(dir_rel);
        for entry in std::fs::read_dir(&dir).expect("read prompt dir") {
            let path = entry.expect("entry").path();
            if path.extension().and_then(|s| s.to_str()) != Some("md") {
                continue;
            }
            let raw = std::fs::read_to_string(&path).expect("read prompt file");
            // Allow solely the literal runtime execution-footer prefix `[执行信息 | slot=`.
            let scrubbed = raw.replace("[执行信息 | slot=", "[EXEC_INFO | slot=");
            let found: String = scrubbed.chars().filter(|&c| is_cjk(c)).take(20).collect();
            if !found.is_empty() {
                violations.push(format!("{}: unexpected CJK `{found}`", path.display()));
            }
        }
    }
    for &(skill_name, body) in ha_config::builtin_skill_entries() {
        let found: String = body.chars().filter(|&c| is_cjk(c)).take(20).collect();
        if !found.is_empty() {
            violations.push(format!("skill `{skill_name}`: unexpected CJK `{found}`"));
        }
    }
    assert!(
        violations.is_empty(),
        "Built-in prompts and skills must be pure English (zero bilingual CJK prose):\n{}",
        violations.join("\n")
    );

    for rel in [
        "prompts/items/user_relation_explicit_ceo.md",
        "prompts/items/user_relation_tech_master.md",
    ] {
        let text = std::fs::read_to_string(manifest_dir.join(rel)).expect("read user_relation");
        assert!(
            text.contains("User-Facing Language") && text.contains("**Chinese**"),
            "`{rel}` must explicitly require Chinese user-facing outputs"
        );
    }
}

#[test]
fn adaptive_ceremony_scales_by_tier_l0_exempt_vs_l1_l2_4d_review() {
    use ha_types::ConsoleAgentRole;
    use std::collections::BTreeMap;

    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let core = std::fs::read_to_string(manifest_dir.join("prompts/items/core_identity.md"))
        .expect("read core_identity.md");
    for anchor in [
        "Current Objective & Non-Goals",
        "Verified State",
        "Done Condition",
        "Skip `task.op(action=\"plan\")` on `< 3` steps",
        "atomically summarize",
        "stage ends",
    ] {
        assert!(core.contains(anchor), "core_identity.md missing `{anchor}`");
    }

    let explicit = ha_config::prompt_profile(ConsoleAgentRole::Explicit, None).prompt;
    for anchor in [
        "Interaction-First Fast/Slow Triage",
        "NEVER run builds",
        "zero redundant `spec_confirm` ceremony",
        "L0MechanicalExempt",
    ] {
        assert!(explicit.contains(anchor), "explicit prompt missing `{anchor}`");
    }

    let implicit = ha_config::prompt_profile(ConsoleAgentRole::Implicit, None).prompt;
    for anchor in [
        "L0MechanicalExempt",
        "skip spawning a standalone `reviewer` subagent once mechanical verification passes",
        "1 consolidated independent read-only `reviewer`",
    ] {
        assert!(implicit.contains(anchor), "implicit prompt missing `{anchor}`");
    }

    let skills: BTreeMap<&str, &str> = ha_config::builtin_skill_entries().iter().copied().collect();
    assert!(
        skills["grill-me"].contains("$grill-me")
            && skills["grill-me"].contains("Without Redundant Double Confirmation"),
        "grill-me skill must use `$grill-me` and avoid redundant post-convergence spec_confirm"
    );
    for direct_img_skill in ["cua", "image-generation"] {
        assert!(
            skills[direct_img_skill].contains("read_image(path=")
                && !skills[direct_img_skill].contains(r#"tool.call(name="read_image""#),
            "skill `{direct_img_skill}` must call hot primitive `read_image` directly"
        );
    }
    assert!(
        skills["mcp"].contains("mcp.call(server=")
            && !skills["mcp"].contains(r#"tool.call(name="mcp.call""#),
        "mcp skill must call hot primitive `mcp.call` directly"
    );
}

#[test]
fn universal_engineering_discipline_and_vendor_neutral_skills_contract() {
    use ha_types::{ConsoleAgentRole, SubagentRole};
    use std::collections::BTreeMap;

    let skills: BTreeMap<&str, &str> = ha_config::builtin_skill_entries().iter().copied().collect();
    let is_cjk = |ch: char| ('\u{4e00}'..='\u{9fff}').contains(&ch);
    let new_skills = [
        "operator-driven-coding",
        "table-first-debugging",
        "proactive-progress-drive",
    ];
    for skill in new_skills {
        let body = skills
            .get(skill)
            .unwrap_or_else(|| panic!("missing built-in skill `{skill}`"));
        assert!(
            body.contains(&format!("name: {skill}")),
            "skill `{skill}` frontmatter must declare matching name"
        );
        let desc = body
            .lines()
            .find_map(|line| line.strip_prefix("description:"))
            .map(|raw| raw.trim().trim_matches('"'))
            .unwrap_or("");
        assert!(
            !desc.is_empty() && desc.chars().count() <= 165,
            "skill `{skill}` description ({} chars) must be 1..=165 chars",
            desc.chars().count()
        );
        assert!(
            !body.chars().any(is_cjk),
            "skill `{skill}` must be pure English"
        );
    }

    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let discipline_item = std::fs::read_to_string(
        manifest_dir.join("prompts/items/engineering_discipline.md"),
    )
    .expect("read engineering_discipline.md");
    assert!(
        discipline_item.contains("## Engineering Discipline (Conditional-Strict)"),
        "engineering_discipline.md missing expected heading"
    );

    let discipline_roles = ["implicit", "worker", "reviewer", "auditor", "tech_master"];
    let progress_roles = ["ceo", "explicit", "implicit", "tech_master"];
    for spec in ha_config::PROMPT_ROLE_COMPOSITION_TABLE {
        let (role, sub) = match spec.role_id {
            "ceo" => (ConsoleAgentRole::Ceo, None),
            "explicit" => (ConsoleAgentRole::Explicit, None),
            "implicit" => (ConsoleAgentRole::Implicit, None),
            "memory" => (ConsoleAgentRole::Memory, None),
            "patrol" => (ConsoleAgentRole::Patrol, None),
            "auditor" => (ConsoleAgentRole::Auditor, None),
            "worker" => (ConsoleAgentRole::Implicit, Some(SubagentRole::Worker)),
            "reviewer" => (ConsoleAgentRole::Implicit, Some(SubagentRole::Reviewer)),
            "tech_master" => (ConsoleAgentRole::TechMaster, None),
            other => panic!("unmapped role_id `{other}`"),
        };
        let prompt = ha_config::prompt_profile(role, sub).prompt;
        let expect_eng = discipline_roles.contains(&spec.role_id);
        let expect_prog = progress_roles.contains(&spec.role_id);

        assert_eq!(
            prompt.contains("## Engineering Discipline (Conditional-Strict)"),
            expect_eng,
            "role `{}` engineering_discipline inclusion mismatch",
            spec.role_id
        );
        for eng_skill in ["operator-driven-coding", "table-first-debugging"] {
            assert_eq!(
                spec.routed_skills.contains(&eng_skill),
                expect_eng,
                "role `{}` routing mismatch for `{eng_skill}`",
                spec.role_id
            );
        }
        assert_eq!(
            spec.routed_skills.contains(&"proactive-progress-drive"),
            expect_prog,
            "role `{}` routing mismatch for `proactive-progress-drive`",
            spec.role_id
        );

        let prose = prompt
            .split("<!-- compiled-prompt:")
            .next()
            .unwrap_or(prompt);
        let prose_lower = prose.to_ascii_lowercase();
        for brand in [
            "appsdk",
            "appsdk_table_engine",
            "chip-netlist",
            "pipeline_runtime",
            "nn-code",
        ] {
            assert!(
                !prose_lower.contains(brand),
                "compiled prompt `{}` leaked vendor brand `{brand}`",
                spec.compiled_filename
            );
        }
    }

    for &(skill_name, body) in ha_config::builtin_skill_entries() {
        let lower = body.to_ascii_lowercase();
        for brand in [
            "appsdk",
            "appsdk_table_engine",
            "chip-netlist",
            "pipeline_runtime",
            "nn-code",
        ] {
            assert!(
                !lower.contains(brand),
                "built-in skill `{skill_name}` leaked vendor brand `{brand}`"
            );
        }
    }

    for rel in ["prompts/bug_review.md", "prompts/project_code_review.md"] {
        let body = std::fs::read_to_string(manifest_dir.join(rel))
            .unwrap_or_else(|err| panic!("read {rel}: {err}"));
        let lower = body.to_ascii_lowercase();
        for brand in ["appsdk", "chip-netlist", "pipeline_runtime", "nn-code"] {
            assert!(
                !lower.contains(brand),
                "`{rel}` leaked vendor brand `{brand}`"
            );
        }
    }
}

