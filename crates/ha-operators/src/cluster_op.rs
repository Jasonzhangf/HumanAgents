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
    LocalPresident,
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

/// Promotes the local node from `LocalPresident` to `ActiveCeo`, monotonically incrementing
/// `lease_epoch` above any known peer epoch so old Active CEOs immediately fence & demote.
pub fn promote_to_active_ceo(state: &mut ClusterState, now_ms: u64) -> u64 {
    let max_peer_epoch = state
        .peers
        .values()
        .map(|p| p.lease_epoch)
        .max()
        .unwrap_or(0);
    let base_epoch = state.lease_epoch.max(max_peer_epoch);
    let current_role = match state.role {
        ClusterNodeRole::ActiveCeo => crate::fsm::ClusterRoleState::ActiveCeo,
        ClusterNodeRole::LocalPresident => crate::fsm::ClusterRoleState::LocalPresident,
    };
    let decision = crate::fsm::evaluate_cluster_lease_transition(
        current_role,
        base_epoch,
        crate::fsm::ClusterLeaseEvent::ManualPromote,
    );
    state.lease_epoch = decision.next_epoch;
    state.role = match decision.next_role {
        crate::fsm::ClusterRoleState::ActiveCeo => ClusterNodeRole::ActiveCeo,
        crate::fsm::ClusterRoleState::LocalPresident => ClusterNodeRole::LocalPresident,
    };
    state.active_ceo_node_id = Some(state.local_node_id.clone());
    state.last_ceo_heartbeat_ms = now_ms;
    decision.next_epoch
}

/// Evaluates whether a `LocalPresident` node should start an Active CEO election
/// because the current Active CEO has been silent beyond `ttl_ms` (default 45s).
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
    let current_role = match state.role {
        ClusterNodeRole::ActiveCeo => crate::fsm::ClusterRoleState::ActiveCeo,
        ClusterNodeRole::LocalPresident => crate::fsm::ClusterRoleState::LocalPresident,
    };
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

#[derive(Debug, Clone, Copy)]
struct ClusterEnvelopeKindPolicyRow {
    kind: ClusterEnvelopeKind,
    is_leadership: bool,
}

// @table:decisions object=ClusterEnvelopeKindPolicy module=cluster_op
const CLUSTER_ENVELOPE_KIND_POLICY_TABLE: &[ClusterEnvelopeKindPolicyRow] = &[
    ClusterEnvelopeKindPolicyRow { kind: ClusterEnvelopeKind::NodeOnline, is_leadership: false },
    ClusterEnvelopeKindPolicyRow { kind: ClusterEnvelopeKind::CeoHeartbeat, is_leadership: true },
    ClusterEnvelopeKindPolicyRow { kind: ClusterEnvelopeKind::CeoElect, is_leadership: true },
    ClusterEnvelopeKindPolicyRow { kind: ClusterEnvelopeKind::CeoHandover, is_leadership: true },
    ClusterEnvelopeKindPolicyRow { kind: ClusterEnvelopeKind::InfraSyncSnapshot, is_leadership: false },
];

fn is_leadership_envelope_kind(kind: ClusterEnvelopeKind) -> bool {
    appsdk_table_engine::find_rule(CLUSTER_ENVELOPE_KIND_POLICY_TABLE, |r| r.kind == kind)
        .expect("CLUSTER_ENVELOPE_KIND_POLICY_TABLE must be conflict-free")
        .expect("CLUSTER_ENVELOPE_KIND_POLICY_TABLE covers every ClusterEnvelopeKind")
        .is_leadership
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
        local_role: Some(ClusterNodeRole::LocalPresident),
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
    match role {
        ClusterNodeRole::ActiveCeo => crate::fsm::ClusterRoleState::ActiveCeo,
        ClusterNodeRole::LocalPresident => crate::fsm::ClusterRoleState::LocalPresident,
    }
}

fn cluster_fsm_role_to_node(role: crate::fsm::ClusterRoleState) -> ClusterNodeRole {
    match role {
        crate::fsm::ClusterRoleState::ActiveCeo => ClusterNodeRole::ActiveCeo,
        crate::fsm::ClusterRoleState::LocalPresident => ClusterNodeRole::LocalPresident,
    }
}

/// Applies an incoming `ha.infra.sync.v1` envelope deterministically:
/// - Rejects stale-epoch leadership/handover/heartbeat messages from split-brain old CEOs.
/// - Immediately demotes a local `ActiveCeo` to `LocalPresident` when a higher `lease_epoch`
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
                    && decision.next_role == crate::fsm::ClusterRoleState::LocalPresident;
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
            role: env.role.unwrap_or(ClusterNodeRole::LocalPresident),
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

/// Records an incoming cross-machine Ticket dispatch on a `LocalPresident` (or target node).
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
            state.role = ClusterNodeRole::LocalPresident;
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
    let ticket_op = match report.status.trim().to_ascii_lowercase().as_str() {
        "completed" => crate::fsm::CrossMachineTicketOp::Complete,
        "blocked" | "pending" => crate::fsm::CrossMachineTicketOp::Block,
        other => {
            return Err(format!(
                "invalid_report_status: expected 'completed' or 'blocked', got '{other}'"
            ))
        }
    };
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

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_state(id: &str, role: ClusterNodeRole, epoch: u64) -> ClusterState {
        ClusterState {
            local_node_id: id.into(),
            account_id: Some("jason".into()),
            role,
            lease_epoch: epoch,
            active_ceo_node_id: if role == ClusterNodeRole::ActiveCeo {
                Some(id.into())
            } else {
                Some("mac-studio".into())
            },
            last_ceo_heartbeat_ms: 1000,
            sync_version: 1,
            peers: BTreeMap::new(),
            remote_tickets: BTreeMap::new(),
            pending_outbox: Vec::new(),
        }
    }

    #[test]
    fn higher_epoch_handover_demotes_old_ceo_and_fences_stale_epoch() {
        let mut studio = mk_state("mac-studio", ClusterNodeRole::ActiveCeo, 1);
        let mut air = mk_state("macbookair", ClusterNodeRole::LocalPresident, 1);

        // macbookair promotes to Active CEO (epoch -> 2)
        let new_epoch = promote_to_active_ceo(&mut air, 5000);
        assert_eq!(new_epoch, 2);
        assert_eq!(air.role, ClusterNodeRole::ActiveCeo);

        // mac-studio receives handover from macbookair -> MUST immediately demote to LocalPresident
        let handover = ClusterEnvelope {
            protocol: CLUSTER_PROTOCOL_VERSION.into(),
            message_id: "m1".into(),
            idempotency_key: "handover:2".into(),
            kind: ClusterEnvelopeKind::CeoHandover,
            from_node_id: "macbookair".into(),
            to_node_id: None,
            account_id: Some("jason".into()),
            lease_epoch: 2,
            sync_version: 3,
            sent_at_ms: 5000,
            role: Some(ClusterNodeRole::ActiveCeo),
            os: Some("macos".into()),
            arch: Some("aarch64".into()),
            endpoint_url: Some("http://100.64.0.2:10086".into()),
            lan_endpoint: None,
            tailscale_endpoint: None,
            udp_candidates: vec![],
            daemon_version: Some("0.1.0".into()),
            live_tasks: 2,
            waiting_tasks: 0,
            open_tickets: 1,
            projects: vec![],
            system_metrics: None,
            power_mode: None,
            throttle: None,
        };
        let res = apply_cluster_envelope(&mut studio, &handover, 5050);
        assert_eq!(
            res,
            EnvelopeApplyOutcome::Accepted {
                demoted_to_president: true
            }
        );
        assert_eq!(studio.role, ClusterNodeRole::LocalPresident);
        assert_eq!(studio.lease_epoch, 2);
        assert_eq!(studio.active_ceo_node_id.as_deref(), Some("macbookair"));

        // Stale epoch 1 heartbeat from an old partitioned node MUST be rejected
        let stale = ClusterEnvelope {
            lease_epoch: 1,
            kind: ClusterEnvelopeKind::CeoHeartbeat,
            from_node_id: "old-node".into(),
            ..handover
        };
        assert_eq!(
            apply_cluster_envelope(&mut studio, &stale, 5100),
            EnvelopeApplyOutcome::RejectedStaleEpoch {
                current_epoch: 2,
                incoming_epoch: 1
            }
        );

        // Lease timeout (> 45s from last heartbeat at 5050ms -> 50050ms) triggers automatic election (epoch 3)
        assert_eq!(
            evaluate_lease_timeout(&studio, 50_000, DEFAULT_CEO_LEASE_TTL_MS),
            LeaseCheckOutcome::Healthy
        );
        assert_eq!(
            evaluate_lease_timeout(&studio, 50_100, DEFAULT_CEO_LEASE_TTL_MS),
            LeaseCheckOutcome::ShouldElect { next_epoch: 3 }
        );
    }

    #[test]
    fn cross_machine_ticket_dispatch_report_and_reconnect_outbox() {
        let mut studio = mk_state("mac-studio", ClusterNodeRole::ActiveCeo, 2);
        let mut air = mk_state("macbookair", ClusterNodeRole::LocalPresident, 2);

        let dispatch = ClusterTicketDispatch {
            protocol: CLUSTER_TICKET_DISPATCH_PROTOCOL.into(),
            message_id: "dm-1".into(),
            idempotency_key: "dispatch:tkt-ceo-0001:2".into(),
            ticket_id: "tkt-ceo-0001".into(),
            parent_ticket_id: None,
            issuer_node_id: "mac-studio".into(),
            target_node_id: "macbookair".into(),
            project_id: "proj-air-1".into(),
            project_name: Some("AirDemo".into()),
            title: "Run local checks".into(),
            directive: "Run cargo test on macbookair".into(),
            kind: "dev".into(),
            bug_ids: vec!["feat-air-1".into()],
            lease_epoch: 2,
            sent_at_ms: 10_000,
        };
        studio.remote_tickets.insert(dispatch.ticket_id.clone(), CrossMachineTicketRecord {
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
            status: CrossMachineTicketStatus::Dispatched,
            lease_epoch: dispatch.lease_epoch,
            local_task_id: None,
            summary: None,
            block_reason: None,
            last_report_idempotency_key: None,
            last_report_delivery_outcome: None,
            last_report_review_receipt: None,
            last_report_delivery_proof: None,
            updated_at_ms: 10_000,
        });

        // Duplicate delivery is idempotent
        assert_eq!(
            record_incoming_ticket_dispatch(&mut air, &dispatch, Some("task-air-1".into()), 10_050),
            Ok(true)
        );
        assert_eq!(
            record_incoming_ticket_dispatch(&mut air, &dispatch, Some("task-air-1".into()), 10_060),
            Ok(false)
        );

        // Stale epoch dispatch is rejected
        let stale_dispatch = ClusterTicketDispatch {
            ticket_id: "tkt-stale-1".into(),
            lease_epoch: 1,
            ..dispatch.clone()
        };
        assert!(record_incoming_ticket_dispatch(&mut air, &stale_dispatch, None, 10_070).is_err());

        // Persisted v1 payloads without the later admission fields may only replay an existing
        // delegation. They cannot create a new task from missing classification/archive facts.
        let mut old_payload = serde_json::to_value(&dispatch).unwrap();
        old_payload.as_object_mut().unwrap().remove("kind");
        old_payload.as_object_mut().unwrap().remove("bugIds");
        let old_dispatch: ClusterTicketDispatch = serde_json::from_value(old_payload).unwrap();
        assert_eq!(record_incoming_ticket_dispatch(&mut air, &old_dispatch, None, 10_071), Ok(false));
        let mut reconnected_air = air.clone();
        reconnected_air.lease_epoch = 3;
        assert_eq!(record_incoming_ticket_dispatch(&mut reconnected_air, &old_dispatch, None, 10_071), Ok(false),
            "a persisted exact delegation must replay idempotently after lease advancement");
        let mut empty_air = mk_state("macbookair", ClusterNodeRole::LocalPresident, 2);
        assert!(record_incoming_ticket_dispatch(&mut empty_air, &old_dispatch, None, 10_072)
            .unwrap_err().contains("no recorded delegation"));

        // Report back with blocked reason to Active CEO
        let report = ClusterTicketReport {
            protocol: CLUSTER_TICKET_REPORT_PROTOCOL.into(),
            message_id: "rm-1".into(),
            idempotency_key: "report:tkt-ceo-0001:blocked".into(),
            ticket_id: "tkt-ceo-0001".into(),
            origin_node_id: "mac-studio".into(),
            executor_node_id: "macbookair".into(),
            project_id: "proj-air-1".into(),
            status: "blocked".into(),
            summary: "Need API key on macbookair".into(),
            block_reason: Some("Missing provider credential".into()),
            delivery_outcome: None,
            review_receipt: None,
            delivery_proof: None,
            lease_epoch: 2,
            sent_at_ms: 11_000,
        };
        assert_eq!(
            apply_ticket_report(&mut studio, &report, 11_050),
            Ok(CrossMachineTicketStatus::Blocked)
        );
        assert_eq!(
            studio.remote_tickets.get("tkt-ceo-0001").and_then(|r| r.block_reason.as_deref()),
            Some("Missing provider credential")
        );
        let mut conflicting_duplicate = report.clone();
        conflicting_duplicate.block_reason = Some("Different failure".into());
        assert!(apply_ticket_report(&mut studio, &conflicting_duplicate, 11_055)
            .unwrap_err().contains("idempotency key conflicts"));
        let mut unknown_report = report.clone();
        unknown_report.ticket_id = "unknown-ticket".into();
        assert!(apply_ticket_report(&mut studio, &unknown_report, 11_060)
            .unwrap_err().contains("no matching origin delegation"));

        // Outbox queueing & reconnect drain
        enqueue_outbox_item(
            &mut studio,
            PendingClusterOutboxItem {
                id: "ob-1".into(),
                target_node_id: "macbookair".into(),
                topic: CLUSTER_TICKET_DISPATCH_PROTOCOL.into(),
                payload: serde_json::json!({"ticketId": "tkt-ceo-0002"}),
                created_at_ms: 12_000,
            },
        );
        assert_eq!(studio.pending_outbox.len(), 1);
    }
}

#[derive(Clone, Copy)]
struct ClusterWorkspaceAliasRule {
    alias: &'static str,
}

// @table:decisions object=ClusterWorkspaceAlias module=cluster_op
const CLUSTER_WORKSPACE_ALIAS_TABLE: &[ClusterWorkspaceAliasRule] = &[
    ClusterWorkspaceAliasRule { alias: "ceo" },
    ClusterWorkspaceAliasRule { alias: "全局" },
    ClusterWorkspaceAliasRule { alias: "总控" },
];

pub fn is_cluster_ceo_workspace_alias(alias: &str) -> bool {
    let lower = alias.to_ascii_lowercase();
    appsdk_table_engine::find_rule(CLUSTER_WORKSPACE_ALIAS_TABLE, |r| r.alias == lower.as_str())
        .expect("CLUSTER_WORKSPACE_ALIAS_TABLE unique")
        .is_some()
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

