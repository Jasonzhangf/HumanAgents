use ha_types::AgentRuntimeStatus;

#[test]
fn agent_runtime_status_wire_table_roundtrips_and_rejects_unknown() {
    for status in [
        AgentRuntimeStatus::Idle,
        AgentRuntimeStatus::Busy,
        AgentRuntimeStatus::Offline,
    ] {
        let wire = serde_json::to_value(status).expect("serialize AgentRuntimeStatus");
        let raw = wire.as_str().expect("AgentRuntimeStatus wire string");
        assert_eq!(AgentRuntimeStatus::parse_loose(raw), Some(status));
        assert_eq!(AgentRuntimeStatus::parse_loose(&format!(" {} ", raw.to_ascii_uppercase())), Some(status));
    }
    assert_eq!(AgentRuntimeStatus::parse_loose("sleeping"), None);
}
