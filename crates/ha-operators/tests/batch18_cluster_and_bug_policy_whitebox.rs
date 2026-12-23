use ha_operators::bug_op::{bug_severity_rank, normalize_bug_severity};
use ha_operators::cluster_op::ClusterNodeRole;
use ha_operators::fsm::{ClusterRoleState, CrossMachineTicketOp};
use ha_operators::runtime_policy_tables::{
    cluster_node_role_from_fsm, cluster_node_role_to_fsm, parse_cluster_ticket_report_op,
};

#[test]
fn batch18_cluster_node_role_fsm_conversion_is_table_driven() {
    assert_eq!(cluster_node_role_to_fsm(ClusterNodeRole::ActiveCeo), ClusterRoleState::ActiveCeo);
    assert_eq!(cluster_node_role_to_fsm(ClusterNodeRole::LocalPresident), ClusterRoleState::LocalPresident);
    assert_eq!(cluster_node_role_from_fsm(ClusterRoleState::ActiveCeo), ClusterNodeRole::ActiveCeo);
    assert_eq!(cluster_node_role_from_fsm(ClusterRoleState::LocalPresident), ClusterNodeRole::LocalPresident);
}

#[test]
fn batch18_cluster_ticket_report_status_aliases_are_table_driven() {
    assert_eq!(parse_cluster_ticket_report_op("completed"), Some(CrossMachineTicketOp::Complete));
    assert_eq!(parse_cluster_ticket_report_op(" COMPLETED "), Some(CrossMachineTicketOp::Complete));
    assert_eq!(parse_cluster_ticket_report_op("blocked"), Some(CrossMachineTicketOp::Block));
    assert_eq!(parse_cluster_ticket_report_op("pending"), Some(CrossMachineTicketOp::Block));
    assert_eq!(parse_cluster_ticket_report_op("unknown"), None);
}

#[test]
fn batch18_bug_severity_normalization_and_rank_are_table_driven() {
    assert_eq!(normalize_bug_severity(Some(" P1 "), ""), "p1");
    assert_eq!(normalize_bug_severity(Some("p0"), "ignored title"), "p0");
    assert_eq!(normalize_bug_severity(None, "bug [P3] crash"), "p3");
    assert_eq!(normalize_bug_severity(Some("bad"), "fix [P0] now"), "p0");
    assert_eq!(normalize_bug_severity(None, "no marker"), "p2");
    assert_eq!(bug_severity_rank(Some("p0"), ""), 0);
    assert_eq!(bug_severity_rank(Some("p1"), ""), 1);
    assert_eq!(bug_severity_rank(Some("p2"), ""), 2);
    assert_eq!(bug_severity_rank(Some("p3"), ""), 3);
}