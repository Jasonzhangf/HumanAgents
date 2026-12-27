use crate::node_registry_op::{ManualNodeEntry, NodeAdminOverride, NodeCapabilityManifest};
use crate::runtime_policy_tables::{cluster_node_role_from_fsm, cluster_node_role_to_fsm};
use crate::storage_pool_op::StorageRoutingPolicy;
use crate::system_metrics_op::{PowerModeConfig, SystemMetricsSnapshot, ThrottleDecision};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const CLUSTER_PROTOCOL_VERSION: &str = "ha.infra.sync.v1";
pub const CLUSTER_TICKET_DISPATCH_PROTOCOL: &str = "ha.ticket.dispatch.v1";
pub const CLUSTER_TICKET_REPORT_PROTOCOL: &str = "ha.ticket.report.v1";
pub const DEFAULT_HEARTBEAT_INTERVAL_MS: u64 = 15_000;
pub const DEFAULT_CEO_LEASE_TTL_MS: u64 = 45_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClusterNodeRole {
    ActiveCeo,
    #[serde(alias = "local_president")]
    NodeMaster,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteProjectSummary {
    pub project_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub live_tasks: usize,
    pub waiting_tasks: usize,
    pub total_tasks: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClusterPeerState {
    pub node_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub os: String,
    pub arch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailscale_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub udp_candidates: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_version: Option<String>,
    pub role: ClusterNodeRole,
    pub lease_epoch: u64,
    pub sync_version: u64,
    pub last_seen_ms: u64,
    pub online: bool,
    pub live_tasks: usize,
    pub waiting_tasks: usize,
    pub open_tickets: usize,
    #[serde(default)]
    pub projects: Vec<RemoteProjectSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_metrics: Option<SystemMetricsSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power_mode: Option<PowerModeConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub throttle: Option<ThrottleDecision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability_manifest: Option<NodeCapabilityManifest>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CrossMachineTicketStatus {
    Dispatched,
    Accepted,
    Completed,
    Blocked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrossMachineTicketRecord {
    pub ticket_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_ticket_id: Option<String>,
    pub issuer_node_id: String,
    pub target_node_id: String,
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    pub title: String,
    pub directive: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub bug_ids: Vec<String>,
    pub status: CrossMachineTicketStatus,
    pub lease_epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_report_idempotency_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_report_delivery_outcome: Option<ha_types::DeliveryOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_report_review_receipt: Option<ha_types::ReviewReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_report_delivery_proof: Option<ha_types::RemoteDeliveryProof>,
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClusterTicketDispatch {
    pub protocol: String,
    pub message_id: String,
    pub idempotency_key: String,
    pub ticket_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_ticket_id: Option<String>,
    pub issuer_node_id: String,
    pub target_node_id: String,
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    pub title: String,
    pub directive: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub bug_ids: Vec<String>,
    pub lease_epoch: u64,
    pub sent_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClusterTicketReport {
    pub protocol: String,
    pub message_id: String,
    pub idempotency_key: String,
    pub ticket_id: String,
    pub origin_node_id: String,
    pub executor_node_id: String,
    pub project_id: String,
    /// Strictly 2 return cases from Local President / Implicit executor: "completed" | "blocked"
    pub status: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_outcome: Option<ha_types::DeliveryOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_receipt: Option<ha_types::ReviewReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_proof: Option<ha_types::RemoteDeliveryProof>,
    pub lease_epoch: u64,
    pub sent_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingClusterOutboxItem {
    pub id: String,
    pub target_node_id: String,
    pub topic: String,
    pub payload: serde_json::Value,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClusterState {
    pub local_node_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub role: ClusterNodeRole,
    pub lease_epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_ceo_node_id: Option<String>,
    pub last_ceo_heartbeat_ms: u64,
    pub sync_version: u64,
    #[serde(default)]
    pub peers: BTreeMap<String, ClusterPeerState>,
    #[serde(default)]
    pub remote_tickets: BTreeMap<String, CrossMachineTicketRecord>,
    #[serde(default)]
    pub pending_outbox: Vec<PendingClusterOutboxItem>,
    #[serde(default)]
    pub registry_version: u64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub node_overrides: BTreeMap<String, NodeAdminOverride>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub manual_nodes: BTreeMap<String, ManualNodeEntry>,
    #[serde(default)]
    pub storage_routing: StorageRoutingPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observer_node_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClusterEnvelopeKind {
    NodeOnline,
    CeoHeartbeat,
    CeoElect,
    CeoHandover,
    InfraSyncSnapshot,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClusterEnvelope {
    pub protocol: String,
    pub message_id: String,
    pub idempotency_key: String,
    pub kind: ClusterEnvelopeKind,
    pub from_node_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub lease_epoch: u64,
    pub sync_version: u64,
    pub sent_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<ClusterNodeRole>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailscale_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub udp_candidates: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_version: Option<String>,
    #[serde(default)]
    pub live_tasks: usize,
    #[serde(default)]
    pub waiting_tasks: usize,
    #[serde(default)]
    pub open_tickets: usize,
    #[serde(default)]
    pub projects: Vec<RemoteProjectSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_metrics: Option<SystemMetricsSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power_mode: Option<PowerModeConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub throttle: Option<ThrottleDecision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability_manifest: Option<NodeCapabilityManifest>,
    #[serde(default)]
    pub registry_version: u64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub node_overrides: BTreeMap<String, NodeAdminOverride>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub manual_nodes: BTreeMap<String, ManualNodeEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_routing: Option<StorageRoutingPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observer_node_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvelopeApplyOutcome {
    Accepted { demoted_to_president: bool },
    RejectedStaleEpoch { current_epoch: u64, incoming_epoch: u64 },
    IgnoredSelf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeaseCheckOutcome {
    Healthy,
    ShouldElect { next_epoch: u64 },
}

/// Validates that an incoming fencing token (`incoming_epoch`) is not stale compared to `local_epoch`.
pub fn is_valid_epoch(incoming_epoch: u64, local_epoch: u64) -> bool {
    incoming_epoch >= local_epoch
}

/// Promotes the local node from `NodeMaster` to `ActiveCeo`, monotonically incrementing
/// `lease_epoch` above any known peer epoch so old Active CEOs immediately fence & demote.
pub fn promote_to_active_ceo(state: &mut ClusterState, now_ms: u64) -> u64 {
    let max_peer_epoch = state
        .peers
        .values()
        .map(|p| p.lease_epoch)
        .max()
        .unwrap_or(0);
    let base_epoch = state.lease_epoch.max(max_peer_epoch);
    let current_role = crate::runtime_policy_tables::cluster_node_role_to_fsm(state.role);
    let decision = crate::fsm::evaluate_cluster_lease_transition(
        current_role,
        base_epoch,
        crate::fsm::ClusterLeaseEvent::ManualPromote,
    );
    state.lease_epoch = decision.next_epoch;
    state.role = crate::runtime_policy_tables::cluster_node_role_from_fsm(decision.next_role);
    state.active_ceo_node_id = Some(state.local_node_id.clone());
    state.last_ceo_heartbeat_ms = now_ms;
    decision.next_epoch
}

/// Evaluates whether the Active CEO lease timed out. Automatic self-election is permanently
/// disabled: only the account administrator can designate `ActiveCeo`.
pub fn evaluate_lease_timeout(
    state: &ClusterState,
    now_ms: u64,
    ttl_ms: u64,
) -> LeaseCheckOutcome {
    let max_peer_epoch = state
        .peers
        .values()
        .map(|p| p.lease_epoch)
        .max()
        .unwrap_or(0);
    let base_epoch = state.lease_epoch.max(max_peer_epoch);
    let current_role = crate::runtime_policy_tables::cluster_node_role_to_fsm(state.role);
    let (eff_now, eff_last) = if state.active_ceo_node_id.is_none() {
        (ttl_ms, 0)
    } else {
        (now_ms, state.last_ceo_heartbeat_ms)
    };
    let decision = crate::fsm::evaluate_cluster_lease_transition(
        current_role,
        base_epoch,
        crate::fsm::ClusterLeaseEvent::LeaseTimeoutCheck {
            now_ms: eff_now,
            last_heartbeat_ms: eff_last,
            lease_ttl_ms: ttl_ms,
        },
    );
    if decision.changed && decision.next_role == crate::fsm::ClusterRoleState::ActiveCeo {
        LeaseCheckOutcome::ShouldElect {
            next_epoch: decision.next_epoch,
        }
    } else {
        LeaseCheckOutcome::Healthy
    }
}

// @table:decisions object=ClusterEnvelopeKindPolicy module=cluster_op
const CLUSTER_ENVELOPE_KIND_POLICY_TABLE: &[(ClusterEnvelopeKind, bool)] = &[
    (ClusterEnvelopeKind::NodeOnline, false),
    (ClusterEnvelopeKind::CeoHeartbeat, true),
    (ClusterEnvelopeKind::CeoElect, true),
    (ClusterEnvelopeKind::CeoHandover, true),
    (ClusterEnvelopeKind::InfraSyncSnapshot, false),
];

fn is_leadership_envelope_kind(kind: ClusterEnvelopeKind) -> bool {
    appsdk_table_engine::find_rule(CLUSTER_ENVELOPE_KIND_POLICY_TABLE, |r| r.0 == kind)
        .expect("CLUSTER_ENVELOPE_KIND_POLICY_TABLE must be conflict-free")
        .expect("CLUSTER_ENVELOPE_KIND_POLICY_TABLE covers every ClusterEnvelopeKind")
        .1
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClusterEpochRelation {
    Less,
    Equal,
    Greater,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClusterLeadershipApplyAction {
    None,
    RejectStaleEpoch,
    ApplyRemoteCeoFsm,
    AdoptSameEpochCeo,
    TieBreakDemoteFsm,
}

#[derive(Debug, Clone, Copy)]
struct ClusterLeadershipDecisionRow {
    is_leadership: bool,
    epoch_relation: Option<ClusterEpochRelation>,
    peer_claims_ceo: Option<bool>,
    local_role: Option<ClusterNodeRole>,
    incoming_node_higher: Option<bool>,
    action: ClusterLeadershipApplyAction,
}

// @table:decisions object=ClusterLeadershipDecision module=cluster_op
const CLUSTER_LEADERSHIP_DECISION_TABLE: &[ClusterLeadershipDecisionRow] = &[
    ClusterLeadershipDecisionRow {
        is_leadership: false,
        epoch_relation: None,
        peer_claims_ceo: None,
        local_role: None,
        incoming_node_higher: None,
        action: ClusterLeadershipApplyAction::None,
    },
    ClusterLeadershipDecisionRow {
        is_leadership: true,
        epoch_relation: Some(ClusterEpochRelation::Less),
        peer_claims_ceo: None,
        local_role: None,
        incoming_node_higher: None,
        action: ClusterLeadershipApplyAction::RejectStaleEpoch,
    },
    ClusterLeadershipDecisionRow {
        is_leadership: true,
        epoch_relation: None,
        peer_claims_ceo: Some(false),
        local_role: None,
        incoming_node_higher: None,
        action: ClusterLeadershipApplyAction::None,
    },
    ClusterLeadershipDecisionRow {
        is_leadership: true,
        epoch_relation: Some(ClusterEpochRelation::Greater),
        peer_claims_ceo: Some(true),
        local_role: None,
        incoming_node_higher: None,
        action: ClusterLeadershipApplyAction::ApplyRemoteCeoFsm,
    },
    ClusterLeadershipDecisionRow {
        is_leadership: true,
        epoch_relation: Some(ClusterEpochRelation::Equal),
        peer_claims_ceo: Some(true),
        local_role: Some(ClusterNodeRole::NodeMaster),
        incoming_node_higher: None,
        action: ClusterLeadershipApplyAction::AdoptSameEpochCeo,
    },
    ClusterLeadershipDecisionRow {
        is_leadership: true,
        epoch_relation: Some(ClusterEpochRelation::Equal),
        peer_claims_ceo: Some(true),
        local_role: Some(ClusterNodeRole::ActiveCeo),
        incoming_node_higher: Some(true),
        action: ClusterLeadershipApplyAction::TieBreakDemoteFsm,
    },
    ClusterLeadershipDecisionRow {
        is_leadership: true,
        epoch_relation: Some(ClusterEpochRelation::Equal),
        peer_claims_ceo: Some(true),
        local_role: Some(ClusterNodeRole::ActiveCeo),
        incoming_node_higher: Some(false),
        action: ClusterLeadershipApplyAction::None,
    },
];

fn resolve_cluster_leadership_action(
    env: &ClusterEnvelope,
    state: &ClusterState,
    is_leadership: bool,
) -> ClusterLeadershipApplyAction {
    let epoch_relation = match env.lease_epoch.cmp(&state.lease_epoch) {
        std::cmp::Ordering::Less => ClusterEpochRelation::Less,
        std::cmp::Ordering::Equal => ClusterEpochRelation::Equal,
        std::cmp::Ordering::Greater => ClusterEpochRelation::Greater,
    };
    let peer_claims_ceo = env.role.unwrap_or(ClusterNodeRole::ActiveCeo) == ClusterNodeRole::ActiveCeo;
    let incoming_node_higher = env.from_node_id > state.local_node_id;
    let refs = CLUSTER_LEADERSHIP_DECISION_TABLE.iter().collect::<Vec<_>>();
    appsdk_table_engine::decide(
        &refs,
        appsdk_table_engine::Mode::Ordered,
        |r| {
            r.is_leadership == is_leadership
                && r.epoch_relation.map_or(true, |v| v == epoch_relation)
                && r.peer_claims_ceo.map_or(true, |v| v == peer_claims_ceo)
                && r.local_role.map_or(true, |v| v == state.role)
                && r.incoming_node_higher.map_or(true, |v| v == incoming_node_higher)
        },
        |r| Ok(*r),
    )
    .expect("CLUSTER_LEADERSHIP_DECISION_TABLE evaluation failed")
    .into_iter()
    .next()
    .expect("CLUSTER_LEADERSHIP_DECISION_TABLE is total")
    .action
}

fn cluster_node_to_fsm_role(role: ClusterNodeRole) -> crate::fsm::ClusterRoleState {
    cluster_node_role_to_fsm(role)
}

fn cluster_fsm_role_to_node(role: crate::fsm::ClusterRoleState) -> ClusterNodeRole {
    cluster_node_role_from_fsm(role)
}

/// Applies an incoming `ha.infra.sync.v1` envelope deterministically:
/// - Rejects stale-epoch leadership/handover/heartbeat messages from split-brain old CEOs.
/// - Immediately demotes a local `ActiveCeo` to `NodeMaster` when a higher `lease_epoch`
///   `ActiveCeo` heartbeat, election, or handover arrives.
/// - Monotonically reconciles peer project/task/ticket state snapshots at the infrastructure layer
///   (zero LLM turns).
pub fn apply_cluster_envelope(
    state: &mut ClusterState,
    env: &ClusterEnvelope,
    now_ms: u64,
) -> EnvelopeApplyOutcome {
    if env.from_node_id == state.local_node_id {
        return EnvelopeApplyOutcome::IgnoredSelf;
    }

    let is_leadership_msg = is_leadership_envelope_kind(env.kind);
    if is_leadership_msg && !is_valid_epoch(env.lease_epoch, state.lease_epoch) {
        return EnvelopeApplyOutcome::RejectedStaleEpoch {
            current_epoch: state.lease_epoch,
            incoming_epoch: env.lease_epoch,
        };
    }

    let mut demoted_to_president = false;
    match resolve_cluster_leadership_action(env, state, is_leadership_msg) {
        ClusterLeadershipApplyAction::None => {}
        ClusterLeadershipApplyAction::RejectStaleEpoch => {
            return EnvelopeApplyOutcome::RejectedStaleEpoch {
                current_epoch: state.lease_epoch,
                incoming_epoch: env.lease_epoch,
            };
        }
        ClusterLeadershipApplyAction::ApplyRemoteCeoFsm => {
            let current_role = cluster_node_to_fsm_role(state.role);
            let decision = crate::fsm::evaluate_cluster_lease_transition(
                current_role,
                state.lease_epoch,
                crate::fsm::ClusterLeaseEvent::RemoteCeoHeartbeat {
                    remote_epoch: env.lease_epoch,
                },
            );
            if decision.changed {
                demoted_to_president = state.role == ClusterNodeRole::ActiveCeo
                    && decision.next_role == crate::fsm::ClusterRoleState::NodeMaster;
                state.role = cluster_fsm_role_to_node(decision.next_role);
                state.lease_epoch = decision.next_epoch;
                state.active_ceo_node_id = Some(env.from_node_id.clone());
                state.last_ceo_heartbeat_ms = now_ms;
            }
        }
        ClusterLeadershipApplyAction::AdoptSameEpochCeo => {
            state.active_ceo_node_id = Some(env.from_node_id.clone());
            state.last_ceo_heartbeat_ms = now_ms;
        }
        ClusterLeadershipApplyAction::TieBreakDemoteFsm => {
            let current_role = cluster_node_to_fsm_role(state.role);
            let demote = crate::fsm::evaluate_cluster_lease_transition(
                current_role,
                state.lease_epoch,
                crate::fsm::ClusterLeaseEvent::ManualDemote,
            );
            demoted_to_president = demote.changed;
            state.role = cluster_fsm_role_to_node(demote.next_role);
            state.lease_epoch = demote.next_epoch;
            state.active_ceo_node_id = Some(env.from_node_id.clone());
            state.last_ceo_heartbeat_ms = now_ms;
        }
    }

    // Reconcile peer infrastructure state (monotonic sync_version per peer)
    let entry = state
        .peers
        .entry(env.from_node_id.clone())
        .or_insert_with(|| ClusterPeerState {
            node_id: env.from_node_id.clone(),
            account_id: env.account_id.clone(),
            os: env.os.clone().unwrap_or_else(|| "unknown".into()),
            arch: env.arch.clone().unwrap_or_else(|| "unknown".into()),
            endpoint_url: env.endpoint_url.clone(),
            lan_endpoint: env.lan_endpoint.clone(),
            tailscale_endpoint: env.tailscale_endpoint.clone(),
            udp_candidates: env.udp_candidates.clone(),
            daemon_version: env.daemon_version.clone(),
            role: env.role.unwrap_or(ClusterNodeRole::NodeMaster),
            lease_epoch: env.lease_epoch,
            sync_version: 0,
            last_seen_ms: now_ms,
            online: true,
            live_tasks: 0,
            waiting_tasks: 0,
            open_tickets: 0,
            projects: Vec::new(),
            system_metrics: None,
            power_mode: None,
            throttle: None,
            capability_manifest: None,
        });

    entry.last_seen_ms = now_ms;
    entry.online = true;
    if env.lease_epoch >= entry.lease_epoch {
        entry.lease_epoch = env.lease_epoch;
        if let Some(r) = env.role {
            entry.role = r;
        }
    }
    if let Some(ref acct) = env.account_id {
        entry.account_id = Some(acct.clone());
    }
    if let Some(ref os) = env.os {
        entry.os = os.clone();
    }
    if let Some(ref arch) = env.arch {
        entry.arch = arch.clone();
    }
    if let Some(ref ep) = env.endpoint_url {
        let trimmed = ep.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            entry.endpoint_url = Some(trimmed.to_string());
        }
    }
    if let Some(ref ep) = env.lan_endpoint {
        let trimmed = ep.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            entry.lan_endpoint = Some(trimmed.to_string());
        }
    }
    if let Some(ref ep) = env.tailscale_endpoint {
        let trimmed = ep.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            entry.tailscale_endpoint = Some(trimmed.to_string());
        }
    }
    if !env.udp_candidates.is_empty() {
        entry.udp_candidates = env.udp_candidates.clone();
    }
    if let Some(ref ver) = env.daemon_version {
        let trimmed = ver.trim();
        if !trimmed.is_empty() {
            entry.daemon_version = Some(trimmed.to_string());
        }
    }
    if env.sync_version >= entry.sync_version {
        entry.sync_version = env.sync_version;
        entry.live_tasks = env.live_tasks;
        entry.waiting_tasks = env.waiting_tasks;
        entry.open_tickets = env.open_tickets;
        if !env.projects.is_empty() || env.kind == ClusterEnvelopeKind::InfraSyncSnapshot {
            entry.projects = env.projects.clone();
        }
        if env.system_metrics.is_some() {
            entry.system_metrics = env.system_metrics.clone();
        }
        if env.power_mode.is_some() {
            entry.power_mode = env.power_mode.clone();
        }
        if env.throttle.is_some() {
            entry.throttle = env.throttle.clone();
        }
        if env.capability_manifest.is_some() {
            entry.capability_manifest = env.capability_manifest.clone();
        }
    }

    // Replicate account-wide registry & default storage policy from the authoritative Active CEO
    // so every NodeMaster retains a fresh read-only cache for autonomous offline operation.
    let from_authoritative_ceo = env.role == Some(ClusterNodeRole::ActiveCeo)
        && state.role != ClusterNodeRole::ActiveCeo
        && state.active_ceo_node_id.as_deref() == Some(env.from_node_id.as_str())
        && env.registry_version > state.registry_version;
    if from_authoritative_ceo {
        state.registry_version = env.registry_version;
        state.node_overrides = env.node_overrides.clone();
        state.manual_nodes = env.manual_nodes.clone();
        if let Some(ref sr) = env.storage_routing {
            state.storage_routing = sr.clone();
        }
        state.observer_node_id = env.observer_node_id.clone();
    }

    EnvelopeApplyOutcome::Accepted {
        demoted_to_president,
    }
}

/// Marks peers whose `last_seen_ms` is older than `ttl_ms` as offline.
pub fn refresh_peer_liveness(state: &mut ClusterState, now_ms: u64, ttl_ms: u64) {
    for peer in state.peers.values_mut() {
        peer.online = now_ms.saturating_sub(peer.last_seen_ms) <= ttl_ms;
    }
}

/// Records an incoming cross-machine Ticket dispatch on a `NodeMaster` (or target node).
/// Rejects stale `lease_epoch` from partitioned old Active CEOs, and deduplicates by `ticket_id`.
/// Returns `Ok(true)` if newly accepted, `Ok(false)` if already recorded (idempotent).
pub fn record_incoming_ticket_dispatch(
    state: &mut ClusterState,
    dispatch: &ClusterTicketDispatch,
    local_task_id: Option<String>,
    now_ms: u64,
) -> Result<bool, String> {
    if dispatch.protocol != CLUSTER_TICKET_DISPATCH_PROTOCOL
        || dispatch.target_node_id != state.local_node_id
        || dispatch.ticket_id.trim().is_empty()
        || dispatch.issuer_node_id.trim().is_empty()
    {
        return Err("invalid ticket dispatch protocol, target, or origin identity".into());
    }
    if let Some(existing) = state.remote_tickets.get(&dispatch.ticket_id) {
        if existing.issuer_node_id != dispatch.issuer_node_id
            || existing.target_node_id != dispatch.target_node_id
            || existing.project_id != dispatch.project_id
            || existing.title != dispatch.title
            || existing.directive != dispatch.directive
            || existing.lease_epoch != dispatch.lease_epoch
        {
            return Err("ticket dispatch identity conflicts with original delegation".into());
        }
        // A persisted v1 dispatch from before `kind` and `bugIds` were added can only
        // replay an already recorded delegation. It cannot create a new Ticket because
        // those archived admission facts are absent from the old payload.
        if dispatch.kind.is_empty() && dispatch.bug_ids.is_empty() {
            return Ok(false);
        }
        if existing.kind != dispatch.kind || existing.bug_ids != dispatch.bug_ids {
            return Err("ticket dispatch classification conflicts with original delegation".into());
        }
        return Ok(false);
    }
    if !is_valid_epoch(dispatch.lease_epoch, state.lease_epoch) {
        return Err(format!(
            "stale_epoch: dispatch leaseEpoch {} < local leaseEpoch {}",
            dispatch.lease_epoch, state.lease_epoch
        ));
    }
    if dispatch.lease_epoch > state.lease_epoch {
        state.lease_epoch = dispatch.lease_epoch;
        if dispatch.issuer_node_id != state.local_node_id {
            state.role = ClusterNodeRole::NodeMaster;
            state.active_ceo_node_id = Some(dispatch.issuer_node_id.clone());
            state.last_ceo_heartbeat_ms = now_ms;
        }
    }
    if dispatch.kind.trim().is_empty() {
        return Err("legacy ticket dispatch has no recorded delegation to replay".into());
    }
    crate::fsm::evaluate_dispatch_kind_admission(Some(&dispatch.kind), None, None, None, None)?;
    state.remote_tickets.insert(
        dispatch.ticket_id.clone(),
        CrossMachineTicketRecord {
            ticket_id: dispatch.ticket_id.clone(),
            parent_ticket_id: dispatch.parent_ticket_id.clone(),
            issuer_node_id: dispatch.issuer_node_id.clone(),
            target_node_id: dispatch.target_node_id.clone(),
            project_id: dispatch.project_id.clone(),
            project_name: dispatch.project_name.clone(),
            title: dispatch.title.clone(),
            directive: dispatch.directive.clone(),
            kind: dispatch.kind.clone(),
            bug_ids: dispatch.bug_ids.clone(),
            status: CrossMachineTicketStatus::Accepted,
            lease_epoch: dispatch.lease_epoch,
            local_task_id,
            summary: None,
            block_reason: None,
            last_report_idempotency_key: None,
            last_report_delivery_outcome: None,
            last_report_review_receipt: None,
            last_report_delivery_proof: None,
            updated_at_ms: now_ms,
        },
    );
    Ok(true)
}

/// Applies a cross-machine Ticket return report (`completed` or `blocked`) back on the issuer node.
/// Strictly enforces the 2-case return contract and `lease_epoch` fencing.
pub fn apply_ticket_report(
    state: &mut ClusterState,
    report: &ClusterTicketReport,
    now_ms: u64,
) -> Result<CrossMachineTicketStatus, String> {
    if report.protocol != CLUSTER_TICKET_REPORT_PROTOCOL
        || report.ticket_id.trim().is_empty()
        || report.message_id.trim().is_empty()
        || report.idempotency_key.trim().is_empty()
    {
        return Err("invalid ticket report protocol, origin, or message identity".into());
    }
    if !is_valid_epoch(report.lease_epoch, state.lease_epoch) {
        return Err(format!(
            "stale_epoch: report leaseEpoch {} < local leaseEpoch {}",
            report.lease_epoch, state.lease_epoch
        ));
    }
    let normalized_status = report.status.trim().to_ascii_lowercase();
    let ticket_op = crate::runtime_policy_tables::parse_cluster_ticket_report_op(&normalized_status)
        .ok_or_else(|| {
            format!(
                "invalid_report_status: expected 'completed' or 'blocked', got '{normalized_status}'"
            )
        })?;
    if report.summary.trim().is_empty() {
        return Err("invalid_report_summary: summary must be non-empty".into());
    }
    let rec = state
        .remote_tickets
        .get_mut(&report.ticket_id)
        .ok_or_else(|| "ticket report has no matching origin delegation".to_string())?;
    if rec.issuer_node_id != report.origin_node_id
        || rec.target_node_id != report.executor_node_id
        || (state.local_node_id != report.origin_node_id && state.local_node_id != report.executor_node_id)
        || rec.project_id != report.project_id
        || rec.lease_epoch != report.lease_epoch
    {
        return Err("ticket report conflicts with original delegation identity".into());
    }
    if rec.last_report_idempotency_key.as_deref() == Some(report.idempotency_key.as_str()) {
        if rec.summary.as_deref() == Some(report.summary.as_str())
            && rec.block_reason == report.block_reason
            && rec.last_report_delivery_outcome == report.delivery_outcome
            && rec.last_report_review_receipt == report.review_receipt
            && rec.last_report_delivery_proof == report.delivery_proof
            && rec.status == match ticket_op {
                crate::fsm::CrossMachineTicketOp::Complete => CrossMachineTicketStatus::Completed,
                crate::fsm::CrossMachineTicketOp::Block => CrossMachineTicketStatus::Blocked,
                crate::fsm::CrossMachineTicketOp::Accept => CrossMachineTicketStatus::Accepted,
            }
        {
            return Ok(rec.status);
        }
        return Err("ticket report idempotency key conflicts with persisted result".into());
    }
    let admission = crate::fsm::classify_ticket_dispatch_kind(&rec.kind)?;
    if report.status.trim().eq_ignore_ascii_case("completed") && admission.requires_review {
        crate::review_op::adjudicate_remote_engineering_delivery(
            &rec.kind,
            &report.project_id,
            report.delivery_outcome,
            report.delivery_proof.as_ref(),
            report.review_receipt.as_ref(),
        )?;
    }
    let next_status = crate::fsm::evaluate_cross_machine_ticket_transition(rec.status, ticket_op)?;
    *rec = CrossMachineTicketRecord {
        status: next_status,
        summary: Some(report.summary.clone()),
        block_reason: report.block_reason.clone(),
        last_report_idempotency_key: Some(report.idempotency_key.clone()),
        last_report_delivery_outcome: report.delivery_outcome,
        last_report_review_receipt: report.review_receipt.clone(),
        last_report_delivery_proof: report.delivery_proof.clone(),
        updated_at_ms: now_ms,
        ..rec.clone()
    };
    Ok(next_status)
}

/// Enqueues an outbound cluster message for durable delivery when a peer is offline or unreachable.
pub fn enqueue_outbox_item(state: &mut ClusterState, item: PendingClusterOutboxItem) {
    if state.pending_outbox.iter().any(|x| x.id == item.id) {
        return;
    }
    state.pending_outbox.push(item);
}


const CLUSTER_WORKSPACE_CEO_ALIASES: &[&str] = &["ceo", "全局", "总控"];

pub fn is_cluster_ceo_workspace_alias(alias: &str) -> bool {
    let lower = alias.to_ascii_lowercase();
    CLUSTER_WORKSPACE_CEO_ALIASES.contains(&lower.as_str())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClusterTargetKind {
    GlobalCeo,
    ProjectExplicit,
    WorkspaceRef,
}

#[derive(Clone, Copy)]
struct ClusterTargetKindRule {
    is_ceo_alias: Option<bool>,
    has_matched_project: Option<bool>,
    kind: ClusterTargetKind,
}

// @table:decisions object=ClusterTargetAddressKind module=cluster_op
const CLUSTER_TARGET_KIND_TABLE: &[ClusterTargetKindRule] = &[
    ClusterTargetKindRule {
        is_ceo_alias: Some(true),
        has_matched_project: None,
        kind: ClusterTargetKind::GlobalCeo,
    },
    ClusterTargetKindRule {
        is_ceo_alias: Some(false),
        has_matched_project: Some(true),
        kind: ClusterTargetKind::ProjectExplicit,
    },
    ClusterTargetKindRule {
        is_ceo_alias: Some(false),
        has_matched_project: Some(false),
        kind: ClusterTargetKind::WorkspaceRef,
    },
];

pub fn classify_cluster_target_agent_key(
    ws_or_proj: &str,
    peer: Option<&ClusterPeerState>,
) -> String {
    let is_ceo_alias = is_cluster_ceo_workspace_alias(ws_or_proj);
    let matched_project = if is_ceo_alias {
        None
    } else {
        peer.and_then(|p| {
            p.projects.iter().find(|proj| {
                proj.project_id.eq_ignore_ascii_case(ws_or_proj)
                    || proj.name.eq_ignore_ascii_case(ws_or_proj)
            })
        })
    };
    let opt_eq = |rule_val: Option<bool>, fact_val: bool| rule_val.is_none_or(|v| v == fact_val);
    let rule = appsdk_table_engine::find_rule(CLUSTER_TARGET_KIND_TABLE, |r| {
        opt_eq(r.is_ceo_alias, is_ceo_alias)
            && opt_eq(r.has_matched_project, matched_project.is_some())
    })
    .expect("CLUSTER_TARGET_KIND_TABLE unique")
    .expect("CLUSTER_TARGET_KIND_TABLE total");
    match rule.kind {
        ClusterTargetKind::GlobalCeo => ha_types::DEFAULT_CEO_AGENT_KEY.to_string(),
        ClusterTargetKind::ProjectExplicit => ha_types::agent_key_for_project(
            &matched_project.expect("matched project").project_id,
            ha_types::ConsoleAgentRole::Explicit,
        ),
        ClusterTargetKind::WorkspaceRef => format!("workspace:{ws_or_proj}"),
    }
}

