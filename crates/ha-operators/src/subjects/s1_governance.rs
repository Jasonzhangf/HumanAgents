//! S1 Workspace Governance: adjudicates `policy.manage` mutations.
//!
//! `S1PolicyGovernanceChip` = `ValidateScope -> AdjudicatePolicyAuthority -> BuildPolicyAction`.
//! Scope and action wire names are resolved through the shared AppSDK Table Engine; authority is
//! decided by `authorize_policy_table_mutation` over `ROLE_SCOPE_AND_TOOL_TABLE`. Read-only
//! `inspect` is not a mutation and does not enter this chip.

use crate::chip::{Chain3, ChipEffect, ChipStepMeta, Composite, TypedChip};
use crate::fsm::{authorize_policy_table_mutation, format_agent_error, AgentErrorCode, PolicyMutationScope};
use ha_types::{
    AuthorizedPolicyPlan, AuthorizedPolicyScope, PolicyActionKind, PolicyMutationRequest,
    PolicyScope, ValidatedPolicyScope,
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
}
