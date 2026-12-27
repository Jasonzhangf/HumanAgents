use ha_config::{prompt_profile, routed_skills_for_agent};
use ha_operators::fsm::approval_policy_op::{resolve_role_profile_id, RoleProfileId};
use ha_operators::fsm::turn_tool_policy_op::{resolve_tool_surface, resolve_turn_tool_policy};
use ha_operators::fsm::TurnToolPolicyInput;
use ha_operators::provider_routing_op::role_routing_key_for_task;
use ha_operators::runtime_policy_tables::{
    default_agent_nodes_for_project, default_agent_nodes_for_project_scoped,
    is_retired_standalone_agent_role, reconcile_default_agents_scoped,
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
fn exclusive_self_source_project_seeds_and_reconciles_tech_master() {
    assert!(is_retired_standalone_agent_role("tech_master"));
    for (project, is_global) in [("global", true), ("p1", false)] {
        let nodes = default_agent_nodes_for_project(project, is_global);
        assert!(
            nodes.iter().all(|a| a.role != "tech_master"),
            "standalone tech_master must not be seeded for non-self-source {project}"
        );
    }

    // Global never gets tech_master even if is_self_source=true.
    let global_nodes = default_agent_nodes_for_project_scoped("global", true, true);
    assert!(global_nodes.iter().all(|a| a.role != "tech_master"));

    // Only the self-source non-global project gets both explicit and tech_master.
    let self_nodes = default_agent_nodes_for_project_scoped("ha-self", false, true);
    assert!(self_nodes.iter().any(|a| a.key == "ha-self:explicit"));
    let tm = self_nodes
        .iter()
        .find(|a| a.key == "ha-self:tech_master")
        .expect("self-source project must seed tech_master");
    assert_eq!(tm.role, "tech_master");
    assert_eq!(tm.name, "TechMaster · 升级官");

    // Reconciling strips tech_master from non-source and global, ensures on self-source.
    let mut non_source = self_nodes.clone();
    assert!(reconcile_default_agents_scoped(&mut non_source, "other", false, false));
    assert!(non_source.iter().all(|a| a.role != "tech_master"));

    let mut global_existing = vec![tm.clone()];
    assert!(reconcile_default_agents_scoped(&mut global_existing, "global", true, true));
    assert!(global_existing.iter().all(|a| a.role != "tech_master"));

    let mut self_existing = default_agent_nodes_for_project_scoped("ha-self", false, false);
    assert!(reconcile_default_agents_scoped(&mut self_existing, "ha-self", false, true));
    assert!(self_existing.iter().any(|a| a.key == "ha-self:tech_master"));
}

#[tokio::test]
async fn runtime_self_source_binding_and_upgrade_authority_are_fail_closed() {
    let guard = TempDirGuard::new("ha-tm-self-source");
    let repo_a = guard.0.join("repo-a");
    let repo_b = guard.0.join("repo-b");
    std::fs::create_dir_all(&repo_a).unwrap();
    std::fs::create_dir_all(&repo_b).unwrap();

    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(guard.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = std::sync::Arc::new(ha_runtime::KernelRuntime::new(cfg, true));
    let ws_a = rt.create_workspace_with_machine("RepoA", &repo_a.display().to_string(), None, None);
    let ws_b = rt.create_workspace_with_machine("RepoB", &repo_b.display().to_string(), None, None);
    let pid_a = ws_a.projects[0].id.clone();
    let pid_b = ws_b.projects[0].id.clone();

    // Initially neither temp repo matches compiled self-source root.
    assert_eq!(rt.self_source_project_id(), None);
    assert_eq!(rt.self_source_tech_master_agent_key(), None);

    // Point self-source to repo_a: only pid_a gets isSelfSource=true and tech_master.
    rt.set_self_source_repo_path(Some(&repo_a.display().to_string()))
        .unwrap();
    assert_eq!(rt.self_source_project_id().as_deref(), Some(pid_a.as_str()));
    assert_eq!(
        rt.self_source_tech_master_agent_key().as_deref(),
        Some(format!("{pid_a}:tech_master").as_str())
    );
    let reg = rt.list_workspaces();
    let pa = reg.workspaces.iter().flat_map(|w| &w.projects).find(|p| p.id == pid_a).unwrap();
    let pb = reg.workspaces.iter().flat_map(|w| &w.projects).find(|p| p.id == pid_b).unwrap();
    assert!(pa.is_self_source);
    assert!(!pb.is_self_source);
    assert!(pa.agents.iter().any(|a| a.key == format!("{pid_a}:tech_master")));
    assert!(pb.agents.iter().all(|a| a.role != "tech_master"));

    // Verify op_contract_table excludes CEO and SUB_TECH_MASTER from mutating plugin.* tools.
    for tool in ["plugin.stage", "plugin.rehearse", "plugin.promote", "plugin.rollback"] {
        let row = ha_config::lookup_op_contract(tool).expect("plugin tool contract");
        assert!(row.roles.contains(ha_config::RoleSurfaceMask::TECH_MASTER));
        assert!(!row.roles.contains(ha_config::RoleSurfaceMask::CEO));
        assert!(!row.roles.contains(ha_config::RoleSurfaceMask::SUB_TECH_MASTER));
    }
    let inspect = ha_config::lookup_op_contract("plugin.inspect").unwrap();
    assert!(inspect.roles.contains(ha_config::RoleSurfaceMask::CEO));
    assert!(inspect.roles.contains(ha_config::RoleSurfaceMask::TECH_MASTER));

    // Verify runtime dispatch rejects global:ceo and explicit callers with UPGRADE_AUTHORITY_DENIED.
    let task_ceo = rt
        .create_task(
            TaskCreateInput {
                title: "CEO write ban check".into(),
                directive: "Check".into(),
                project_id: Some("global".into()),
                agent_key: Some("global:ceo".into()),
                initial_owner: Some("global:ceo".into()),
                creator_id: Some("user".into()),
                ..Default::default()
            },
            true,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap();
    let call = ha_types::ToolCall {
        call_id: "c1".into(),
        name: "plugin.rollback".into(),
        arguments: [("pluginId".into(), serde_json::json!("demo"))].into_iter().collect(),
    };
    let denied = rt
        .handle_kernel_tool(&task_ceo.snapshot.task_id, &task_ceo.snapshot, "global:ceo", &call, &[])
        .await
        .expect("plugin.rollback must resolve");
    assert!(!denied.ok);
    assert!(
        denied.output.contains("UPGRADE_AUTHORITY_DENIED"),
        "expected UPGRADE_AUTHORITY_DENIED, got: {}",
        denied.output
    );

    // Switch self-source to repo_b: pid_a loses tech_master, pid_b gains it.
    rt.set_self_source_repo_path(Some(&repo_b.display().to_string()))
        .unwrap();
    assert_eq!(rt.self_source_project_id().as_deref(), Some(pid_b.as_str()));
    let reg2 = rt.list_workspaces();
    let pa2 = reg2.workspaces.iter().flat_map(|w| &w.projects).find(|p| p.id == pid_a).unwrap();
    let pb2 = reg2.workspaces.iter().flat_map(|w| &w.projects).find(|p| p.id == pid_b).unwrap();
    assert!(!pa2.is_self_source);
    assert!(pb2.is_self_source);
    assert!(pa2.agents.iter().all(|a| a.role != "tech_master"));
    assert!(pb2.agents.iter().any(|a| a.key == format!("{pid_b}:tech_master")));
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

#[tokio::test]
async fn plugin_promote_enforces_matching_gate1_request_and_consumes_it() {
    let guard = TempDirGuard::new("ha-tm-gate1-match");
    let repo_dir = guard.0.join("self-repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(guard.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);
    let ws_self = rt.create_workspace_with_machine(
        "Self Repo",
        &repo_dir.display().to_string(),
        None,
        None,
    );
    let pid = ws_self.projects[0].id.clone();
    rt.set_self_source_repo_path(Some(&repo_dir.display().to_string()))
        .unwrap();
    let tm_key = format!("{pid}:tech_master");
    let tm_task = rt
        .create_task(
            TaskCreateInput {
                title: "self-source tm promote".into(),
                directive: "promote".into(),
                project_id: Some(pid.clone()),
                agent_key: Some(tm_key.clone()),
                initial_owner: Some(tm_key.clone()),
                creator_id: Some("user".into()),
                ..Default::default()
            },
            true,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap();

    // Submit and approve a Low-risk Gate 1 request scoped strictly to `prompt-bundle-a`.
    let (req_a, _created) = rt
        .upgrade_inbox
        .submit_request(
            "global:ceo",
            "prompt-bundle-a",
            "polish prompt wording",
            "low-risk prompt bundle update",
            &["task-ev-1".to_string()],
            Some("low_risk_plugin"),
        )
        .unwrap();
    rt.upgrade_inbox
        .approve_request(&req_a.request_id, true, "human")
        .unwrap();

    // 1. Cross-plugin reuse (passing req_a for `other-low-plugin`) must FAIL CLOSED.
    let mismatch_call = ha_types::ToolCall {
        call_id: "c-mismatch".into(),
        name: "plugin.promote".into(),
        arguments: [
            ("pluginId".into(), serde_json::json!("other-low-plugin")),
            ("version".into(), serde_json::json!("1.0.0")),
            ("requestId".into(), serde_json::json!(req_a.request_id)),
        ]
        .into_iter()
        .collect(),
    };
    let mismatch_res = rt
        .handle_kernel_tool(&tm_task.snapshot.task_id, &tm_task.snapshot, &tm_key, &mismatch_call, &[])
        .await
        .expect("plugin.promote must resolve");
    assert!(!mismatch_res.ok);
    assert!(
        mismatch_res.output.contains("UPGRADE_TARGET_MISMATCH"),
        "expected UPGRADE_TARGET_MISMATCH, got: {}",
        mismatch_res.output
    );

    // 2. Unknown requestId must FAIL CLOSED.
    let unknown_call = ha_types::ToolCall {
        call_id: "c-unknown".into(),
        name: "plugin.promote".into(),
        arguments: [
            ("pluginId".into(), serde_json::json!("prompt-bundle-a")),
            ("version".into(), serde_json::json!("1.0.0")),
            ("requestId".into(), serde_json::json!("upg-does-not-exist")),
        ]
        .into_iter()
        .collect(),
    };
    let unknown_res = rt
        .handle_kernel_tool(&tm_task.snapshot.task_id, &tm_task.snapshot, &tm_key, &unknown_call, &[])
        .await
        .expect("plugin.promote must resolve");
    assert!(!unknown_res.ok);
    assert!(
        unknown_res.output.contains("UPGRADE_REQUEST_NOT_FOUND"),
        "expected UPGRADE_REQUEST_NOT_FOUND, got: {}",
        unknown_res.output
    );

    // 3. Stage & rehearse `prompt-bundle-a` 1.0.0 (Low risk declarative bundle), then promote with req_a.
    let manifest = ha_types::PluginManifest {
        plugin_id: "prompt-bundle-a".into(),
        version: "1.0.0".into(),
        kind: ha_types::PluginKind::Prompt,
        risk_tier: ha_types::PluginRiskTier::Low,
        transport: ha_types::PluginTransport::DeclarativeBundle,
        entrypoint: "bundle.json".into(),
        args: vec![],
        capabilities: vec!["prompt.patch".into()],
        rehearsal_smoke_directive: None,
        external_channel_rehearsal_mode: None,
        drain_timeout_ms: 1000,
        health_timeout_ms: 1000,
        protocol_version: 1,
    };
    rt.plugin_host
        .registry
        .stage_plugin_bundle(&manifest, Some(&[("bundle.json", br#"{"ok":true}"#.as_slice())]))
        .unwrap();
    rt.plugin_host
        .begin_rehearsal("prompt-bundle-a", "1.0.0", None)
        .await
        .unwrap();
    let reh = rt
        .plugin_host
        .complete_rehearsal("prompt-bundle-a", "1.0.0", "task-reh-a", true, 0, 5, "ok")
        .await
        .unwrap();
    assert!(reh.passed);

    let ok_call = ha_types::ToolCall {
        call_id: "c-ok".into(),
        name: "plugin.promote".into(),
        arguments: [
            ("pluginId".into(), serde_json::json!("prompt-bundle-a")),
            ("version".into(), serde_json::json!("1.0.0")),
            ("requestId".into(), serde_json::json!(req_a.request_id)),
        ]
        .into_iter()
        .collect(),
    };
    let ok_res = rt
        .handle_kernel_tool(&tm_task.snapshot.task_id, &tm_task.snapshot, &tm_key, &ok_call, &[])
        .await
        .expect("plugin.promote must resolve");
    assert!(ok_res.ok, "expected promotion ok, got: {}", ok_res.output);
    assert!(ok_res.output.contains("\"decision\":\"promoted\""));

    // Inbox record must now be Completed so the same requestId cannot be replayed.
    let updated = rt
        .upgrade_inbox
        .get_request(&req_a.request_id)
        .unwrap()
        .expect("request record exists");
    assert_eq!(updated.status, ha_types::UpgradeInboxStatus::Completed);
}
