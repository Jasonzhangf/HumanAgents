use ha_operators::daemon_permission_op::daemon_auto_permission_dirs;
use ha_operators::fsm::connection_route_fsm_op::{RouteSelectionMode, TransportRouteKind};

#[test]
fn batch15_daemon_auto_permission_directories_are_table_driven() {
    let dirs = daemon_auto_permission_dirs();
    let names: Vec<&str> = dirs.iter().map(|row| row.subdir).collect();
    assert_eq!(names, vec!["releases", "logs", "tasks", "workspace", "security"]);
    for row in dirs {
        let expected = if row.subdir == "security" { 0o700 } else { 0o755 };
        assert_eq!(row.mode, expected, "unexpected mode for {}", row.subdir);
    }
}

#[test]
fn batch15_route_selection_mode_aliases_are_table_driven() {
    assert_eq!(RouteSelectionMode::parse_loose(" AUTO "), Some(RouteSelectionMode::Auto));
    assert_eq!(RouteSelectionMode::parse_loose("manual"), Some(RouteSelectionMode::Manual));
    assert_eq!(RouteSelectionMode::parse_loose("unknown"), None);
    assert_eq!(RouteSelectionMode::parse_loose(""), None);
    assert_eq!(RouteSelectionMode::Auto.as_wire_header(), "auto");
    assert_eq!(RouteSelectionMode::Manual.as_wire_header(), "manual");
}

#[test]
fn batch15_transport_route_kind_wire_label_alias_tables_are_exhaustive() {
    let cases = [
        (TransportRouteKind::Lan, "lan", "LAN 直连", &["lan", "LAN-DIRECT"][..]),
        (TransportRouteKind::Tailscale, "tailscale", "Tailscale", &["tailscale", "TS"][..]),
        (TransportRouteKind::UdpPunch, "udp-punch", "UDP 打洞", &["udp", "udp_punch", "udppunch", "p2p"][..]),
        (TransportRouteKind::Relay, "relay", "Relay 中继", &["relay", "zterm_relay", "zterm-tunnel"][..]),
    ];
    for (kind, wire, label, aliases) in cases {
        assert_eq!(kind.as_wire_header(), wire);
        assert_eq!(kind.display_label(), label);
        for alias in aliases {
            assert_eq!(TransportRouteKind::parse_loose(alias), Some(kind), "alias {alias}");
        }
    }
    assert_eq!(TransportRouteKind::parse_loose("unknown-route"), None);
}