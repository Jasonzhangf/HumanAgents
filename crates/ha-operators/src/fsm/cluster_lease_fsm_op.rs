//! Pure FSM Operator for Multi-Machine Cluster CEO Lease & Role Transitions (`ActiveCeo <-> LocalPresident`).

use super::table_engine::{
    declare_ontology_transitions, ontology_enabled_operations, ontology_evaluate_transition,
    TransitionRule,
};
use super::EnabledOp;
use crate::cluster_op::CrossMachineTicketStatus;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CrossMachineTicketOp {
    Accept,
    Complete,
    Block,
}

const ALL_CROSS_MACHINE_TICKET_OPS: &[CrossMachineTicketOp] = &[
    CrossMachineTicketOp::Accept,
    CrossMachineTicketOp::Complete,
    CrossMachineTicketOp::Block,
];
// @table:transitions object=CrossMachineTicket module=cluster-lease initial=Dispatched terminal=Completed
const CROSS_MACHINE_TICKET_TRANSITIONS: &[TransitionRule<CrossMachineTicketStatus, CrossMachineTicketOp>] = &[
    TransitionRule::new(CrossMachineTicketStatus::Dispatched, CrossMachineTicketOp::Accept, CrossMachineTicketStatus::Accepted),
    TransitionRule::new(CrossMachineTicketStatus::Dispatched, CrossMachineTicketOp::Complete, CrossMachineTicketStatus::Completed),
    TransitionRule::new(CrossMachineTicketStatus::Dispatched, CrossMachineTicketOp::Block, CrossMachineTicketStatus::Blocked),
    TransitionRule::new(CrossMachineTicketStatus::Accepted, CrossMachineTicketOp::Complete, CrossMachineTicketStatus::Completed),
    TransitionRule::new(CrossMachineTicketStatus::Accepted, CrossMachineTicketOp::Block, CrossMachineTicketStatus::Blocked),
    TransitionRule::new(CrossMachineTicketStatus::Blocked, CrossMachineTicketOp::Complete, CrossMachineTicketStatus::Completed),
    TransitionRule::new(CrossMachineTicketStatus::Blocked, CrossMachineTicketOp::Block, CrossMachineTicketStatus::Blocked),
];

declare_ontology_transitions!(
    pub(crate) fn cross_machine_ticket_transitions(
        "ClusterNodeState",
        CROSS_MACHINE_TICKET_TRANSITIONS: TransitionRule<CrossMachineTicketStatus, CrossMachineTicketOp>
    )
);

fn cross_machine_ticket_deny_reason(_status: CrossMachineTicketStatus, op: CrossMachineTicketOp) -> &'static str {
    match op {
        CrossMachineTicketOp::Accept => "仅已派发状态可签收",
        CrossMachineTicketOp::Complete | CrossMachineTicketOp::Block => "跨机工单已完成",
    }
}

/// Pure table-driven operation-enablement query for `CrossMachineTicketStatus`.
pub fn enabled_cross_machine_ticket_operations(
    status: CrossMachineTicketStatus,
) -> Vec<EnabledOp<CrossMachineTicketOp>> {
    ontology_enabled_operations(
        cross_machine_ticket_transitions(),
        status,
        ALL_CROSS_MACHINE_TICKET_OPS,
        &(),
        cross_machine_ticket_deny_reason,
    )
}

/// Pure table-driven state-transition evaluator for `CrossMachineTicketStatus`.
pub fn evaluate_cross_machine_ticket_transition(
    status: CrossMachineTicketStatus,
    op: CrossMachineTicketOp,
) -> Result<CrossMachineTicketStatus, String> {
    ontology_evaluate_transition(
        cross_machine_ticket_transitions(),
        status,
        op,
        &(),
        cross_machine_ticket_deny_reason,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClusterRoleState {
    ActiveCeo,
    LocalPresident,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClusterLeaseEvent {
    /// Local node observes a newer heartbeat from an authoritative Active CEO with `remote_epoch`.
    RemoteCeoHeartbeat { remote_epoch: u64 },
    /// Local node checks whether the current Active CEO lease has expired.
    LeaseTimeoutCheck {
        now_ms: u64,
        last_heartbeat_ms: u64,
        lease_ttl_ms: u64,
    },
    /// Explicit manual promotion or demotion.
    ManualPromote,
    ManualDemote,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClusterLeaseDecision {
    pub next_role: ClusterRoleState,
    pub next_epoch: u64,
    pub changed: bool,
}

/// Pure epoch-fenced lease transition evaluator preventing split-brain Active CEOs.
pub fn evaluate_cluster_lease_transition(
    current_role: ClusterRoleState,
    current_epoch: u64,
    event: ClusterLeaseEvent,
) -> ClusterLeaseDecision {
    match event {
        ClusterLeaseEvent::RemoteCeoHeartbeat { remote_epoch } => {
            if remote_epoch > current_epoch {
                ClusterLeaseDecision {
                    next_role: ClusterRoleState::LocalPresident,
                    next_epoch: remote_epoch,
                    changed: current_role != ClusterRoleState::LocalPresident
                        || remote_epoch != current_epoch,
                }
            } else {
                ClusterLeaseDecision {
                    next_role: current_role,
                    next_epoch: current_epoch,
                    changed: false,
                }
            }
        }
        ClusterLeaseEvent::LeaseTimeoutCheck {
            now_ms,
            last_heartbeat_ms,
            lease_ttl_ms,
        } => {
            let expired = now_ms.saturating_sub(last_heartbeat_ms) >= lease_ttl_ms;
            if current_role == ClusterRoleState::LocalPresident && expired {
                ClusterLeaseDecision {
                    next_role: ClusterRoleState::ActiveCeo,
                    next_epoch: current_epoch.saturating_add(1).max(1),
                    changed: true,
                }
            } else {
                ClusterLeaseDecision {
                    next_role: current_role,
                    next_epoch: current_epoch,
                    changed: false,
                }
            }
        }
        ClusterLeaseEvent::ManualPromote => ClusterLeaseDecision {
            next_role: ClusterRoleState::ActiveCeo,
            next_epoch: current_epoch.saturating_add(1).max(1),
            changed: current_role != ClusterRoleState::ActiveCeo,
        },
        ClusterLeaseEvent::ManualDemote => ClusterLeaseDecision {
            next_role: ClusterRoleState::LocalPresident,
            next_epoch: current_epoch,
            changed: current_role != ClusterRoleState::LocalPresident,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cluster_lease_fsm_prevents_split_brain_and_promotes_on_ttl_expiry() {
        // Stale heartbeat (epoch <= current) never demotes ActiveCeo
        let d1 = evaluate_cluster_lease_transition(
            ClusterRoleState::ActiveCeo,
            5,
            ClusterLeaseEvent::RemoteCeoHeartbeat { remote_epoch: 5 },
        );
        assert_eq!(d1.next_role, ClusterRoleState::ActiveCeo);
        assert!(!d1.changed);

        // Higher-epoch remote CEO demotes local ActiveCeo to LocalPresident
        let d2 = evaluate_cluster_lease_transition(
            ClusterRoleState::ActiveCeo,
            5,
            ClusterLeaseEvent::RemoteCeoHeartbeat { remote_epoch: 6 },
        );
        assert_eq!(d2.next_role, ClusterRoleState::LocalPresident);
        assert_eq!(d2.next_epoch, 6);
        assert!(d2.changed);

        // Expired lease promotes LocalPresident -> ActiveCeo with epoch + 1
        let d3 = evaluate_cluster_lease_transition(
            ClusterRoleState::LocalPresident,
            6,
            ClusterLeaseEvent::LeaseTimeoutCheck {
                now_ms: 100_000,
                last_heartbeat_ms: 10_000,
                lease_ttl_ms: 60_000,
            },
        );
        assert_eq!(d3.next_role, ClusterRoleState::ActiveCeo);
        assert_eq!(d3.next_epoch, 7);
        assert!(d3.changed);
    }
}
