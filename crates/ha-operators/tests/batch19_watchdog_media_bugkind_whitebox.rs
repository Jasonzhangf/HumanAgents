use ha_operators::bug_op::{bug_kind_label, bug_kind_prefix};
use ha_operators::media_op::image_mime_for_ext;
use ha_operators::runtime_policy_tables::human_timeout_escalation_stage_rule;
use ha_operators::subjects::s7_stall_deadlock_plan::HumanTimeoutEscalationStage;
use ha_types::BugKind;

#[test]
fn batch19_human_timeout_escalation_stage_meta_is_table_driven() {
    let first = human_timeout_escalation_stage_rule(
        HumanTimeoutEscalationStage::PrincipleCheckOrNotifyUser,
    );
    assert_eq!(first.stage_label, "first_principle_check");
    assert_eq!(first.inbox_prefix, "交互超时核对用户原则");
    assert_eq!(first.wake_source, "human_wait_timeout_ceo");

    let second = human_timeout_escalation_stage_rule(
        HumanTimeoutEscalationStage::SecondTimeoutAutonomousDecision,
    );
    assert_eq!(second.stage_label, "second_autonomous_decision");
    assert_eq!(second.inbox_prefix, "交互二次超时自行抉择");
    assert_eq!(second.wake_source, "human_wait_second_timeout_ceo");
}

#[test]
fn batch19_image_mime_extension_table_matches_legacy_mapping() {
    assert_eq!(image_mime_for_ext("png"), Some("image/png"));
    assert_eq!(image_mime_for_ext(".PNG"), Some("image/png"));
    assert_eq!(image_mime_for_ext("jpg"), Some("image/jpeg"));
    assert_eq!(image_mime_for_ext("jpeg"), Some("image/jpeg"));
    assert_eq!(image_mime_for_ext("webp"), Some("image/webp"));
    assert_eq!(image_mime_for_ext("gif"), Some("image/gif"));
    assert_eq!(image_mime_for_ext("bmp"), None);
}

#[test]
fn batch19_bug_kind_prefix_is_table_driven() {
    assert_eq!(bug_kind_prefix(&BugKind::Bug), "BUG");
    assert_eq!(bug_kind_prefix(&BugKind::Feature), "FEAT");
    assert_eq!(bug_kind_label(&BugKind::Bug), "Bug");
    assert_eq!(bug_kind_label(&BugKind::Feature), "Feature");
}