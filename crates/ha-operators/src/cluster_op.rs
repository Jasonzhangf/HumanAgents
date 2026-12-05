use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const CLUSTER_PROTOCOL_VERSION: &str = "ha.infra.sync.v1";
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClusterPeerState {
    pub node_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub os: String,
    pub arch: String,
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClusterEnvelopeKind {
    NodeOnline,
    CeoHeartbeat,
    CeoElect,
    CeoHandover,
    InfraSyncSnapshot,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    #[serde(default)]
    pub live_tasks: usize,
    #[serde(default)]
    pub waiting_tasks: usize,
    #[serde(default)]
    pub open_tickets: usize,
    #[serde(default)]
    pub projects: Vec<RemoteProjectSummary>,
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
    let next_epoch = state.lease_epoch.max(max_peer_epoch) + 1;
    state.lease_epoch = next_epoch;
    state.role = ClusterNodeRole::ActiveCeo;
    state.active_ceo_node_id = Some(state.local_node_id.clone());
    state.last_ceo_heartbeat_ms = now_ms;
    next_epoch
}

/// Evaluates whether a `LocalPresident` node should start an Active CEO election
/// because the current Active CEO has been silent beyond `ttl_ms` (default 45s).
pub fn evaluate_lease_timeout(
    state: &ClusterState,
    now_ms: u64,
    ttl_ms: u64,
) -> LeaseCheckOutcome {
    if state.role == ClusterNodeRole::ActiveCeo {
        return LeaseCheckOutcome::Healthy;
    }
    let expired = state.active_ceo_node_id.is_none()
        || now_ms.saturating_sub(state.last_ceo_heartbeat_ms) > ttl_ms;
    if expired {
        let max_peer_epoch = state
            .peers
            .values()
            .map(|p| p.lease_epoch)
            .max()
            .unwrap_or(0);
        LeaseCheckOutcome::ShouldElect {
            next_epoch: state.lease_epoch.max(max_peer_epoch) + 1,
        }
    } else {
        LeaseCheckOutcome::Healthy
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

    let is_leadership_msg = matches!(
        env.kind,
        ClusterEnvelopeKind::CeoHeartbeat
            | ClusterEnvelopeKind::CeoElect
            | ClusterEnvelopeKind::CeoHandover
    );

    if is_leadership_msg && !is_valid_epoch(env.lease_epoch, state.lease_epoch) {
        return EnvelopeApplyOutcome::RejectedStaleEpoch {
            current_epoch: state.lease_epoch,
            incoming_epoch: env.lease_epoch,
        };
    }

    let mut demoted_to_president = false;
    if is_leadership_msg {
        let peer_claims_ceo = env.role.unwrap_or(ClusterNodeRole::ActiveCeo)
            == ClusterNodeRole::ActiveCeo;
        if peer_claims_ceo {
            if env.lease_epoch > state.lease_epoch
                || (env.lease_epoch == state.lease_epoch
                    && state.role == ClusterNodeRole::LocalPresident)
            {
                if state.role == ClusterNodeRole::ActiveCeo {
                    demoted_to_president = true;
                }
                state.role = ClusterNodeRole::LocalPresident;
                state.lease_epoch = env.lease_epoch;
                state.active_ceo_node_id = Some(env.from_node_id.clone());
                state.last_ceo_heartbeat_ms = now_ms;
            } else if env.lease_epoch == state.lease_epoch
                && state.role == ClusterNodeRole::ActiveCeo
                && env.from_node_id > state.local_node_id
            {
                // Deterministic tie-break on equal epoch: higher node_id wins, lower demotes
                demoted_to_president = true;
                state.role = ClusterNodeRole::LocalPresident;
                state.active_ceo_node_id = Some(env.from_node_id.clone());
                state.last_ceo_heartbeat_ms = now_ms;
            }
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
            role: env.role.unwrap_or(ClusterNodeRole::LocalPresident),
            lease_epoch: env.lease_epoch,
            sync_version: 0,
            last_seen_ms: now_ms,
            online: true,
            live_tasks: 0,
            waiting_tasks: 0,
            open_tickets: 0,
            projects: Vec::new(),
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
    if env.sync_version >= entry.sync_version {
        entry.sync_version = env.sync_version;
        entry.live_tasks = env.live_tasks;
        entry.waiting_tasks = env.waiting_tasks;
        entry.open_tickets = env.open_tickets;
        if !env.projects.is_empty() || env.kind == ClusterEnvelopeKind::InfraSyncSnapshot {
            entry.projects = env.projects.clone();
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
            live_tasks: 2,
            waiting_tasks: 0,
            open_tickets: 1,
            projects: vec![],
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
}
