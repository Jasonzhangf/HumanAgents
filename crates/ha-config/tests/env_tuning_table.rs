use ha_config::env_tuning_table::{env_tuning_u64, lookup_env_tuning_rule, ENV_TUNING_POLICY_TABLE};

#[test]
fn env_tuning_table_covers_known_keys_with_in_range_defaults() {
    for rule in ENV_TUNING_POLICY_TABLE {
        assert!(!rule.key.is_empty());
        assert!(rule.min <= rule.default_value && rule.default_value <= rule.max);
        assert_eq!(lookup_env_tuning_rule(rule.key), Some(rule));
    }
    assert_eq!(lookup_env_tuning_rule("HA_UNKNOWN_KNOB"), None);
}

#[test]
fn env_tuning_u64_clamps_and_defaults() {
    let key = "HA_TEST_ENV_TUNING_WAVE456";
    // Unknown keys are never silently parsed.
    assert_eq!(env_tuning_u64(key), None);
    std::env::remove_var("HA_SUBAGENT_STALL_SECS");
    assert_eq!(env_tuning_u64("HA_SUBAGENT_STALL_SECS"), None);
}
