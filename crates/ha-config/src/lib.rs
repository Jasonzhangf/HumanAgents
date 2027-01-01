//! Owns configuration schemas, resolution, bundled skills, prompts, and tool allowlists.
//! Re-exports the loader, schema, skills, and tools modules through the crate root.
//! Builds on ha-types and local configuration resources, without runtime orchestration.
mod chip_registry;
mod cli_flag_table;
mod loader;
pub mod mcp;
pub mod ontology_table;
pub mod env_tuning_table;
pub mod prompt_kernel_table;
pub mod role_budget_table;
pub use role_budget_table::{lookup_role_turn_budget, RoleBudgetEnforcement, RoleTurnBudgetPolicyRule, ROLE_TURN_BUDGET_POLICY_TABLE};
pub mod op_contract_table;
pub mod operation_registry;
pub mod tool_display_table;
pub mod prompt_table;
pub mod route_permission_table;
mod schema;
mod skills;
mod tools;

pub use loader::*;
pub use mcp::*;
pub use ontology_table::*;
pub use op_contract_table::*;
pub use operation_registry::*;
pub use tool_display_table::*;
pub use prompt_table::*;
pub use route_permission_table::*;
pub use schema::*;
pub use skills::*;
pub use tools::*;
pub use ha_types::{CURRENT_POLICY_VERSION, CURRENT_TOOL_SCHEMA_VERSION};

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::{ProjectConcurrencyConfig, SubagentRole};
    use std::collections::BTreeMap;
    use std::fs;

    fn allowed_tools_for_role(role: ha_types::ConsoleAgentRole) -> &'static [&'static str] {
        authorized_tools_for_mask(match role {
            ha_types::ConsoleAgentRole::Ceo => RoleSurfaceMask::CEO,
            ha_types::ConsoleAgentRole::Explicit => RoleSurfaceMask::EXPLICIT,
            ha_types::ConsoleAgentRole::Patrol => RoleSurfaceMask::PATROL,
            ha_types::ConsoleAgentRole::Implicit => RoleSurfaceMask::IMPLICIT,
            ha_types::ConsoleAgentRole::Memory => RoleSurfaceMask::MEMORY,
            ha_types::ConsoleAgentRole::Auditor => RoleSurfaceMask::AUDITOR,
            ha_types::ConsoleAgentRole::TechMaster => RoleSurfaceMask::TECH_MASTER,
        })
    }

    fn model_exposed_tools(mask: RoleSurfaceMask) -> Vec<&'static str> {
        OPERATION_CONTRACT_TABLE
            .iter()
            .filter(|row| row.expose_to_model && row.roles.contains(mask))
            .map(|row| row.name)
            .collect()
    }

    #[test]
    fn builtin_skills_have_valid_frontmatter_and_no_legacy_gp_mvp() {
        let entries = builtin_skill_entries();
        assert_eq!(entries.len(), 22);
        assert!(
            entries.iter().any(|(name, _)| *name == "patrol-sentinel-scripts"),
            "builtin skills must bundle `patrol-sentinel-scripts`"
        );
        assert!(
            entries.iter().any(|(name, _)| *name == "in-your-own-words"),
            "builtin skills must bundle `in-your-own-words`"
        );
        assert!(
            entries.iter().any(|(name, _)| *name == "grill-me"),
            "builtin skills must bundle `grill-me`"
        );
        assert!(
            entries.iter().any(|(name, _)| *name == "cua"),
            "builtin skills must bundle `cua`"
        );
        assert!(
            entries.iter().any(|(name, _)| *name == "hot-override-evolution"),
            "builtin skills must bundle `hot-override-evolution`"
        );
        assert!(
            entries.iter().any(|(name, _)| *name == "fsm-operator-architecture"),
            "builtin skills must bundle `fsm-operator-architecture`"
        );
        assert!(
            entries.iter().any(|(name, _)| *name == "tech-master-workbench"),
            "builtin skills must bundle `tech-master-workbench`"
        );
        for (name, content) in entries {
            assert!(
                content.starts_with("---\n"),
                "builtin skill `{name}` missing YAML frontmatter"
            );
            assert!(
                content.contains("disable-model-invocation:"),
                "builtin skill `{name}` must explicitly declare disable-model-invocation"
            );
            assert!(
                content.contains("user-invocable:"),
                "builtin skill `{name}` must explicitly declare user-invocable"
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
            let tools = allowed_tools_for_role(role);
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
            SubagentRole::TechMaster,
        ] {
            let tools = authorized_tools_for_mask(match sub {
                SubagentRole::Reviewer => RoleSurfaceMask::SUB_REVIEWER,
                SubagentRole::Auditor => RoleSurfaceMask::SUB_AUDITOR,
                SubagentRole::Worker => RoleSurfaceMask::SUB_WORKER,
                SubagentRole::TechMaster => RoleSurfaceMask::SUB_TECH_MASTER,
            });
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
            let tools = allowed_tools_for_role(role);
            if tools.contains(&"approval.approve") {
                for req in ["approval.reject", "approval.escalate"] {
                    assert!(
                        tools.contains(&req),
                        "role {role:?} has `approval.approve` but is missing `{req}` (approval tool closure violated)"
                    );
                }
            }
        }
        // Interaction Agent (`Explicit`) and CEO: inspection + orchestration + ask.user;
        // CEO forbids workspace write tools while Explicit (gated dynamically at runtime when busy)
        // and Implicit allow workspace write tools for low-risk / L0 direct execution.
        for role in [ConsoleAgentRole::Explicit, ConsoleAgentRole::Ceo] {
            let tools = allowed_tools_for_role(role);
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
        }
        for forbidden in ["write_file", "edit_file"] {
            assert!(
                !allowed_tools_for_role(ConsoleAgentRole::Ceo).contains(&forbidden),
                "Ceo must NOT expose workspace write tool `{forbidden}`"
            );
        }
        for allowed in ["write_file", "edit_file"] {
            assert!(
                allowed_tools_for_role(ConsoleAgentRole::Explicit).contains(&allowed),
                "Explicit base contract must include `{allowed}` for idle low-risk direct edits"
            );
            assert!(
                allowed_tools_for_role(ConsoleAgentRole::Implicit).contains(&allowed),
                "Implicit must expose `{allowed}` for L0 solo direct execution"
            );
        }
        // Reviewer keeps ask.agent and is strictly read-only
        let rev = authorized_tools_for_mask(RoleSurfaceMask::SUB_REVIEWER);
        assert!(rev.contains(&"ask.agent"));
        assert!(rev.contains(&"task.inspect"));
        for forbidden in ["write_file", "edit_file", "bug.create", "ask.user", "permission.request"] {
            assert!(!rev.contains(&forbidden), "Reviewer must NOT expose `{forbidden}`");
        }
        // plan.update stays authorized across console, subagent, and design roles while Layer-2
        // hidden from model exposure; task.op remains the exposed task surface.
        for role in [
            ConsoleAgentRole::Ceo,
            ConsoleAgentRole::Explicit,
            ConsoleAgentRole::Patrol,
            ConsoleAgentRole::Implicit,
            ConsoleAgentRole::Memory,
            ConsoleAgentRole::Auditor,
            ConsoleAgentRole::TechMaster,
        ] {
            assert!(
                allowed_tools_for_role(role).contains(&"plan.update"),
                "console role {role:?} must expose `plan.update`"
            );
        }
        for sub in [
            SubagentRole::Reviewer,
            SubagentRole::Auditor,
            SubagentRole::Worker,
            SubagentRole::TechMaster,
        ] {
            let tools = authorized_tools_for_mask(match sub {
                SubagentRole::Reviewer => RoleSurfaceMask::SUB_REVIEWER,
                SubagentRole::Auditor => RoleSurfaceMask::SUB_AUDITOR,
                SubagentRole::Worker => RoleSurfaceMask::SUB_WORKER,
                SubagentRole::TechMaster => RoleSurfaceMask::SUB_TECH_MASTER,
            });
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
                crate::tools::authorized_tools_for_mask(mask).contains(&"plan.update")
                    && !model_exposed_tools(mask).contains(&"plan.update")
                    && model_exposed_tools(mask).contains(&"task.op"),
                "surface {mask:?} must keep `plan.update` Layer-2 and expose `task.op` to model"
            );
        }
        // task.set_title must be authorized strictly to user-facing Agents (Ceo | Explicit | TechMaster)
        for mgr_mask in [
            crate::op_contract_table::RoleSurfaceMask::CEO,
            crate::op_contract_table::RoleSurfaceMask::EXPLICIT,
        ] {
            assert!(
                crate::tools::authorized_tools_for_mask(mgr_mask).contains(&"task.set_title")
                    && model_exposed_tools(mgr_mask).contains(&"user.reply"),
                "surface {mgr_mask:?} must authorize `task.set_title` and expose `user.reply`"
            );
        }
        for non_mgr_mask in [
            crate::op_contract_table::RoleSurfaceMask::IMPLICIT,
            crate::op_contract_table::RoleSurfaceMask::SUB_WORKER,
            crate::op_contract_table::RoleSurfaceMask::SUB_REVIEWER,
            crate::op_contract_table::RoleSurfaceMask::MEMORY,
            crate::op_contract_table::RoleSurfaceMask::PATROL,
            crate::op_contract_table::RoleSurfaceMask::AUDITOR,
        ] {
            assert!(
                !crate::tools::authorized_tools_for_mask(non_mgr_mask).contains(&"task.set_title"),
                "surface {non_mgr_mask:?} must NOT authorize `task.set_title`"
            );
        }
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
        assert_eq!(defaults["checkpointIntervalSteps"], 0);
        assert_eq!(defaults["compactThresholdPercent"], 75);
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

[projects.burst]
high_concurrency = true
max_concurrency = 8
berserk_mode = true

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
        assert!(!cfg.default_project_berserk_mode);
        assert_eq!(
            cfg.project_concurrency.get("routecodex"),
            Some(&ProjectConcurrencyConfig {
                high_concurrency: true,
                max_concurrency: 12,
                berserk_mode: false,
            })
        );
        assert_eq!(
            cfg.project_concurrency.get("burst"),
            Some(&ProjectConcurrencyConfig {
                high_concurrency: true,
                max_concurrency: 8,
                berserk_mode: true,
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
                max_tokens: crate::schema::DEFAULT_MAX_OUTPUT_TOKENS,
                send_prompt_cache_key: None,
                prompt_cache_retention: None,
                anthropic_cache_ttl: None,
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
                max_tokens: crate::schema::DEFAULT_MAX_OUTPUT_TOKENS,
                send_prompt_cache_key: None,
                prompt_cache_retention: None,
                anthropic_cache_ttl: None,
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
                max_tokens: crate::schema::DEFAULT_MAX_OUTPUT_TOKENS,
                send_prompt_cache_key: None,
                prompt_cache_retention: None,
                anthropic_cache_ttl: None,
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
                max_tokens: crate::schema::DEFAULT_MAX_OUTPUT_TOKENS,
                send_prompt_cache_key: None,
                prompt_cache_retention: None,
                anthropic_cache_ttl: None,
            },
        )
        .unwrap();

        let mut subs = BTreeMap::new();
        subs.insert(
            "worker".into(),
            SubagentDefaultConfig { provider: Some("codex-oauth-main".into()), model: Some("gpt-5.4-mini".into()), effort: Some("high".into()), fallback_provider: Some("rcc-responses".into()), fallback_model: Some("deepseek-v4.1-flash".into()), fallback_providers: vec!["rcc-anthropic".into()], failover_strategy: Some("on_failure".into()), },
        );
        update_provider_defaults_in_config_toml(
            &dir,
            Some("codex-oauth-main"),
            Some("gpt-5.4"),
            Some("agy-native"),
            Some("gemini-4-hydrogen"),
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
        assert_eq!(
            reloaded.default_fallback_provider_id.as_deref(),
            Some("agy-native")
        );
        assert_eq!(
            reloaded.default_fallback_model_id.as_deref(),
            Some("gemini-4-hydrogen")
        );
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
        assert_eq!(provider.first_response_timeout_ms, 90_000);
        assert_eq!(provider.timeout_ms, None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_builtin_skills_persists_lean_skills_and_tool_allowlists_align() {
        let dir = std::env::temp_dir().join(format!("ha-skill-variants-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        install_builtin_skills(&dir);

        assert!(dir.join("skills/internal-collaboration-ticket/SKILL.md").is_file());
        assert!(dir.join("skills/internal-tools/SKILL.md").is_file());
        assert!(dir.join("skills/web-search/SKILL.md").is_file());
        assert!(dir.join("skills/qqbot-channel/SKILL.md").is_file());
        assert!(dir.join("skills/image-generation/SKILL.md").is_file());
        assert!(dir.join("skills/mcp/SKILL.md").is_file());
        assert!(dir.join("skills/zterm-file-delivery/SKILL.md").is_file());
        assert!(!dir.join("skills/ceo-explicit-routing").exists());
        assert!(!dir.join("skills/concurrent-dag-scheduling").exists());
        assert!(!dir.join("skills/internal-collaboration-ticket/explicit.md").exists());
        assert!(!dir.join("skills/internal-tools/implicit.md").exists());

        // Role tool parity checks
        let ceo_tools = allowed_tools_for_role(ha_types::ConsoleAgentRole::Ceo);
        assert!(ceo_tools.contains(&"remote.exec") && ceo_tools.contains(&"node.upgrade"));
        assert!(!ceo_tools.contains(&"mcp.list_servers") && !ceo_tools.contains(&"mcp.call"));
        let exp_tools = allowed_tools_for_role(ha_types::ConsoleAgentRole::Explicit);
        assert!(!exp_tools.contains(&"mcp.list_servers") && !exp_tools.contains(&"mcp.call"));
        let ceo_prompt = prompt_profile(ha_types::ConsoleAgentRole::Ceo, None).prompt;
        assert!(ceo_prompt.contains("global:implicit"));
        assert!(ceo_prompt.contains("ask.user(mode=\"spec_confirm\""));
        assert!(ceo_prompt.contains("swarm.spawn("));
        assert!(ceo_prompt.contains("ledger.op(action=\"ticket_create\""));
        let imp_tools = allowed_tools_for_role(ha_types::ConsoleAgentRole::Implicit);
        assert!(imp_tools.contains(&"permission.request") && !imp_tools.contains(&"task.close"));
        assert!(!imp_tools.contains(&"mcp.list_servers") && !imp_tools.contains(&"mcp.call"));
        let worker_tools = authorized_tools_for_mask(RoleSurfaceMask::SUB_WORKER);
        assert!(worker_tools.contains(&"permission.request"));
        assert!(worker_tools.contains(&"image.generate"));
        assert!(worker_tools.contains(&"file.deliver"));
        assert!(worker_tools.contains(&"mcp.list_servers") && worker_tools.contains(&"mcp.call"));
        assert!(worker_tools.contains(&"cua.op") && worker_tools.contains(&"cua.batch") && worker_tools.contains(&"cua.reset"));
        assert!(!ceo_tools.contains(&"cua.op") && !exp_tools.contains(&"cua.op") && !imp_tools.contains(&"cua.op"));
        assert!(!worker_tools.contains(&"bug.create") && !worker_tools.contains(&"bug.update"));
        let worker_hot = model_exposed_tools(RoleSurfaceMask::SUB_WORKER);
        assert!(
            worker_hot.contains(&"read_file")
                && worker_hot.contains(&"read_image")
                && worker_hot.contains(&"mcp.call")
        );
        assert!(!worker_hot.contains(&"edge.op") && !worker_hot.contains(&"vdag.exec"));
        let reviewer_auth = authorized_tools_for_mask(RoleSurfaceMask::SUB_REVIEWER);
        assert!(!reviewer_auth.contains(&"image.generate"));
        assert!(!reviewer_auth.contains(&"file.deliver"));
        assert_eq!(
            routed_skills_for_agent(ha_types::ConsoleAgentRole::Implicit, Some(SubagentRole::Worker)),
            Some(&["internal-tools", "fsm-operator-architecture", "operator-driven-coding", "table-first-debugging", "web-search", "mcp", "cua", "nn-code", "nn-browser"][..])
        );
        assert!(
            routed_skills_for_agent(ha_types::ConsoleAgentRole::Patrol, None)
                .unwrap()
                .contains(&"patrol-sentinel-scripts")
        );
        for (role, sub) in [
            (ha_types::ConsoleAgentRole::Ceo, None),
            (ha_types::ConsoleAgentRole::Explicit, None),
            (ha_types::ConsoleAgentRole::Implicit, None),
            (ha_types::ConsoleAgentRole::Implicit, Some(SubagentRole::Worker)),
            (ha_types::ConsoleAgentRole::Implicit, Some(SubagentRole::Reviewer)),
            (ha_types::ConsoleAgentRole::Auditor, None),
            (ha_types::ConsoleAgentRole::Memory, None),
            (ha_types::ConsoleAgentRole::TechMaster, None),
        ] {
            let routed = routed_skills_for_agent(role, sub).unwrap();
            assert!(
                !routed.contains(&"patrol-sentinel-scripts"),
                "non-patrol role=({role:?}, {sub:?}) must not route `patrol-sentinel-scripts`"
            );
        }
        assert!(
            routed_skills_for_agent(ha_types::ConsoleAgentRole::TechMaster, None)
                .unwrap()
                .contains(&"hot-override-evolution")
        );
        for (role, sub) in [
            (ha_types::ConsoleAgentRole::Ceo, None),
            (ha_types::ConsoleAgentRole::Explicit, None),
            (ha_types::ConsoleAgentRole::Implicit, None),
            (ha_types::ConsoleAgentRole::Patrol, None),
            (ha_types::ConsoleAgentRole::Implicit, Some(SubagentRole::Worker)),
            (ha_types::ConsoleAgentRole::Implicit, Some(SubagentRole::Reviewer)),
            (ha_types::ConsoleAgentRole::Auditor, None),
            (ha_types::ConsoleAgentRole::Memory, None),
        ] {
            let routed = routed_skills_for_agent(role, sub).unwrap();
            assert!(
                !routed.contains(&"hot-override-evolution"),
                "non-tech-master role=({role:?}, {sub:?}) must not route `hot-override-evolution`"
            );
        }
        for (role, sub) in [
            (ha_types::ConsoleAgentRole::Ceo, None),
            (ha_types::ConsoleAgentRole::Explicit, None),
        ] {
            let routed = routed_skills_for_agent(role, sub).unwrap();
            assert!(routed.contains(&"image-generation"));
            assert!(routed.contains(&"zterm-file-delivery"));
        }
        for (role, sub) in [
            (ha_types::ConsoleAgentRole::Implicit, None),
            (ha_types::ConsoleAgentRole::Implicit, Some(SubagentRole::Worker)),
            (ha_types::ConsoleAgentRole::Implicit, Some(SubagentRole::Reviewer)),
            (ha_types::ConsoleAgentRole::TechMaster, None),
        ] {
            let routed = routed_skills_for_agent(role, sub).unwrap();
            assert!(!routed.contains(&"image-generation"));
            assert!(!routed.contains(&"zterm-file-delivery"));
            assert!(routed.contains(&"fsm-operator-architecture"));
        }
        for role in [
            ha_types::ConsoleAgentRole::Ceo,
            ha_types::ConsoleAgentRole::Explicit,
            ha_types::ConsoleAgentRole::Patrol,
        ] {
            let routed = routed_skills_for_agent(role, None).unwrap();
            assert!(!routed.contains(&"qqbot-channel"));
        }
        assert!(
            !prompt_profile(ha_types::ConsoleAgentRole::Implicit, Some(SubagentRole::Worker))
                .shared_subagent_cache,
            "parallel execution Workers must not share prompt_cache_key across concurrent slices"
        );
        assert!(
            prompt_profile(ha_types::ConsoleAgentRole::Implicit, Some(SubagentRole::Reviewer))
                .shared_subagent_cache
        );
        assert!(
            prompt_profile(ha_types::ConsoleAgentRole::Implicit, Some(SubagentRole::Auditor))
                .shared_subagent_cache
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn upsert_local_browser_env_section_replaces_managed_block_cleanly() {
        let base = "head\n\n<!-- ha:local-browser-env:start -->\nold\n<!-- ha:local-browser-env:end -->\n\n## Tail\n- keep-me\n";
        let updated = upsert_local_browser_env_section(
            base,
            "## Local Browser & Web Search Environment\n- nn-browser: /bin/nn-browser",
        );
        assert!(updated.contains("- nn-browser: /bin/nn-browser"));
        assert!(!updated.contains("\nold\n"));
        assert!(updated.contains("## Tail\n- keep-me"));
    }

    #[test]
    fn android_local_workspace_prompt_declares_visible_dirs_temp_cleanup_and_memory() {
        let p = android_local_workspace_prompt();
        for needle in [
            "global:ceo",
            "{documents_dir}",
            "{downloads_dir}",
            "{pictures_dir}",
            "Documents/HumanAgent",
            "Download/HumanAgent",
            "android.export_visible",
            "{tmp_dir}",
            "24h",
            "closeoutChecklist.resourcesCleaned",
            "{memory_dir}/memory.md",
            "{memory_dir}/USER.md",
            "{memory_dir}/SOUL.md",
        ] {
            assert!(
                p.contains(needle),
                "android_local_workspace_prompt missing `{needle}`"
            );
        }
    }

    #[test]
    fn bundled_skills_contain_no_legacy_erp_marker() {
        for (name, body) in builtin_skill_entries() {
            assert!(
                !body.contains("<!-- ha:approved-erp-updates -->"),
                "bundled skill {name} must not contain legacy approved-erp-updates marker"
            );
        }
    }

    #[test]
    fn tech_master_prompt_and_tool_surface_enforce_pure_technical_contract() {
        use ha_types::ConsoleAgentRole;
        let standalone = prompt_profile(ConsoleAgentRole::TechMaster, None);
        let subagent = prompt_profile(ConsoleAgentRole::Implicit, Some(SubagentRole::TechMaster));
        assert_eq!(standalone.id, "tech_master");
        assert_eq!(subagent.id, "tech_master");
        assert!(!standalone.shared_subagent_cache);
        assert!(standalone.prompt.contains("Crack Anything"));
        assert!(standalone.prompt.contains("tech-master-workbench"));
        assert!(standalone.prompt.contains("reverse-engineer-anything"));
        assert!(standalone.prompt.contains("craft-anything"));

        let routed = routed_skills_for_agent(ConsoleAgentRole::TechMaster, None)
            .expect("tech_master routed skills");
        for skill in [
            "tech-master-workbench",
            "reverse-engineer-anything",
            "craft-anything",
            "reverse-workbench",
            "apk-reverse",
            "ghidra-cli",
            "binary-reverse-engineering",
            "web-search",
            "mcp",
            "cua",
            "nn-code",
            "nn-browser",
        ] {
            assert!(routed.contains(&skill), "tech_master must route `{skill}`");
        }
        assert!(
            builtin_skill_entries()
                .iter()
                .any(|(name, body)| *name == "tech-master-workbench" && body.contains("name: tech-master-workbench"))
        );

        let standalone_tools = allowed_tools_for_role(ConsoleAgentRole::TechMaster);
        let sub_tools = authorized_tools_for_mask(RoleSurfaceMask::SUB_TECH_MASTER);
        for required in ["read_file", "write_file", "edit_file", "exec_command", "code.query", "remote.exec", "browser.op", "checkpoint.save", "turn.end", "mcp.list_servers", "mcp.call"] {
            assert!(standalone_tools.contains(&required), "TECH_MASTER missing `{required}`");
            assert!(sub_tools.contains(&required), "SUB_TECH_MASTER missing `{required}`");
        }
        assert!(standalone_tools.contains(&"ask.user"));
        assert!(standalone_tools.contains(&"task.close"));
        assert!(standalone_tools.contains(&"browser.takeover"));
        assert!(!sub_tools.contains(&"ask.user"));
        assert!(!sub_tools.contains(&"task.close"));
        assert!(!sub_tools.contains(&"browser.takeover"));
        assert!(sub_tools.contains(&"ask.agent"));
        assert!(sub_tools.contains(&"permission.request"));

        for fanout_tool in ["swarm.spawn", "task.create"] {
            assert!(standalone_tools.contains(&fanout_tool), "TECH_MASTER must expose `{fanout_tool}` for parallel worker fan-out");
            assert!(!sub_tools.contains(&fanout_tool), "SUB_TECH_MASTER must not expose `{fanout_tool}`");
        }
        for forbidden in ["task.handoff", "ticket.create", "bug.create", "patrol.subscribe", "memory.propose_approval"] {
            assert!(!standalone_tools.contains(&forbidden), "TECH_MASTER must not expose `{forbidden}`");
            assert!(!sub_tools.contains(&forbidden), "SUB_TECH_MASTER must not expose `{forbidden}`");
        }
        for user_tool in ["user.reply", "user.present"] {
            assert!(standalone_tools.contains(&user_tool), "TECH_MASTER direct session must expose `{user_tool}`");
            assert!(!sub_tools.contains(&user_tool), "SUB_TECH_MASTER must not expose `{user_tool}`");
        }
        // Shared explicit/TechMaster session must hold the full approval triad and expose note/grantWriteScope on escalate.op.
        for approval_tool in ["approval.approve", "approval.reject", "approval.escalate"] {
            assert!(standalone_tools.contains(&approval_tool), "TECH_MASTER missing `{approval_tool}`");
            assert!(!sub_tools.contains(&approval_tool), "SUB_TECH_MASTER must not expose `{approval_tool}`");
        }
        let esc_contract = lookup_op_contract("escalate.op").expect("escalate.op exists");
        assert!(esc_contract.params.iter().any(|p| p.name == "note"), "escalate.op missing `note` param");
        assert!(esc_contract.params.iter().any(|p| p.name == "grantWriteScope"), "escalate.op missing `grantWriteScope` param");

        // Self-evolution & hot-override tools are strictly isolated to TechMaster (standalone & subagent).
        let evo_tools = [
            "tech_master.evolution_inspect",
            "tech_master.evolution_stage",
            "tech_master.evolution_transition",
            "tech_master.evolution_retrospective",
            "tech_master.override_manage",
            "tech_master.override_telemetry",
        ];
        for evo in evo_tools {
            assert!(standalone_tools.contains(&evo), "TECH_MASTER missing `{evo}`");
            assert!(sub_tools.contains(&evo), "SUB_TECH_MASTER missing `{evo}`");
            assert!(
                !model_exposed_tools(RoleSurfaceMask::TECH_MASTER)
                    .iter()
                    .any(|t| *t == evo)
                    || lookup_op_contract(evo).is_some_and(|r| r.hot_roles == RoleSurfaceMask::NONE),
                "`{evo}` must remain cold (Layer-2) to preserve L1 tool budget"
            );
            for other_mask in [
                RoleSurfaceMask::CEO,
                RoleSurfaceMask::EXPLICIT,
                RoleSurfaceMask::PATROL,
                RoleSurfaceMask::IMPLICIT,
                RoleSurfaceMask::MEMORY,
                RoleSurfaceMask::AUDITOR,
                RoleSurfaceMask::SUB_REVIEWER,
                RoleSurfaceMask::SUB_AUDITOR,
                RoleSurfaceMask::SUB_WORKER,
                RoleSurfaceMask::DESIGN_AUTHOR,
                RoleSurfaceMask::DESIGN_READONLY,
            ] {
                assert!(
                    !authorized_tools_for_mask(other_mask).contains(&evo),
                    "`{evo}` leaked to non-TechMaster role mask {other_mask:?}"
                );
            }
        }
    }

    #[test]
    fn tech_master_prompt_and_skills_embed_bounded_self_evolution_iteration() {
        use ha_types::ConsoleAgentRole;
        let prompt = prompt_profile(ConsoleAgentRole::TechMaster, None).prompt;
        for anchor in [
            "Closed-Loop RSI & Canary Promotion",
            "Hierarchy of Controls",
            "Hypothesis-Bound Ablation",
            "Baseline vs. Prev vs. Candidate",
            "<= 3",
            "2–3",
            "Non-Recursive Shadow Rehearsal & 30m Bake Window",
            "zero nested `dry_run`",
        ] {
            assert!(
                prompt.contains(anchor),
                "compiled tech_master prompt missing self-evolution iteration anchor `{anchor}`"
            );
        }

        let skills = builtin_skill_entries();
        let hot_override_skill = skills
            .iter()
            .find(|(name, _)| *name == "hot-override-evolution")
            .map(|(_, body)| *body)
            .expect("missing builtin hot-override-evolution skill");
        for anchor in [
            "Milestone",
            "Iteration Loop & Evaluable Milestone Gate",
            "diagnostic input for the next iteration",
            "2–3 distinct hypotheses per cycle",
            "2–3 concrete trade-off directions",
            "NEVER invoke nested `dry_run`",
        ] {
            assert!(
                hot_override_skill.contains(anchor),
                "hot-override-evolution skill missing anchor `{anchor}`"
            );
        }

        let workbench_skill = skills
            .iter()
            .find(|(name, _)| *name == "tech-master-workbench")
            .map(|(_, body)| *body)
            .expect("missing builtin tech-master-workbench skill");
        for anchor in [
            "Bounded Milestone Hot-Override Evolution Loop",
            "Milestone",
            "2–3 distinct hypotheses per cycle",
            "2–3 concrete trade-off directions",
            "zero nested `dry_run`",
        ] {
            assert!(
                workbench_skill.contains(anchor),
                "tech-master-workbench skill missing anchor `{anchor}`"
            );
        }
    }

    #[test]
    fn tech_master_and_explicit_prompts_enforce_unified_closeout_summary_contract() {
        use ha_types::ConsoleAgentRole;
        let tm = prompt_profile(ConsoleAgentRole::TechMaster, None).prompt;
        let exp = prompt_profile(ConsoleAgentRole::Explicit, None).prompt;
        for (label, prompt) in [("tech_master", &tm), ("explicit", &exp)] {
            for anchor in [
                "Mandatory Closeout Summary",
                "userReply",
                "userSummary",
                "user.present",
                "self-contained",
            ] {
                assert!(
                    prompt.contains(anchor),
                    "{label} compiled prompt missing closeout summary anchor `{anchor}`"
                );
            }
        }
        assert!(
            tm.contains("ALWAYS call `task.op(action=\"close\", taskId=\"\", ...)`")
                && tm.contains("NEVER pass your own agent key (e.g. `<projectId>:explicit` or `global:ceo`) as `taskId`"),
            "tech_master prompt must enforce taskId=\"\" self-close contract"
        );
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

    #[test]
    fn user_facing_tools_and_params_are_strictly_isolated_per_role_mask() {
        let non_user_facing = [
            RoleSurfaceMask::IMPLICIT,
            RoleSurfaceMask::PATROL,
            RoleSurfaceMask::MEMORY,
            RoleSurfaceMask::AUDITOR,
            RoleSurfaceMask::SUB_WORKER,
            RoleSurfaceMask::SUB_REVIEWER,
            RoleSurfaceMask::SUB_AUDITOR,
            RoleSurfaceMask::SUB_TECH_MASTER,
            RoleSurfaceMask::DESIGN_AUTHOR,
            RoleSurfaceMask::DESIGN_READONLY,
        ];
        for mask in non_user_facing {
            for tool in ["user.reply", "user.present"] {
                assert!(
                    !authorized_tools_for_mask(mask).contains(&tool)
                        && !model_exposed_tools(mask).contains(&tool),
                    "non-user-facing mask {mask:?} must not expose `{tool}`"
                );
            }
        }

        let turn_end = lookup_op_contract("turn.end").expect("turn.end row");
        for mask in [RoleSurfaceMask::IMPLICIT, RoleSurfaceMask::SUB_WORKER] {
            let schema = compile_param_schema_for_mask(turn_end.params, mask);
            let props = schema["properties"].as_object().unwrap();
            assert!(!props.contains_key("userSummary"), "{mask:?} must not see turn.end.userSummary");
            assert!(!props.contains_key("verdict"), "{mask:?} must not see turn.end.verdict");
            assert!(!props.contains_key("reportPath"), "{mask:?} must not see turn.end.reportPath");
        }
        let rev_schema = compile_param_schema_for_mask(turn_end.params, RoleSurfaceMask::SUB_REVIEWER);
        let rev_props = rev_schema["properties"].as_object().unwrap();
        assert!(rev_props.contains_key("verdict"));
        assert!(rev_props.contains_key("reportPath"));
        assert!(!rev_props.contains_key("userSummary"));

        let task_close = lookup_op_contract("task.close").expect("task.close row");
        for mask in [
            RoleSurfaceMask::EXPLICIT,
            RoleSurfaceMask::CEO,
            RoleSurfaceMask::TECH_MASTER,
        ] {
            let te_props = compile_param_schema_for_mask(turn_end.params, mask)["properties"].clone();
            assert!(te_props.get("userSummary").is_some(), "{mask:?} must see turn.end.userSummary");
            assert!(te_props.get("verdict").is_none(), "{mask:?} must not see turn.end.verdict");
            assert!(te_props.get("reportPath").is_none(), "{mask:?} must not see turn.end.reportPath");

            let tc_props = compile_param_schema_for_mask(task_close.params, mask)["properties"].clone();
            assert!(tc_props.get("userReply").is_some(), "{mask:?} must see task.close.userReply");
            assert!(tc_props.get("stopReason").is_none(), "{mask:?} L1 schema must not require task.close.stopReason");
            assert!(tc_props.get("nextStep").is_none(), "{mask:?} L1 schema must not require task.close.nextStep");
        }
        for mask in [
            RoleSurfaceMask::AUDITOR,
            RoleSurfaceMask::DESIGN_AUTHOR,
            RoleSurfaceMask::DESIGN_READONLY,
        ] {
            let tc_props = compile_param_schema_for_mask(task_close.params, mask)["properties"].clone();
            assert!(tc_props.get("userReply").is_none(), "{mask:?} must not see task.close.userReply");
            assert!(tc_props.get("stopReason").is_none(), "{mask:?} must not see task.close.stopReason");
            assert!(tc_props.get("nextStep").is_none(), "{mask:?} must not see task.close.nextStep");
        }
    }

    #[test]
    fn checkpoint_tree_tools_unbind_alias_and_enforce_writer_vs_readonly_isolation() {
        let swarm_read = lookup_op_contract("swarm.read").expect("swarm.read unique");
        assert!(!swarm_read.aliases.contains(&"checkpoint.read"));

        let ckpt_read = lookup_op_contract("checkpoint.read").expect("checkpoint.read unique");
        assert_eq!(ckpt_read.name, "checkpoint.read");
        assert!(ckpt_read.roles == RoleSurfaceMask::ALL_NON_DESIGN);

        let ckpt_tree = lookup_op_contract("checkpoint.tree").expect("checkpoint.tree unique");
        assert!(ckpt_tree.roles == RoleSurfaceMask::ALL_NON_DESIGN);

        for mut_tool in ["checkpoint.save", "checkpoint.load"] {
            let row = lookup_op_contract(mut_tool).expect("checkpoint mutating tool");
            assert_eq!(row.roles, RoleSurfaceMask::EXEC_WRITERS, "{mut_tool} must match EXEC_WRITERS");
            for forbidden in [
                RoleSurfaceMask::SUB_REVIEWER,
                RoleSurfaceMask::SUB_AUDITOR,
                RoleSurfaceMask::MEMORY,
                RoleSurfaceMask::AUDITOR,
                RoleSurfaceMask::DESIGN_READONLY,
            ] {
                assert!(
                    !authorized_tools_for_mask(forbidden).contains(&mut_tool),
                    "{mut_tool} must be excluded from {forbidden:?}"
                );
            }
            for allowed in [
                RoleSurfaceMask::EXPLICIT,
                RoleSurfaceMask::CEO,
                RoleSurfaceMask::IMPLICIT,
                RoleSurfaceMask::SUB_WORKER,
                RoleSurfaceMask::TECH_MASTER,
                RoleSurfaceMask::SUB_TECH_MASTER,
            ] {
                assert!(
                    authorized_tools_for_mask(allowed).contains(&mut_tool)
                        && model_exposed_tools(allowed).contains(&"checkpoint.op"),
                    "{mut_tool} must be authorized and exposed via `checkpoint.op` to {allowed:?}"
                );
            }
        }
    }

    #[test]
    fn round_trips_per_project_provider_overrides_preserving_concurrency() {
        let dir = std::env::temp_dir().join(format!("ha-cfg-proj-prov-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("config.toml"),
            r#"
[projects.alpha]
high_concurrency = true
max_concurrency = 6
"#,
        )
        .unwrap();

        let mut role_map = BTreeMap::new();
        role_map.insert(
            "worker".into(),
            SubagentDefaultConfig {
                provider: Some("pi-humanagent".into()),
                model: Some("claude-sonnet-4-6".into()),
                effort: Some("high".into()),
                ..Default::default()
            },
        );
        let ov = ProjectProviderOverrideConfig {
            default_provider: Some("rcc-anthropic".into()),
            default_model: Some("claude-opus-4-6".into()),
            default_fallback_provider: Some("omlx-local".into()),
            default_fallback_model: Some("qwen3-32b".into()),
            default_failover_strategy: Some("on_failure".into()),
            subagent_defaults: role_map,
        };
        update_project_provider_overrides_in_config_toml(&dir, "alpha", Some(&ov)).unwrap();

        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        assert_eq!(
            cfg.project_concurrency.get("alpha"),
            Some(&ProjectConcurrencyConfig {
                high_concurrency: true,
                max_concurrency: 6,
                berserk_mode: false,
            })
        );
        let loaded = cfg
            .project_provider_overrides
            .get("alpha")
            .expect("alpha project provider override must load from TOML");
        assert_eq!(loaded.default_provider.as_deref(), Some("rcc-anthropic"));
        assert_eq!(loaded.default_model.as_deref(), Some("claude-opus-4-6"));
        assert_eq!(loaded.default_fallback_provider.as_deref(), Some("omlx-local"));
        assert_eq!(loaded.default_fallback_model.as_deref(), Some("qwen3-32b"));
        assert_eq!(loaded.default_failover_strategy.as_deref(), Some("on_failure"));
        assert_eq!(
            loaded.subagent_defaults.get("worker").and_then(|c| c.provider.as_deref()),
            Some("pi-humanagent")
        );

        // Clear provider override while keeping concurrency intact
        update_project_provider_overrides_in_config_toml(&dir, "alpha", None).unwrap();
        let cfg_cleared = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        assert!(cfg_cleared.project_provider_overrides.get("alpha").is_none());
        assert_eq!(
            cfg_cleared.project_concurrency.get("alpha"),
            Some(&ProjectConcurrencyConfig {
                high_concurrency: true,
                max_concurrency: 6,
                berserk_mode: false,
            })
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn round_trips_image_generation_config_and_role_in_config_toml() {
        let dir = std::env::temp_dir().join(format!("ha-cfg-imagegen-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let mut protocols = BTreeMap::new();
        protocols.insert("codex-oauth-main".to_string(), "openai-images".to_string());
        protocols.insert("agy-nano".to_string(), "agy-image".to_string());
        let img_cfg = ImageGenerationConfig {
            output_dir: Some(std::path::PathBuf::from("~/Downloads/my-ha-images")),
            auto_deliver_to_mobile: false,
            default_size: Some("1536x1024".to_string()),
            default_quality: Some("high".to_string()),
            provider_protocols: protocols,
        };
        update_image_generation_config_in_config_toml(&dir, &img_cfg).unwrap();

        let mut defaults = BTreeMap::new();
        defaults.insert(
            "image_gen".to_string(),
            SubagentDefaultConfig {
                provider: Some("codex-oauth-main".to_string()),
                model: Some("gpt-image-2".to_string()),
                fallback_provider: Some("agy-nano".to_string()),
                fallback_model: Some("nano-banana".to_string()),
                ..Default::default()
            },
        );
        update_provider_defaults_in_config_toml(&dir, None, None, None, None, &defaults).unwrap();

        let loaded = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        assert_eq!(loaded.image_generation.auto_deliver_to_mobile, false);
        assert_eq!(
            loaded.image_generation.default_size.as_deref(),
            Some("1536x1024")
        );
        assert_eq!(
            loaded.image_generation.default_quality.as_deref(),
            Some("high")
        );
        assert_eq!(
            loaded
                .image_generation
                .provider_protocols
                .get("codex-oauth-main")
                .map(String::as_str),
            Some("openai-images")
        );
        assert_eq!(
            loaded
                .subagent_defaults
                .get("image_gen")
                .and_then(|c| c.provider.as_deref()),
            Some("codex-oauth-main")
        );
        assert!(loaded
            .effective_image_output_dir()
            .ends_with("Downloads/my-ha-images"));

        // Reset to default removes the section and restores Downloads/humanagent-images + auto deliver.
        update_image_generation_config_in_config_toml(&dir, &ImageGenerationConfig::default())
            .unwrap();
        let reset = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        assert!(reset.image_generation.auto_deliver_to_mobile);
        assert!(reset.image_generation.output_dir.is_none());
        assert!(reset
            .effective_image_output_dir()
            .ends_with("Downloads/humanagent-images"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_tools_expose_unified_action_parameterized_families_and_implicit_manager_diagnosis() {
        let mut exposed: Vec<&str> = OPERATION_CONTRACT_TABLE
            .iter()
            .filter(|r| r.expose_to_model)
            .map(|r| r.name)
            .collect();
        exposed.sort_unstable();
        for expected in [
            "ask.user",
            "checkpoint.op",
            "code.op",
            "desktop.op",
            "edit_file",
            "escalate.op",
            "evo.op",
            "exec.op",
            "fs.op",
            "gov.op",
            "ledger.op",
            "mcp.call",
            "mcp.op",
            "media.op",
            "mobile.op",
            "qqbot.send",
            "read_file",
            "read_image",
            "schedule.op",
            "swarm.op",
            "swarm.send",
            "swarm.spawn",
            "swarm.stop",
            "task.op",
            "tool.call",
            "turn.end",
            "user.op",
            "user.present",
            "user.reply",
            "write_file",
        ] {
            assert!(exposed.contains(&expected), "MODEL_TOOLS must expose {expected}");
        }
        assert!(
            !exposed.contains(&"edge.op") && !exposed.contains(&"vdag.exec"),
            "retired tool names must remain unexposed: {exposed:?}"
        );
        assert!(
            !model_exposed_tools(RoleSurfaceMask::CEO).contains(&"desktop.op")
                && model_exposed_tools(RoleSurfaceMask::SUB_WORKER).contains(&"desktop.op"),
            "desktop.op must remain strictly isolated to CUA_EXECUTORS"
        );
        for role_mask in [
            RoleSurfaceMask::CEO,
            RoleSurfaceMask::EXPLICIT,
            RoleSurfaceMask::PATROL,
            RoleSurfaceMask::IMPLICIT,
            RoleSurfaceMask::MEMORY,
            RoleSurfaceMask::AUDITOR,
            RoleSurfaceMask::TECH_MASTER,
            RoleSurfaceMask::SUB_REVIEWER,
            RoleSurfaceMask::SUB_AUDITOR,
            RoleSurfaceMask::SUB_WORKER,
            RoleSurfaceMask::SUB_TECH_MASTER,
            RoleSurfaceMask::DESIGN_AUTHOR,
            RoleSurfaceMask::DESIGN_READONLY,
        ] {
            assert!(
                model_exposed_tools(role_mask).contains(&"read_image"),
                "role {role_mask:?} must directly expose read_image"
            );
        }
        for internal in [
            "comm.send",
            "swarm.list",
            "swarm.read",
            "swarm.post",
            "swarm.rewire",
            "swarm.board",
        ] {
            assert!(
                !exposed.contains(&internal),
                "{internal} must remain Layer-2 and lower via swarm.op"
            );
        }
        assert!(
            prompt_profile(ha_types::ConsoleAgentRole::Implicit, None).manager_diagnosis,
            "Implicit profile must enable manager_diagnosis for live scope visibility"
        );
    }

    #[test]
    fn safe_backup_provider_hydrates_from_pool_and_appends_last_resort_fallback() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::path::PathBuf::from(ha_types::test_tmp_root())
            .join(format!("ha-cfg-safe-bp-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).expect("mkdir temp config");
        let toml = r#"
[provider]
defaultProvider = "rcc-responses"
defaultModel = "auto"

[providers.rcc-10000]
baseUrl = "http://100.66.1.82:10000"
enabled = true
kind = "http"
model = "omlx/Qwen4-35B-A3B-oQ8e-mtp"
protocol = "responses"
maxTokens = 32768

[safe_backup_provider]
providerId = "rcc-10000"
"#;
        fs::write(dir.join("config.toml"), toml).expect("write config.toml");
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        assert_eq!(cfg.safe_backup_provider.provider_id.as_deref(), Some("rcc-10000"));
        assert_eq!(
            cfg.safe_backup_provider.base_url.as_deref(),
            Some("http://100.66.1.82:10000")
        );
        assert_eq!(
            cfg.safe_backup_provider.model.as_deref(),
            Some("omlx/Qwen4-35B-A3B-oQ8e-mtp")
        );
        assert!(
            cfg.global_fallback_providers
                .iter()
                .any(|x| x == "rcc-10000/omlx/Qwen4-35B-A3B-oQ8e-mtp"),
            "safe backup must be appended as last-resort global fallback: {:?}",
            cfg.global_fallback_providers
        );
        assert_eq!(cfg.default_fallback_provider_id.as_deref(), Some("rcc-10000"));

        // Persist round-trip with a standalone safe backup provider not previously in pool.
        let standalone = SafeBackupProviderConfig {
            provider_id: Some("edge-qwen".to_string()),
            base_url: Some("http://100.66.1.82:10000".to_string()),
            protocol: Some("responses".to_string()),
            model: Some("omlx/Qwen4-35B-A3B-oQ8e-mtp".to_string()),
            api_key: None,
            label: Some("Edge Qwen4 35B A3B".to_string()),
            max_tokens: Some(32768),
        };
        persist_safe_backup_provider_in_config_toml(&dir, Some(&standalone))
            .expect("persist safe backup");
        let reloaded = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        assert!(reloaded.provider_pool.contains_key("edge-qwen"));
        assert_eq!(
            reloaded.safe_backup_provider.summary_tag().as_deref(),
            Some("edge-qwen/omlx/Qwen4-35B-A3B-oQ8e-mtp")
        );
        let _ = fs::remove_dir_all(&dir);
    }
}

pub use cli_flag_table::*;
pub use chip_registry::*;
