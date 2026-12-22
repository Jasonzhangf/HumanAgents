use ha_operators::cluster_op::ClusterNodeRole;
use ha_operators::runtime_policy_tables::{cluster_node_role_wire, parse_cluster_node_role};

#[test]
fn batch16_cluster_node_role_parse_and_wire_are_table_driven() {
    assert_eq!(parse_cluster_node_role(Some("local_president")), ClusterNodeRole::LocalPresident);
    assert_eq!(parse_cluster_node_role(Some("active_ceo")), ClusterNodeRole::ActiveCeo);
    assert_eq!(parse_cluster_node_role(Some("unknown")), ClusterNodeRole::ActiveCeo);
    assert_eq!(parse_cluster_node_role(None), ClusterNodeRole::ActiveCeo);

    assert_eq!(cluster_node_role_wire(ClusterNodeRole::ActiveCeo), "active_ceo");
    assert_eq!(cluster_node_role_wire(ClusterNodeRole::LocalPresident), "local_president");
}