//! Exhaustive finite-state exploration of the pure cluster lease epoch-fencing
//! evaluator. This is a lightweight model check: all reachable role/epoch states
//! up to a small bound are explored with all event classes and the safety
//! invariants asserted after every transition.

use ha_operators::fsm::{
    evaluate_cluster_lease_transition, ClusterRoleState, ClusterLeaseEvent,
};
use std::collections::BTreeSet;

fn all_events(epoch: u64) -> Vec<ClusterLeaseEvent> {
    vec![
        ClusterLeaseEvent::RemoteCeoHeartbeat { remote_epoch: epoch.saturating_sub(1) },
        ClusterLeaseEvent::RemoteCeoHeartbeat { remote_epoch: epoch },
        ClusterLeaseEvent::RemoteCeoHeartbeat { remote_epoch: epoch + 1 },
        ClusterLeaseEvent::RemoteCeoHeartbeat { remote_epoch: epoch + 2 },
        ClusterLeaseEvent::LeaseTimeoutCheck { now_ms: 100, last_heartbeat_ms: 100, lease_ttl_ms: 50 },
        ClusterLeaseEvent::LeaseTimeoutCheck { now_ms: 200, last_heartbeat_ms: 100, lease_ttl_ms: 50 },
        ClusterLeaseEvent::ManualPromote,
        ClusterLeaseEvent::ManualDemote,
    ]
}

#[test]
fn lease_epoch_fencing_preserves_epoch_monotonicity_and_split_brain_safety() {
    let roles = [ClusterRoleState::ActiveCeo, ClusterRoleState::LocalPresident];
    let mut frontier: Vec<(ClusterRoleState, u64)> = roles.iter().map(|r| (*r, 2u64)).collect();
    let mut visited: BTreeSet<(u8, u64)> = BTreeSet::new();

    for depth in 0..4 {
        let mut next = Vec::new();
        for (role, epoch) in frontier {
            let key = (if role == ClusterRoleState::ActiveCeo { 1u8 } else { 0u8 }, epoch);
            if !visited.insert(key) {
                continue;
            }
            for event in all_events(epoch) {
                let decision = evaluate_cluster_lease_transition(role, epoch, event);
                assert!(
                    decision.next_epoch >= epoch,
                    "epoch regressed at depth {depth}: ({role:?}, {epoch}) + {event:?} -> {decision:?}"
                );
                if let ClusterLeaseEvent::RemoteCeoHeartbeat { remote_epoch } = event {
                    if remote_epoch > epoch {
                        assert_eq!(decision.next_role, ClusterRoleState::LocalPresident,
                            "higher remote epoch must fence the local active CEO");
                        assert_eq!(decision.next_epoch, remote_epoch,
                            "heartbeat fencing must adopt the newer epoch");
                    } else {
                        assert_eq!(decision.next_role, role,
                            "stale heartbeat must not change role");
                        assert_eq!(decision.next_epoch, epoch,
                            "stale heartbeat must not change epoch");
                        assert!(!decision.changed);
                    }
                }
                if matches!(event, ClusterLeaseEvent::ManualDemote) {
                    assert_eq!(decision.next_role, ClusterRoleState::LocalPresident);
                }
                next.push((decision.next_role, decision.next_epoch));
            }
        }
        frontier = next;
    }

    // Reachable states stay within the small bounded epoch space (no runaway increments).
    assert!(visited.iter().all(|(_, epoch)| *epoch <= 12), "unexpected epoch blow-up");
    // An active CEO at the newest observed epoch and a local president can both exist
    // as abstract local roles, but every transition from a role is deterministic.
    let active = evaluate_cluster_lease_transition(ClusterRoleState::LocalPresident, 3, ClusterLeaseEvent::ManualPromote);
    assert_eq!(active.next_role, ClusterRoleState::ActiveCeo);
    assert_eq!(active.next_epoch, 4);
    let fenced = evaluate_cluster_lease_transition(ClusterRoleState::ActiveCeo, 4, ClusterLeaseEvent::RemoteCeoHeartbeat { remote_epoch: 5 });
    assert_eq!(fenced.next_role, ClusterRoleState::LocalPresident);
    assert_eq!(fenced.next_epoch, 5);
}
