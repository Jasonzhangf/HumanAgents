use ha_config::{prompt_profile, routed_skills_for_agent};
use ha_operators::fsm::approval_policy_op::{resolve_role_profile_id, RoleProfileId};
use ha_operators::fsm::turn_tool_policy_op::{resolve_tool_surface, resolve_turn_tool_policy};
use ha_operators::fsm::TurnToolPolicyInput;
use ha_operators::provider_routing_op::role_routing_key_for_task;
use ha_operators::runtime_policy_tables::{
    default_agent_nodes_for_project, is_retired_standalone_agent_role,
};
use ha_operators::task_ops::{task_create_op, TaskCreateInput};
use ha_store::JsonlStore;
use ha_types::{ConsoleAgentRole, InteractiveMode, SubagentRole};
use std::path::PathBuf;

struct TempDirGuard(PathBuf);
impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from("/Volumes/extension/tmp/humanagent")
    } else {
        std::env::temp_dir().join("humanagent")
    };
        let dir = base.join(format!("{prefix}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if self.0.exists() {
            std::fs::remove_dir_all(&self.0).expect("cleanup temp test dir");
        }
    }
}

#[test]
fn tech_master_mode_maps_interactive_agents_to_tech_master_policy_and_prompt() {
    for role in [ConsoleAgentRole::Explicit, ConsoleAgentRole::Ceo] {
        assert_eq!(
            resolve_role_profile_id(role, Some(SubagentRole::TechMaster), false, true),
            RoleProfileId::TechMasterRole,
            "interactive role {role:?} in TechMaster mode must use TechMasterRole policy"
        );
        let profile = prompt_profile(role, Some(SubagentRole::TechMaster));
        assert_eq!(profile.id, "tech_master");
        assert!(routed_skills_for_agent(role, Some(SubagentRole::TechMaster))
            .is_some_and(|skills| skills.contains(&"tech-master-workbench")));
        let (_, mask) = resolve_tool_surface(role, Some(SubagentRole::TechMaster), false, true);
        let policy = resolve_turn_tool_policy(&TurnToolPolicyInput {
            role,
            subagent_role: Some(SubagentRole::TechMaster),
            is_design_agent: false,
            write_scope: &["src".into()],
            is_active_ceo_node: true,
            project_has_inflight_execution: true,
            has_enabled_mcp_servers: false,
        });
        assert!(policy.allowed_names.contains(&"user.reply"), "mask={mask:?}");
        assert!(policy.allowed_names.contains(&"swarm.spawn"));
        assert!(!policy.allowed_names.contains(&"ticket.create"));
        assert!(
            !policy.forbid_high_risk_writes,
            "TechMaster mode must not inherit Interactive busy/high-risk direct-write gate"
        );
    }
    // Implicit + TechMaster remains the leaf TechMaster subagent profile.
    assert_eq!(
        resolve_role_profile_id(ConsoleAgentRole::Implicit, Some(SubagentRole::TechMaster), false, true),
        RoleProfileId::TechMasterSubagent
    );
}

#[test]
fn tech_master_mode_task_stays_root_task_with_policy_lens_and_routing() {
    let guard = TempDirGuard::new("ha-tm-mode");
    let store = JsonlStore::new(&guard.0);
    let created = task_create_op(
        &store,
        TaskCreateInput {
            title: "TM mode task".into(),
            directive: "Solve hard problem".into(),
            project_id: Some("p1".into()),
            agent_key: Some("p1:explicit".into()),
            initial_owner: Some("p1:explicit".into()),
            creator_id: Some("user".into()),
            interactive_mode: Some(InteractiveMode::TechMaster),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(created.subagent_role, None);
    assert_eq!(created.interactive_mode, Some(InteractiveMode::TechMaster));
    assert_eq!(created.policy_subagent_role(), Some(SubagentRole::TechMaster));
    assert_eq!(role_routing_key_for_task(&created), "tech_master");
    let replayed = store.rebuild_task_snapshot(&created.task_id).unwrap();
    assert_eq!(replayed.interactive_mode, Some(InteractiveMode::TechMaster));
    assert_eq!(replayed.policy_subagent_role(), Some(SubagentRole::TechMaster));
    assert!(replayed.parent_task_id.is_none());
}

#[test]
fn retired_tech_master_standalone_agent_is_not_seeded() {
    assert!(is_retired_standalone_agent_role("tech_master"));
    for (project, is_global) in [("global", true), ("p1", false)] {
        let nodes = default_agent_nodes_for_project(project, is_global);
        assert!(
            nodes.iter().all(|a| a.role != "tech_master"),
            "standalone tech_master must not be seeded for {project}"
        );
    }
    assert!(ConsoleAgentRole::is_retired_standalone_agent_key("p1:tech_master"));
    assert!(ConsoleAgentRole::is_retired_standalone_agent_key("global:tech_master"));
    assert!(!ConsoleAgentRole::is_retired_standalone_agent_key("p1:explicit"));
}

#[test]
fn interactive_mode_wire_parser_is_strict() {
    assert_eq!(InteractiveMode::parse_wire(None).unwrap(), None);
    assert_eq!(InteractiveMode::parse_wire(Some("  ")).unwrap(), None);
    assert_eq!(
        InteractiveMode::parse_wire(Some("tech_master")).unwrap(),
        Some(InteractiveMode::TechMaster)
    );
    assert!(InteractiveMode::parse_wire(Some("unknown_mode")).is_err());
}

#[tokio::test]
async fn tech_master_mode_uses_isolated_session_reuse_stream() {
    let guard = TempDirGuard::new("ha-tm-reuse");
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(guard.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);
    let input = |mode: Option<InteractiveMode>, title: &str| TaskCreateInput {
        title: title.into(),
        directive: title.into(),
        project_id: Some("p1".into()),
        agent_key: Some("p1:explicit".into()),
        initial_owner: Some("p1:explicit".into()),
        creator_id: Some("user".into()),
        session_id: Some("chat-1".into()),
        interactive_mode: mode,
        ..Default::default()
    };
    let normal1 = rt
        .create_task(input(None, "normal 1"), true, ha_runtime::CreateTrustLevel::Internal)
        .unwrap();
    let tm1 = rt
        .create_task(
            input(Some(InteractiveMode::TechMaster), "tm 1"),
            true,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap();
    assert_ne!(normal1.snapshot.task_id, tm1.snapshot.task_id);
    assert_eq!(tm1.snapshot.subagent_role, None);
    assert_eq!(tm1.snapshot.interactive_mode, Some(InteractiveMode::TechMaster));

    let normal2 = rt
        .create_task(input(None, "normal 2"), true, ha_runtime::CreateTrustLevel::Internal)
        .unwrap();
    assert_eq!(normal2.snapshot.task_id, normal1.snapshot.task_id);
    assert_eq!(normal2.snapshot.interactive_mode, None);

    let tm2 = rt
        .create_task(
            input(Some(InteractiveMode::TechMaster), "tm 2"),
            true,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap();
    assert_eq!(tm2.snapshot.task_id, tm1.snapshot.task_id);
    assert_eq!(tm2.snapshot.interactive_mode, Some(InteractiveMode::TechMaster));
}
