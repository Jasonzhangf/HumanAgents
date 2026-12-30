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
        PathBuf::from(ha_types::test_tmp_root())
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

    // New user requirements create parallel root tasks on the same unique main session,
    // each with its own interactive_mode and session-unique goal tag.
    let normal2 = rt
        .create_task(input(None, "normal 2"), true, ha_runtime::CreateTrustLevel::Internal)
        .unwrap();
    assert_ne!(normal2.snapshot.task_id, normal1.snapshot.task_id);
    assert_eq!(normal2.snapshot.interactive_mode, None);
    assert_eq!(normal2.snapshot.session_id.as_deref(), Some("main"));
    assert_ne!(normal2.snapshot.task_id, tm1.snapshot.task_id);

    let tm2 = rt
        .create_task(
            input(Some(InteractiveMode::TechMaster), "tm 2"),
            true,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap();
    assert_ne!(tm2.snapshot.task_id, tm1.snapshot.task_id);
    assert_eq!(tm2.snapshot.interactive_mode, Some(InteractiveMode::TechMaster));
    assert_eq!(tm2.snapshot.session_id.as_deref(), Some("main"));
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
        .complete_rehearsal(ha_runtime::plugin_host::CompleteRehearsalInput {
            plugin_id: "prompt-bundle-a",
            version: "1.0.0",
            e2e_task_id: "task-reh-a",
            e2e_task_passed: true,
            error_count: 0,
            latency_p95_ms: 5,
            summary: "ok",
        })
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

fn test_pool_entry(id: &str, model: &str) -> ha_config::ProviderPoolEntry {
    ha_config::ProviderPoolEntry {
        id: id.into(),
        kind: "http".into(),
        label: Some(id.to_uppercase()),
        enabled: true,
        protocol: Some("responses".into()),
        base_url: Some("http://127.0.0.1:4444".into()),
        api_key: Some("test-key".into()),
        profile: None,
        model: Some(model.into()),
        models: vec![model.into(), format!("{model}-alt")],
        headers: std::collections::BTreeMap::new(),
        effort: None,
        prompt_mode: None,
        custom_system_prompt: None,
        timeout_ms: None,
        first_response_timeout_ms: 60_000,
        max_tokens: 32_768,
        send_prompt_cache_key: None,
        prompt_cache_retention: None,
        anthropic_cache_ttl: None,
    }
}

#[tokio::test]
async fn tech_master_swarm_spawn_dispatches_workers_and_inherits_own_model() {
    let guard = TempDirGuard::new("ha-tm-dispatch-inherit");
    let repo_dir = guard.0.join("self-repo");
    std::fs::create_dir_all(&repo_dir).unwrap();

    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(guard.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = std::sync::Arc::new(ha_runtime::KernelRuntime::new(cfg, true));
    let ws = rt.create_workspace_with_machine("SelfRepo", &repo_dir.display().to_string(), None, None);
    let pid = ws.projects[0].id.clone();
    rt.set_self_source_repo_path(Some(&repo_dir.display().to_string()))
        .unwrap();
    let tm_key = format!("{pid}:tech_master");
    rt.update_project_with_automation(
        &pid,
        ha_runtime::ProjectAutomationPatch {
            high_concurrency: Some(true),
            max_concurrency: Some(24),
            ..Default::default()
        },
    )
    .unwrap();

    for (id, model) in [
        ("provider-tm", "model-tm"),
        ("provider-wk", "model-wk"),
        ("provider-custom", "model-custom"),
    ] {
        rt.upsert_provider_pool_entry(test_pool_entry(id, model)).unwrap();
    }
    let mut roles = std::collections::BTreeMap::new();
    roles.insert(
        "tech_master".into(),
        ha_config::SubagentDefaultConfig {
            provider: Some("provider-tm".into()),
            model: Some("model-tm".into()),
            ..Default::default()
        },
    );
    roles.insert(
        "worker".into(),
        ha_config::SubagentDefaultConfig {
            provider: Some("provider-wk".into()),
            model: Some("model-wk".into()),
            ..Default::default()
        },
    );
    rt.update_provider_defaults(
        Some("provider-wk".into()),
        Some("model-wk".into()),
        None,
        None,
        roles,
    )
    .unwrap();

    // Case A: direct <self_project>:tech_master spawning worker & lead inherits provider-tm/model-tm.
    let tm_task = rt
        .create_task(
            TaskCreateInput {
                title: "TM direct root".into(),
                directive: "Coordinate workers".into(),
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
    for (idx, role_val) in ["worker", "lead"].iter().enumerate() {
        let call = ha_types::ToolCall {
            call_id: format!("tm-a-{idx}"),
            name: "swarm.spawn".into(),
            arguments: [
                ("title".into(), serde_json::json!(format!("TM child {role_val}"))),
                ("directive".into(), serde_json::json!("Run focused slice")),
                ("role".into(), serde_json::json!(role_val)),
                ("autoDispatch".into(), serde_json::json!(false)),
            ]
            .into_iter()
            .collect(),
        };
        let res = rt
            .handle_kernel_tool(&tm_task.snapshot.task_id, &tm_task.snapshot, &tm_key, &call, &[])
            .await
            .expect("swarm.spawn must succeed");
        assert!(res.ok, "role={role_val} failed: {}", res.output);
        let body: serde_json::Value = serde_json::from_str(&res.output).unwrap();
        let child_tid = body["snapshot"]["taskId"].as_str().unwrap();
        let child = rt.get_task(child_tid).unwrap();
        assert_eq!(child.snapshot.subagent_role, Some(SubagentRole::Worker));
        assert_eq!(child.snapshot.provider_id, None);
        assert_eq!(child.snapshot.model_override, None);
    }

    // A fresh user root task on the same unique session is a parallel tagged root task and must
    // never reuse a spawned worker child.
    let followup_root = rt
        .create_task(
            TaskCreateInput {
                title: "TM follow-up".into(),
                directive: "Continue root session".into(),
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
    assert_ne!(followup_root.snapshot.task_id, tm_task.snapshot.task_id);
    assert_eq!(followup_root.snapshot.subagent_role, None);
    assert_eq!(followup_root.snapshot.session_id.as_deref(), Some("main"));
    let tm_canonical = ha_types::parse_canonical_agent_key(&tm_key).unwrap();
    assert!(ha_operators::subjects::s6_escalation_intake::intake_op::can_steer(
        &tm_canonical,
        &tm_task.snapshot
    ));
    let spawned_worker_snap = rt
        .list_tasks_for_agent(Some(&tm_key))
        .into_iter()
        .find(|t| t.snapshot.subagent_role == Some(SubagentRole::Worker))
        .expect("spawned worker under tech_master")
        .snapshot;
    assert!(!ha_operators::subjects::s6_escalation_intake::intake_op::can_steer(
        &tm_canonical,
        &spawned_worker_snap
    ));

    // Case B: TechMaster with explicit task override propagates custom model to single + shard workers.
    let tm_custom = rt
        .create_task(
            TaskCreateInput {
                title: "TM custom model".into(),
                directive: "Use custom".into(),
                project_id: Some(pid.clone()),
                agent_key: Some(tm_key.clone()),
                initial_owner: Some(tm_key.clone()),
                creator_id: Some("user".into()),
                session_id: Some("sess-tm-custom".into()),
                provider_id: Some("provider-custom".into()),
                model_override: Some("model-custom".into()),
                ..Default::default()
            },
            true,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap();
    let shard_call = ha_types::ToolCall {
        call_id: "tm-b-shards".into(),
        name: "swarm.spawn".into(),
        arguments: [
            ("title".into(), serde_json::json!("Sharded TM work")),
            ("role".into(), serde_json::json!("worker")),
            ("autoDispatch".into(), serde_json::json!(false)),
            (
                "shards".into(),
                serde_json::json!([
                    { "title": "Slice 1", "directive": "Work 1" },
                    { "title": "Slice 2", "directive": "Work 2" }
                ]),
            ),
        ]
        .into_iter()
        .collect(),
    };
    let shard_res = rt
        .handle_kernel_tool(
            &tm_custom.snapshot.task_id,
            &tm_custom.snapshot,
            &tm_key,
            &shard_call,
            &[],
        )
        .await
        .expect("sharded swarm.spawn must succeed");
    assert!(shard_res.ok, "sharded spawn failed: {}", shard_res.output);
    let shard_body: serde_json::Value = serde_json::from_str(&shard_res.output).unwrap();
    let tasks = shard_body["tasks"].as_array().expect("tasks array");
    assert_eq!(tasks.len(), 2);
    for t in tasks {
        let tid = t["snapshot"]["taskId"].as_str().unwrap();
        let child = rt.get_task(tid).unwrap();
        assert_eq!(child.snapshot.provider_id, None);
        assert_eq!(child.snapshot.model_override, None);
    }

    // Case C: <project>:explicit in InteractiveMode::TechMaster inherits tech_master routing.
    let exp_key = format!("{pid}:explicit");
    let exp_tm = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit TM mode".into(),
                directive: "Delegate".into(),
                project_id: Some(pid.clone()),
                agent_key: Some(exp_key.clone()),
                initial_owner: Some(exp_key.clone()),
                creator_id: Some("user".into()),
                interactive_mode: Some(InteractiveMode::TechMaster),
                ..Default::default()
            },
            true,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap();
    let exp_call = ha_types::ToolCall {
        call_id: "tm-c-exp".into(),
        name: "swarm.spawn".into(),
        arguments: [
            ("title".into(), serde_json::json!("Exp TM worker")),
            ("directive".into(), serde_json::json!("Run")),
            ("role".into(), serde_json::json!("worker")),
            ("autoDispatch".into(), serde_json::json!(false)),
        ]
        .into_iter()
        .collect(),
    };
    let exp_res = rt
        .handle_kernel_tool(&exp_tm.snapshot.task_id, &exp_tm.snapshot, &exp_key, &exp_call, &[])
        .await
        .expect("explicit TM mode spawn must succeed");
    assert!(exp_res.ok, "exp TM spawn failed: {}", exp_res.output);
    let exp_body: serde_json::Value = serde_json::from_str(&exp_res.output).unwrap();
    let exp_child = rt.get_task(exp_body["snapshot"]["taskId"].as_str().unwrap()).unwrap();
    assert_eq!(exp_child.snapshot.provider_id, None);
    assert_eq!(exp_child.snapshot.model_override, None);

    // Case D: explicit providerId/modelOverride passed in swarm.spawn is preserved.
    let override_call = ha_types::ToolCall {
        call_id: "tm-d-override".into(),
        name: "swarm.spawn".into(),
        arguments: [
            ("title".into(), serde_json::json!("Explicit model child")),
            ("directive".into(), serde_json::json!("Run")),
            ("role".into(), serde_json::json!("worker")),
            ("providerId".into(), serde_json::json!("provider-wk")),
            ("modelOverride".into(), serde_json::json!("model-wk")),
            ("autoDispatch".into(), serde_json::json!(false)),
        ]
        .into_iter()
        .collect(),
    };
    let ov_res = rt
        .handle_kernel_tool(&tm_task.snapshot.task_id, &tm_task.snapshot, &tm_key, &override_call, &[])
        .await
        .expect("override spawn must succeed");
    assert!(ov_res.ok, "override spawn failed: {}", ov_res.output);
    let ov_body: serde_json::Value = serde_json::from_str(&ov_res.output).unwrap();
    let ov_child = rt.get_task(ov_body["snapshot"]["taskId"].as_str().unwrap()).unwrap();
    // Explicit modelOverride prevents TechMaster inheritance from overwriting the child's model
    // (`PROVIDER_SOURCE_TABLE` keeps provider_id=None when role already has a configured default).
    assert_eq!(ov_child.snapshot.provider_id, None);
    assert_eq!(ov_child.snapshot.model_override.as_deref(), Some("model-wk"));
}

#[tokio::test]
async fn list_sessions_scope_keeps_active_self_source_tech_master_and_hides_retired() {
    let guard = TempDirGuard::new("ha-tm-list-sessions");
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
    rt.set_self_source_repo_path(Some(&repo_a.display().to_string()))
        .unwrap();

    let tm_a = format!("{pid_a}:tech_master");
    let tm_b = format!("{pid_b}:tech_master");
    rt.select_chat_session(&tm_a, "main")
        .expect("ensure self-source tech_master main session");
    rt.select_chat_session(&tm_b, "main")
        .expect("ensure non-self-source tech_master main session");

    let all = rt.list_sessions_json_for_scope(None, None, true, Some(30));
    let by_agent = all["byAgent"].as_object().expect("byAgent map");
    assert!(
        by_agent.contains_key(&tm_a),
        "active self-source {tm_a} must be returned by bulk session query: {all}"
    );
    let a_sessions = by_agent[&tm_a].as_array().expect("tm_a sessions array");
    assert!(
        a_sessions
            .iter()
            .any(|s| s["sessionId"].as_str() == Some("main")),
        "bulk query must contain TechMaster unique main session: {a_sessions:?}"
    );
    assert!(
        !by_agent.contains_key(&tm_b),
        "retired non-self-source {tm_b} must remain hidden: {all}"
    );

    let scoped_a = rt.list_sessions_json_for_scope(None, Some(&pid_a), true, Some(30));
    assert!(
        scoped_a["byAgent"].as_object().unwrap().contains_key(&tm_a),
        "project-scoped query for self-source project must include {tm_a}"
    );
}

#[tokio::test]
async fn unconfigured_self_source_falls_back_to_humanagent_checkout_and_explicit_overrides() {
    let guard = TempDirGuard::new("ha-tm-checkout-fallback");
    let fake_ha = guard.0.join("humanagent-checkout");
    let other_repo = guard.0.join("other-repo");
    for rel in ["crates/ha-runtime", "crates/ha-server", "crates/ha-ui"] {
        std::fs::create_dir_all(fake_ha.join(rel)).unwrap();
        std::fs::write(fake_ha.join(rel).join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
    }
    std::fs::create_dir_all(&other_repo).unwrap();

    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(guard.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = std::sync::Arc::new(ha_runtime::KernelRuntime::new(cfg, true));
    let ws_other = rt.create_workspace_with_machine("Other", &other_repo.display().to_string(), None, None);
    let ws_ha = rt.create_workspace_with_machine("HumanAgent", &fake_ha.display().to_string(), None, None);
    let pid_other = ws_other.projects[0].id.clone();
    let pid_ha = ws_ha.projects[0].id.clone();

    // Without explicit selfSourceRepoPath, checkout fallback must detect the HumanAgent repo
    // even when the binary was built from a different worktree path.
    assert_eq!(rt.self_source_project_id().as_deref(), Some(pid_ha.as_str()));
    assert_eq!(
        rt.self_source_tech_master_agent_key().as_deref(),
        Some(format!("{pid_ha}:tech_master").as_str())
    );
    let reg = rt.list_workspaces();
    let p_ha = reg.workspaces.iter().flat_map(|w| &w.projects).find(|p| p.id == pid_ha).unwrap();
    let p_other = reg.workspaces.iter().flat_map(|w| &w.projects).find(|p| p.id == pid_other).unwrap();
    assert!(p_ha.is_self_source);
    assert!(!p_other.is_self_source);
    assert!(p_ha.agents.iter().any(|a| a.key == format!("{pid_ha}:tech_master")));

    // Explicit selfSourceRepoPath must stay Fail-Closed and override checkout fallback.
    rt.set_self_source_repo_path(Some(&other_repo.display().to_string()))
        .unwrap();
    assert_eq!(rt.self_source_project_id().as_deref(), Some(pid_other.as_str()));
    let reg2 = rt.list_workspaces();
    let p_ha2 = reg2.workspaces.iter().flat_map(|w| &w.projects).find(|p| p.id == pid_ha).unwrap();
    let p_other2 = reg2.workspaces.iter().flat_map(|w| &w.projects).find(|p| p.id == pid_other).unwrap();
    assert!(!p_ha2.is_self_source);
    assert!(p_other2.is_self_source);
}

#[tokio::test]
async fn shared_session_explicit_tech_master_mode_gates_upgrade_authority_by_self_source() {
    let guard = TempDirGuard::new("ha-tm-shared-upgrade-auth");
    let self_repo = guard.0.join("self-repo");
    let other_repo = guard.0.join("ntework-repo");
    std::fs::create_dir_all(&self_repo).unwrap();
    std::fs::create_dir_all(&other_repo).unwrap();

    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(guard.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = std::sync::Arc::new(ha_runtime::KernelRuntime::new(cfg, true));
    let ws_self = rt.create_workspace_with_machine("SelfRepo", &self_repo.display().to_string(), None, None);
    let ws_other = rt.create_workspace_with_machine("ntework", &other_repo.display().to_string(), None, None);
    let pid_self = ws_self.projects[0].id.clone();
    let pid_other = ws_other.projects[0].id.clone();
    rt.set_self_source_repo_path(Some(&self_repo.display().to_string()))
        .unwrap();

    let (req, _) = rt
        .upgrade_inbox
        .submit_request(
            "ha-ui",
            "low_risk_plugin",
            "ui polish",
            "self:explicit",
            &["ev-1".to_string()],
            None,
        )
        .expect("submit upgrade request");

    let mk_task = |pid: &str, mode: Option<InteractiveMode>| {
        let ak = format!("{pid}:explicit");
        rt.create_task(
            TaskCreateInput {
                title: "Shared session task".into(),
                directive: "Triage upgrade".into(),
                project_id: Some(pid.into()),
                agent_key: Some(ak.clone()),
                initial_owner: Some(ak),
                creator_id: Some("user".into()),
                interactive_mode: mode,
                ..Default::default()
            },
            false,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap()
    };
    let triage_call = ha_types::ToolCall {
        call_id: "upg-triage-1".into(),
        name: "upgrade.triage".into(),
        arguments: [
            ("requestId".into(), serde_json::json!(req.request_id)),
            ("triageSummary".into(), serde_json::json!("checked")),
        ]
        .into_iter()
        .collect(),
    };

    // 1. Self-source :explicit in TechMaster mode PASSES upgrade.triage.
    let self_tm = mk_task(&pid_self, Some(InteractiveMode::TechMaster));
    let self_ak = format!("{pid_self}:explicit");
    let ok_res = rt
        .handle_kernel_tool(&self_tm.snapshot.task_id, &self_tm.snapshot, &self_ak, &triage_call, &[])
        .await
        .expect("self-source explicit TM triage");
    assert!(ok_res.ok, "expected self-source explicit TM mode allowed: {}", ok_res.output);

    // 2. Self-source :explicit in normal mode is Fail-Closed DENIED.
    let self_normal = mk_task(&pid_self, None);
    let deny_normal = rt
        .handle_kernel_tool(&self_normal.snapshot.task_id, &self_normal.snapshot, &self_ak, &triage_call, &[])
        .await
        .expect("self-source explicit normal triage call");
    assert!(!deny_normal.ok && deny_normal.output.contains("UPGRADE_AUTHORITY_DENIED"), "{}", deny_normal.output);

    // 3. Non-self-source workspace (ntework) :explicit in TechMaster mode is Fail-Closed DENIED.
    let other_tm = mk_task(&pid_other, Some(InteractiveMode::TechMaster));
    let other_ak = format!("{pid_other}:explicit");
    let deny_other = rt
        .handle_kernel_tool(&other_tm.snapshot.task_id, &other_tm.snapshot, &other_ak, &triage_call, &[])
        .await
        .expect("non-self-source explicit TM triage call");
    assert!(!deny_other.ok && deny_other.output.contains("UPGRADE_AUTHORITY_DENIED"), "{}", deny_other.output);
}
