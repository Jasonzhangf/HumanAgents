use ha_config::{lookup_op_contract, routed_skills_for_agent};
use ha_operators::context_op::{
    assemble_static_system_prompt_from_scan, probe_local_browser_capabilities_with_env,
    resolve_local_browser_strategy, LocalBrowserCapabilities, LocalWebSearchStrategy,
    RawWorkspaceInstructionsScan, SkillSummaryItem,
};
use ha_types::{ConsoleAgentRole, SubagentRole};
use std::path::PathBuf;
use uuid::Uuid;

#[test]
fn web_search_and_fetch_tool_contracts_are_ablated_and_browser_skills_are_routed() {
    assert!(
        lookup_op_contract("web.search").is_none(),
        "web.search kernel tool contract must be removed in Route A"
    );
    assert!(
        lookup_op_contract("web.fetch").is_none(),
        "web.fetch kernel tool contract must be removed in Route A"
    );
    assert!(
        lookup_op_contract("browser.nodes").is_some(),
        "browser.nodes remains available"
    );

    for (role, sub) in [
        (ConsoleAgentRole::Ceo, None),
        (ConsoleAgentRole::Explicit, None),
        (ConsoleAgentRole::Implicit, None),
        (ConsoleAgentRole::Patrol, None),
        (ConsoleAgentRole::Implicit, Some(SubagentRole::Worker)),
    ] {
        let routed = routed_skills_for_agent(role, sub).expect("role must have routed skills");
        assert!(
            routed.contains(&"web-search"),
            "role=({role:?}, {sub:?}) missing routed skill `web-search`: {routed:?}"
        );
        assert!(
            !routed.contains(&"ego-browser"),
            "role=({role:?}, {sub:?}) should load ego-browser via `web-search` on demand"
        );
    }
}

#[test]
fn static_system_prompt_omits_browser_env_and_web_search_skill_carries_it() {
    let scan = RawWorkspaceInstructionsScan {
        tracked_stamps: vec![],
        global_agents: None,
        project_agents: None,
        all_skills: vec![SkillSummaryItem {
            name: "web-search".into(),
            scope: "humanagent".into(),
            description: "local browser web search".into(),
            path: "/Users/demo/.humanagent/skills/web-search/SKILL.md".into(),
            tokens: 8,
            disable_model_invocation: false,
            user_invocable: true,
        }],
        local_browser_caps: LocalBrowserCapabilities {
            nn_browser_bin: Some("/Users/demo/.local/bin/nn-browser".into()),
            ego_browser_bin: Some("/Users/demo/.local/bin/ego-browser".into()),
            system_chrome_bin: Some("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into()),
            nn_browser_ego_profile_alias: Some("iso-search".into()),
        },
        mcp_servers: vec![],
    };

    for role_id in [
        "ceo", "explicit", "implicit", "patrol", "worker", "memory", "auditor", "reviewer",
    ] {
        let prompt = assemble_static_system_prompt_from_scan(
            role_id,
            "Role Header",
            &scan,
            Some(&["web-search"]),
        )
        .unwrap();
        assert!(
            !prompt.contains("## Local Browser & Web Search Environment"),
            "static system prompt for `{role_id}` must omit browser env (on-demand via web-search skill)"
        );
        assert!(
            prompt.contains("/Users/demo/.humanagent/skills/web-search/SKILL.md"),
            "role `{role_id}` must expose web-search SKILL.md path for lazy read_file"
        );
    }

    let resolved = resolve_local_browser_strategy(&scan.local_browser_caps).unwrap();
    assert_eq!(resolved.strategy, LocalWebSearchStrategy::NnBrowserOverEgo);
    assert_eq!(resolved.strategy_id, "nn_browser_over_ego");
    assert!(resolved.rendered_section.contains("iso-search"));

    let updated_skill = ha_config::upsert_local_browser_env_section(
        include_str!("../../ha-config/skills/web-search/SKILL.md"),
        &resolved.rendered_section,
    );
    assert!(updated_skill.contains("nn_browser_over_ego"));
    assert!(updated_skill.contains("/Users/demo/.local/bin/nn-browser"));
    assert!(updated_skill.contains("iso-search"));
    assert!(updated_skill.contains(r#""$cli" run --goal "$GOAL_JSON""#));
    assert!(!updated_skill.contains("session.db"));
    assert!(updated_skill.contains("~/.nn-node/nn_browser_state.sqlite3"));
}

#[test]
fn seven_roles_prioritize_nn_skills_without_truncating_available_skills() {
    use ha_operators::context_op_workspace_instructions::{
        scan_workspace_instructions_from_disk_with_options, ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE,
        SKILLS_UNBOUNDED,
    };
    let root = PathBuf::from("/Volumes/extension/tmp/humanagent")
        .join(format!("nn-route-{}", Uuid::new_v4()));
    let candidates = ha_config::PROMPT_ROLE_COMPOSITION_TABLE.iter()
        .flat_map(|spec| spec.routed_skills.iter().copied())
        .chain(["nn-code", "nn-browser", "aaa-extra", "zzz-extra"])
        .collect::<std::collections::BTreeSet<_>>();
    for name in &candidates {
        let dir = root.join("skills").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), format!("---\nname: {name}\ndescription: fixture\n---\n")).unwrap();
    }
    let mut builtin = scan_workspace_instructions_from_disk_with_options(Some(&root), &[], None);
    let mut workspace = scan_workspace_instructions_from_disk_with_options(
        Some(&root), &[], Some(root.to_str().unwrap()),
    );
    std::fs::create_dir(root.join("overrides")).unwrap();
    std::fs::rename(root.join("skills"), root.join("overrides/skills")).unwrap();
    let mut overrides = scan_workspace_instructions_from_disk_with_options(Some(&root), &[], None);
    std::fs::remove_dir_all(&root).unwrap();
    for (scan, scope) in [
        (&mut builtin, "humanagent"),
        (&mut overrides, "hot_override"),
        (&mut workspace, "workspace"),
    ] {
        scan.global_agents = None;
        scan.all_skills.retain(|s| s.scope == scope);
        assert_eq!(scan.all_skills.len(), candidates.len());
    }
    for (role, sub) in [
        (ConsoleAgentRole::Explicit, None),
        (ConsoleAgentRole::Implicit, None),
        (ConsoleAgentRole::Implicit, Some(SubagentRole::Worker)),
        (ConsoleAgentRole::Implicit, Some(SubagentRole::Reviewer)),
        (ConsoleAgentRole::Auditor, None),
        (ConsoleAgentRole::Patrol, None),
        (ConsoleAgentRole::TechMaster, None),
    ] {
        let profile = ha_config::prompt_profile(role, sub);
        let routed = routed_skills_for_agent(role, sub).unwrap();
        let policy = ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE.iter()
            .find(|r| r.role_id == profile.id).unwrap();
        assert_eq!(policy.max_skills, SKILLS_UNBOUNDED);
        let expected = routed.iter().copied().collect::<std::collections::BTreeSet<_>>();
        for (scan, heading, available) in [
            (&builtin, "## Available Skills (", &expected),
            (&overrides, "## Available Skills (", &expected),
            (&workspace, "## Workspace Skills", &candidates),
        ] {
            let prompt = assemble_static_system_prompt_from_scan(
                profile.id, &profile.prompt, scan, Some(routed),
            ).unwrap();
            let section = prompt.split_once(heading).expect(heading).1;
            let names: Vec<_> = section.lines().skip(1).take_while(|line| line.starts_with("- "))
                .map(|line| line[2..].split_once(':').unwrap().0).collect();
            assert_eq!(names.len(), available.len(), "{}", profile.id);
            assert_eq!(&names.iter().copied().collect::<std::collections::BTreeSet<_>>(), available);
            assert_eq!(names[..routed.len()].iter().copied().collect::<std::collections::BTreeSet<_>>(), expected);
            for name in ["nn-code", "nn-browser"] {
                assert!(names[..routed.len()].contains(&name), "{}: {name} not prioritized", profile.id);
            }
        }
        eprintln!("{}: humanagent=hot_override=routed={} workspace={} max_skills=unbounded", profile.id, routed.len(), candidates.len());
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn real_host_nn_browser_doctor_succeeds_inside_humanagent_tool_operator_sandbox() {
    let caps = probe_local_browser_capabilities_with_env(
        std::env::var_os("HOME").map(PathBuf::from).as_deref(),
        std::env::var_os("PATH").as_deref(),
    );
    let (Some(nn_bin), Some(_ego_bin)) = (caps.nn_browser_bin, caps.ego_browser_bin) else {
        // Host does not have both nn-browser and ego-browser installed; skip live doctor check.
        return;
    };

    struct TempExtensionWs {
        dir: PathBuf,
    }
    impl Drop for TempExtensionWs {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    let tmp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from("/Volumes/extension/tmp/humanagent")
    } else {
        std::env::temp_dir().join("humanagent-tests")
    };
    let ws = TempExtensionWs {
        dir: tmp_root.join(format!("nn-browser-doctor-bb-{}", Uuid::new_v4().simple())),
    };
    std::fs::create_dir_all(&ws.dir).unwrap();

    let mut args = std::collections::BTreeMap::new();
    args.insert(
        "command".to_string(),
        serde_json::Value::String(format!(
            "PATH=\"$HOME/.local/bin:/opt/homebrew/bin:$PATH\" NN_BROWSER_BACKEND=ego-browser NN_BROWSER_EGO_PROFILES='{{\"iso-search\":\"nn-browser\"}}' \"{nn_bin}\" doctor --profile-id iso-search"
        )),
    );
    let call = ha_types::ToolCall {
        call_id: format!("c-{}", Uuid::new_v4().simple()),
        name: "exec_command".to_string(),
        arguments: args,
    };
    let sandbox = ha_types::SandboxConfig::default();
    let ctx = ha_operators::tool_ops::ToolContext {
        task_id: "nn-browser-doctor-bb",
        agent_key: Some("proj:implicit"),
        workspace_root: &ws.dir,
        logs_root: None,
        sandbox: &sandbox,
        is_runtime_data_root: false,
        android_storage_policy: None,
    };

    let res = ha_operators::tool_ops::run_tool_operator_with_cancel(&ctx, &call, None, None).await;
    assert!(
        res.ok,
        "nn-browser doctor --profile-id iso-search must succeed under HumanAgent sandbox: {}",
        res.output
    );
    assert!(
        res.output.contains("\"ok\":true"),
        "expected isolated ego profile check ok=true, got: {}",
        res.output
    );
}
