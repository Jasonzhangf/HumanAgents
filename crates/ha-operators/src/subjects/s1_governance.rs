// @chip:circuit-pure
//! S1 Workspace Governance: adjudicates `policy.manage` and `workspace.create`.
//!
//! - `s1_policy_governance()` = `ValidateScope -> AdjudicatePolicyAuthority -> BuildPolicyAction`.
//! - `s1_workspace_create()` = `AuthorizeWorkspaceRole -> ValidateWorkspacePathSpec`.
//!
//! Both circuits are compile-time verified and ordered by `#[appsdk_chip_compiler::compile_chips(typed)]`.
//! Read-only `inspect` is not a mutation and does not enter `s1_policy_governance()`.

use ha_types::chip_chain::{Chain2, Chain3, ChipChainSpec, ChipStepSpec};
use crate::fsm::{
    authorize_policy_table_mutation, format_agent_error, AgentErrorCode, PolicyMutationScope,
};
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    __mint_seal, AdmittedWorkspaceCreate, AdmittedWorkspaceCreateInput, AuthorizedPolicyPlan,
    AuthorizedPolicyScope, PolicyActionKind, PolicyMutationRequest, PolicyScope,
    ValidatedPolicyScope, ValidatedWorkspaceRole, WorkspaceCreateRequest,
};
use pipeline_runtime::ontology::{CompositeChip, Effect};
use pipeline_runtime::operators::{cmp, logic, lut};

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
    let kind = lut::lookup_value(policy.scope_rules, &wire)
        .map_err(str::to_string)?
        .ok_or_else(|| {
            format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!("policy.manage: 未知 scope `{wire}`（仅支持 global / project）"),
            )
        })?;
    let PolicyScopeKind::Project = kind else {
        return Ok(ValidatedPolicyScope::mint(
            __mint_seal(),
            request,
            PolicyScope::Global,
        ));
    };
    let scope = PolicyScope::Project(request.target_project.clone().ok_or_else(|| {
        format_agent_error(
            AgentErrorCode::InvalidInput,
            "policy.manage(scope=project) 必须指定有效的 projectId",
        )
    })?);
    Ok(ValidatedPolicyScope::mint(__mint_seal(), request, scope))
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
    let (request, scope) = validated.into_parts();
    let target = policy_mutation_scope(&scope);
    authorize_policy_table_mutation(
        request.actor_role,
        request.actor_project.as_ref().map(|p| p.as_str()),
        target,
    )?;
    Ok(AuthorizedPolicyScope::mint(__mint_seal(), request, scope))
}

/// Selects the mutating action for an authorized scope.
fn build_policy_action(
    policy: &S1PolicyGovernanceTable,
    authorized: AuthorizedPolicyScope,
) -> Result<AuthorizedPolicyPlan, String> {
    let (request, scope) = authorized.into_parts();
    let wire = request.action.as_str();
    let action = lut::lookup_value(policy.action_rules, &wire)
        .map_err(str::to_string)?
        .ok_or_else(|| {
            format!(
                "policy.manage: 未知 action `{wire}`（仅支持 inspect / update_policy / add_allowed_path / remove_allowed_path）"
            )
        })?;
    Ok(AuthorizedPolicyPlan::mint(
        __mint_seal(),
        request.actor_role,
        action,
        scope,
        request.target_project,
    ))
}

pub const CHIP_CHAIN_S1_POLICY_GOVERNANCE: ChipChainSpec<3> = ChipChainSpec::new(
    "S1PolicyGovernance",
    "policy_mutation_request",
    "authorized_policy_plan",
    [
        ChipStepSpec::new("ValidateScope", "policy_mutation_request", "validated_policy_scope", Effect::Pure),
        ChipStepSpec::new("AdjudicatePolicyAuthority", "validated_policy_scope", "authorized_policy_scope", Effect::Pure),
        ChipStepSpec::new("BuildPolicyAction", "authorized_policy_scope", "authorized_policy_plan", Effect::Pure),
    ],
);

/// Compile-time wired S1 policy governance chip (`S1PolicyGovernance`).

pub fn s1_policy_governance(
) -> impl CompositeChip<S1PolicyGovernanceTable, PolicyMutationRequest, AuthorizedPolicyPlan> {
    Chain3::new(
        &CHIP_CHAIN_S1_POLICY_GOVERNANCE,
        validate_scope,
        adjudicate_policy_authority,
        build_policy_action,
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
    Ok(ValidatedWorkspaceRole::mint(__mint_seal(), request))
}

/// Step 2 of `s1_workspace_create`: enforces non-empty cwd, data_root isolation, and local dir bounds.
fn validate_workspace_path_spec(
    policy: &S1WorkspaceCreatePolicyTable,
    validated: ValidatedWorkspaceRole,
) -> Result<AdmittedWorkspaceCreate, String> {
    let req = validated.into_request();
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
    Ok(AdmittedWorkspaceCreate::mint(
        __mint_seal(),
        AdmittedWorkspaceCreateInput {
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
        },
    ))
}

pub const CHIP_CHAIN_S1_WORKSPACE_CREATE: ChipChainSpec<2> = ChipChainSpec::new(
    "S1WorkspaceCreate",
    "workspace_create_request",
    "admitted_workspace_create",
    [
        ChipStepSpec::new("AuthorizeWorkspaceRole", "workspace_create_request", "validated_workspace_role", Effect::Pure),
        ChipStepSpec::new("ValidateWorkspacePathSpec", "validated_workspace_role", "admitted_workspace_create", Effect::Pure),
    ],
);

/// Compile-time wired S1 workspace creation admission chip (`S1WorkspaceCreate`).

pub fn s1_workspace_create(
) -> impl CompositeChip<S1WorkspaceCreatePolicyTable, WorkspaceCreateRequest, AdmittedWorkspaceCreate> {
    Chain2::new(
        &CHIP_CHAIN_S1_WORKSPACE_CREATE,
        authorize_workspace_role,
        validate_workspace_path_spec,
    )
}

