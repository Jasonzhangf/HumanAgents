// @chip:circuit-pure
//! Pure FSM Operator for Multi-Machine Cluster CEO Lease & Role Transitions (`ActiveCeo <-> LocalPresident`).

use ha_types::circuit_ops::{when, mux2_lazy};
use super::table_engine::{
    declare_ontology_transitions, ontology_evaluate_transition,
    TransitionRule,
};
use crate::cluster_op::CrossMachineTicketStatus;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CrossMachineTicketOp {
    Accept,
    Complete,
    Block,
}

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
    let mut reason = "";
    when(matches!(op, CrossMachineTicketOp::Accept), || reason = "仅已派发状态可签收");
    when(
        matches!(op, CrossMachineTicketOp::Complete | CrossMachineTicketOp::Block),
        || reason = "跨机工单已完成",
    );
    reason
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
    let is_heartbeat = matches!(event, ClusterLeaseEvent::RemoteCeoHeartbeat { .. });
    let is_timeout = matches!(event, ClusterLeaseEvent::LeaseTimeoutCheck { .. });
    let is_promote = matches!(event, ClusterLeaseEvent::ManualPromote);
    let unchanged = ClusterLeaseDecision {
        next_role: current_role,
        next_epoch: current_epoch,
        changed: false,
    };
    let heartbeat_outcome = mux2_lazy(
        is_heartbeat,
        || {
            let ClusterLeaseEvent::RemoteCeoHeartbeat { remote_epoch } = event else {
                return unchanged;
            };
            mux2_lazy(
                remote_epoch > current_epoch,
                || ClusterLeaseDecision {
                    next_role: ClusterRoleState::LocalPresident,
                    next_epoch: remote_epoch,
                    changed: current_role != ClusterRoleState::LocalPresident
                        || remote_epoch != current_epoch,
                },
                || ClusterLeaseDecision {
                    next_role: current_role,
                    next_epoch: current_epoch,
                    changed: false,
                },
            )
        },
        || {
            mux2_lazy(
                is_timeout,
                || {
                    let ClusterLeaseEvent::LeaseTimeoutCheck {
                        now_ms,
                        last_heartbeat_ms,
                        lease_ttl_ms,
                    } = event
                    else {
                        return unchanged;
                    };
                    let expired = now_ms.saturating_sub(last_heartbeat_ms) >= lease_ttl_ms;
                    let promote_now = current_role == ClusterRoleState::LocalPresident && expired;
                    mux2_lazy(
                        promote_now,
                        || ClusterLeaseDecision {
                            next_role: ClusterRoleState::ActiveCeo,
                            next_epoch: current_epoch.saturating_add(1).max(1),
                            changed: true,
                        },
                        || ClusterLeaseDecision {
                            next_role: current_role,
                            next_epoch: current_epoch,
                            changed: false,
                        },
                    )
                },
                || {
                    mux2_lazy(
                        is_promote,
                        || ClusterLeaseDecision {
                            next_role: ClusterRoleState::ActiveCeo,
                            next_epoch: current_epoch.saturating_add(1).max(1),
                            changed: current_role != ClusterRoleState::ActiveCeo,
                        },
                        || ClusterLeaseDecision {
                            next_role: ClusterRoleState::LocalPresident,
                            next_epoch: current_epoch,
                            changed: current_role != ClusterRoleState::LocalPresident,
                        },
                    )
                },
            )
        },
    );
    heartbeat_outcome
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
