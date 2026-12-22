// @chip:circuit-pure
//! Live-Modifiable Permission & Approval Policy Overlay.

use ha_types::circuit_ops::{when, mux2_lazy};
use super::approval_policy_op::{
    export_approval_authority_matrix_json, is_role_workspace_sandbox_unrestricted,
    lookup_role_scope_and_tool, resolve_role_profile_id,
    should_extend_sandbox_with_write_scope, ApprovalRouteTarget, ApprovalTrigger, RoleProfileId,
    ToolConfigAuthority,
};
use ha_types::{ConsoleAgentRole, SubagentRole};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

// ---------------------------------------------------------------------------
// 3. Live-Modifiable Permission & Approval Policy Overlay
// ---------------------------------------------------------------------------
use pipeline_runtime::operators::parse_gate;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRouteOverrideRule {
    pub role: ConsoleAgentRole,
    pub trigger: ApprovalTrigger,
    pub route: ApprovalRouteTarget,
    pub requires_human: bool,
    #[serde(default)]
    pub rationale: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPolicyOverride {
    /// Project-scoped workspace sandbox exemption overrides per `ConsoleAgentRole`.
    #[serde(default)]
    pub role_sandbox_unrestricted: BTreeMap<String, bool>,
    /// Project-scoped `writeScope` sandbox extension overrides per `RoleProfileId`.
    #[serde(default)]
    pub role_write_scope_extends_sandbox: BTreeMap<String, bool>,
    /// Project-scoped `(role, trigger) -> (route, requires_human)` routing overrides.
    #[serde(default)]
    pub approval_route_overrides: Vec<ApprovalRouteOverrideRule>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub updated_by: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyMutationScope<'a> {
    Global,
    Project(&'a str),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimePolicyTableOverride {
    /// Dynamically override workspace sandbox exemption per `ConsoleAgentRole`
    /// (key: `ceo` | `explicit` | `implicit` | `memory` | `patrol` | `auditor`).
    #[serde(default)]
    pub role_sandbox_unrestricted: BTreeMap<String, bool>,
    /// Dynamically override whether `writeScope` extends sandbox per `RoleProfileId`
    /// (key: snake_case `RoleProfileId`, e.g. `worker`, `implicit`, `reviewer`).
    #[serde(default)]
    pub role_write_scope_extends_sandbox: BTreeMap<String, bool>,
    /// Dynamically override `(role, trigger) -> (route, requires_human)` routing entries.
    #[serde(default)]
    pub approval_route_overrides: Vec<ApprovalRouteOverrideRule>,
    /// Per-project dynamic policy overrides managed by each project's Explicit Agent (or CEO).
    #[serde(default)]
    pub project_overrides: BTreeMap<String, ProjectPolicyOverride>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub updated_by: Option<String>,
}

fn role_key(role: ConsoleAgentRole) -> &'static str {
    let mut key = "";
    when(matches!(role, ConsoleAgentRole::Ceo), || key = "ceo");
    when(matches!(role, ConsoleAgentRole::Explicit), || key = "explicit");
    when(matches!(role, ConsoleAgentRole::Implicit), || key = "implicit");
    when(matches!(role, ConsoleAgentRole::Memory), || key = "memory");
    when(matches!(role, ConsoleAgentRole::Patrol), || key = "patrol");
    when(matches!(role, ConsoleAgentRole::Auditor), || key = "auditor");
    when(matches!(role, ConsoleAgentRole::TechMaster), || key = "tech_master");
    key
}

fn parse_role_key(key: &str) -> Result<ConsoleAgentRole, String> {
    let mut parsed = Err(format!("unknown ConsoleAgentRole key `{key}`"));
    when(key == "ceo", || parsed = Ok(ConsoleAgentRole::Ceo));
    when(key == "explicit", || parsed = Ok(ConsoleAgentRole::Explicit));
    when(key == "implicit", || parsed = Ok(ConsoleAgentRole::Implicit));
    when(key == "memory", || parsed = Ok(ConsoleAgentRole::Memory));
    when(key == "patrol", || parsed = Ok(ConsoleAgentRole::Patrol));
    when(key == "auditor", || parsed = Ok(ConsoleAgentRole::Auditor));
    when(key == "tech_master", || parsed = Ok(ConsoleAgentRole::TechMaster));
    parsed
}

fn profile_key(profile: RoleProfileId) -> String {
    serde_json::to_value(profile)
        .ok()
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_default()
}

fn parse_profile_key(key: &str) -> Result<RoleProfileId, String> {
    serde_json::from_value(Value::String(key.to_string()))
        .map_err(|_| format!("unknown RoleProfileId key `{key}`"))
}

fn validate_policy_fields(
    scope_label: &str,
    role_sandbox_unrestricted: &BTreeMap<String, bool>,
    role_write_scope_extends_sandbox: &BTreeMap<String, bool>,
    approval_route_overrides: &[ApprovalRouteOverrideRule],
) -> Result<(), String> {
    for key in role_sandbox_unrestricted.keys() {
        parse_role_key(key).map_err(|e| format!("{scope_label}: {e}"))?;
    }
    for key in role_write_scope_extends_sandbox.keys() {
        parse_profile_key(key).map_err(|e| format!("{scope_label}: {e}"))?;
    }
    for (idx, rule) in approval_route_overrides.iter().enumerate() {
        let forbidden_self_decide = rule.trigger == ApprovalTrigger::DestructiveCapability
            && rule.route == ApprovalRouteTarget::SelfDecideNoApproval;
        let Some(()) = (!forbidden_self_decide).then_some(()) else {
            return Err(format!(
                "{scope_label}.approvalRouteOverrides[{idx}]: DestructiveCapability cannot be overridden to self_decide_no_approval"
            ));
        };
        let duplicate = approval_route_overrides[idx + 1..]
            .iter()
            .any(|other| other.role == rule.role && other.trigger == rule.trigger);
        let Some(()) = (!duplicate).then_some(()) else {
            return Err(format!(
                "{scope_label}.approvalRouteOverrides[{idx}]: duplicate override for ({:?}, {:?})",
                rule.role, rule.trigger
            ));
        };
    }
    Ok(())
}

fn validate_worker_write_scope_extension(
    scope_label: &str,
    role_write_scope_extends_sandbox: &BTreeMap<String, bool>,
) -> Result<(), String> {
    let worker_key = profile_key(RoleProfileId::Worker);
    let extends = role_write_scope_extends_sandbox
        .get(&worker_key)
        .copied()
        .unwrap_or(false);
    let Some(()) = (!extends).then_some(()) else {
        return Err(format!(
            "{scope_label}.roleWriteScopeExtendsSandbox[worker]: Worker writeScope cannot extend the workspace sandbox"
        ));
    };
    Ok(())
}

/// Fail-closed validation for a single project's dynamic policy override.
pub fn validate_project_policy_override(
    project_id: &str,
    ov: &ProjectPolicyOverride,
) -> Result<(), String> {
    let pid = project_id.trim();
    let invalid = pid.is_empty() || pid == ha_types::DEFAULT_GLOBAL_PROJECT_ID;
    let Some(()) = (!invalid).then_some(()) else {
        return Err(format!("invalid project policy target `{project_id}`"));
    };
    validate_policy_fields(
        &format!("projectOverrides[{pid}]"),
        &ov.role_sandbox_unrestricted,
        &ov.role_write_scope_extends_sandbox,
        &ov.approval_route_overrides,
    )?;
    validate_worker_write_scope_extension(
        &format!("projectOverrides[{pid}]"),
        &ov.role_write_scope_extends_sandbox,
    )
}

/// Scope-bound authority guard driven by `ROLE_SCOPE_AND_TOOL_TABLE`:
/// - `CEO` (`FullGlobalAndProject`): may mutate `Global` and any `Project(pid)`.
/// - `Explicit` (`ProjectLocal` + `can_approve_internal`): may mutate ONLY its own `Project(pid)`.
/// - All other roles: Fail-Closed denied.
pub fn authorize_policy_table_mutation(
    actor_role: ConsoleAgentRole,
    actor_project_id: Option<&str>,
    target_scope: PolicyMutationScope<'_>,
) -> Result<(), String> {
    let profile = resolve_role_profile_id(actor_role, None, false, false);
    let rule = lookup_role_scope_and_tool(profile);
    let full_global = matches!(
        rule.tool_config_authority,
        ToolConfigAuthority::FullGlobalAndProject
    );
    let project_local = matches!(rule.tool_config_authority, ToolConfigAuthority::ProjectLocal)
        && rule.can_approve_internal;
    let is_global = matches!(target_scope, PolicyMutationScope::Global);
    let target_pid = mux2_lazy(
        is_global,
        || "",
        || {
            let PolicyMutationScope::Project(pid) = target_scope else {
                return "";
            };
            pid
        },
    );
    let own_pid = parse_gate::first_non_empty(&[actor_project_id.as_deref()]);
    let project_outcome = mux2_lazy(
        target_pid.trim().is_empty(),
        || Err("target projectId 不能为空".to_string()),
        || {
            mux2_lazy(
                own_pid == Some(target_pid.trim()),
                || Ok(()),
                || {
                    Err(format!(
                        "越权拒绝：当前显式 Agent 仅归属项目 `{}`，无权修改项目 `{}` 的访问权限",
                        own_pid.unwrap_or("<unknown>"),
                        target_pid.trim()
                    ))
                },
            )
        },
    );
    let mut outcome = Err(format!(
        "角色 {:?} 无动态修改权限策略表的权限（仅 CEO 可改全局/跨项目，项目显式 Agent 可改本项目）",
        actor_role
    ));
    when(project_local, || {
        outcome = mux2_lazy(
            is_global,
            || Err(
                "项目显式 Agent 仅可管理本项目的权限策略表，无权修改全局策略表（全局权限归 CEO）"
                    .to_string(),
            ),
            || project_outcome,
        );
    });
    when(full_global, || outcome = Ok(()));
    outcome
}

/// Fail-closed validation for dynamic runtime policy table updates.
/// Rejects unknown role/profile keys, duplicate `(role, trigger)` overrides, or
/// overriding `DestructiveCapability` to `SelfDecideNoApproval` (hard safety invariant).
pub fn validate_runtime_policy_override(ov: &RuntimePolicyTableOverride) -> Result<(), String> {
    validate_policy_fields(
        "global",
        &ov.role_sandbox_unrestricted,
        &ov.role_write_scope_extends_sandbox,
        &ov.approval_route_overrides,
    )?;
    validate_worker_write_scope_extension("global", &ov.role_write_scope_extends_sandbox)?;
    for (pid, pov) in &ov.project_overrides {
        validate_project_policy_override(pid, pov)?;
    }
    Ok(())
}

fn project_policy<'a>(
    project_id: Option<&str>, overrides: &'a RuntimePolicyTableOverride,
) -> Option<&'a ProjectPolicyOverride> {
    parse_gate::first_non_empty(&[project_id.as_deref()])
        .and_then(|id| overrides.project_overrides.get(id))
}

fn policy_flag(project: Option<&bool>, global: Option<&bool>, baseline: bool) -> bool {
    project.or(global).copied().unwrap_or(baseline)
}

/// Resolves whether a role bypasses workspace path sandbox, applying project override ->
/// global override -> compiled baseline in strict precedence order.
pub fn resolve_effective_role_sandbox_unrestricted_for_project(
    role: ConsoleAgentRole,
    project_id: Option<&str>,
    overrides: &RuntimePolicyTableOverride,
) -> bool {
    let rk = role_key(role);
    policy_flag(
        project_policy(project_id, overrides).and_then(|p| p.role_sandbox_unrestricted.get(rk)),
        overrides.role_sandbox_unrestricted.get(rk),
        is_role_workspace_sandbox_unrestricted(role),
    )
}


/// Resolves whether `writeScope` extends sandbox roots, applying project override ->
/// global override -> compiled baseline in strict precedence order.
pub fn resolve_effective_write_scope_extends_sandbox_for_project(
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
    is_design_agent: bool,
    project_id: Option<&str>,
    overrides: &RuntimePolicyTableOverride,
) -> bool {
    let profile = resolve_role_profile_id(role, subagent_role, is_design_agent, false);
    let Some(()) = (profile != RoleProfileId::Worker).then_some(()) else {
        return false;
    };
    let pk = profile_key(profile);
    policy_flag(
        project_policy(project_id, overrides).and_then(|p| p.role_write_scope_extends_sandbox.get(&pk)),
        overrides.role_write_scope_extends_sandbox.get(&pk),
        should_extend_sandbox_with_write_scope(role, subagent_role, is_design_agent),
    )
}




/// Exports the combined compiled baseline + live runtime policy overrides.
pub fn export_effective_policy_table_json(overrides: &RuntimePolicyTableOverride) -> Value {
    json!({
        "ok": true,
        "baseline": export_approval_authority_matrix_json(),
        "runtimeOverrides": overrides,
    })
}

#[cfg(test)]
mod tests {
    use super::*;


    #[test]
    fn worker_write_scope_override_cannot_extend_sandbox_globally_or_per_project() {
        let worker_profile = resolve_role_profile_id(
            ConsoleAgentRole::Implicit,
            Some(SubagentRole::Worker),
            false,
            false,
        );
        let worker_key = profile_key(worker_profile);

        let mut global_override = RuntimePolicyTableOverride::default();
        global_override
            .role_write_scope_extends_sandbox
            .insert(worker_key.clone(), true);
        assert!(validate_runtime_policy_override(&global_override).is_err());
        assert!(!resolve_effective_write_scope_extends_sandbox_for_project(
            ConsoleAgentRole::Implicit,
            Some(SubagentRole::Worker),
            false,
            Some("p1"),
            &global_override,
        ));

        let mut project_override = RuntimePolicyTableOverride::default();
        let mut project_policy = ProjectPolicyOverride::default();
        project_policy
            .role_write_scope_extends_sandbox
            .insert(worker_key, true);
        assert!(validate_project_policy_override("p1", &project_policy).is_err());
        project_override
            .project_overrides
            .insert("p1".into(), project_policy);
        assert!(!resolve_effective_write_scope_extends_sandbox_for_project(
            ConsoleAgentRole::Implicit,
            Some(SubagentRole::Worker),
            false,
            Some("p1"),
            &project_override,
        ));
    }

    #[test]
    fn scope_bound_policy_mutation_authority_enforces_ceo_global_and_explicit_own_project() {
        // CEO has Global + any project authority
        assert!(authorize_policy_table_mutation(
            ConsoleAgentRole::Ceo,
            Some("global"),
            PolicyMutationScope::Global,
        )
        .is_ok());
        assert!(authorize_policy_table_mutation(
            ConsoleAgentRole::Ceo,
            Some("global"),
            PolicyMutationScope::Project("mac-wechat-auto"),
        )
        .is_ok());

        // Project Explicit Agent can ONLY manage its own project
        assert!(authorize_policy_table_mutation(
            ConsoleAgentRole::Explicit,
            Some("mac-wechat-auto"),
            PolicyMutationScope::Project("mac-wechat-auto"),
        )
        .is_ok());
        assert!(authorize_policy_table_mutation(
            ConsoleAgentRole::Explicit,
            Some("mac-wechat-auto"),
            PolicyMutationScope::Global,
        )
        .is_err());
        assert!(authorize_policy_table_mutation(
            ConsoleAgentRole::Explicit,
            Some("mac-wechat-auto"),
            PolicyMutationScope::Project("humanagent"),
        )
        .is_err());

        // Implicit / Patrol / Memory / Auditor cannot mutate policy tables
        for denied_role in [
            ConsoleAgentRole::Implicit,
            ConsoleAgentRole::Patrol,
            ConsoleAgentRole::Memory,
            ConsoleAgentRole::Auditor,
        ] {
            assert!(authorize_policy_table_mutation(
                denied_role,
                Some("mac-wechat-auto"),
                PolicyMutationScope::Project("mac-wechat-auto"),
            )
            .is_err());
        }

        // Project override takes precedence over global override for that project only
        let mut ov = RuntimePolicyTableOverride::default();
        ov.role_sandbox_unrestricted
            .insert("implicit".to_string(), false);
        let mut proj_ov = ProjectPolicyOverride::default();
        proj_ov
            .role_sandbox_unrestricted
            .insert("implicit".to_string(), true);
        ov.project_overrides
            .insert("mac-wechat-auto".to_string(), proj_ov);
        assert!(resolve_effective_role_sandbox_unrestricted_for_project(
            ConsoleAgentRole::Implicit,
            Some("mac-wechat-auto"),
            &ov
        ));
        assert!(!resolve_effective_role_sandbox_unrestricted_for_project(
            ConsoleAgentRole::Implicit,
            Some("other-project"),
            &ov
        ));
    }
}
