use ha_types::MemoryAuditTriggerMode;

#[test]
fn memory_audit_trigger_mode_wire_table_parses_aliases_and_rejects_unknown() {
    assert_eq!(MemoryAuditTriggerMode::parse_loose("daily"), Some(MemoryAuditTriggerMode::Daily));
    assert_eq!(MemoryAuditTriggerMode::parse_loose(" DAILY "), Some(MemoryAuditTriggerMode::Daily));
    assert_eq!(MemoryAuditTriggerMode::parse_loose("per_task"), Some(MemoryAuditTriggerMode::PerTask));
    assert_eq!(MemoryAuditTriggerMode::parse_loose("per-task"), Some(MemoryAuditTriggerMode::PerTask));
    assert_eq!(MemoryAuditTriggerMode::parse_loose("unknown"), None);
    assert_eq!(MemoryAuditTriggerMode::default(), MemoryAuditTriggerMode::Daily);
    assert_eq!(
        serde_json::to_value(MemoryAuditTriggerMode::PerTask).unwrap().as_str(),
        Some("per_task")
    );
}
