use ha_operators::subjects::s10_provider_routing::resolve_fallback_probe_policy;

fn source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read source")
}

#[test]
fn z2g_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/subjects/s10_provider_routing/failover.rs",
        "src/subjects/s10_provider_routing/policy.rs",
    ] {
        assert!(
            source(rel).lines().next().unwrap_or("") == "// @chip:circuit-pure",
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z2g_fallback_probe_policy_preserves_role_tiers() {
    let ceo = resolve_fallback_probe_policy("ceo").expect("ceo policy");
    assert_eq!(ceo.max_probes, 16);
    let other = resolve_fallback_probe_policy("explicit").expect("explicit policy");
    assert_eq!(other.max_probes, 1);
}