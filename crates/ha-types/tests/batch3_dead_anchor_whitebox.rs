//! Batch 3 dead step-clock-anchor chain removal audit.
//!
//! Locks physical removal of the unreferenced S5 clock-anchor helper, its policy
//! field, and the helper-only `build_step_clock_anchor` formatter while keeping
//! the compiled S5 stream-step adjudicator chips and checkpoint reference messages.

const S5_STREAM_STEP: &str =
    include_str!("../../ha-operators/src/subjects/s5_turn_settlement/s5_stream_step_adjudicator.rs");
const REFERENCE_MESSAGES: &str =
    include_str!("../../ha-operators/src/subjects/s5_turn_context_plan/context_op/reference_messages.rs");

#[test]
fn batch3_dead_step_clock_anchor_chain_is_removed_and_s5_chips_remain() {
    assert!(!S5_STREAM_STEP.contains("pub fn maybe_build_step_clock_anchor_message_pure("));
    assert!(!S5_STREAM_STEP.contains("step_clock_anchor_min_secs"));
    assert!(!S5_STREAM_STEP.contains("build_step_clock_anchor"));
    assert!(!REFERENCE_MESSAGES.contains("pub fn build_step_clock_anchor("));

    assert!(S5_STREAM_STEP.contains("pub fn s5_stream_step_output_adjudicator"));
    assert!(S5_STREAM_STEP.contains("pub fn s5_stream_step_error_adjudicator"));
    assert!(REFERENCE_MESSAGES.contains("pub fn build_checkpoints_reference_message("));
}
