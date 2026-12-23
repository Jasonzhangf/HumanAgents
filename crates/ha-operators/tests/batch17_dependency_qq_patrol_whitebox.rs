use ha_operators::dag_sched_op::parse_dependency_requirement;
use ha_operators::patrol_op::patrol_weekday_label;
use ha_operators::qqbot_op::normalize_qq_target_scope;
use ha_types::DependencyRequirement;

#[test]
fn batch17_dependency_requirement_aliases_are_table_driven() {
    assert_eq!(parse_dependency_requirement("submitted"), Some(DependencyRequirement::Submitted));
    assert_eq!(parse_dependency_requirement(" ACCEPTED "), Some(DependencyRequirement::Accepted));
    assert_eq!(parse_dependency_requirement("verified"), Some(DependencyRequirement::Verified));
    assert_eq!(parse_dependency_requirement("legacySuccess"), Some(DependencyRequirement::LegacySuccess));
    assert_eq!(parse_dependency_requirement("legacy_success"), Some(DependencyRequirement::LegacySuccess));
    assert_eq!(parse_dependency_requirement("succeeded"), Some(DependencyRequirement::LegacySuccess));
    assert_eq!(parse_dependency_requirement("completed"), Some(DependencyRequirement::LegacySuccess));
    assert_eq!(parse_dependency_requirement("unknown"), None);
}

#[test]
fn batch17_qq_target_scope_aliases_are_table_driven() {
    assert_eq!(normalize_qq_target_scope(Some("group")), "group");
    assert_eq!(normalize_qq_target_scope(Some("c2c")), "c2c");
    assert_eq!(normalize_qq_target_scope(Some("unknown")), "c2c");
    assert_eq!(normalize_qq_target_scope(None), "c2c");
}

#[test]
fn batch17_patrol_weekday_labels_are_table_driven() {
    let labels: Vec<Option<&str>> = (1..=7).map(patrol_weekday_label).collect();
    assert_eq!(
        labels,
        vec![Some("一"), Some("二"), Some("三"), Some("四"), Some("五"), Some("六"), Some("日")]
    );
    assert_eq!(patrol_weekday_label(0), None);
    assert_eq!(patrol_weekday_label(8), None);
}