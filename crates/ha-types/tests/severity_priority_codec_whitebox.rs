use ha_types::InboxPriority;

#[test]
fn inbox_priority_wire_aliases_cover_all_severity_labels_and_reject_unknown() {
    for (raw, expected) in [
        ("p0", InboxPriority::P0),
        ("critical", InboxPriority::P0),
        (" blocker ", InboxPriority::P0),
        ("P1", InboxPriority::P1),
        ("HIGH", InboxPriority::P1),
        ("p2", InboxPriority::P2),
        ("medium", InboxPriority::P2),
        ("NORMAL", InboxPriority::P2),
        ("p3", InboxPriority::P3),
        ("low", InboxPriority::P3),
    ] {
        assert_eq!(InboxPriority::parse_loose(raw), Some(expected), "{raw}");
    }
    assert_eq!(InboxPriority::parse_loose(""), None);
    assert_eq!(InboxPriority::parse_loose("unknown"), None);
    assert_eq!(InboxPriority::from_str_loose("unknown"), InboxPriority::P2);
    assert_eq!(InboxPriority::P0.rank(), 0);
    assert_eq!(InboxPriority::P3.rank(), 3);
}
