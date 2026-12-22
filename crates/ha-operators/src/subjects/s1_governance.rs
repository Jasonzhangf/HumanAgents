// @chip:circuit-pure
//! S1 Workspace Governance: adjudicates `policy.manage` and `workspace.create`.
//!
//! - `s1_policy_governance()` = `ValidateScope -> AdjudicatePolicyAuthority -> BuildPolicyAction`.
//! - `s1_workspace_create()` = `AuthorizeWorkspaceRole -> ValidateWorkspacePathSpec`.
//!
//! Both circuits are compile-time verified and ordered by `#[appsdk_chip_compiler::compile_chips(typed)]`.
//! Read-only `inspect` is not a mutation and does not enter `s1_policy_governance()`.

use crate::fsm::{
    authorize_policy_table_mutation, format_agent_error, AgentErrorCode, PolicyMutationScope,
};
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    AdmittedWorkspaceCreate, AuthorizedPolicyPlan, AuthorizedPolicyScope, PolicyActionKind,
    PolicyMutationRequest, PolicyScope, ValidatedPolicyScope, ValidatedWorkspaceRole,
    WorkspaceCreateRequest,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::{cmp, logic};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyScopeKind {
    Global,
    Project,
}

/// `policy.manage` scope wire name -> scope kind.
// @table:decisions module=s1_governance object=PolicyScope
pub static S1_POLICY_SCOPE_TABLE: &[(&str, PolicyScopeKind)] = &[
    ("global", PolicyScopeKind::Global),
    ("project", PolicyScopeKind::Project),
];

/// `policy.manage` mutating action wire name -> plan action.
// @table:decisions module=s1_governance object=PolicyAction
pub static S1_POLICY_ACTION_TABLE: &[(&str, PolicyActionKind)] = &[
    ("update_policy", PolicyActionKind::UpdatePolicy),
    ("add_allowed_path", PolicyActionKind::AddAllowedPath),
    ("remove_allowed_path", PolicyActionKind::RemoveAllowedPath),
];

/// Cold policy table injected into `s1_policy_governance` via `&S1PolicyGovernanceTable`.
#[derive(Debug, Clone, Copy)]
pub struct S1PolicyGovernanceTable {
    pub scope_rules: &'static [(&'static str, PolicyScopeKind)],
    pub action_rules: &'static [(&'static str, PolicyActionKind)],
}

pub const DEFAULT_S1_POLICY_GOVERNANCE_TABLE: S1PolicyGovernanceTable = S1PolicyGovernanceTable {
    scope_rules: S1_POLICY_SCOPE_TABLE,
    action_rules: S1_POLICY_ACTION_TABLE,
};

/// Resolves the requested scope; project scope requires a target project.
fn validate_scope(
    policy: &S1PolicyGovernanceTable,
    request: PolicyMutationRequest,
) -> Result<ValidatedPolicyScope, String> {
    let wire = request.requested_scope.as_str();
    let kind = appsdk_table_engine::find_rule(policy.scope_rules, |(name, _)| *name == wire)
        .map_err(str::to_string)?
        .map(|(_, kind)| *kind)
        .ok_or_else(|| {
            format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!("policy.manage: 未知 scope `{wire}`（仅支持 global / project）"),
            )
        })?;
    let PolicyScopeKind::Project = kind else {
        return Ok(ValidatedPolicyScope {
            request,
            scope: PolicyScope::Global,
        });
    };
    let scope = PolicyScope::Project(request.target_project.clone().ok_or_else(|| {
        format_agent_error(
            AgentErrorCode::InvalidInput,
            "policy.manage(scope=project) 必须指定有效的 projectId",
        )
    })?);
    Ok(ValidatedPolicyScope { request, scope })
}

fn policy_mutation_scope(scope: &PolicyScope) -> PolicyMutationScope<'_> {
    let PolicyScope::Project(pid) = scope else {
        return PolicyMutationScope::Global;
    };
    PolicyMutationScope::Project(pid.as_str())
}

/// Grants the scope only if the actor's role authority covers it.
fn adjudicate_policy_authority(
    _policy: &S1PolicyGovernanceTable,
    validated: ValidatedPolicyScope,
) -> Result<AuthorizedPolicyScope, String> {
    let ValidatedPolicyScope { request, scope } = validated;
    let target = policy_mutation_scope(&scope);
    authorize_policy_table_mutation(
        request.actor_role,
        request.actor_project.as_ref().map(|p| p.as_str()),
        target,
    )?;
    Ok(AuthorizedPolicyScope { request, scope })
}

/// Selects the mutating action for an authorized scope.
fn build_policy_action(
    policy: &S1PolicyGovernanceTable,
    authorized: AuthorizedPolicyScope,
) -> Result<AuthorizedPolicyPlan, String> {
    let AuthorizedPolicyScope { request, scope } = authorized;
    let wire = request.action.as_str();
    let action = appsdk_table_engine::find_rule(policy.action_rules, |(name, _)| *name == wire)
        .map_err(str::to_string)?
        .map(|(_, action)| *action)
        .ok_or_else(|| {
            format!(
                "policy.manage: 未知 action `{wire}`（仅支持 inspect / update_policy / add_allowed_path / remove_allowed_path）"
            )
        })?;
    Ok(AuthorizedPolicyPlan {
        actor_role: request.actor_role,
        action,
        scope,
        target_project: request.target_project,
    })
}

/// Compile-time wired S1 policy governance chip (`S1PolicyGovernance`).
#[compile_chips(typed)]
pub fn s1_policy_governance(
) -> impl CompositeChip<S1PolicyGovernanceTable, PolicyMutationRequest, AuthorizedPolicyPlan> {
    StaticChain::bind_chips(
        "S1PolicyGovernance",
        "policy_mutation_request",
        "authorized_policy_plan",
        [
            Chip::new(
                "ValidateScope",
                "policy_mutation_request",
                "validated_policy_scope",
                Effect::Pure,
                validate_scope,
            ),
            Chip::new(
                "AdjudicatePolicyAuthority",
                "validated_policy_scope",
                "authorized_policy_scope",
                Effect::Pure,
                adjudicate_policy_authority,
            ),
            Chip::new(
                "BuildPolicyAction",
                "authorized_policy_scope",
                "authorized_policy_plan",
                Effect::Pure,
                build_policy_action,
            ),
        ],
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalWorkspacePathAction {
    AdmitExistingDir,
    AdmitAndMkdirLocal,
    RejectMissingDir,
    RejectNotADirectory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalWorkspacePathRule {
    pub path_exists: bool,
    pub path_is_dir: Option<bool>,
    pub create_if_missing: Option<bool>,
    pub action: LocalWorkspacePathAction,
}

// @table:decisions module=s1_governance object=LocalWorkspacePath
pub const S1_LOCAL_WORKSPACE_PATH_TABLE: &[LocalWorkspacePathRule] = &[
    LocalWorkspacePathRule {
        path_exists: true,
        path_is_dir: Some(true),
        create_if_missing: None,
        action: LocalWorkspacePathAction::AdmitExistingDir,
    },
    LocalWorkspacePathRule {
        path_exists: true,
        path_is_dir: Some(false),
        create_if_missing: None,
        action: LocalWorkspacePathAction::RejectNotADirectory,
    },
    LocalWorkspacePathRule {
        path_exists: false,
        path_is_dir: None,
        create_if_missing: Some(true),
        action: LocalWorkspacePathAction::AdmitAndMkdirLocal,
    },
    LocalWorkspacePathRule {
        path_exists: false,
        path_is_dir: None,
        create_if_missing: Some(false),
        action: LocalWorkspacePathAction::RejectMissingDir,
    },
];

/// Cold policy table injected into `s1_workspace_create` via `&S1WorkspaceCreatePolicyTable`.
#[derive(Debug, Clone, Copy)]
pub struct S1WorkspaceCreatePolicyTable {
    pub forbid_inside_data_root: bool,
    pub local_path_rules: &'static [LocalWorkspacePathRule],
}

pub const DEFAULT_S1_WORKSPACE_CREATE_POLICY_TABLE: S1WorkspaceCreatePolicyTable =
    S1WorkspaceCreatePolicyTable {
        forbid_inside_data_root: true,
        local_path_rules: S1_LOCAL_WORKSPACE_PATH_TABLE,
    };

/// Step 1 of `s1_workspace_create`: enforces CEO-only global workspace management authority.
fn authorize_workspace_role(
    _policy: &S1WorkspaceCreatePolicyTable,
    request: WorkspaceCreateRequest,
) -> Result<ValidatedWorkspaceRole, String> {
    let Some(()) = request.can_manage_global_workspace.then_some(()) else {
        return Err(format_agent_error(
            AgentErrorCode::RoleToolNotAllowed,
            &format!(
                "角色边界拒绝：仅本地 CEO（{}）有权调用 workspace.create 创建工作区。",
                request.ceo_agent_key
            ),
        ));
    };
    Ok(ValidatedWorkspaceRole { request })
}

/// Step 2 of `s1_workspace_create`: enforces non-empty cwd, data_root isolation, and local dir bounds.
fn validate_workspace_path_spec(
    policy: &S1WorkspaceCreatePolicyTable,
    validated: ValidatedWorkspaceRole,
) -> Result<AdmittedWorkspaceCreate, String> {
    let req = validated.request;
    let raw_cwd = req.raw_cwd.trim().to_string();
    let Some(()) = logic::not(raw_cwd.is_empty()).then_some(()) else {
        return Err(format_agent_error(
            AgentErrorCode::InvalidInput,
            "workspace.create 必须提供非空 cwd 目录路径。",
        ));
    };
    let need_mkdir_local = req
        .machine_id
        .is_none()
        .then(|| -> Result<bool, String> {
            let inside_data_root = logic::and(
                policy.forbid_inside_data_root,
                req.is_inside_data_root,
            );
            let Some(()) = logic::not(inside_data_root).then_some(()) else {
                return Err(format_agent_error(
                    AgentErrorCode::SandboxPathOutsideWorkspace,
                    &format!(
                        "拒绝注册：路径「{raw_cwd}」位于 HumanAgent 内部运行态目录（{}）下，严禁将 task-notes/memory/tasks 等内部存储目录注册为用户工作区或项目。请直接读写文件，不要调用 workspace.create。",
                        req.data_root_display
                    ),
                ));
            };
            let m_opt = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
            let rule = appsdk_table_engine::find_rule(policy.local_path_rules, |r| {
                r.path_exists == req.path_exists
                    && m_opt(r.path_is_dir, req.path_is_dir)
                    && m_opt(r.create_if_missing, req.create_if_missing)
            })
            .map_err(str::to_string)?
            .ok_or_else(|| "S1_LOCAL_WORKSPACE_PATH_TABLE missing rule".to_string())?;
            let Some(()) = cmp::ne(rule.action, LocalWorkspacePathAction::RejectMissingDir)
                .then_some(())
            else {
                return Err(format_agent_error(
                    AgentErrorCode::ResourceNotFound,
                    &format!(
                        "本地目录不存在：{raw_cwd}（如需自动建目录，请传 createIfMissing=true）"
                    ),
                ));
            };
            let Some(()) = cmp::ne(rule.action, LocalWorkspacePathAction::RejectNotADirectory)
                .then_some(())
            else {
                return Err(format_agent_error(
                    AgentErrorCode::InvalidInput,
                    &format!("指定路径不是目录：{raw_cwd}"),
                ));
            };
            Ok(cmp::eq(
                rule.action,
                LocalWorkspacePathAction::AdmitAndMkdirLocal,
            ))
        })
        .transpose()?
        .unwrap_or(false);
    Ok(AdmittedWorkspaceCreate {
        raw_cwd,
        name: req.name.trim().to_string(),
        project_name: req
            .project_name
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        create_if_missing: req.create_if_missing,
        need_mkdir_local,
        machine_id: req.machine_id.map(|s| *s),
        machine_name: req.machine_name.map(|s| *s),
    })
}

/// Compile-time wired S1 workspace creation admission chip (`S1WorkspaceCreate`).
#[compile_chips(typed)]
pub fn s1_workspace_create(
) -> impl CompositeChip<S1WorkspaceCreatePolicyTable, WorkspaceCreateRequest, AdmittedWorkspaceCreate>
{
    StaticChain::bind_chips(
        "S1WorkspaceCreate",
        "workspace_create_request",
        "admitted_workspace_create",
        [
            Chip::new(
                "AuthorizeWorkspaceRole",
                "workspace_create_request",
                "validated_workspace_role",
                Effect::Pure,
                authorize_workspace_role,
            ),
            Chip::new(
                "ValidateWorkspacePathSpec",
                "validated_workspace_role",
                "admitted_workspace_create",
                Effect::Pure,
                validate_workspace_path_spec,
            ),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::{ConsoleAgentRole, ProjectScopeId};

    fn request(
        role: ConsoleAgentRole,
        own: Option<&str>,
        scope: &str,
        target: Option<&str>,
        action: &str,
    ) -> PolicyMutationRequest {
        PolicyMutationRequest::new(role, own, scope, target, action)
    }

    #[test]
    fn inspect_lists_three_wired_steps_in_order() {
        let insp = s1_policy_governance().inspect();
        let names: Vec<_> = insp.execution.iter().map(|s| s.chip.as_str()).collect();
        assert_eq!(
            names,
            [
                "ValidateScope",
                "AdjudicatePolicyAuthority",
                "BuildPolicyAction"
            ]
        );
        pipeline_runtime::graph_topology(&insp.graph).unwrap();
        assert_eq!(insp.graph.id, "S1PolicyGovernance");
    }

    #[test]
    fn explicit_agent_gets_plan_for_own_project_only() {
        let plan = s1_policy_governance()
            .run(
                &DEFAULT_S1_POLICY_GOVERNANCE_TABLE,
                request(
                    ConsoleAgentRole::Explicit,
                    Some("p1"),
                    "project",
                    Some("p1"),
                    "update_policy",
                ),
            )
            .unwrap();
        assert_eq!(plan.action, PolicyActionKind::UpdatePolicy);
        assert_eq!(
            plan.scope,
            PolicyScope::Project(ProjectScopeId::parse("p1").unwrap())
        );

        let foreign = s1_policy_governance()
            .run(
                &DEFAULT_S1_POLICY_GOVERNANCE_TABLE,
                request(
                    ConsoleAgentRole::Explicit,
                    Some("p1"),
                    "project",
                    Some("p2"),
                    "update_policy",
                ),
            )
            .unwrap_err();
        assert!(foreign.contains("越权拒绝"), "{foreign}");

        let global = s1_policy_governance()
            .run(
                &DEFAULT_S1_POLICY_GOVERNANCE_TABLE,
                request(
                    ConsoleAgentRole::Explicit,
                    Some("p1"),
                    "global",
                    Some("p1"),
                    "update_policy",
                ),
            )
            .unwrap_err();
        assert!(global.contains("无权修改全局策略表"), "{global}");
    }

    #[test]
    fn ceo_may_mutate_global_and_unknown_inputs_fail_closed() {
        let plan = s1_policy_governance()
            .run(
                &DEFAULT_S1_POLICY_GOVERNANCE_TABLE,
                request(
                    ConsoleAgentRole::Ceo,
                    None,
                    "global",
                    None,
                    "add_allowed_path",
                ),
            )
            .unwrap();
        assert_eq!(plan.scope, PolicyScope::Global);
        assert_eq!(plan.action, PolicyActionKind::AddAllowedPath);

        let bad_scope = s1_policy_governance()
            .run(
                &DEFAULT_S1_POLICY_GOVERNANCE_TABLE,
                request(ConsoleAgentRole::Ceo, None, "galaxy", None, "update_policy"),
            )
            .unwrap_err();
        assert!(bad_scope.contains("未知 scope `galaxy`"), "{bad_scope}");

        let missing_pid = s1_policy_governance()
            .run(
                &DEFAULT_S1_POLICY_GOVERNANCE_TABLE,
                request(
                    ConsoleAgentRole::Ceo,
                    None,
                    "project",
                    Some("  "),
                    "update_policy",
                ),
            )
            .unwrap_err();
        assert!(
            missing_pid.contains("必须指定有效的 projectId"),
            "{missing_pid}"
        );

        let bad_action = s1_policy_governance()
            .run(
                &DEFAULT_S1_POLICY_GOVERNANCE_TABLE,
                request(ConsoleAgentRole::Ceo, None, "global", None, "drop_all"),
            )
            .unwrap_err();
        assert!(
            bad_action.contains("未知 action `drop_all`"),
            "{bad_action}"
        );
    }

    #[test]
    fn unauthorized_role_stops_before_action_is_built() {
        // An unknown action would fail in BuildPolicyAction; the authority error proves
        // the chain stopped at AdjudicatePolicyAuthority.
        let err = s1_policy_governance()
            .run(
                &DEFAULT_S1_POLICY_GOVERNANCE_TABLE,
                request(
                    ConsoleAgentRole::Implicit,
                    Some("p1"),
                    "project",
                    Some("p1"),
                    "drop_all",
                ),
            )
            .unwrap_err();
        assert!(err.contains("无动态修改权限策略表的权限"), "{err}");
    }

    #[test]
    fn workspace_create_chip_wiring_and_admission_guards() {
        let insp = s1_workspace_create().inspect();
        assert_eq!(
            insp.execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            ["AuthorizeWorkspaceRole", "ValidateWorkspacePathSpec"]
        );
        pipeline_runtime::graph_topology(&insp.graph).unwrap();
        assert_eq!(insp.graph.id, "S1WorkspaceCreate");

        let base = WorkspaceCreateRequest {
            can_manage_global_workspace: true,
            ceo_agent_key: "global:ceo".into(),
            raw_cwd: "/tmp/ws-demo".into(),
            name: "Demo".into(),
            project_name: None,
            create_if_missing: false,
            machine_id: None,
            machine_name: None,
            is_inside_data_root: false,
            data_root_display: "/Users/test/.humanagent".into(),
            path_exists: true,
            path_is_dir: true,
        };

        assert!(s1_workspace_create()
            .run(&DEFAULT_S1_WORKSPACE_CREATE_POLICY_TABLE, base.clone())
            .is_ok());

        let non_ceo = s1_workspace_create()
            .run(
                &DEFAULT_S1_WORKSPACE_CREATE_POLICY_TABLE,
                WorkspaceCreateRequest {
                    can_manage_global_workspace: false,
                    raw_cwd: "".into(),
                    ..base.clone()
                },
            )
            .unwrap_err();
        assert!(non_ceo.contains("仅本地 CEO"), "{non_ceo}");

        let inside_root = s1_workspace_create()
            .run(
                &DEFAULT_S1_WORKSPACE_CREATE_POLICY_TABLE,
                WorkspaceCreateRequest {
                    is_inside_data_root: true,
                    ..base.clone()
                },
            )
            .unwrap_err();
        assert!(inside_root.contains("内部运行态目录"), "{inside_root}");

        let mkdir_plan = s1_workspace_create()
            .run(
                &DEFAULT_S1_WORKSPACE_CREATE_POLICY_TABLE,
                WorkspaceCreateRequest {
                    path_exists: false,
                    path_is_dir: false,
                    create_if_missing: true,
                    ..base.clone()
                },
            )
            .unwrap();
        assert!(mkdir_plan.need_mkdir_local);

        let missing_dir = s1_workspace_create()
            .run(
                &DEFAULT_S1_WORKSPACE_CREATE_POLICY_TABLE,
                WorkspaceCreateRequest {
                    path_exists: false,
                    path_is_dir: false,
                    create_if_missing: false,
                    ..base.clone()
                },
            )
            .unwrap_err();
        assert!(missing_dir.contains("本地目录不存在"), "{missing_dir}");

        // Cold policy table swap changes behavior without recompiling circuit:
        static ONLY_UPDATE_ACTIONS: &[(&str, PolicyActionKind)] =
            &[("update_policy", PolicyActionKind::UpdatePolicy)];
        let restricted_policy = S1PolicyGovernanceTable {
            action_rules: ONLY_UPDATE_ACTIONS,
            ..DEFAULT_S1_POLICY_GOVERNANCE_TABLE
        };
        assert!(s1_policy_governance()
            .run(
                &restricted_policy,
                request(
                    ConsoleAgentRole::Ceo,
                    None,
                    "global",
                    None,
                    "add_allowed_path"
                ),
            )
            .is_err());
        let relaxed_ws_policy = S1WorkspaceCreatePolicyTable {
            forbid_inside_data_root: false,
            ..DEFAULT_S1_WORKSPACE_CREATE_POLICY_TABLE
        };
        assert!(s1_workspace_create()
            .run(
                &relaxed_ws_policy,
                WorkspaceCreateRequest {
                    is_inside_data_root: true,
                    ..base
                },
            )
            .is_ok());
    }
}
