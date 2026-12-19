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
        for expected in ["web-search", "nn-browser", "ego-browser"] {
            assert!(
                routed.contains(&expected),
                "role=({role:?}, {sub:?}) missing routed skill `{expected}`: {routed:?}"
            );
        }
    }
}

#[test]
fn static_system_prompt_injects_local_browser_env_for_search_roles_only() {
    let scan = RawWorkspaceInstructionsScan {
        tracked_stamps: vec![],
        global_agents: None,
        project_agents: None,
        all_skills: vec![
            SkillSummaryItem {
                name: "web-search".into(),
                scope: "humanagent".into(),
                description: "local browser web search".into(),
                path: "/tmp/web-search/SKILL.md".into(),
                tokens: 8,
            },
            SkillSummaryItem {
                name: "nn-browser".into(),
                scope: "global".into(),
                description: "pure viewport browser".into(),
                path: "/tmp/nn-browser/SKILL.md".into(),
                tokens: 8,
            },
            SkillSummaryItem {
                name: "ego-browser".into(),
                scope: "global".into(),
                description: "ego browser".into(),
                path: "/tmp/ego-browser/SKILL.md".into(),
                tokens: 8,
            },
        ],
        local_browser_caps: LocalBrowserCapabilities {
            nn_browser_bin: Some("/Users/demo/.local/bin/nn-browser".into()),
            ego_browser_bin: Some("/Users/demo/.local/bin/ego-browser".into()),
            system_chrome_bin: Some("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into()),
            nn_browser_ego_profile_alias: Some("iso-search".into()),
        },
    };

    for role_id in ["ceo", "explicit", "implicit", "patrol", "worker"] {
        let prompt = assemble_static_system_prompt_from_scan(
            role_id,
            "Role Header",
            &scan,
            Some(&["web-search", "nn-browser", "ego-browser"]),
        )
        .unwrap();
        assert!(
            prompt.contains("## Local Browser & Web Search Environment"),
            "search-capable role `{role_id}` must receive local browser environment"
        );
        assert!(prompt.contains("nn_browser_over_ego"));
        assert!(prompt.contains("/Users/demo/.local/bin/nn-browser"));
        assert!(prompt.contains("iso-search"));
    }

    for role_id in ["memory", "auditor", "reviewer"] {
        let prompt = assemble_static_system_prompt_from_scan(
            role_id,
            "Role Header",
            &scan,
            Some(&["internal-tools"]),
        )
        .unwrap();
        assert!(
            !prompt.contains("## Local Browser & Web Search Environment"),
            "isolated audit/memory role `{role_id}` should not inject local browser environment"
        );
    }

    let resolved = resolve_local_browser_strategy(&scan.local_browser_caps).unwrap();
    assert_eq!(resolved.strategy, LocalWebSearchStrategy::NnBrowserOverEgo);
    assert_eq!(resolved.strategy_id, "nn_browser_over_ego");
    assert!(resolved.rendered_section.contains("iso-search"));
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
    };

    let res = ha_operators::tool_ops::run_tool_operator(&ctx, &call).await;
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
