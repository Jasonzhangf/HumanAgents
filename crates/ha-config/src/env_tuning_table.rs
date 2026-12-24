//! Central environment tuning policy table.
//!
//! All numeric tuning environment variables are declared here with range clamping so
//! runtime modules never parse or clamp ad-hoc environment knobs.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnvTuningPolicyRule {
    pub key: &'static str,
    pub default_value: u64,
    pub min: u64,
    pub max: u64,
}

// @table:decisions object=EnvTuningPolicy module=env_tuning_table
pub const ENV_TUNING_POLICY_TABLE: &[EnvTuningPolicyRule] = &[
    EnvTuningPolicyRule {
        key: "HA_SUBAGENT_STALL_SECS",
        default_value: 420,
        min: 30,
        max: 7_200,
    },
    EnvTuningPolicyRule {
        key: "HA_QQBOT_BATCH_WINDOW_MS",
        default_value: 30_000,
        min: 1_000,
        max: 600_000,
    },
    EnvTuningPolicyRule {
        key: "HA_QQBOT_BATCH_MAX_WAIT_MS",
        default_value: 60_000,
        min: 1_000,
        max: 1_800_000,
    },
    EnvTuningPolicyRule {
        key: "HA_AUTO_AUDIT_COOLDOWN_SECS",
        default_value: 1_800,
        min: 0,
        max: 86_400,
    },
    EnvTuningPolicyRule {
        key: "HA_AUTO_DISPATCH_COOLDOWN_SECS",
        default_value: 900,
        min: 60,
        max: 86_400,
    },
    EnvTuningPolicyRule {
        key: "HA_HUMAN_WAIT_CEO_TIMEOUT_SECS",
        default_value: 300,
        min: 60,
        max: 86_400,
    },
    EnvTuningPolicyRule {
        key: "HA_HUMAN_WAIT_CEO_SECOND_TIMEOUT_SECS",
        default_value: 300,
        min: 60,
        max: 86_400,
    },
    EnvTuningPolicyRule {
        key: "HA_TURN_HARD_TIMEOUT_SECS",
        default_value: 1_800,
        min: 60,
        max: 86_400,
    },
    EnvTuningPolicyRule {
        key: "HA_TURN_ABSOLUTE_MAX_SECS",
        default_value: 14_400,
        min: 1_800,
        max: 86_400,
    },
    EnvTuningPolicyRule {
        key: "HA_READY_FOR_REVIEW_TIMEOUT_SECS",
        default_value: 1_800,
        min: 60,
        max: 86_400,
    },
];

pub fn lookup_env_tuning_rule(key: &str) -> Option<&'static EnvTuningPolicyRule> {
    appsdk_table_engine::find_rule(ENV_TUNING_POLICY_TABLE, |rule| rule.key == key)
        .ok()
        .flatten()
}

/// Reads a tuning knob from the environment, clamped to the table-declared range.
/// Returns `None` when the variable is absent (even if the table declares a default).
pub fn env_tuning_u64(key: &str) -> Option<u64> {
    let rule = lookup_env_tuning_rule(key)?;
    let raw = std::env::var(key).ok()?;
    let parsed = raw.parse::<u64>().unwrap_or(rule.default_value);
    Some(parsed.clamp(rule.min, rule.max))
}

/// Reads a tuning knob with the table default applied when absent or unparsable.
pub fn env_tuning_u64_or_default(key: &str) -> u64 {
    let rule = lookup_env_tuning_rule(key).expect("undocumented env tuning key");
    env_tuning_u64(key).unwrap_or(rule.default_value)
}
