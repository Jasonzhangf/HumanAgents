//! Owns configuration schemas, resolution, bundled skills, prompts, and tool allowlists.
//! Re-exports the loader, schema, skills, and tools modules through the crate root.
//! Builds on ha-types and local configuration resources, without runtime orchestration.
mod loader;
pub mod ontology_table;
pub mod op_contract_table;
pub mod prompt_table;
mod schema;
mod skills;
mod tools;

pub use loader::*;
pub use ontology_table::*;
pub use op_contract_table::*;
pub use prompt_table::*;
pub use schema::*;
pub use skills::*;
pub use tools::*;

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::{ProjectConcurrencyConfig, SubagentRole};
    use std::collections::BTreeMap;
    use std::fs;

    #[test]
    fn builtin_skills_have_valid_frontmatter_and_no_legacy_gp_mvp() {
        let entries = builtin_skill_entries();
        assert_eq!(entries.len(), 11);
        assert!(
            entries.iter().any(|(name, _)| *name == "fsm-operator-architecture"),
            "builtin skills must bundle `fsm-operator-architecture`"
        );
        for (name, content) in entries {
            assert!(
                content.starts_with("---\n"),
                "builtin skill `{name}` missing YAML frontmatter"
            );
            assert!(
                content.contains(&format!("name: {name}")),
                "builtin skill `{name}` frontmatter name mismatch"
            );
            assert!(
                content.contains("description:"),
                "builtin skill `{name}` missing description"
            );
            assert!(
                !content.contains("gp-mvp"),
                "builtin skill `{name}` still contains legacy `gp-mvp` identity"
            );
        }
    }

    #[test]
    fn install_builtin_skills_preserves_user_managed_global_skill() {
        const CHILD_HOME_ENV: &str = "HA_CONFIG_SKILL_INSTALL_TEST_HOME";
        if let Some(home) = std::env::var_os(CHILD_HOME_ENV) {
            let home = std::path::PathBuf::from(home);
            let global_skill =
                home.join(".agents/skills/fsm-operator-architecture/SKILL.md");
            fs::create_dir_all(global_skill.parent().unwrap()).unwrap();
            let user_content = "user-managed global skill\n";
            fs::write(&global_skill, user_content).unwrap();

            install_builtin_skills(&home.join(".humanagent"));

            assert_eq!(fs::read_to_string(&global_skill).unwrap(), user_content);
            let installed = fs::read_to_string(
                home.join(".humanagent/skills/fsm-operator-architecture/SKILL.md"),
            )
            .unwrap();
            assert_eq!(
                installed,
                include_str!("../skills/fsm-operator-architecture/SKILL.md")
            );
            return;
        }

        let home = std::env::temp_dir().join(format!("ha-skill-global-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::install_builtin_skills_preserves_user_managed_global_skill",
            ])
            .env(CHILD_HOME_ENV, &home)
            .env("HOME", &home)
            .status()
            .unwrap();
        let _ = fs::remove_dir_all(&home);
        assert!(status.success(), "isolated install subprocess failed: {status}");
    }

    #[test]
    fn leaf_worker_tool_allowlist_excludes_orchestration_and_subworker_spawning() {
        let worker_tools = authorized_tools_for_mask(RoleSurfaceMask::SUB_WORKER);
        for forbidden in [
            "task.create",
            "task.handoff",
            "ticket.create",
            "patrol.subscribe",
        ] {
            assert!(
                !worker_tools.contains(&forbidden),
                "leaf Worker tool allowlist MUST NOT expose `{forbidden}`"
            );
        }
        assert!(worker_tools.contains(&"write_file"));
        assert!(worker_tools.contains(&"edit_file"));
        assert!(worker_tools.contains(&"exec_command"));
        assert!(worker_tools.contains(&"turn.end"));
    }

    #[test]
    fn role_tool_allowlists_enforce_human_isolation_and_exact_boundaries() {
        use ha_types::ConsoleAgentRole;
        let human_only = ["ask.user", "browser.takeover", "vault.request_credential"];
        for role in [
            ConsoleAgentRole::Patrol,
            ConsoleAgentRole::Implicit,
            ConsoleAgentRole::Memory,
        ] {
            let tools = default_allowed_tools(role);
            for h in human_only {
                assert!(
                    !tools.contains(&h),
                    "non-human-facing role {role:?} must NOT expose human-interactive tool `{h}`"
                );
            }
            assert!(
                tools.contains(&"ask.agent"),
                "non-human-facing role {role:?} must expose `ask.agent`"
            );
        }
        for sub in [
            SubagentRole::Reviewer,
            SubagentRole::Auditor,
            SubagentRole::Worker,
        ] {
            let tools = authorized_tools_for_mask(match sub { SubagentRole::Reviewer => RoleSurfaceMask::SUB_REVIEWER, SubagentRole::Auditor => RoleSurfaceMask::SUB_AUDITOR, SubagentRole::Worker => RoleSurfaceMask::SUB_WORKER });
            for h in human_only {
                assert!(
                    !tools.contains(&h),
                    "subagent {sub:?} must NOT expose human-interactive tool `{h}`"
                );
            }
        }
        // Approval-triad closure gate: every role that can approve (`approval.approve`) MUST also
        // expose `approval.reject` and `approval.escalate` so no approver can ever get stuck
        // missing a required decision tool.
        for role in [
            ConsoleAgentRole::Ceo,
            ConsoleAgentRole::Explicit,
            ConsoleAgentRole::Implicit,
            ConsoleAgentRole::Patrol,
            ConsoleAgentRole::Memory,
        ] {
            let tools = default_allowed_tools(role);
            if tools.contains(&"approval.approve") {
                for req in ["approval.reject", "approval.escalate"] {
                    assert!(
                        tools.contains(&req),
                        "role {role:?} has `approval.approve` but is missing `{req}` (approval tool closure violated)"
                    );
                }
            }
        }
        // Explicit and CEO: read-only inspection + orchestration + ask.user, physically forbidding workspace write tools
        for role in [ConsoleAgentRole::Explicit, ConsoleAgentRole::Ceo] {
            let tools = default_allowed_tools(role);
            for required in [
                "ask.user",
                "approval.approve",
                "approval.reject",
                "approval.escalate",
                "policy.manage",
                "read_file",
                "exec_command",
            ] {
                assert!(
                    tools.contains(&required),
                    "{role:?} must expose `{required}`"
                );
            }
            for forbidden in ["write_file", "edit_file"] {
                assert!(
                    !tools.contains(&forbidden),
                    "{role:?} must NOT expose workspace write tool `{forbidden}`"
                );
            }
        }
        for forbidden in ["write_file", "edit_file"] {
            assert!(
                !default_allowed_tools(ConsoleAgentRole::Implicit).contains(&forbidden),
                "Implicit must NOT expose workspace write tool `{forbidden}`"
            );
        }
        // Reviewer keeps ask.agent and is strictly read-only
        let rev = authorized_tools_for_mask(RoleSurfaceMask::SUB_REVIEWER);
        assert!(rev.contains(&"ask.agent"));
        assert!(rev.contains(&"task.inspect"));
        for forbidden in ["write_file", "edit_file", "bug.create", "ask.user", "permission.request"] {
            assert!(!rev.contains(&forbidden), "Reviewer must NOT expose `{forbidden}`");
        }
        // plan.update must be authorized and model-exposed across all console, subagent, and design roles.
        for role in [
            ConsoleAgentRole::Ceo,
            ConsoleAgentRole::Explicit,
            ConsoleAgentRole::Patrol,
            ConsoleAgentRole::Implicit,
            ConsoleAgentRole::Memory,
            ConsoleAgentRole::Auditor,
        ] {
            assert!(
                default_allowed_tools(role).contains(&"plan.update"),
                "console role {role:?} must expose `plan.update`"
            );
        }
        for sub in [
            SubagentRole::Reviewer,
            SubagentRole::Auditor,
            SubagentRole::Worker,
        ] {
            let tools = authorized_tools_for_mask(match sub { SubagentRole::Reviewer => RoleSurfaceMask::SUB_REVIEWER, SubagentRole::Auditor => RoleSurfaceMask::SUB_AUDITOR, SubagentRole::Worker => RoleSurfaceMask::SUB_WORKER });
            assert!(
                tools.contains(&"plan.update"),
                "subagent role {sub:?} must expose `plan.update`"
            );
        }
        for mask in [
            crate::op_contract_table::RoleSurfaceMask::DESIGN_AUTHOR,
            crate::op_contract_table::RoleSurfaceMask::DESIGN_READONLY,
            crate::op_contract_table::RoleSurfaceMask::CEO,
            crate::op_contract_table::RoleSurfaceMask::EXPLICIT,
            crate::op_contract_table::RoleSurfaceMask::PATROL,
            crate::op_contract_table::RoleSurfaceMask::IMPLICIT,
            crate::op_contract_table::RoleSurfaceMask::MEMORY,
            crate::op_contract_table::RoleSurfaceMask::AUDITOR,
            crate::op_contract_table::RoleSurfaceMask::SUB_REVIEWER,
            crate::op_contract_table::RoleSurfaceMask::SUB_AUDITOR,
            crate::op_contract_table::RoleSurfaceMask::SUB_WORKER,
        ] {
            assert!(
                crate::tools::authorized_tools_for_mask(mask).contains(&"plan.update"),
                "surface {mask:?} must authorize `plan.update`"
            );
            assert!(
                crate::tools::model_exposed_tools_for_mask(mask).contains(&"plan.update"),
                "surface {mask:?} must expose `plan.update` to model"
            );
        }
    }

    #[test]
    fn subagent_prompts_are_dedicated_and_enforce_plan_execute_review_loop() {
        let worker = worker_system_prompt();
        assert!(worker.contains("Strict Mechanical Execution") && !worker.contains("Swarm Scheduler"));
        assert!(
            worker.contains("enabled_operations")
                && worker.contains("finalize")
                && worker.contains("blackbox"),
            "worker prompt must enforce bottom-up FSM/Behavior Operator execution and blackbox verification"
        );
        let reviewer = reviewer_system_prompt();
        assert!(
            reviewer
                .contains("Read the goal, contract, current result, and evidence supplied with this task")
                && reviewer.contains("do not repeat a completed check without a reason")
                && reviewer.contains("Keep any required public-entry blackbox acceptance")
                && reviewer.contains("Check the assigned goal, contract, applicable plan, and delivery rules"),
            "the compiled Reviewer role must check the assigned contract, reuse current evidence, and preserve required acceptance"
        );
        assert!(
            reviewer.contains("affected `enabled_operations` owner, table/FSM/Behavior Operator path, and `finalize` exit")
                && reviewer.contains("For code or architecture changes")
                && reviewer.contains("duplicate state logic")
                && reviewer.contains("an unplanned fallback")
                && reviewer.contains("swallowed errors or defensive patches")
                && reviewer.contains("hard-coded state decisions")
                && reviewer.contains("a specific `建议实现` for each blocking defect")
                && reviewer.contains("assess whether added rules or layers are necessary for that acceptance")
                && reviewer.contains("Do not scan unrelated source across the repository"),
            "architecture counterexamples must apply to relevant code changes without requiring unrelated source scans"
        );
        assert!(
            reviewer.contains("review.write_report")
                && reviewer.contains("turn.end(outcome=\"succeeded\"")
                && reviewer.contains("verdict=\"ok\"|\"rejected\"")
                && reviewer.contains("reviewedDeliveryVersion"),
            "the compiled Reviewer role must retain independent report, verdict, and version-bound receipt closure"
        );
        let reviewer_skills = routed_skills_for_agent(
            ha_types::ConsoleAgentRole::Implicit,
            Some(SubagentRole::Reviewer),
        )
        .expect("Reviewer role must resolve its runtime skills");
        assert!(reviewer_skills.contains(&"internal-collaboration-ticket"));
        let implicit_review_skill = builtin_skill_for_role(
            "internal-collaboration-ticket",
            ha_types::ConsoleAgentRole::Implicit,
        );
        assert!(implicit_review_skill.contains("连续 10 轮仍未收敛时按 `concurrent-dag-scheduling` 升级"));
        let implicit_schedule_skill = builtin_skill_for_role(
            "concurrent-dag-scheduling",
            ha_types::ConsoleAgentRole::Implicit,
        );
        assert!(implicit_schedule_skill.contains("同一层连续 10 轮驳回仍未收敛"));
        assert!(implicit_schedule_skill.contains("CEO 连续 10 轮仍未收敛时交人类裁决"));
        let implicit_skills = routed_skills_for_agent(ha_types::ConsoleAgentRole::Implicit, None)
            .expect("Implicit role must resolve its runtime skills");
        assert!(implicit_skills.contains(&"concurrent-dag-scheduling"));
        assert!(implicit_skills.contains(&"internal-collaboration-ticket"));
        let implicit = role_system_prompt(ha_types::ConsoleAgentRole::Implicit);
        assert!(implicit.contains("fsm-operator-architecture") && implicit.contains("enabled_operations"));
        let auditor = role_system_prompt(ha_types::ConsoleAgentRole::Auditor);
        assert!(
            auditor.contains("fsm-operator-architecture")
                && auditor.contains("enabled_operations")
                && auditor.contains("是否双重实现")
                && auditor.contains("是否写了 Fallback")
                && auditor.contains("是否硬编码")
                && auditor.contains("建议实现"),
            "auditor prompt must enforce dual-impl, fallback, hardcoding checks and require concrete recommended implementations"
        );
        let explicit = role_system_prompt(ha_types::ConsoleAgentRole::Explicit);
        assert!(explicit.contains("subagentRole=\"reviewer\"") && explicit.contains("Verify Truth First"));
        let ceo = role_system_prompt(ha_types::ConsoleAgentRole::Ceo);
        assert!(ceo.contains("subagentRole=\"reviewer\"") && ceo.contains("Verify Truth First"));

        // Compiled prompts share the exact invariant prefix before diverging per role (KV-cache friendly).
        let implicit = role_system_prompt(ha_types::ConsoleAgentRole::Implicit);
        let shared_prefix = "You are HumanAgent, an autonomous always-on agent running on the native Rust runtime.";
        assert!(ceo.starts_with(&explicit[..explicit.find("## Role:").unwrap()]));
        assert!(implicit.contains(shared_prefix) && worker.contains(shared_prefix));

        // Role-specific skill variants resolve cleanly from SKILL_ROLE_VARIANT_TABLE.
        assert!(builtin_skill_for_role("internal-collaboration-ticket", ha_types::ConsoleAgentRole::Explicit).contains("Explicit / CEO 角色版"));
        assert!(builtin_skill_for_role("internal-collaboration-ticket", ha_types::ConsoleAgentRole::Implicit).contains("Implicit 编排角色版"));
        assert!(builtin_skill_for_role("internal-tools", ha_types::ConsoleAgentRole::Explicit).contains("Explicit / CEO 角色版"));
        assert!(builtin_skill_for_role("internal-tools", ha_types::ConsoleAgentRole::Implicit).contains("Implicit 编排角色版"));
    }

    #[test]
    fn compact_keep_recent_steps_preserves_zero_and_defaults_old_configs_to_twenty() {
        let dir = std::env::temp_dir().join(format!("ha-cfg-compact-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let load = |toml: &str| {
            fs::write(dir.join("config.toml"), toml).unwrap();
            let cfg = resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir.clone()),
                ..Default::default()
            }));
            serde_json::to_value(cfg).unwrap()
        };
        let mut defaults = load("[execution]\n");
        let zero = load("[execution]\ncompact_keep_recent_steps = 0\n");
        let custom = load("[execution]\ncompactKeepRecentSteps = 7\ncheckpointIntervalSteps = 30\n");
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(defaults["checkpointIntervalSteps"], 100);
        assert_eq!(defaults["compactThresholdPercent"], 90);
        assert_eq!(defaults["compactKeepRecentSteps"], 20);
        assert_eq!(zero["compactKeepRecentSteps"], 0);
        assert_eq!(custom["compactKeepRecentSteps"], 7);
        assert_eq!(custom["checkpointIntervalSteps"], 30);
        defaults.as_object_mut().unwrap().remove("compactKeepRecentSteps");
        let old: KernelRuntimeConfig = serde_json::from_value(defaults).unwrap();
        assert_eq!(serde_json::to_value(old).unwrap()["compactKeepRecentSteps"], 20);
    }

    #[test]
    fn resolves_256k_and_per_project_concurrency_from_toml() {
        let dir = std::env::temp_dir().join(format!("ha-cfg-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("config.toml"),
            r#"
[execution]
max_concurrency = 24
context_window_tokens = 262144

[projects.routecodex]
high_concurrency = true
max_concurrency = 12

[providers.reviewer_claude]
protocol = "anthropic"
model = "claude-sonnet-4-6"

[subagents.reviewer]
provider = "reviewer_claude"
model = "claude-sonnet-4-6"
"#,
        )
        .unwrap();

        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        assert_eq!(cfg.max_concurrent_tasks, 24);
        assert_eq!(cfg.context_window_tokens, 262_144);
        assert!(cfg.default_project_high_concurrency);
        assert_eq!(cfg.default_project_max_concurrency, 8);
        assert_eq!(
            cfg.project_concurrency.get("routecodex"),
            Some(&ProjectConcurrencyConfig {
                high_concurrency: true,
                max_concurrency: 12
            })
        );
        assert_eq!(
            cfg.endpoints.get("review").unwrap().model,
            "claude-sonnet-4-6"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn round_trips_provider_pool_codex_agy_http_in_config_toml() {
        let dir = std::env::temp_dir().join(format!("ha-cfg-pool-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let mut custom_headers = BTreeMap::new();
        custom_headers.insert("X-Tenant".into(), "demo".into());
        upsert_provider_in_config_toml(
            &dir,
            &ProviderPoolEntry {
                id: "codex-oauth-main".into(),
                kind: "codex-oauth".into(),
                label: Some("Codex OAuth 订阅".into()),
                enabled: true,
                protocol: None,
                base_url: None,
                api_key: None,
                profile: None,
                model: None,
                models: vec!["gpt-5.4".into(), "gpt-5.4-mini".into(), "gpt-5.5".into()],
                headers: custom_headers,
                effort: None,
                prompt_mode: None,
                custom_system_prompt: None,
                timeout_ms: None,
                first_response_timeout_ms: 120_000,
            },
        )
        .unwrap();
        upsert_provider_in_config_toml(
            &dir,
            &ProviderPoolEntry {
                id: "agy-flash".into(),
                kind: "agy".into(),
                label: Some("AGY Flash".into()),
                enabled: true,
                protocol: None,
                base_url: None,
                api_key: None,
                profile: None,
                model: Some("gemini-3.8-flash".into()),
                models: vec!["gemini-3.8-flash".into()],
                headers: BTreeMap::new(),
                effort: Some("medium".into()),
                prompt_mode: Some("native".into()),
                custom_system_prompt: Some(
                    "Always verify with live tests.\nKeep output concise.".into(),
                ),
                timeout_ms: None,
                first_response_timeout_ms: 0,
            },
        )
        .unwrap();

        upsert_provider_in_config_toml(
            &dir,
            &ProviderPoolEntry {
                id: "pi-ckpt".into(),
                kind: "pi".into(),
                label: Some("Pi Checkpoint".into()),
                enabled: true,
                protocol: None,
                base_url: None,
                api_key: None,
                profile: None,
                model: Some("rcc/gpt-5.5".into()),
                models: vec!["rcc/gpt-5.5".into()],
                headers: BTreeMap::new(),
                effort: Some("medium".into()),
                prompt_mode: Some("humanagent".into()),
                custom_system_prompt: Some("Follow checkpoint protocol.".into()),
                timeout_ms: None,
                first_response_timeout_ms: 0,
            },
        )
        .unwrap();
        upsert_provider_in_config_toml(
            &dir,
            &ProviderPoolEntry {
                id: "pi-native-test".into(),
                kind: "pi".into(),
                label: Some("Pi Native".into()),
                enabled: true,
                protocol: None,
                base_url: None,
                api_key: None,
                profile: None,
                model: Some("rcc/gpt-5.5".into()),
                models: vec!["rcc/gpt-5.5".into()],
                headers: BTreeMap::new(),
                effort: Some("high".into()),
                prompt_mode: Some("native".into()),
                custom_system_prompt: None,
                timeout_ms: None,
                first_response_timeout_ms: 0,
            },
        )
        .unwrap();

        let mut subs = BTreeMap::new();
        subs.insert(
            "worker".into(),
            SubagentDefaultConfig {
                provider: Some("codex-oauth-main".into()),
                model: Some("gpt-5.4-mini".into()),
                effort: Some("high".into()),
                fallback_provider: Some("rcc-responses".into()),
                fallback_model: Some("deepseek-v4.1-flash".into()),
                fallback_providers: vec!["rcc-anthropic".into()],
                failover_strategy: Some("on_failure".into()),
            },
        );
        update_provider_defaults_in_config_toml(
            &dir,
            Some("codex-oauth-main"),
            Some("gpt-5.4"),
            &subs,
        )
        .unwrap();

        let reloaded = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        assert!(!reloaded.provider_pool.contains_key("rcc-anthropic"));
        assert!(!reloaded.provider_pool.contains_key("rcc-responses"));
        assert_eq!(
            reloaded.default_provider_id.as_deref(),
            Some("codex-oauth-main")
        );
        assert_eq!(reloaded.default_model_id.as_deref(), Some("gpt-5.4"));
        let codex = reloaded.provider_pool.get("codex-oauth-main").unwrap();
        assert_eq!(codex.kind, "codex-oauth");
        assert_eq!(codex.protocol.as_deref(), Some("codex-responses"));
        assert_eq!(
            codex.base_url.as_deref(),
            Some("https://chatgpt.com/backend-api")
        );
        assert_eq!(codex.models, vec!["gpt-5.4", "gpt-5.4-mini", "gpt-5.5"]);
        assert_eq!(codex.first_response_timeout_ms, 120_000);
        assert_eq!(
            codex.headers.get("X-Tenant").map(String::as_str),
            Some("demo")
        );
        let agy = reloaded.provider_pool.get("agy-flash").unwrap();
        assert_eq!(agy.kind, "agy");
        assert_eq!(agy.effort.as_deref(), Some("medium"));
        assert_eq!(agy.first_response_timeout_ms, 0);
        let pi_ckpt = reloaded.provider_pool.get("pi-ckpt").unwrap();
        assert_eq!(pi_ckpt.kind, "pi");
        assert_eq!(pi_ckpt.prompt_mode.as_deref(), Some("humanagent"));
        assert_eq!(pi_ckpt.effort.as_deref(), Some("medium"));
        let pi_nat = reloaded.provider_pool.get("pi-native-test").unwrap();
        assert_eq!(pi_nat.kind, "pi");
        assert_eq!(pi_nat.prompt_mode.as_deref(), Some("native"));
        assert_eq!(pi_nat.effort.as_deref(), Some("high"));
        assert_eq!(
            reloaded
                .subagent_defaults
                .get("worker")
                .and_then(|s| s.provider.as_deref()),
            Some("codex-oauth-main")
        );

        assert!(delete_provider_from_config_toml(&dir, "agy-flash").unwrap());
        let after_del = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        assert!(!after_del.provider_pool.contains_key("agy-flash"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_provider_configuration_gets_first_response_timeout_default() {
        let dir =
            std::env::temp_dir().join(format!("ha-cfg-legacy-provider-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("config.toml"),
            "[providers.legacy]\nkind = \"http\"\nmodel = \"m1\"\n",
        )
        .unwrap();

        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        let provider = cfg.provider_pool.get("legacy").unwrap();
        assert_eq!(provider.first_response_timeout_ms, 60_000);
        assert_eq!(provider.timeout_ms, None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_builtin_skills_persists_role_variants_and_tool_allowlists_align() {
        let dir = std::env::temp_dir().join(format!("ha-skill-variants-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        install_builtin_skills(&dir);

        assert!(dir.join("skills/internal-collaboration-ticket/SKILL.md").is_file());
        assert!(dir.join("skills/internal-collaboration-ticket/explicit.md").is_file());
        assert!(dir.join("skills/internal-collaboration-ticket/implicit.md").is_file());
        assert!(dir.join("skills/internal-tools/explicit.md").is_file());
        assert!(dir.join("skills/internal-tools/implicit.md").is_file());

        // Role tool parity checks
        let ceo_tools = default_allowed_tools(ha_types::ConsoleAgentRole::Ceo);
        assert!(ceo_tools.contains(&"remote.exec") && ceo_tools.contains(&"node.upgrade"));
        let imp_tools = default_allowed_tools(ha_types::ConsoleAgentRole::Implicit);
        assert!(imp_tools.contains(&"permission.request") && !imp_tools.contains(&"task.close"));
        let worker_tools = authorized_tools_for_mask(RoleSurfaceMask::SUB_WORKER);
        assert!(worker_tools.contains(&"permission.request"));
        assert!(!worker_tools.contains(&"bug.create") && !worker_tools.contains(&"bug.update"));
        assert_eq!(
            routed_skills_for_agent(ha_types::ConsoleAgentRole::Implicit, Some(SubagentRole::Worker)),
            Some(&["internal-tools"][..])
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_kernel_config_disables_automatic_provider_probes() {
        let dir = std::env::temp_dir().join(format!("ha-cfg-probe-default-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        assert!(!cfg.provider_probe_enabled);
        assert_eq!(cfg.provider_probe_interval_secs, 0);
        let _ = fs::remove_dir_all(&dir);
    }
}
