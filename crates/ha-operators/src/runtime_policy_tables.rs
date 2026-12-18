//! Pure runtime policy tables sunk from `ha-runtime` into the zero-IO operator layer.
//! Runtime modules keep only IO/state binding and look up decisions here.

use appsdk_table_engine::find_rule;
use crate::cluster_op::ClusterNodeRole;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClusterLeaseTickAction {
    PromoteLocalToActiveCeo,
    BroadcastCeoHeartbeat,
    SendInfraSyncToActiveCeo,
    Noop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClusterLeaseTickFacts {
    pub role: ClusterNodeRole,
    pub lease_should_elect: bool,
    pub has_configured_ceo_url: bool,
    pub has_active_ceo_node: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClusterLeaseTickRule {
    pub role: ClusterNodeRole,
    pub lease_should_elect: Option<bool>,
    pub has_configured_ceo_url: Option<bool>,
    pub has_active_ceo_node: Option<bool>,
    pub action: ClusterLeaseTickAction,
}

// @table:decisions object=ClusterLeaseTick module=cluster-lease
pub const CLUSTER_LEASE_TICK_TABLE: &[ClusterLeaseTickRule] = &[
    ClusterLeaseTickRule {
        role: ClusterNodeRole::ActiveCeo,
        lease_should_elect: None,
        has_configured_ceo_url: None,
        has_active_ceo_node: None,
        action: ClusterLeaseTickAction::BroadcastCeoHeartbeat,
    },
    ClusterLeaseTickRule {
        role: ClusterNodeRole::LocalPresident,
        lease_should_elect: Some(true),
        has_configured_ceo_url: Some(false),
        has_active_ceo_node: None,
        action: ClusterLeaseTickAction::PromoteLocalToActiveCeo,
    },
    ClusterLeaseTickRule {
        role: ClusterNodeRole::LocalPresident,
        lease_should_elect: Some(true),
        has_configured_ceo_url: Some(true),
        has_active_ceo_node: Some(true),
        action: ClusterLeaseTickAction::SendInfraSyncToActiveCeo,
    },
    ClusterLeaseTickRule {
        role: ClusterNodeRole::LocalPresident,
        lease_should_elect: Some(true),
        has_configured_ceo_url: Some(true),
        has_active_ceo_node: Some(false),
        action: ClusterLeaseTickAction::Noop,
    },
    ClusterLeaseTickRule {
        role: ClusterNodeRole::LocalPresident,
        lease_should_elect: Some(false),
        has_configured_ceo_url: None,
        has_active_ceo_node: Some(true),
        action: ClusterLeaseTickAction::SendInfraSyncToActiveCeo,
    },
    ClusterLeaseTickRule {
        role: ClusterNodeRole::LocalPresident,
        lease_should_elect: Some(false),
        has_configured_ceo_url: None,
        has_active_ceo_node: Some(false),
        action: ClusterLeaseTickAction::Noop,
    },
];

pub fn evaluate_cluster_lease_tick_with_rules(
    rules: &[ClusterLeaseTickRule],
    facts: ClusterLeaseTickFacts,
) -> Result<ClusterLeaseTickAction, &'static str> {
    find_rule(rules, |rule| {
        rule.role == facts.role
            && rule
                .lease_should_elect
                .is_none_or(|expected| expected == facts.lease_should_elect)
            && rule
                .has_configured_ceo_url
                .is_none_or(|expected| expected == facts.has_configured_ceo_url)
            && rule
                .has_active_ceo_node
                .is_none_or(|expected| expected == facts.has_active_ceo_node)
    })?
    .map(|rule| rule.action)
    .ok_or("TABLE_NO_MATCH")
}

/// Shared persistence scope policy for external CLI sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtCliSessionPolicy {
    Reusable,
    Isolated,
}

// @table:decisions object=ExtCliSessionPolicy module=ext_cli_common
pub const EXT_CLI_SESSION_POLICY_TABLE: &[(bool, ExtCliSessionPolicy)] = &[
    (false, ExtCliSessionPolicy::Reusable),
    (true, ExtCliSessionPolicy::Isolated),
];

pub fn ext_cli_session_policy(has_transient_prompt: bool) -> ExtCliSessionPolicy {
    find_rule(EXT_CLI_SESSION_POLICY_TABLE, |r| r.0 == has_transient_prompt)
        .expect("EXT_CLI_SESSION_POLICY_TABLE rules must be disjoint")
        .expect("EXT_CLI_SESSION_POLICY_TABLE must be exhaustive")
        .1
}
