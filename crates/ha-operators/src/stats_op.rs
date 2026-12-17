use ha_types::{ConsoleAgentRole, SubagentRole};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoleUsageProfileRow {
    pub role: ConsoleAgentRole,
    pub agent_category: &'static str,
    pub default_work_role: &'static str,
    pub allow_subagent_override: bool,
    pub is_user_facing: bool,
}

// @table:protocols object=RoleUsage module=stats
pub const ROLE_USAGE_PROFILE_TABLE: &[RoleUsageProfileRow] = &[
    RoleUsageProfileRow {
        role: ConsoleAgentRole::Ceo,
        agent_category: "ceo",
        default_work_role: "interaction",
        allow_subagent_override: true,
        is_user_facing: true,
    },
    RoleUsageProfileRow {
        role: ConsoleAgentRole::Explicit,
        agent_category: "explicit",
        default_work_role: "interaction",
        allow_subagent_override: true,
        is_user_facing: true,
    },
    RoleUsageProfileRow {
        role: ConsoleAgentRole::Implicit,
        agent_category: "implicit",
        default_work_role: "orchestration",
        allow_subagent_override: true,
        is_user_facing: false,
    },
    RoleUsageProfileRow {
        role: ConsoleAgentRole::Memory,
        agent_category: "memory",
        default_work_role: "memory",
        allow_subagent_override: false,
        is_user_facing: false,
    },
    RoleUsageProfileRow {
        role: ConsoleAgentRole::Patrol,
        agent_category: "patrol",
        default_work_role: "patrol",
        allow_subagent_override: true,
        is_user_facing: false,
    },
    RoleUsageProfileRow {
        role: ConsoleAgentRole::Auditor,
        agent_category: "auditor",
        default_work_role: "auditor",
        allow_subagent_override: true,
        is_user_facing: false,
    },
];

/// Single authoritative table-driven lookup for whether a role is user-facing (`Ceo` or `Explicit`).
pub fn is_user_facing_role(role: ConsoleAgentRole) -> bool {
    appsdk_table_engine::find_rule(ROLE_USAGE_PROFILE_TABLE, |row| row.role == role)
        .expect("ROLE_USAGE_PROFILE_TABLE must have unique roles")
        .expect("ROLE_USAGE_PROFILE_TABLE must cover every ConsoleAgentRole")
        .is_user_facing
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubagentWorkRoleRow {
    pub subagent_role: SubagentRole,
    pub work_role: &'static str,
}

// @table:protocols object=SubagentWorkRole module=stats
pub const SUBAGENT_WORK_ROLE_TABLE: &[SubagentWorkRoleRow] = &[
    SubagentWorkRoleRow {
        subagent_role: SubagentRole::Worker,
        work_role: "worker",
    },
    SubagentWorkRoleRow {
        subagent_role: SubagentRole::Reviewer,
        work_role: "reviewer",
    },
    SubagentWorkRoleRow {
        subagent_role: SubagentRole::Auditor,
        work_role: "auditor",
    },
];

/// Single authoritative table-driven classifier for usage ledger `(agent_category, work_role)`.
pub fn classify_usage_role(
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
    has_parent_task: bool,
) -> (&'static str, &'static str) {
    let profile = appsdk_table_engine::find_rule(ROLE_USAGE_PROFILE_TABLE, |row| row.role == role)
        .expect("ROLE_USAGE_PROFILE_TABLE must have unique roles")
        .expect("ROLE_USAGE_PROFILE_TABLE must cover every ConsoleAgentRole");
    let agent_category =
        if profile.allow_subagent_override && (subagent_role.is_some() || has_parent_task) {
            "subagent"
        } else {
            profile.agent_category
        };
    let work_role = subagent_role
        .and_then(|sr| {
            appsdk_table_engine::find_rule(SUBAGENT_WORK_ROLE_TABLE, |row| {
                row.subagent_role == sr
            })
            .expect("SUBAGENT_WORK_ROLE_TABLE must have unique subagent roles")
            .map(|row| row.work_role)
        })
        .unwrap_or(profile.default_work_role);
    (agent_category, work_role)
}

/// Single immutable usage record persisted to `~/.humanagent/stats/usage.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageLedgerRecord {
    pub ts: String,
    pub ts_ms: i64,
    pub provider_id: String,
    /// Safe redacted key fingerprint (`oauth:<acct8>`, `key:<first4>...<last4>`, or `no-key`).
    pub key_id: String,
    pub model: String,
    pub project_id: String,
    pub agent_key: String,
    /// `"ceo"` | `"explicit"` | `"implicit"` | `"subagent"` | `"memory"`
    pub agent_category: String,
    /// `"worker"` | `"reviewer"` | `"auditor"` | `"orchestration"` | `"interaction"` | `"memory"`
    pub work_role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_input_tokens: u64,
    pub total_tokens: u64,
    #[serde(default)]
    pub latency_ms: u64,
}

pub const DEFAULT_STATS_TIMEZONE: &str = "Asia/Shanghai";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatsFilter {
    pub start_ms: i64,
    pub end_ms: i64,
    /// `"hour"` | `"day"`
    pub bucket_unit: String,
    /// Configured timezone name (defaults to `Asia/Shanghai`, Beijing UTC+8).
    #[serde(default)]
    pub timezone: Option<String>,
    /// Resolved east-of-UTC offset in seconds used for daily/hourly bucketing.
    #[serde(default)]
    pub tz_offset_secs: Option<i32>,
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub agent_category: Option<String>,
    #[serde(default)]
    pub work_role: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricTotals {
    pub calls: u64,
    pub success_calls: u64,
    pub error_calls: u64,
    pub error_rate: f64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_input_tokens: u64,
    pub total_tokens: u64,
    pub avg_tokens_per_call: u64,
    pub cache_hit_rate: f64,
    pub avg_latency_ms: u64,
    pub share_percent: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeBucketPoint {
    pub bucket_start_ms: i64,
    pub label: String,
    pub calls: u64,
    pub errors: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_input_tokens: u64,
    pub total_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelStatsRow {
    pub model: String,
    #[serde(flatten)]
    pub metrics: MetricTotals,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderKeyModelStatsRow {
    pub provider_id: String,
    pub key_id: String,
    pub model: String,
    #[serde(flatten)]
    pub metrics: MetricTotals,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectStatsRow {
    pub project_id: String,
    pub project_name: String,
    #[serde(flatten)]
    pub metrics: MetricTotals,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryStatsRow {
    pub key: String,
    pub label: String,
    #[serde(flatten)]
    pub metrics: MetricTotals,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectAgentRoleRow {
    pub project_id: String,
    pub project_name: String,
    pub agent_category: String,
    pub agent_category_label: String,
    pub work_role: String,
    pub work_role_label: String,
    #[serde(flatten)]
    pub metrics: MetricTotals,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnownCachePattern {
    pub id: String,
    /// `"global"` | `"provider_model"` | `"project"` | `"agent_role"` | `"time_bucket"`
    pub scope: String,
    /// Stable target key matched against `CacheAnomalyItem.target_key` (or `"*"`).
    pub target_key: String,
    pub reason: String,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheDropAttribution {
    /// `"upstream_route_bounce"` | `"prefix_floor_stuck"` | `"provider_switch"` |
    /// `"context_compaction"` | `"idle_ttl_expiry"` | `"cold_start_short_task"` | `"other_prefix_miss"`
    pub code: String,
    pub label: String,
    pub uncached_tokens: u64,
    pub share_percent: f64,
    pub occurrences: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sample_task_ids: Vec<String>,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheAnomalyItem {
    pub id: String,
    /// `"historical_drop"` | `"sustained_low"` | `"bucket_drop"`
    pub kind: String,
    /// `"critical"` | `"warning"`
    pub severity: String,
    /// `"global"` | `"provider_model"` | `"project"` | `"agent_role"` | `"time_bucket"`
    pub scope: String,
    pub target_key: String,
    pub target_label: String,
    pub current_hit_rate: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_hit_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drop_points: Option<f64>,
    pub calls: u64,
    pub input_tokens: u64,
    pub extra_uncached_tokens: u64,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attributions: Vec<CacheDropAttribution>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known_pattern_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known_pattern_reason: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheAnomalyReport {
    /// `"healthy"` | `"warning"` | `"critical"`
    pub status: String,
    pub warning_count: usize,
    pub critical_count: usize,
    pub suppressed_count: usize,
    pub baseline_days: u32,
    pub active_alerts: Vec<CacheAnomalyItem>,
    pub suppressed_items: Vec<CacheAnomalyItem>,
    pub known_patterns: Vec<KnownCachePattern>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageStatsReport {
    pub ok: bool,
    pub start_ms: i64,
    pub end_ms: i64,
    pub bucket_unit: String,
    pub timezone: String,
    pub summary: MetricTotals,
    pub time_series: Vec<TimeBucketPoint>,
    pub by_model: Vec<ModelStatsRow>,
    pub by_provider_key_model: Vec<ProviderKeyModelStatsRow>,
    pub by_project: Vec<ProjectStatsRow>,
    pub by_agent_category: Vec<CategoryStatsRow>,
    pub by_work_role: Vec<CategoryStatsRow>,
    pub by_project_agent_role: Vec<ProjectAgentRoleRow>,
    pub available_providers: Vec<String>,
    pub available_models: Vec<String>,
    pub available_projects: Vec<(String, String)>,
    pub cache_anomalies: CacheAnomalyReport,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyRedactionStrategy {
    OauthAccountPrefix8,
    OauthCodexDefault,
    ApiKeyHeadTail4,
    ApiKeySha256Short,
    NoKey,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct KeyRedactionRule {
    id: &'static str,
    is_oauth_kind: Option<bool>,
    has_account_id: Option<bool>,
    has_api_key: Option<bool>,
    api_key_at_least_10_chars: Option<bool>,
    strategy: KeyRedactionStrategy,
}

// @table:decisions object=KeyRedactionRule module=stats
const KEY_REDACTION_RULE_TABLE: &[KeyRedactionRule] = &[
    KeyRedactionRule {
        id: "oauth_with_account_prefix",
        is_oauth_kind: Some(true),
        has_account_id: Some(true),
        has_api_key: None,
        api_key_at_least_10_chars: None,
        strategy: KeyRedactionStrategy::OauthAccountPrefix8,
    },
    KeyRedactionRule {
        id: "oauth_codex_default",
        is_oauth_kind: Some(true),
        has_account_id: Some(false),
        has_api_key: None,
        api_key_at_least_10_chars: None,
        strategy: KeyRedactionStrategy::OauthCodexDefault,
    },
    KeyRedactionRule {
        id: "api_key_head_tail_4",
        is_oauth_kind: Some(false),
        has_account_id: None,
        has_api_key: Some(true),
        api_key_at_least_10_chars: Some(true),
        strategy: KeyRedactionStrategy::ApiKeyHeadTail4,
    },
    KeyRedactionRule {
        id: "api_key_sha256_short",
        is_oauth_kind: Some(false),
        has_account_id: None,
        has_api_key: Some(true),
        api_key_at_least_10_chars: Some(false),
        strategy: KeyRedactionStrategy::ApiKeySha256Short,
    },
    KeyRedactionRule {
        id: "no_key",
        is_oauth_kind: None,
        has_account_id: None,
        has_api_key: None,
        api_key_at_least_10_chars: None,
        strategy: KeyRedactionStrategy::NoKey,
    },
];

// @table:protocols object=AgentCategoryLabel module=stats protocol=agent_category dir=label
pub const AGENT_CATEGORY_LABEL_TABLE: &[(&str, &str)] = &[
    ("ceo", "总控 CEO"),
    ("explicit", "显式 Agent"),
    ("implicit", "隐式编排 Agent"),
    ("subagent", "子 Agent"),
    ("memory", "记忆 Agent"),
    ("auditor", "深度审计 Auditor"),
];

// @table:protocols object=WorkRoleLabel module=stats protocol=work_role dir=label
pub const WORK_ROLE_LABEL_TABLE: &[(&str, &str)] = &[
    ("worker", "Worker（执行）"),
    ("task_review", "Task Review（任务审查）"),
    ("memory_review", "Memory Review（记忆审查）"),
    ("reviewer", "Reviewer（审查）"),
    ("orchestration", "隐式编排"),
    ("interaction", "显式对话 / 总控"),
    ("memory", "记忆整理"),
];

/// Produces a safe, non-reversible redacted key identifier strictly via `KEY_REDACTION_RULE_TABLE`.
pub fn redact_key_identifier(
    kind: &str,
    api_key: Option<&str>,
    account_id: Option<&str>,
) -> String {
    let is_oauth = kind.eq_ignore_ascii_case("codex-oauth") || kind.eq_ignore_ascii_case("codex");
    let acct = account_id.map(str::trim).filter(|s| !s.is_empty());
    let key = api_key.map(str::trim).filter(|s| !s.is_empty());
    let key_chars: Vec<char> = key.map(|s| s.chars().collect()).unwrap_or_default();
    let m = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
    let strategy = ha_types::table_select::ordered(KEY_REDACTION_RULE_TABLE, |r| {
        m(r.is_oauth_kind, is_oauth)
            && m(r.has_account_id, acct.is_some())
            && m(r.has_api_key, key.is_some())
            && m(r.api_key_at_least_10_chars, key_chars.len() >= 10)
    })
    .map(|r| r.strategy)
    .unwrap_or(KeyRedactionStrategy::NoKey);

    match strategy {
        KeyRedactionStrategy::OauthAccountPrefix8 => {
            let prefix: String = acct.unwrap_or("").chars().take(8).collect();
            format!("oauth:{prefix}")
        }
        KeyRedactionStrategy::OauthCodexDefault => "oauth:codex".to_string(),
        KeyRedactionStrategy::ApiKeyHeadTail4 => {
            let head: String = key_chars[..4].iter().collect();
            let tail: String = key_chars[key_chars.len() - 4..].iter().collect();
            format!("key:{head}…{tail}")
        }
        KeyRedactionStrategy::ApiKeySha256Short => {
            let digest = crate::codex_oauth_op::sha256(key.unwrap_or("").as_bytes());
            let hex: String = digest[..4].iter().map(|b| format!("{b:02x}")).collect();
            format!("key:#{hex}")
        }
        KeyRedactionStrategy::NoKey => "no-key".to_string(),
    }
}

pub fn agent_category_label(cat: &str) -> &'static str {
    appsdk_table_engine::find_rule(AGENT_CATEGORY_LABEL_TABLE, |(k, _)| *k == cat)
        .expect("AGENT_CATEGORY_LABEL_TABLE must have unique keys")
        .map(|(_, label)| *label)
        .unwrap_or("其他 Agent")
}

pub fn work_role_label(role: &str) -> &'static str {
    appsdk_table_engine::find_rule(WORK_ROLE_LABEL_TABLE, |(k, _)| *k == role)
        .expect("WORK_ROLE_LABEL_TABLE must have unique keys")
        .map(|(_, label)| *label)
        .unwrap_or("其他工作")
}

/// Pure aggregation operator producing full multi-dimensional usage statistics.
pub fn aggregate_usage_stats(
    records: &[UsageLedgerRecord],
    filter: &StatsFilter,
    project_names: &BTreeMap<String, String>,
) -> UsageStatsReport {
    aggregate_usage_stats_with_known_patterns(records, filter, project_names, &[])
}

/// Pure aggregation operator with user-configured known cache patterns for anomaly filtering,
/// routing directly through `S7UsageTelemetryAggregation`.
pub fn aggregate_usage_stats_with_known_patterns(
    records: &[UsageLedgerRecord],
    filter: &StatsFilter,
    project_names: &BTreeMap<String, String>,
    known_patterns: &[KnownCachePattern],
) -> UsageStatsReport {
    use crate::subjects::s7_usage_telemetry_plan::{
        s7_usage_telemetry_aggregation, UsageTelemetryPlanContext, UsageTelemetryPlanRequest,
        DEFAULT_USAGE_TELEMETRY_POLICY_TABLE,
    };
    use pipeline_runtime::ontology::CompositeChip;

    let hourly = filter.bucket_unit.eq_ignore_ascii_case("hour");
    let tz_name = filter
        .timezone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_STATS_TIMEZONE)
        .to_string();
    let tz_offset_secs = filter.tz_offset_secs.unwrap_or_else(|| {
        crate::patrol_op::resolve_timezone_offset(&tz_name, chrono::Utc::now())
            .map(|o| o.local_minus_utc())
            .unwrap_or(8 * 3600)
    });
    let ctx = UsageTelemetryPlanContext {
        policy: &DEFAULT_USAGE_TELEMETRY_POLICY_TABLE,
        records,
        filter,
        resolved_timezone: &tz_name,
        project_names,
        known_patterns,
    };
    let report = s7_usage_telemetry_aggregation()
        .run(
            &ctx,
            UsageTelemetryPlanRequest {
                hourly_buckets: hourly,
                tz_offset_secs,
            },
        )
        .expect("S7UsageTelemetryAggregation is total over UsageLedgerRecord slices");
    report
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheDropStepFacts {
    pub is_first_step: bool,
    pub provider_or_model_changed: bool,
    pub is_compaction: bool,
    pub is_idle_ttl_expiry: bool,
    pub is_route_bounce: bool,
    pub is_prefix_floor_stuck: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheDropCauseSpecRow {
    pub is_first_step: Option<bool>,
    pub provider_or_model_changed: Option<bool>,
    pub is_compaction: Option<bool>,
    pub is_idle_ttl_expiry: Option<bool>,
    pub is_route_bounce: Option<bool>,
    pub is_prefix_floor_stuck: Option<bool>,
    pub code: &'static str,
    pub label: &'static str,
    pub detail: &'static str,
}

// @table:decisions object=CacheDropCause module=stats
pub const CACHE_DROP_CAUSE_SPEC_TABLE: &[CacheDropCauseSpecRow] = &[
    CacheDropCauseSpecRow {
        is_first_step: Some(true),
        provider_or_model_changed: None,
        is_compaction: None,
        is_idle_ttl_expiry: None,
        is_route_bounce: None,
        is_prefix_floor_stuck: None,
        code: "cold_start_short_task",
        label: "冷启动 / 短任务首步预热",
        detail: "新任务首步冷启动或短任务占比偏高，尚未进入多步缓存复用阶段",
    },
    CacheDropCauseSpecRow {
        is_first_step: Some(false),
        provider_or_model_changed: Some(true),
        is_compaction: None,
        is_idle_ttl_expiry: None,
        is_route_bounce: None,
        is_prefix_floor_stuck: None,
        code: "provider_switch",
        label: "同任务 Provider / 模型切换",
        detail: "同一任务中途切换了 Provider 或模型，导致原有 KV 缓存前缀整体失效",
    },
    CacheDropCauseSpecRow {
        is_first_step: Some(false),
        provider_or_model_changed: Some(false),
        is_compaction: Some(true),
        is_idle_ttl_expiry: None,
        is_route_bounce: None,
        is_prefix_floor_stuck: None,
        code: "context_compaction",
        label: "上下文压缩 / 重置前缀",
        detail: "单任务输入 Token 骤降（压缩或会话重建），历史前缀重置后需重新预热",
    },
    CacheDropCauseSpecRow {
        is_first_step: Some(false),
        provider_or_model_changed: Some(false),
        is_compaction: Some(false),
        is_idle_ttl_expiry: Some(true),
        is_route_bounce: None,
        is_prefix_floor_stuck: None,
        code: "idle_ttl_expiry",
        label: "长间隔空闲缓存过期",
        detail: "相邻调用间隔超过 5 分钟，上游 KV 缓存因 TTL 过期重建",
    },
    CacheDropCauseSpecRow {
        is_first_step: Some(false),
        provider_or_model_changed: Some(false),
        is_compaction: Some(false),
        is_idle_ttl_expiry: Some(false),
        is_route_bounce: Some(true),
        is_prefix_floor_stuck: None,
        code: "upstream_route_bounce",
        label: "上游路由横跳 / 分片未命中",
        detail: "同任务递增调用短时间内命中率骤降后立刻反弹，请求被打到不同上游账号/节点或分片未命中",
    },
    CacheDropCauseSpecRow {
        is_first_step: Some(false),
        provider_or_model_changed: Some(false),
        is_compaction: Some(false),
        is_idle_ttl_expiry: Some(false),
        is_route_bounce: Some(false),
        is_prefix_floor_stuck: Some(true),
        code: "prefix_floor_stuck",
        label: "固定前缀 / 断点冻结未命中",
        detail: "输入持续增长但命中 Token 精确停留在同一数值不随新轮次前进，常见于上游固定缓存断点未滚动或前缀变动",
    },
    CacheDropCauseSpecRow {
        is_first_step: None,
        provider_or_model_changed: None,
        is_compaction: None,
        is_idle_ttl_expiry: None,
        is_route_bounce: None,
        is_prefix_floor_stuck: None,
        code: "other_prefix_miss",
        label: "新增上下文 / 其他前缀未命中",
        detail: "单步新增大块文件读取或未归类的上游缓存淘汰",
    },
];

pub fn evaluate_cache_drop_cause_row(facts: CacheDropStepFacts) -> &'static CacheDropCauseSpecRow {
    let m = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
    ha_types::table_select::ordered(CACHE_DROP_CAUSE_SPEC_TABLE, |r| {
        m(r.is_first_step, facts.is_first_step)
            && m(r.provider_or_model_changed, facts.provider_or_model_changed)
            && m(r.is_compaction, facts.is_compaction)
            && m(r.is_idle_ttl_expiry, facts.is_idle_ttl_expiry)
            && m(r.is_route_bounce, facts.is_route_bounce)
            && m(r.is_prefix_floor_stuck, facts.is_prefix_floor_stuck)
    })
    .expect("CACHE_DROP_CAUSE_SPEC_TABLE must end with catch-all fallback row")
}

/// Pure table-driven root-cause classifier (`CACHE_DROP_CAUSE_SPEC_TABLE`) for prompt-cache hit-rate drops.
pub fn attribute_cache_drop_causes(records: &[&UsageLedgerRecord]) -> Vec<CacheDropAttribution> {
    crate::subjects::s7_usage_telemetry_plan::attribute_cache_drop_causes_with_policy(
        &crate::subjects::s7_usage_telemetry_plan::DEFAULT_USAGE_TELEMETRY_POLICY_TABLE,
        records,
    )
}

/// Pure operator detecting unexpected prompt-cache hit-rate drops and sustained low hit rates
/// relative to the preceding historical baseline, while separating known patterns.
pub fn detect_cache_anomalies(
    records: &[UsageLedgerRecord],
    filter: &StatsFilter,
    project_names: &BTreeMap<String, String>,
    time_series: &[TimeBucketPoint],
    known_patterns: &[KnownCachePattern],
) -> CacheAnomalyReport {
    crate::subjects::s7_usage_telemetry_plan::detect_cache_anomalies_with_policy(
        &crate::subjects::s7_usage_telemetry_plan::DEFAULT_USAGE_TELEMETRY_POLICY_TABLE,
        records,
        filter,
        project_names,
        time_series,
        known_patterns,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_keys_without_exposing_secrets() {
        assert_eq!(
            redact_key_identifier("codex-oauth", Some("secret-jwt"), Some("0fe4b87a-9baa-4d12")),
            "oauth:0fe4b87a"
        );
        assert_eq!(
            redact_key_identifier("http", Some("sk-proj-1234567890abcd"), None),
            "key:sk-p…abcd"
        );
        assert_eq!(redact_key_identifier("http", None, None), "no-key");
    }

    #[test]
    fn aggregates_provider_key_model_project_agent_and_work_role() {
        let base_ms = 1_760_000_000_000_i64;
        let records = vec![
            UsageLedgerRecord {
                ts: "2026-12-05T01:00:00Z".into(),
                ts_ms: base_ms + 1000,
                provider_id: "codex-oauth".into(),
                key_id: "oauth:0fe4b87a".into(),
                model: "gpt-6.2-sol".into(),
                project_id: "proj-alpha".into(),
                agent_key: "proj-alpha:implicit".into(),
                agent_category: "subagent".into(),
                work_role: "worker".into(),
                task_id: Some("t1".into()),
                ok: true,
                error_code: None,
                input_tokens: 1000,
                output_tokens: 500,
                cached_input_tokens: 600,
                total_tokens: 1500,
                latency_ms: 1200,
            },
            UsageLedgerRecord {
                ts: "2026-12-05T01:30:00Z".into(),
                ts_ms: base_ms + 60_000,
                provider_id: "rcc-anthropic".into(),
                key_id: "no-key".into(),
                model: "gpt-5.4".into(),
                project_id: "global".into(),
                agent_key: "global:memory".into(),
                agent_category: "memory".into(),
                work_role: "memory".into(),
                task_id: Some("t2".into()),
                ok: false,
                error_code: Some("provider.429".into()),
                input_tokens: 500,
                output_tokens: 0,
                cached_input_tokens: 0,
                total_tokens: 500,
                latency_ms: 800,
            },
        ];
        let mut names = BTreeMap::new();
        names.insert("proj-alpha".into(), "Alpha 项目".into());
        names.insert("global".into(), "全局总控处理中心".into());

        let rep = aggregate_usage_stats(
            &records,
            &StatsFilter {
                start_ms: base_ms,
                end_ms: base_ms + 3_600_000,
                bucket_unit: "hour".into(),
                ..Default::default()
            },
            &names,
        );
        assert_eq!(rep.summary.calls, 2);
        assert_eq!(rep.summary.error_calls, 1);
        assert_eq!(rep.summary.error_rate, 50.0);
        assert_eq!(rep.summary.total_tokens, 2000);
        assert_eq!(rep.summary.avg_tokens_per_call, 1000);
        assert_eq!(rep.summary.cache_hit_rate, 40.0); // 600 / 1500 = 40%
        assert_eq!(rep.by_model.len(), 2);
        assert_eq!(rep.by_model[0].model, "gpt-6.2-sol");
        assert_eq!(rep.by_model[0].metrics.share_percent, 75.0);
        assert_eq!(rep.by_provider_key_model.len(), 2);
        assert_eq!(rep.by_project[0].project_name, "Alpha 项目");
        assert_eq!(rep.by_agent_category.len(), 2);
        assert_eq!(rep.by_work_role.len(), 2);
        assert_eq!(rep.by_project_agent_role.len(), 2);
    }

    #[test]
    fn daily_buckets_default_to_beijing_and_respect_configured_timezone() {
        // 2026-12-07 17:00:00 UTC == 2026-12-08 01:00:00 Asia/Shanghai (UTC+8)
        let ts_ms = 1_796_662_800_000i64;
        let rec = UsageLedgerRecord {
            ts: "2026-12-07T17:00:00Z".into(),
            ts_ms,
            provider_id: "p".into(),
            key_id: "k".into(),
            model: "m".into(),
            project_id: "global".into(),
            agent_key: "gp-mvp:ceo".into(),
            agent_category: "ceo".into(),
            work_role: "interaction".into(),
            task_id: None,
            ok: true,
            error_code: None,
            input_tokens: 100,
            output_tokens: 50,
            cached_input_tokens: 0,
            total_tokens: 150,
            latency_ms: 100,
        };
        let names = BTreeMap::new();
        // Default timezone (Asia/Shanghai UTC+8) -> bucketed on 2026-12-08
        let bj = aggregate_usage_stats(
            std::slice::from_ref(&rec),
            &StatsFilter {
                start_ms: ts_ms - 1000,
                end_ms: ts_ms + 1000,
                bucket_unit: "day".into(),
                ..Default::default()
            },
            &names,
        );
        assert_eq!(bj.timezone, "Asia/Shanghai");
        assert_eq!(bj.time_series[0].label, "2026-12-08");

        // Configured UTC -> bucketed on 2026-12-07
        let utc = aggregate_usage_stats(
            std::slice::from_ref(&rec),
            &StatsFilter {
                start_ms: ts_ms - 1000,
                end_ms: ts_ms + 1000,
                bucket_unit: "day".into(),
                timezone: Some("UTC".into()),
                tz_offset_secs: Some(0),
                ..Default::default()
            },
            &names,
        );
        assert_eq!(utc.timezone, "UTC");
        assert_eq!(utc.time_series[0].label, "2026-12-07");
    }

    fn make_usage_rec(
        ts_ms: i64,
        provider_id: &str,
        model: &str,
        project_id: &str,
        input_tokens: u64,
        cached_input_tokens: u64,
    ) -> UsageLedgerRecord {
        UsageLedgerRecord {
            ts: "2026-12-08T00:00:00Z".into(),
            ts_ms,
            provider_id: provider_id.into(),
            key_id: "k".into(),
            model: model.into(),
            project_id: project_id.into(),
            agent_key: format!("{project_id}:explicit"),
            agent_category: "explicit".into(),
            work_role: "interaction".into(),
            task_id: None,
            ok: true,
            error_code: None,
            input_tokens,
            output_tokens: 200,
            cached_input_tokens,
            total_tokens: input_tokens + 200,
            latency_ms: 500,
        }
    }

    #[test]
    fn detects_historical_cache_drop_and_respects_known_patterns() {
        let day_ms = 86_400_000_i64;
        let window_start = 1_796_700_000_000_i64;
        let mut records = Vec::new();
        // 30 baseline calls at 94% cache hit rate
        for i in 0..30 {
            records.push(make_usage_rec(
                window_start - 2 * day_ms + i * 60_000,
                "codex-oauth",
                "gpt-6.2-sol",
                "proj-a",
                20_000,
                18_800,
            ));
        }
        // 20 current calls dropped to 70% cache hit rate (-24pp -> warning)
        for i in 0..20 {
            records.push(make_usage_rec(
                window_start + i * 60_000,
                "codex-oauth",
                "gpt-6.2-sol",
                "proj-a",
                20_000,
                14_000,
            ));
        }
        let filter = StatsFilter {
            start_ms: window_start,
            end_ms: window_start + day_ms,
            bucket_unit: "hour".into(),
            ..Default::default()
        };
        let names = BTreeMap::new();
        let rep = aggregate_usage_stats(&records, &filter, &names);
        assert_eq!(rep.cache_anomalies.status, "warning");
        assert!(
            rep.cache_anomalies.active_alerts.iter().any(|a| {
                a.kind == "historical_drop"
                    && a.scope == "provider_model"
                    && a.target_key == "codex-oauth::gpt-6.2-sol"
            }),
            "expected historical_drop alert for codex-oauth::gpt-6.2-sol, got: {:?}",
            rep.cache_anomalies.active_alerts
        );

        // Suppressing the known pattern moves it from active_alerts to suppressed_items
        let known = vec![KnownCachePattern {
            id: "pat-1".into(),
            scope: "provider_model".into(),
            target_key: "codex-oauth::gpt-6.2-sol".into(),
            reason: "已知周二模型切换缓存冷启动".into(),
            created_at: "2026-12-08T00:00:00Z".into(),
        }];
        let rep2 = aggregate_usage_stats_with_known_patterns(&records, &filter, &names, &known);
        assert!(!rep2.cache_anomalies.active_alerts.iter().any(|a| {
            a.scope == "provider_model" && a.target_key == "codex-oauth::gpt-6.2-sol"
        }));
        assert!(rep2.cache_anomalies.suppressed_items.iter().any(|a| {
            a.scope == "provider_model"
                && a.target_key == "codex-oauth::gpt-6.2-sol"
                && a.known_pattern_id.as_deref() == Some("pat-1")
        }));
    }

    #[test]
    fn detects_sustained_low_cache_hit_and_auto_suppresses_no_cache_reporting_provider() {
        let day_ms = 86_400_000_i64;
        let window_start = 1_796_700_000_000_i64;
        let mut records = Vec::new();
        // Sustained low hit rate (20%) on large prompts -> critical
        for i in 0..25 {
            records.push(make_usage_rec(
                window_start + i * 60_000,
                "rcc-responses",
                "deepseek-v4.1-flash",
                "proj-low",
                15_000,
                3_000,
            ));
        }
        // Provider that never reports cached tokens across 60 calls -> auto-suppressed as known pattern
        for i in 0..60 {
            records.push(make_usage_rec(
                window_start + i * 30_000,
                "legacy-no-cache",
                "plain-model",
                "proj-legacy",
                12_000,
                0,
            ));
        }
        let filter = StatsFilter {
            start_ms: window_start,
            end_ms: window_start + day_ms,
            bucket_unit: "hour".into(),
            ..Default::default()
        };
        let rep = aggregate_usage_stats(&records, &filter, &BTreeMap::new());
        assert_eq!(rep.cache_anomalies.status, "critical");
        assert!(rep.cache_anomalies.active_alerts.iter().any(|a| {
            a.kind == "sustained_low"
                && a.severity == "critical"
                && a.target_key == "rcc-responses::deepseek-v4.1-flash"
        }));
        assert!(!rep.cache_anomalies.active_alerts.iter().any(|a| {
            a.scope == "provider_model" && a.target_key == "legacy-no-cache::plain-model"
        }));
        assert!(rep.cache_anomalies.suppressed_items.iter().any(|a| {
            a.scope == "provider_model" && a.target_key == "legacy-no-cache::plain-model"
        }));
    }

    #[test]
    fn attributes_cache_drop_causes_deterministically() {
        let mk = |ts_ms: i64, task: &str, prov: &str, model: &str, inp: u64, cached: u64| {
            let mut r = make_usage_rec(ts_ms, prov, model, "proj-1", inp, cached);
            r.task_id = Some(task.to_string());
            r
        };
        let t0 = 1_796_700_000_000i64;
        let recs = vec![
            // Task A: upstream route bounce with consecutive cold-node zero-cache calls (96% -> 0% -> 0% -> 0% -> 95%)
            mk(t0, "task-bounce", "rcc-responses", "deepseek-v4.1-flash", 140_000, 134_000),
            mk(t0 + 14_000, "task-bounce", "rcc-responses", "deepseek-v4.1-flash", 145_000, 0),
            mk(t0 + 28_000, "task-bounce", "rcc-responses", "deepseek-v4.1-flash", 148_000, 0),
            mk(t0 + 42_000, "task-bounce", "rcc-responses", "deepseek-v4.1-flash", 150_000, 0),
            mk(t0 + 56_000, "task-bounce", "rcc-responses", "deepseek-v4.1-flash", 152_000, 144_400),
            // Task B: fixed system prefix floor stuck at 12032 while input grows + 55%..80% frozen band
            mk(t0, "task-floor", "rcc-responses", "deepseek-v4.1-flash", 40_000, 12_032),
            mk(t0 + 10_000, "task-floor", "rcc-responses", "deepseek-v4.1-flash", 60_000, 12_032),
            mk(t0 + 20_000, "task-floor", "rcc-responses", "deepseek-v4.1-flash", 85_000, 12_032),
            mk(t0, "task-floor-mid", "rcc-responses", "deepseek-v4.1-flash", 100_000, 60_020),
            mk(t0 + 10_000, "task-floor-mid", "rcc-responses", "deepseek-v4.1-flash", 102_500, 60_020),
            // Task C: provider switch mid-task
            mk(t0, "task-switch", "codex-oauth", "gpt-6.2-sol", 50_000, 45_000),
            mk(t0 + 15_000, "task-switch", "rcc-responses", "deepseek-v4.1-flash", 55_000, 0),
            // Task D: context compaction reset (input drops >30%)
            mk(t0, "task-compact", "rcc-responses", "deepseek-v4.1-flash", 120_000, 110_000),
            mk(t0 + 10_000, "task-compact", "rcc-responses", "deepseek-v4.1-flash", 35_000, 5_000),
        ];
        let refs: Vec<&UsageLedgerRecord> = recs.iter().collect();
        let attrs = attribute_cache_drop_causes(&refs);
        assert!(!attrs.is_empty());
        let bounce = attrs
            .iter()
            .find(|a| a.code == "upstream_route_bounce")
            .expect("expected upstream_route_bounce attribution");
        assert!(bounce.sample_task_ids.contains(&"task-bounce".to_string()));
        assert_eq!(
            bounce.occurrences, 3,
            "consecutive zero-cache calls within bounce streak must all count as upstream_route_bounce, got: {bounce:?}"
        );
        let floor = attrs
            .iter()
            .find(|a| a.code == "prefix_floor_stuck")
            .expect("expected prefix_floor_stuck attribution");
        assert!(floor.sample_task_ids.contains(&"task-floor".to_string()));
        assert!(
            floor.sample_task_ids.contains(&"task-floor-mid".to_string()),
            "55%-80% frozen cache band must classify under prefix_floor_stuck, got: {floor:?}"
        );
    }

    #[test]
    fn role_usage_profile_table_covers_all_roles_and_subagent_override() {
        for role in [
            ConsoleAgentRole::Ceo,
            ConsoleAgentRole::Explicit,
            ConsoleAgentRole::Implicit,
            ConsoleAgentRole::Memory,
            ConsoleAgentRole::Patrol,
            ConsoleAgentRole::Auditor,
        ] {
            let (cat, work) = classify_usage_role(role, None, false);
            assert!(!cat.is_empty() && !work.is_empty());
        }
        assert_eq!(
            classify_usage_role(ConsoleAgentRole::Memory, Some(SubagentRole::Worker), true),
            ("memory", "worker")
        );
        assert_eq!(
            classify_usage_role(ConsoleAgentRole::Implicit, Some(SubagentRole::Reviewer), true),
            ("subagent", "reviewer")
        );
        assert_eq!(
            classify_usage_role(ConsoleAgentRole::Explicit, None, true),
            ("subagent", "interaction")
        );
        assert_eq!(
            classify_usage_role(ConsoleAgentRole::Implicit, None, false),
            ("implicit", "orchestration")
        );
    }
}

/// Pure operator that computes per-round model timing, estimated output tokens, tokens/sec,
/// and prompt cache hit rate for journal telemetry.
pub fn compute_round_model_timing(
    model: &str,
    text: &str,
    tool_calls: &[ha_types::ToolCall],
    usage: Option<&ha_types::ModelUsage>,
    model_duration_ms: u64,
    first_token_ms: Option<u64>,
) -> serde_json::Value {
    let model_key = if model.trim().is_empty() { "unknown" } else { model };
    let timing = crate::wasm_chips::sse_decode::compute_model_timing_wasm(
        model_key,
        text,
        tool_calls,
        usage,
        model_duration_ms,
        first_token_ms,
    )
    .expect("sealed WASM timing computation succeeds for valid inputs");
    let ttft_ms = timing.first_token_ms.unwrap_or(timing.duration_ms);
    let stream_ms = timing.duration_ms.saturating_sub(ttft_ms);
    serde_json::json!({
        "durationMs": timing.duration_ms,
        "ttftMs": ttft_ms,
        "streamMs": stream_ms,
        "outputTokens": timing.output_tokens,
        "tokensPerSec": timing.tokens_per_sec,
        "estimated": timing.estimated,
        "cacheHitRate": timing.cache_hit_rate,
        "model": model,
    })
}
