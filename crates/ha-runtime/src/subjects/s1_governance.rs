//! S1 Workspace Governance runtime Subject (`S1_WORKSPACE_GOVERNANCE`, layer `L0Base`).
//!
//! Every `policy.manage` mutation is adjudicated here through the single
//! `S1_POLICY_GOVERNANCE` chip (`ValidateScope -> AdjudicatePolicyAuthority -> BuildPolicyAction`,
//! graph `docs/dagpipe/graphs/s1-policy-governance.graph.json`). Callers apply only the returned
//! `AuthorizedPolicyPlan`; they do not re-decide scope, authority, or action.

use ha_operators::chip::TypedChip;
use ha_operators::subjects::s1_governance::{S1_POLICY_GOVERNANCE, S1_WORKSPACE_CREATE};
use ha_types::{
    AdmittedWorkspaceCreate, AuthorizedPolicyPlan, PolicyMutationRequest, WorkspaceCreateRequest,
};

/// Adjudicates one policy mutation request into an executable plan, or the first rejection.
pub fn adjudicate_policy_mutation(request: PolicyMutationRequest) -> Result<AuthorizedPolicyPlan, String> {
    S1_POLICY_GOVERNANCE.run(&(), request)
}

/// Adjudicates one `workspace.create` request into an executable workspace creation plan.
pub fn admit_workspace_create(
    request: WorkspaceCreateRequest,
) -> Result<AdmittedWorkspaceCreate, String> {
    S1_WORKSPACE_CREATE.run(&(), request)
}
