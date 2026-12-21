use ha_operators::subjects::s6_escalation_intake::plan_intake_retry;
use ha_operators::subjects::s5_turn_verification::parse_agy_image_attachment;

fn source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read source")
}

#[test]
fn z2e_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/subjects/s6_escalation_intake/intake_retry.rs",
        "src/subjects/s5_turn_verification/agy_attachment.rs",
        "src/subjects/s5_turn_context_plan/rotation_commit.rs",
        "src/subjects/s4_execution/dead_upstream_cleanup.rs",
        "src/subjects/s6_escalation_intake/inbox_intake.rs",
    ] {
        assert!(
            source(rel).lines().next().unwrap_or("") == "// @chip:circuit-pure",
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z2e_intake_retry_and_agy_attachment_preserve_results() {
    let timeout = plan_intake_retry("provider.first_response_timeout", 2);
    assert_eq!(timeout.timeout_streak, 3);
    assert_eq!(timeout.base_delay_ms, 2_000);
    let other = plan_intake_retry("provider.other", 2);
    assert_eq!(other.timeout_streak, 0);
    assert_eq!(other.base_delay_ms, 2_000);

    assert_eq!(
        parse_agy_image_attachment("", "data:image/png;base64, QUJD"),
        Ok(("png", "QUJD"))
    );
    assert_eq!(
        parse_agy_image_attachment("image/webp", "data:image/png;base64, QUJD"),
        Ok(("webp", "QUJD"))
    );
    assert!(parse_agy_image_attachment("image/png", "data:image/png;base64,  ").is_err());
}