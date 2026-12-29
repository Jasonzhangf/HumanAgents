use ha_types::normalize_goal_short_tag;

#[test]
fn multibyte_goal_ids_never_panic_on_prefix_normalization() {
    let cases = [
        ("真机四项验收", "goal:真机四项验收"),
        ("本机启动恢复", "goal:本机启动恢复"),
        ("沿原计划推进", "goal:沿原计划推进"),
        ("#任务 中文目标", "goal:中文目标"),
        (" Goal:AlreadyPrefixed ", "goal:AlreadyPrefixed"),
        ("任务", "goal:任务"),
        ("  ", ""),
    ];
    for (raw, expected) in cases {
        assert_eq!(normalize_goal_short_tag(raw), expected, "raw={raw:?}");
    }
}
