//! S1 Workspace Governance runtime Subject (`S1_WORKSPACE_GOVERNANCE`, layer `L0Base`).
//!
//! Every `policy.manage` mutation is adjudicated here through the single
//! `S1_POLICY_GOVERNANCE` chip (`ValidateScope -> AdjudicatePolicyAuthority -> BuildPolicyAction`,
//! graph `docs/dagpipe/graphs/s1-policy-governance.graph.json`). Callers apply only the returned
//! `AuthorizedPolicyPlan`; they do not re-decide scope, authority, or action.

use ha_operators::chip::TypedChip;
use ha_operators::subjects::s1_governance::S1_POLICY_GOVERNANCE;
use ha_types::{AuthorizedPolicyPlan, PolicyMutationRequest};

/// Adjudicates one policy mutation request into an executable plan, or the first rejection.
pub fn adjudicate_policy_mutation(request: PolicyMutationRequest) -> Result<AuthorizedPolicyPlan, String> {
    S1_POLICY_GOVERNANCE.run(&(), request)
}
