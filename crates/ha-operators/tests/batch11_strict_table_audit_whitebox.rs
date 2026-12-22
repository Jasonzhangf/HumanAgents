use ha_operators::subjects::s10_provider_routing::{
    resolve_fallback_probe_policy, resolve_intake_failover_role_key, FALLBACK_PROBE_POLICY_TABLE,
};
use ha_types::ConsoleAgentRole;

const NON_CEO_ROLE_KEYS: &[&str] = &[
    "explicit",
    "implicit",
    "tech_master",
    "auditor",
    "memory",
    "patrol",
    "task_review",
    "memory_review",
    "worker",
    "reviewer",
    "design",
];

#[test]
fn fallback_probe_policy_is_keyed_directly_by_role_key() {
    assert_eq!(
        resolve_fallback_probe_policy("ceo")
            .expect("ceo policy")
            .max_probes,
        16
    );
    for role_key in NON_CEO_ROLE_KEYS {
        let policy = resolve_fallback_probe_policy(role_key)
            .unwrap_or_else(|err| panic!("missing policy for {role_key}: {err}"));
        assert_eq!(policy.max_probes, 1, "{role_key}");
    }
    assert_eq!(
        resolve_fallback_probe_policy("unknown_role"),
        Err("TABLE_NO_MATCH")
    );
    assert!(FALLBACK_PROBE_POLICY_TABLE
        .iter()
        .all(|rule| !rule.role_key.is_empty()));
}

#[test]
fn intake_failover_role_key_is_table_driven() {
    assert_eq!(
        resolve_intake_failover_role_key(ConsoleAgentRole::Ceo).expect("ceo routing key"),
        "ceo"
    );
    for role in [
        ConsoleAgentRole::Explicit,
        ConsoleAgentRole::Implicit,
        ConsoleAgentRole::TechMaster,
        ConsoleAgentRole::Auditor,
        ConsoleAgentRole::Memory,
        ConsoleAgentRole::Patrol,
    ] {
        assert_eq!(
            resolve_intake_failover_role_key(role).expect("non-ceo routing key"),
            "explicit",
            "{role:?}"
        );
    }
}