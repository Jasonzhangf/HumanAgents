//! S1 Workspace Governance: adjudicates `policy.manage` mutations.
//!
//! `S1PolicyGovernanceChip` = `ValidateScope -> AdjudicatePolicyAuthority -> BuildPolicyAction`.
//! Scope and action wire names are resolved through the shared AppSDK Table Engine; authority is
//! decided by `authorize_policy_table_mutation` over `ROLE_SCOPE_AND_TOOL_TABLE`. Read-only
//! `inspect` is not a mutation and does not enter this chip.

use crate::chip::{Chain2, Chain3, ChipEffect, ChipStepMeta, Composite, TypedChip};
use crate::fsm::{authorize_policy_table_mutation, format_agent_error, AgentErrorCode, PolicyMutationScope};
use ha_types::{
    AdmittedWorkspaceCreate, AuthorizedPolicyPlan, AuthorizedPolicyScope, PolicyActionKind,
    PolicyMutationRequest, PolicyScope, ValidatedPolicyScope, ValidatedWorkspaceRole,
    WorkspaceCreateRequest,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PolicyScopeKind {
    Global,
    Project,
}

/// `policy.manage` scope wire name -> scope kind.
// @table:decisions module=s1_governance object=PolicyScope
static S1_POLICY_SCOPE_TABLE: &[(&str, PolicyScopeKind)] = &[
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

/// Resolves the requested scope; project scope requires a target project.
pub struct ValidateScope;

impl TypedChip<(), PolicyMutationRequest, ValidatedPolicyScope, String> for ValidateScope {
    fn run(&self, _: &(), request: PolicyMutationRequest) -> Result<ValidatedPolicyScope, String> {
        let wire = request.requested_scope.as_str();
        let kind = appsdk_table_engine::find_rule(S1_POLICY_SCOPE_TABLE, |(name, _)| *name == wire)
            .map_err(str::to_string)?
            .map(|(_, kind)| *kind)
            .ok_or_else(|| {
                format_agent_error(
                    AgentErrorCode::InvalidInput,
                    &format!("policy.manage: 未知 scope `{wire}`（仅支持 global / project）"),
                )
            })?;
        let scope = match kind {
            PolicyScopeKind::Global => PolicyScope::Global,
            PolicyScopeKind::Project => PolicyScope::Project(request.target_project.clone().ok_or_else(|| {
                format_agent_error(
                    AgentErrorCode::InvalidInput,
                    "policy.manage(scope=project) 必须指定有效的 projectId",
                )
            })?),
        };
        Ok(ValidatedPolicyScope { request, scope })
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new("ValidateScope", "policy_mutation_request", "validated_policy_scope", ChipEffect::Pure)]
    }
}

/// Grants the scope only if the actor's role authority covers it.
pub struct AdjudicatePolicyAuthority;

impl TypedChip<(), ValidatedPolicyScope, AuthorizedPolicyScope, String> for AdjudicatePolicyAuthority {
    fn run(&self, _: &(), validated: ValidatedPolicyScope) -> Result<AuthorizedPolicyScope, String> {
        let ValidatedPolicyScope { request, scope } = validated;
        let target = match &scope {
            PolicyScope::Global => PolicyMutationScope::Global,
            PolicyScope::Project(pid) => PolicyMutationScope::Project(pid.as_str()),
        };
        authorize_policy_table_mutation(
            request.actor_role,
            request.actor_project.as_ref().map(|p| p.as_str()),
            target,
        )?;
        Ok(AuthorizedPolicyScope { request, scope })
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new("AdjudicatePolicyAuthority", "validated_policy_scope", "authorized_policy_scope", ChipEffect::Pure)]
    }
}

/// Selects the mutating action for an authorized scope.
pub struct BuildPolicyAction;

impl TypedChip<(), AuthorizedPolicyScope, AuthorizedPolicyPlan, String> for BuildPolicyAction {
    fn run(&self, _: &(), authorized: AuthorizedPolicyScope) -> Result<AuthorizedPolicyPlan, String> {
        let AuthorizedPolicyScope { request, scope } = authorized;
        let wire = request.action.as_str();
        let action = appsdk_table_engine::find_rule(S1_POLICY_ACTION_TABLE, |(name, _)| *name == wire)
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

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new("BuildPolicyAction", "authorized_policy_scope", "authorized_policy_plan", ChipEffect::Pure)]
    }
}

pub type S1PolicyGovernanceChip = Composite<
    Chain3<ValidateScope, AdjudicatePolicyAuthority, BuildPolicyAction, ValidatedPolicyScope, AuthorizedPolicyScope>,
>;

/// The single S1 policy governance chip instance.
pub static S1_POLICY_GOVERNANCE: S1PolicyGovernanceChip = Composite::new(
    "S1PolicyGovernance",
    Chain3::new(ValidateScope, AdjudicatePolicyAuthority, BuildPolicyAction),
);

/// Step 1 of `S1_WORKSPACE_CREATE`: enforces CEO-only global workspace management authority.
pub struct AuthorizeWorkspaceRole;

impl TypedChip<(), WorkspaceCreateRequest, ValidatedWorkspaceRole, String>
    for AuthorizeWorkspaceRole
{
    fn run(&self, _: &(), request: WorkspaceCreateRequest) -> Result<ValidatedWorkspaceRole, String> {
        if !request.can_manage_global_workspace {
            return Err(format_agent_error(
                AgentErrorCode::RoleToolNotAllowed,
                &format!(
                    "角色边界拒绝：仅本地 CEO（{}）有权调用 workspace.create 创建工作区。",
                    request.ceo_agent_key
                ),
            ));
        }
        Ok(ValidatedWorkspaceRole { request })
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "AuthorizeWorkspaceRole",
            "workspace_create_request",
            "validated_workspace_role",
            ChipEffect::Pure,
        )]
    }
}

/// Step 2 of `S1_WORKSPACE_CREATE`: enforces non-empty cwd, data_root isolation, and local dir bounds.
pub struct ValidateWorkspacePathSpec;

impl TypedChip<(), ValidatedWorkspaceRole, AdmittedWorkspaceCreate, String>
    for ValidateWorkspacePathSpec
{
    fn run(
        &self,
        _: &(),
        validated: ValidatedWorkspaceRole,
    ) -> Result<AdmittedWorkspaceCreate, String> {
        let req = validated.request;
        let raw_cwd = req.raw_cwd.trim().to_string();
        if raw_cwd.is_empty() {
            return Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                "workspace.create 必须提供非空 cwd 目录路径。",
            ));
        }
        let mut need_mkdir_local = false;
        if req.machine_id.is_none() {
            if req.is_inside_data_root {
                return Err(format_agent_error(
                    AgentErrorCode::SandboxPathOutsideWorkspace,
                    &format!(
                        "拒绝注册：路径「{raw_cwd}」位于 HumanAgent 内部运行态目录（{}）下，严禁将 task-notes/memory/tasks 等内部存储目录注册为用户工作区或项目。请直接读写文件，不要调用 workspace.create。",
                        req.data_root_display
                    ),
                ));
            }
            if !req.path_exists {
                if req.create_if_missing {
                    need_mkdir_local = true;
                } else {
                    return Err(format_agent_error(
                        AgentErrorCode::ResourceNotFound,
                        &format!(
                            "本地目录不存在：{raw_cwd}（如需自动建目录，请传 createIfMissing=true）"
                        ),
                    ));
                }
            } else if !req.path_is_dir {
                return Err(format_agent_error(
                    AgentErrorCode::InvalidInput,
                    &format!("指定路径不是目录：{raw_cwd}"),
                ));
            }
        }
        Ok(AdmittedWorkspaceCreate {
            raw_cwd,
            name: req.name.trim().to_string(),
            project_name: req
                .project_name
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            create_if_missing: req.create_if_missing,
            need_mkdir_local,
            machine_id: req.machine_id,
            machine_name: req.machine_name,
        })
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "ValidateWorkspacePathSpec",
            "validated_workspace_role",
            "admitted_workspace_create",
            ChipEffect::Pure,
        )]
    }
}

pub type S1WorkspaceCreateChip =
    Composite<Chain2<AuthorizeWorkspaceRole, ValidateWorkspacePathSpec, ValidatedWorkspaceRole>>;

/// S1 workspace creation admission chip (`AuthorizeWorkspaceRole -> ValidateWorkspacePathSpec`).
pub static S1_WORKSPACE_CREATE: S1WorkspaceCreateChip = Composite::new(
    "S1WorkspaceCreate",
    Chain2::new(AuthorizeWorkspaceRole, ValidateWorkspacePathSpec),
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chip::{verify_port_wiring, CompositeChip};
    use ha_types::{ConsoleAgentRole, ProjectScopeId};

    fn request(role: ConsoleAgentRole, own: Option<&str>, scope: &str, target: Option<&str>, action: &str) -> PolicyMutationRequest {
        PolicyMutationRequest::new(role, own, scope, target, action)
    }

    #[test]
    fn inspect_lists_three_wired_steps_in_order() {
        let steps = S1_POLICY_GOVERNANCE.inspect();
        let names: Vec<_> = steps.iter().map(|s| s.name).collect();
        assert_eq!(names, ["ValidateScope", "AdjudicatePolicyAuthority", "BuildPolicyAction"]);
        verify_port_wiring(&steps).unwrap();
        assert_eq!(S1_POLICY_GOVERNANCE.name(), "S1PolicyGovernance");
    }

    #[test]
    fn dagpipe_graph_arcs_match_chip_ports() {
        let graph: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../docs/dagpipe/graphs/s1-policy-governance.graph.json"
        ))
        .unwrap();
        let nodes = graph["nodes"].as_array().unwrap();
        let steps = S1_POLICY_GOVERNANCE.inspect();
        assert_eq!(nodes.len(), steps.len());
        for (node, step) in nodes.iter().zip(&steps) {
            assert_eq!(node["inputs"][0], step.input_port, "node {}", node["id"]);
            assert_eq!(node["output"]["id"], step.output_port, "node {}", node["id"]);
        }
    }

    #[test]
    fn explicit_agent_gets_plan_for_own_project_only() {
        let plan = S1_POLICY_GOVERNANCE
            .run(&(), request(ConsoleAgentRole::Explicit, Some("p1"), "project", Some("p1"), "update_policy"))
            .unwrap();
        assert_eq!(plan.action, PolicyActionKind::UpdatePolicy);
        assert_eq!(plan.scope, PolicyScope::Project(ProjectScopeId::parse("p1").unwrap()));

        let foreign = S1_POLICY_GOVERNANCE
            .run(&(), request(ConsoleAgentRole::Explicit, Some("p1"), "project", Some("p2"), "update_policy"))
            .unwrap_err();
        assert!(foreign.contains("越权拒绝"), "{foreign}");

        let global = S1_POLICY_GOVERNANCE
            .run(&(), request(ConsoleAgentRole::Explicit, Some("p1"), "global", Some("p1"), "update_policy"))
            .unwrap_err();
        assert!(global.contains("无权修改全局策略表"), "{global}");
    }

    #[test]
    fn ceo_may_mutate_global_and_unknown_inputs_fail_closed() {
        let plan = S1_POLICY_GOVERNANCE
            .run(&(), request(ConsoleAgentRole::Ceo, None, "global", None, "add_allowed_path"))
            .unwrap();
        assert_eq!(plan.scope, PolicyScope::Global);
        assert_eq!(plan.action, PolicyActionKind::AddAllowedPath);

        let bad_scope = S1_POLICY_GOVERNANCE
            .run(&(), request(ConsoleAgentRole::Ceo, None, "galaxy", None, "update_policy"))
            .unwrap_err();
        assert!(bad_scope.contains("未知 scope `galaxy`"), "{bad_scope}");

        let missing_pid = S1_POLICY_GOVERNANCE
            .run(&(), request(ConsoleAgentRole::Ceo, None, "project", Some("  "), "update_policy"))
            .unwrap_err();
        assert!(missing_pid.contains("必须指定有效的 projectId"), "{missing_pid}");

        let bad_action = S1_POLICY_GOVERNANCE
            .run(&(), request(ConsoleAgentRole::Ceo, None, "global", None, "drop_all"))
            .unwrap_err();
        assert!(bad_action.contains("未知 action `drop_all`"), "{bad_action}");
    }

    #[test]
    fn unauthorized_role_stops_before_action_is_built() {
        // An unknown action would fail in BuildPolicyAction; the authority error proves
        // the chain stopped at AdjudicatePolicyAuthority.
        let err = S1_POLICY_GOVERNANCE
            .run(&(), request(ConsoleAgentRole::Implicit, Some("p1"), "project", Some("p1"), "drop_all"))
            .unwrap_err();
        assert!(err.contains("无动态修改权限策略表的权限"), "{err}");
    }

    #[test]
    fn workspace_create_chip_wiring_and_admission_guards() {
        let steps = S1_WORKSPACE_CREATE.inspect();
        assert_eq!(
            steps.iter().map(|s| s.name).collect::<Vec<_>>(),
            ["AuthorizeWorkspaceRole", "ValidateWorkspacePathSpec"]
        );
        verify_port_wiring(&steps).unwrap();
        assert_eq!(S1_WORKSPACE_CREATE.name(), "S1WorkspaceCreate");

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

        assert!(S1_WORKSPACE_CREATE.run(&(), base.clone()).is_ok());

        let non_ceo = S1_WORKSPACE_CREATE
            .run(&(), WorkspaceCreateRequest { can_manage_global_workspace: false, raw_cwd: "".into(), ..base.clone() })
            .unwrap_err();
        assert!(non_ceo.contains("仅本地 CEO"), "{non_ceo}");

        let inside_root = S1_WORKSPACE_CREATE
            .run(&(), WorkspaceCreateRequest { is_inside_data_root: true, ..base.clone() })
            .unwrap_err();
        assert!(inside_root.contains("内部运行态目录"), "{inside_root}");

        let mkdir_plan = S1_WORKSPACE_CREATE
            .run(&(), WorkspaceCreateRequest { path_exists: false, path_is_dir: false, create_if_missing: true, ..base.clone() })
            .unwrap();
        assert!(mkdir_plan.need_mkdir_local);

        let missing_dir = S1_WORKSPACE_CREATE
            .run(&(), WorkspaceCreateRequest { path_exists: false, path_is_dir: false, create_if_missing: false, ..base })
            .unwrap_err();
        assert!(missing_dir.contains("本地目录不存在"), "{missing_dir}");
    }
}
