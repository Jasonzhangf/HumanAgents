use ha_operators::fsm::resolve_agent_session_task_scope;
use ha_operators::runtime_policy_tables::{
    build_ego_handlers_js, build_human_input_handlers_js, canonical_global_project_name,
    default_agent_nodes_for_project, default_chat_session_title,
    is_placeholder_chat_session_title, legacy_global_migration_role_suffixes,
    reconcile_default_agents, resolve_agent_task_scoped_project, resolve_provider_discovery_kind,
    swarm_member_role_tag, ProviderDiscoveryKind,
};
use ha_types::{AgentNode, ConsoleAgentRole, SubagentRole};

#[test]
fn batch10_workspace_default_agents_and_reconcile_are_table_derived() {
    let project_agents = default_agent_nodes_for_project("proj-1", false);
    let project_roles: Vec<&str> = project_agents.iter().map(|a| a.role.as_str()).collect();
    assert_eq!(project_roles, vec!["explicit", "implicit", "auditor", "tech_master"]);
    assert!(project_agents.iter().any(|a| a.name == "交互 Agent"));
    assert!(project_agents.iter().any(|a| a.name == "后台编排"));

    let global_agents = default_agent_nodes_for_project("global", true);
    let global_roles: Vec<&str> = global_agents.iter().map(|a| a.role.as_str()).collect();
    assert_eq!(global_roles, vec!["ceo", "implicit", "auditor", "tech_master", "patrol", "memory"]);

    let mut agents = vec![
        AgentNode {
            key: "proj-1:explicit".into(),
            role: "explicit".into(),
            name: "显式 Agent".into(),
            live: true,
            runtime_status: None,
            live_task_count: 0,
            report_channel: "工作区主会话".into(),
        },
        AgentNode {
            key: "global:memory".into(),
            role: "memory".into(),
            name: "记忆 Agent".into(),
            live: true,
            runtime_status: None,
            live_task_count: 0,
            report_channel: "全局串行记忆队列".into(),
        },
    ];
    assert!(reconcile_default_agents(&mut agents, "proj-1", false));
    assert_eq!(agents.iter().find(|a| a.role == "explicit").unwrap().name, "交互 Agent");
    assert!(!agents.iter().any(|a| a.role == "memory" || a.role == "patrol"));
    assert!(agents.iter().any(|a| a.role == "auditor"));
    assert!(agents.iter().any(|a| a.role == "tech_master"));
    assert!(!agents.iter().any(|a| a.role == "implicit"));

    let mut global_agents = vec![AgentNode {
        key: "global:auditor".into(),
        role: "auditor".into(),
        name: "Auditor".into(),
        live: true,
        runtime_status: None,
        live_task_count: 0,
        report_channel: "独立审计会话".into(),
    }];
    assert!(reconcile_default_agents(&mut global_agents, "global", true));
    assert_eq!(global_agents.iter().find(|a| a.role == "auditor").unwrap().name, "深度审计 Auditor");
    assert!(global_agents.iter().any(|a| a.role == "implicit"));
    assert!(global_agents.iter().any(|a| a.role == "patrol"));
    assert!(global_agents.iter().any(|a| a.role == "memory"));

    assert_eq!(canonical_global_project_name("全局 MVP 总控"), Some(ha_types::DEFAULT_GLOBAL_PROJECT_NAME));
    assert_eq!(canonical_global_project_name(ha_types::DEFAULT_GLOBAL_PROJECT_NAME), None);
    assert!(legacy_global_migration_role_suffixes().contains(&"ceo"));
    assert!(legacy_global_migration_role_suffixes().contains(&"patrol"));
}

#[test]
fn batch10_chat_titles_swarm_tags_and_browser_scripts_are_table_derived() {
    assert_eq!(default_chat_session_title(true, false), "主会话");
    assert_eq!(default_chat_session_title(false, true), "子会话");
    assert_eq!(default_chat_session_title(false, false), "新会话");
    assert!(is_placeholder_chat_session_title(" 主会话 "));
    assert!(!is_placeholder_chat_session_title("修复表驱动缺口"));

    assert_eq!(swarm_member_role_tag(Some(SubagentRole::Worker)), "worker");
    assert_eq!(swarm_member_role_tag(Some(SubagentRole::Reviewer)), "reviewer");
    assert_eq!(swarm_member_role_tag(Some(SubagentRole::Auditor)), "auditor");
    assert_eq!(swarm_member_role_tag(Some(SubagentRole::TechMaster)), "tech_master");
    assert_eq!(swarm_member_role_tag(None), "lead");

    let op_handlers = build_ego_handlers_js();
    for op in ["close", "open", "navigate", "snapshot", "click", "fill", "extract", "screenshot", "wait"] {
        assert!(op_handlers.contains(&format!("\"{op}\":")), "missing op handler {op}");
    }
    assert!(!op_handlers.contains("if (op ==="));
    let input_handlers = build_human_input_handlers_js();
    for kind in ["click", "move", "wheel", "insert_text", "key", "navigate", "back", "forward", "reload"] {
        assert!(input_handlers.contains(&format!("\"{kind}\":")), "missing input handler {kind}");
    }
    assert!(!input_handlers.contains("if (ev.kind ==="));

    let _ = ConsoleAgentRole::Ceo;
}

#[test]
fn batch10_scope_and_provider_kind_classification_are_table_derived() {
    let ceo_mode = resolve_agent_session_task_scope("global:ceo");
    assert_eq!(
        resolve_agent_task_scoped_project("global:ceo", ceo_mode).as_deref(),
        Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID)
    );
    let memory_mode = resolve_agent_session_task_scope("global:memory");
    assert_eq!(resolve_agent_task_scoped_project("global:memory", memory_mode), None);
    let hub_mode = resolve_agent_session_task_scope("proj-1:explicit");
    assert_eq!(
        resolve_agent_task_scoped_project("proj-1:explicit", hub_mode).as_deref(),
        Some("proj-1")
    );
    let implicit_mode = resolve_agent_session_task_scope("proj-1:implicit");
    assert_eq!(
        resolve_agent_task_scoped_project("proj-1:implicit", implicit_mode).as_deref(),
        Some("proj-1")
    );

    assert_eq!(resolve_provider_discovery_kind("codex-oauth"), ProviderDiscoveryKind::CodexOAuth);
    assert_eq!(resolve_provider_discovery_kind(" CODEX "), ProviderDiscoveryKind::CodexOAuth);
    assert_eq!(resolve_provider_discovery_kind("agy"), ProviderDiscoveryKind::Agy);
    assert_eq!(resolve_provider_discovery_kind("pi"), ProviderDiscoveryKind::Pi);
    assert_eq!(resolve_provider_discovery_kind("http"), ProviderDiscoveryKind::Http);
    assert_eq!(resolve_provider_discovery_kind("anything-else"), ProviderDiscoveryKind::Http);
}
