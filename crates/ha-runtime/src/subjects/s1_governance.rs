//! S1 Workspace Governance runtime Subject (`S1_WORKSPACE_GOVERNANCE`, layer `L0Base`).
//!
//! Every `policy.manage` mutation is adjudicated here through the single
//! `S1_POLICY_GOVERNANCE` chip (`ValidateScope -> AdjudicatePolicyAuthority -> BuildPolicyAction`,
//! graph `docs/dagpipe/graphs/s1-policy-governance.graph.json`). Callers apply only the returned
//! `AuthorizedPolicyPlan`; they do not re-decide scope, authority, or action.

use ha_operators::subjects::s1_governance::{
    s1_policy_governance, s1_workspace_create, DEFAULT_S1_POLICY_GOVERNANCE_TABLE,
    DEFAULT_S1_WORKSPACE_CREATE_POLICY_TABLE,
};
use ha_types::{
    AdmittedWorkspaceCreate, AuthorizedPolicyPlan, PolicyMutationRequest, WorkspaceCreateRequest,
};
use pipeline_runtime::ontology::CompositeChip;

/// Adjudicates one policy mutation request into an executable plan, or the first rejection.
pub fn adjudicate_policy_mutation(request: PolicyMutationRequest) -> Result<AuthorizedPolicyPlan, String> {
    s1_policy_governance().run(&DEFAULT_S1_POLICY_GOVERNANCE_TABLE, request)
}

/// Adjudicates one `workspace.create` request into an executable workspace creation plan.
pub fn admit_workspace_create(
    request: WorkspaceCreateRequest,
) -> Result<AdmittedWorkspaceCreate, String> {
    s1_workspace_create().run(&DEFAULT_S1_WORKSPACE_CREATE_POLICY_TABLE, request)
}
