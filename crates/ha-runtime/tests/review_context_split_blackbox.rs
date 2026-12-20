use ha_operators::context_op::reference_messages::clamp_prompt_cache_key;
use ha_operators::review_op::{
    gate::MIN_REVIEW_REPORT_BYTES, review_tier::path_is_high_risk_review_surface,
};

#[test]
fn blackbox_review_and_context_split_preserves_public_exports() {
    assert_eq!(MIN_REVIEW_REPORT_BYTES, 1);
    assert!(path_is_high_risk_review_surface(
        "crates/ha-operators/src/subjects/mod.rs"
    ));
    assert_eq!(clamp_prompt_cache_key("short"), "short");
}
