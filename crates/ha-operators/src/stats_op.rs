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
    ROLE_USAGE_PROFILE_TABLE
        .iter()
        .find(|row| row.role == role)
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
        subagent_role: SubagentRole::Planner,
        work_role: "planner",
    },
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
    let profile = ROLE_USAGE_PROFILE_TABLE
        .iter()
        .find(|row| row.role == role)
        .expect("ROLE_USAGE_PROFILE_TABLE must cover every ConsoleAgentRole");
    let agent_category =
        if profile.allow_subagent_override && (subagent_role.is_some() || has_parent_task) {
            "subagent"
        } else {
            profile.agent_category
        };
    let work_role = subagent_role
        .and_then(|sr| {
            SUBAGENT_WORK_ROLE_TABLE
                .iter()
                .find(|row| row.subagent_role == sr)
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
    /// `"planner"` | `"worker"` | `"reviewer"` | `"orchestration"` | `"interaction"` | `"memory"`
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
    ("planner", "Planner（规划）"),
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
    let strategy = KEY_REDACTION_RULE_TABLE
        .iter()
        .find(|r| {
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
    AGENT_CATEGORY_LABEL_TABLE
        .iter()
        .find(|(k, _)| *k == cat)
        .map(|(_, label)| *label)
        .unwrap_or("其他 Agent")
}

pub fn work_role_label(role: &str) -> &'static str {
    WORK_ROLE_LABEL_TABLE
        .iter()
        .find(|(k, _)| *k == role)
        .map(|(_, label)| *label)
        .unwrap_or("其他工作")
}

#[derive(Default)]
struct Accum {
    calls: u64,
    success_calls: u64,
    error_calls: u64,
    input_tokens: u64,
    output_tokens: u64,
    cached_input_tokens: u64,
    total_tokens: u64,
    total_latency_ms: u64,
}

impl Accum {
    fn add(&mut self, r: &UsageLedgerRecord) {
        self.calls += 1;
        if r.ok {
            self.success_calls += 1;
        } else {
            self.error_calls += 1;
        }
        self.input_tokens += r.input_tokens;
        self.output_tokens += r.output_tokens;
        self.cached_input_tokens += r.cached_input_tokens;
        let eff_total = if r.total_tokens > 0 {
            r.total_tokens
        } else {
            r.input_tokens + r.output_tokens
        };
        self.total_tokens += eff_total;
        self.total_latency_ms += r.latency_ms;
    }

    fn finalize(&self, grand_total_tokens: u64) -> MetricTotals {
        let round1 = |v: f64| (v * 10.0).round() / 10.0;
        let error_rate = if self.calls > 0 {
            round1((self.error_calls as f64 / self.calls as f64) * 100.0)
        } else {
            0.0
        };
        let avg_tokens_per_call = if self.calls > 0 {
            self.total_tokens / self.calls
        } else {
            0
        };
        let cache_hit_rate = if self.input_tokens > 0 {
            round1(((self.cached_input_tokens as f64 / self.input_tokens as f64) * 100.0).min(100.0))
        } else {
            0.0
        };
        let avg_latency_ms = if self.calls > 0 {
            self.total_latency_ms / self.calls
        } else {
            0
        };
        let share_percent = if grand_total_tokens > 0 {
            round1((self.total_tokens as f64 / grand_total_tokens as f64) * 100.0)
        } else {
            0.0
        };
        MetricTotals {
            calls: self.calls,
            success_calls: self.success_calls,
            error_calls: self.error_calls,
            error_rate,
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            cached_input_tokens: self.cached_input_tokens,
            total_tokens: self.total_tokens,
            avg_tokens_per_call,
            cache_hit_rate,
            avg_latency_ms,
            share_percent,
        }
    }
}

fn bucket_start_and_label(ts_ms: i64, hourly: bool, tz_offset_secs: i32) -> (i64, String) {
    let bucket_ms = if hourly { 3_600_000 } else { 86_400_000 };
    let offset_ms = (tz_offset_secs as i64) * 1000;
    let start = (ts_ms + offset_ms).div_euclid(bucket_ms) * bucket_ms - offset_ms;
    let offset = chrono::FixedOffset::east_opt(tz_offset_secs)
        .unwrap_or_else(|| chrono::FixedOffset::east_opt(8 * 3600).expect("UTC+8"));
    let dt = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(start)
        .unwrap_or_else(chrono::Utc::now)
        .with_timezone(&offset);
    let label = if hourly {
        dt.format("%m-%d %H:00").to_string()
    } else {
        dt.format("%Y-%m-%d").to_string()
    };
    (start, label)
}

/// Pure aggregation operator producing full multi-dimensional usage statistics.
pub fn aggregate_usage_stats(
    records: &[UsageLedgerRecord],
    filter: &StatsFilter,
    project_names: &BTreeMap<String, String>,
) -> UsageStatsReport {
    aggregate_usage_stats_with_known_patterns(records, filter, project_names, &[])
}

/// Pure aggregation operator with user-configured known cache patterns for anomaly filtering.
pub fn aggregate_usage_stats_with_known_patterns(
    records: &[UsageLedgerRecord],
    filter: &StatsFilter,
    project_names: &BTreeMap<String, String>,
    known_patterns: &[KnownCachePattern],
) -> UsageStatsReport {
    let mut avail_providers = std::collections::BTreeSet::new();
    let mut avail_models = std::collections::BTreeSet::new();
    let mut avail_projects = BTreeMap::<String, String>::new();

    let mut summary_acc = Accum::default();
    let mut by_model_acc = BTreeMap::<String, Accum>::new();
    let mut by_pkm_acc = BTreeMap::<(String, String, String), Accum>::new();
    let mut by_project_acc = BTreeMap::<String, Accum>::new();
    let mut by_agent_cat_acc = BTreeMap::<String, Accum>::new();
    let mut by_work_role_acc = BTreeMap::<String, Accum>::new();
    let mut by_proj_agent_role_acc = BTreeMap::<(String, String, String), Accum>::new();
    let mut ts_acc = BTreeMap::<i64, TimeBucketPoint>::new();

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

    for r in records {
        if r.ts_ms < filter.start_ms || r.ts_ms > filter.end_ms {
            continue;
        }
        avail_providers.insert(r.provider_id.clone());
        avail_models.insert(r.model.clone());
        let pname = project_names
            .get(&r.project_id)
            .cloned()
            .unwrap_or_else(|| r.project_id.clone());
        avail_projects.insert(r.project_id.clone(), pname);

        if let Some(ref p) = filter.provider_id {
            if !p.is_empty() && r.provider_id != *p {
                continue;
            }
        }
        if let Some(ref m) = filter.model {
            if !m.is_empty() && r.model != *m {
                continue;
            }
        }
        if let Some(ref pr) = filter.project_id {
            if !pr.is_empty() && r.project_id != *pr {
                continue;
            }
        }
        if let Some(ref ac) = filter.agent_category {
            if !ac.is_empty() && r.agent_category != *ac {
                continue;
            }
        }
        if let Some(ref wr) = filter.work_role {
            if !wr.is_empty() && r.work_role != *wr {
                continue;
            }
        }

        summary_acc.add(r);
        by_model_acc.entry(r.model.clone()).or_default().add(r);
        by_pkm_acc
            .entry((r.provider_id.clone(), r.key_id.clone(), r.model.clone()))
            .or_default()
            .add(r);
        by_project_acc.entry(r.project_id.clone()).or_default().add(r);
        by_agent_cat_acc
            .entry(r.agent_category.clone())
            .or_default()
            .add(r);
        by_work_role_acc
            .entry(r.work_role.clone())
            .or_default()
            .add(r);
        by_proj_agent_role_acc
            .entry((
                r.project_id.clone(),
                r.agent_category.clone(),
                r.work_role.clone(),
            ))
            .or_default()
            .add(r);

        let (b_start, b_label) = bucket_start_and_label(r.ts_ms, hourly, tz_offset_secs);
        let eff_total = if r.total_tokens > 0 {
            r.total_tokens
        } else {
            r.input_tokens + r.output_tokens
        };
        let entry = ts_acc.entry(b_start).or_insert_with(|| TimeBucketPoint {
            bucket_start_ms: b_start,
            label: b_label,
            calls: 0,
            errors: 0,
            input_tokens: 0,
            output_tokens: 0,
            cached_input_tokens: 0,
            total_tokens: 0,
        });
        entry.calls += 1;
        if !r.ok {
            entry.errors += 1;
        }
        entry.input_tokens += r.input_tokens;
        entry.output_tokens += r.output_tokens;
        entry.cached_input_tokens += r.cached_input_tokens;
        entry.total_tokens += eff_total;
    }

    let grand_total = summary_acc.total_tokens;
    let summary = summary_acc.finalize(grand_total);

    let mut by_model: Vec<ModelStatsRow> = by_model_acc
        .into_iter()
        .map(|(model, acc)| ModelStatsRow {
            model,
            metrics: acc.finalize(grand_total),
        })
        .collect();
    by_model.sort_by(|a, b| b.metrics.total_tokens.cmp(&a.metrics.total_tokens));

    let mut by_provider_key_model: Vec<ProviderKeyModelStatsRow> = by_pkm_acc
        .into_iter()
        .map(|((provider_id, key_id, model), acc)| ProviderKeyModelStatsRow {
            provider_id,
            key_id,
            model,
            metrics: acc.finalize(grand_total),
        })
        .collect();
    by_provider_key_model.sort_by(|a, b| b.metrics.total_tokens.cmp(&a.metrics.total_tokens));

    let mut by_project: Vec<ProjectStatsRow> = by_project_acc
        .into_iter()
        .map(|(project_id, acc)| {
            let project_name = project_names
                .get(&project_id)
                .cloned()
                .unwrap_or_else(|| project_id.clone());
            ProjectStatsRow {
                project_id,
                project_name,
                metrics: acc.finalize(grand_total),
            }
        })
        .collect();
    by_project.sort_by(|a, b| b.metrics.total_tokens.cmp(&a.metrics.total_tokens));

    let mut by_agent_category: Vec<CategoryStatsRow> = by_agent_cat_acc
        .into_iter()
        .map(|(key, acc)| {
            let label = agent_category_label(&key).to_string();
            CategoryStatsRow {
                key,
                label,
                metrics: acc.finalize(grand_total),
            }
        })
        .collect();
    by_agent_category.sort_by(|a, b| b.metrics.total_tokens.cmp(&a.metrics.total_tokens));

    let mut by_work_role: Vec<CategoryStatsRow> = by_work_role_acc
        .into_iter()
        .map(|(key, acc)| {
            let label = work_role_label(&key).to_string();
            CategoryStatsRow {
                key,
                label,
                metrics: acc.finalize(grand_total),
            }
        })
        .collect();
    by_work_role.sort_by(|a, b| b.metrics.total_tokens.cmp(&a.metrics.total_tokens));

    let mut by_project_agent_role: Vec<ProjectAgentRoleRow> = by_proj_agent_role_acc
        .into_iter()
        .map(|((project_id, agent_category, work_role), acc)| {
            let project_name = project_names
                .get(&project_id)
                .cloned()
                .unwrap_or_else(|| project_id.clone());
            let agent_category_label = agent_category_label(&agent_category).to_string();
            let work_role_label = work_role_label(&work_role).to_string();
            ProjectAgentRoleRow {
                project_id,
                project_name,
                agent_category,
                agent_category_label,
                work_role,
                work_role_label,
                metrics: acc.finalize(grand_total),
            }
        })
        .collect();
    by_project_agent_role.sort_by(|a, b| b.metrics.total_tokens.cmp(&a.metrics.total_tokens));

    let time_series: Vec<TimeBucketPoint> = ts_acc.into_values().collect();
    let cache_anomalies =
        detect_cache_anomalies(records, filter, project_names, &time_series, known_patterns);

    UsageStatsReport {
        ok: true,
        start_ms: filter.start_ms,
        end_ms: filter.end_ms,
        bucket_unit: if hourly { "hour".into() } else { "day".into() },
        timezone: tz_name,
        summary,
        time_series,
        by_model,
        by_provider_key_model,
        by_project,
        by_agent_category,
        by_work_role,
        by_project_agent_role,
        available_providers: avail_providers.into_iter().collect(),
        available_models: avail_models.into_iter().collect(),
        available_projects: avail_projects.into_iter().collect(),
        cache_anomalies,
    }
}

const CACHE_BASELINE_DAYS: u32 = 14;
const CACHE_BASELINE_WINDOW_MS: i64 = (CACHE_BASELINE_DAYS as i64) * 86_400_000;
const MIN_CUR_CALLS_DROP: u64 = 15;
const MIN_CUR_INPUT_DROP: u64 = 100_000;
const MIN_BASE_CALLS_DROP: u64 = 20;
const MIN_BASE_INPUT_DROP: u64 = 200_000;
const MIN_BASE_HIT_RATE_FOR_DROP: f64 = 40.0;
const DROP_WARN_POINTS: f64 = 12.0;
const DROP_CRIT_POINTS: f64 = 25.0;

const MIN_CUR_CALLS_LOW: u64 = 20;
const MIN_CUR_INPUT_LOW: u64 = 200_000;
const MIN_AVG_INPUT_FOR_LOW: u64 = 4_000;
const SUSTAINED_LOW_WARN_RATE: f64 = 45.0;
const SUSTAINED_LOW_CRIT_RATE: f64 = 25.0;
const SUSTAINED_LOW_TARGET_RATE: f64 = 75.0;

const MIN_BUCKET_CALLS: u64 = 15;
const MIN_BUCKET_INPUT: u64 = 200_000;
const BUCKET_DROP_WARN_POINTS: f64 = 20.0;
const BUCKET_DROP_CRIT_POINTS: f64 = 30.0;

#[derive(Default, Clone, Copy)]
struct CacheAcc {
    calls: u64,
    input_tokens: u64,
    cached_input_tokens: u64,
}

impl CacheAcc {
    fn add(&mut self, r: &UsageLedgerRecord) {
        self.calls += 1;
        self.input_tokens += r.input_tokens;
        self.cached_input_tokens += r.cached_input_tokens;
    }

    fn hit_rate(&self) -> f64 {
        if self.input_tokens == 0 {
            return 0.0;
        }
        let raw = ((self.cached_input_tokens as f64 / self.input_tokens as f64) * 100.0).min(100.0);
        (raw * 10.0).round() / 10.0
    }

    fn avg_input(&self) -> u64 {
        if self.calls == 0 {
            0
        } else {
            self.input_tokens / self.calls
        }
    }
}

fn format_compact_tokens(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        format!("{:.1}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{:.1}K", tokens as f64 / 1_000.0)
    } else {
        tokens.to_string()
    }
}

fn match_known_pattern<'a>(
    known_patterns: &'a [KnownCachePattern],
    scope: &str,
    target_key: &str,
) -> Option<&'a KnownCachePattern> {
    known_patterns.iter().find(|p| {
        (p.scope == scope || p.scope == "*")
            && (p.target_key == target_key || p.target_key == "*")
    })
}

fn matches_dimensional_filters(r: &UsageLedgerRecord, filter: &StatsFilter) -> bool {
    if let Some(ref p) = filter.provider_id {
        if !p.is_empty() && r.provider_id != *p {
            return false;
        }
    }
    if let Some(ref m) = filter.model {
        if !m.is_empty() && r.model != *m {
            return false;
        }
    }
    if let Some(ref pr) = filter.project_id {
        if !pr.is_empty() && r.project_id != *pr {
            return false;
        }
    }
    if let Some(ref ac) = filter.agent_category {
        if !ac.is_empty() && r.agent_category != *ac {
            return false;
        }
    }
    if let Some(ref wr) = filter.work_role {
        if !wr.is_empty() && r.work_role != *wr {
            return false;
        }
    }
    true
}

fn hit_rate_pct(r: &UsageLedgerRecord) -> f64 {
    if r.input_tokens == 0 {
        0.0
    } else {
        ((r.cached_input_tokens as f64 / r.input_tokens as f64) * 100.0).min(100.0)
    }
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
    CACHE_DROP_CAUSE_SPEC_TABLE
        .iter()
        .find(|r| {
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
    if records.is_empty() {
        return Vec::new();
    }
    let mut by_task: BTreeMap<String, Vec<&UsageLedgerRecord>> = BTreeMap::new();
    for (idx, r) in records.iter().enumerate() {
        let key = r
            .task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("__unscoped_{idx}"));
        by_task.entry(key).or_default().push(*r);
    }

    #[derive(Default)]
    struct CauseAcc {
        uncached_tokens: u64,
        occurrences: u64,
        task_uncached: BTreeMap<String, u64>,
    }

    let mut buckets: BTreeMap<&'static str, CauseAcc> = BTreeMap::new();
    let mut total_attributed_uncached: u64 = 0;

    for (task_key, mut seq) in by_task {
        seq.sort_by_key(|r| r.ts_ms);
        let is_real_task = !task_key.starts_with("__unscoped_");
        let mut had_high_hit_recently = false;

        for i in 0..seq.len() {
            let cur = seq[i];
            let uncached = cur.input_tokens.saturating_sub(cur.cached_input_tokens);
            let cur_rate = hit_rate_pct(cur);
            if i > 0 {
                let prev = seq[i - 1];
                let dt_ms = cur.ts_ms.saturating_sub(prev.ts_ms);
                let is_compaction = prev.input_tokens >= 20_000
                    && cur.input_tokens.saturating_mul(100) < prev.input_tokens.saturating_mul(70);
                if cur.provider_id != prev.provider_id
                    || cur.model != prev.model
                    || is_compaction
                    || dt_ms >= 300_000
                {
                    had_high_hit_recently = false;
                }
            }
            if cur_rate >= 55.0 {
                had_high_hit_recently = true;
            }
            if uncached < 2_000 || cur_rate >= 80.0 {
                continue;
            }

            let facts = if i == 0 {
                CacheDropStepFacts {
                    is_first_step: true,
                    provider_or_model_changed: false,
                    is_compaction: false,
                    is_idle_ttl_expiry: false,
                    is_route_bounce: false,
                    is_prefix_floor_stuck: false,
                }
            } else {
                let prev = seq[i - 1];
                let prev_rate = hit_rate_pct(prev);
                let dt_ms = cur.ts_ms.saturating_sub(prev.ts_ms);
                let next_rate = seq.get(i + 1).map(|n| hit_rate_pct(n));
                CacheDropStepFacts {
                    is_first_step: false,
                    provider_or_model_changed: cur.provider_id != prev.provider_id
                        || cur.model != prev.model,
                    is_compaction: prev.input_tokens >= 20_000
                        && cur.input_tokens.saturating_mul(100)
                            < prev.input_tokens.saturating_mul(70),
                    is_idle_ttl_expiry: dt_ms >= 300_000
                        && prev_rate >= 55.0
                        && cur_rate + 25.0 <= prev_rate,
                    is_route_bounce: (cur.input_tokens >= prev.input_tokens
                        && prev_rate >= 55.0
                        && cur_rate + 35.0 <= prev_rate
                        && (next_rate.is_some_and(|nr| nr >= 55.0)
                            || (dt_ms <= 120_000 && cur_rate <= 15.0 && prev_rate >= 70.0)))
                        || (had_high_hit_recently
                            && dt_ms < 300_000
                            && cur.input_tokens >= prev.input_tokens
                            && cur.cached_input_tokens == 0
                            && prev_rate <= 15.0),
                    is_prefix_floor_stuck: cur.input_tokens > prev.input_tokens
                        && cur.cached_input_tokens > 0
                        && cur.cached_input_tokens.abs_diff(prev.cached_input_tokens) <= 256,
                }
            };
            let code = evaluate_cache_drop_cause_row(facts).code;

            let acc = buckets.entry(code).or_default();
            acc.uncached_tokens = acc.uncached_tokens.saturating_add(uncached);
            acc.occurrences = acc.occurrences.saturating_add(1);
            if is_real_task {
                *acc.task_uncached.entry(task_key.clone()).or_insert(0) += uncached;
            }
            total_attributed_uncached = total_attributed_uncached.saturating_add(uncached);
        }
    }

    if total_attributed_uncached == 0 {
        return Vec::new();
    }

    let meta_for = |code: &str| -> (&'static str, &'static str) {
        CACHE_DROP_CAUSE_SPEC_TABLE
            .iter()
            .find(|r| r.code == code)
            .map(|r| (r.label, r.detail))
            .unwrap_or((
                "新增上下文 / 其他前缀未命中",
                "单步新增大块文件读取或未归类的上游缓存淘汰",
            ))
    };

    let mut out: Vec<CacheDropAttribution> = buckets
        .into_iter()
        .filter_map(|(code, acc)| {
            let share = (((acc.uncached_tokens as f64 / total_attributed_uncached as f64) * 100.0)
                * 10.0)
                .round()
                / 10.0;
            if share < 5.0 || acc.occurrences == 0 {
                return None;
            }
            let mut tasks: Vec<(String, u64)> = acc.task_uncached.into_iter().collect();
            tasks.sort_by(|a, b| b.1.cmp(&a.1));
            let sample_task_ids: Vec<String> = tasks.into_iter().take(3).map(|(t, _)| t).collect();
            let (label, detail) = meta_for(code);
            Some(CacheDropAttribution {
                code: code.to_string(),
                label: label.to_string(),
                uncached_tokens: acc.uncached_tokens,
                share_percent: share,
                occurrences: acc.occurrences,
                sample_task_ids,
                detail: detail.to_string(),
            })
        })
        .collect();

    out.sort_by(|a, b| b.uncached_tokens.cmp(&a.uncached_tokens));
    out.truncate(3);
    out
}

/// Pure operator detecting unexpected prompt-cache hit-rate drops and sustained low hit rates
/// relative to the preceding 14-day historical baseline, while separating known patterns.
pub fn detect_cache_anomalies(
    records: &[UsageLedgerRecord],
    filter: &StatsFilter,
    project_names: &BTreeMap<String, String>,
    time_series: &[TimeBucketPoint],
    known_patterns: &[KnownCachePattern],
) -> CacheAnomalyReport {
    let baseline_start_ms = filter.start_ms.saturating_sub(CACHE_BASELINE_WINDOW_MS);

    let mut cur_global = CacheAcc::default();
    let mut base_global = CacheAcc::default();
    let mut cur_pm = BTreeMap::<(String, String), CacheAcc>::new();
    let mut base_pm = BTreeMap::<(String, String), CacheAcc>::new();
    let mut cur_proj = BTreeMap::<String, CacheAcc>::new();
    let mut base_proj = BTreeMap::<String, CacheAcc>::new();
    let mut cur_role = BTreeMap::<(String, String), CacheAcc>::new();
    let mut base_role = BTreeMap::<(String, String), CacheAcc>::new();
    let mut cur_records = Vec::<&UsageLedgerRecord>::new();

    for r in records {
        if !r.ok || r.input_tokens == 0 {
            continue;
        }
        if !matches_dimensional_filters(r, filter) {
            continue;
        }
        let pm_key = (r.provider_id.clone(), r.model.clone());
        let role_key = (r.agent_category.clone(), r.work_role.clone());
        if r.ts_ms >= filter.start_ms && r.ts_ms <= filter.end_ms {
            cur_records.push(r);
            cur_global.add(r);
            cur_pm.entry(pm_key).or_default().add(r);
            cur_proj.entry(r.project_id.clone()).or_default().add(r);
            cur_role.entry(role_key).or_default().add(r);
        } else if r.ts_ms >= baseline_start_ms && r.ts_ms < filter.start_ms {
            base_global.add(r);
            base_pm.entry(pm_key).or_default().add(r);
            base_proj.entry(r.project_id.clone()).or_default().add(r);
            base_role.entry(role_key).or_default().add(r);
        }
    }

    let mut active_alerts = Vec::<CacheAnomalyItem>::new();
    let mut suppressed_items = Vec::<CacheAnomalyItem>::new();

    let mut push_item = |mut item: CacheAnomalyItem, auto_known_reason: Option<&str>| {
        if let Some(pat) = match_known_pattern(known_patterns, &item.scope, &item.target_key) {
            item.known_pattern_id = Some(pat.id.clone());
            item.known_pattern_reason = Some(pat.reason.clone());
            suppressed_items.push(item);
        } else if let Some(reason) = auto_known_reason {
            item.known_pattern_reason = Some(reason.to_string());
            suppressed_items.push(item);
        } else {
            active_alerts.push(item);
        }
    };

    let mut evaluate_group = |scope: &str,
                              target_key: String,
                              target_label: String,
                              cur: CacheAcc,
                              base: CacheAcc,
                              check_no_cache_reporting: bool| {
        let auto_no_cache = check_no_cache_reporting
            && cur.cached_input_tokens == 0
            && base.cached_input_tokens == 0
            && (cur.calls + base.calls) >= 50
            && (cur.input_tokens + base.input_tokens) >= 500_000;
        let auto_reason = if auto_no_cache {
            Some("该 Provider/Model 历史未上报缓存命中字段，已自动归类为已知规律")
        } else {
            None
        };

        let cur_rate = cur.hit_rate();
        let base_rate = base.hit_rate();
        let mut flagged_drop = false;

        if cur.calls >= MIN_CUR_CALLS_DROP
            && cur.input_tokens >= MIN_CUR_INPUT_DROP
            && base.calls >= MIN_BASE_CALLS_DROP
            && base.input_tokens >= MIN_BASE_INPUT_DROP
            && base_rate >= MIN_BASE_HIT_RATE_FOR_DROP
        {
            let drop = ((base_rate - cur_rate) * 10.0).round() / 10.0;
            if drop >= DROP_WARN_POINTS {
                flagged_drop = true;
                let severity = if drop >= DROP_CRIT_POINTS {
                    "critical"
                } else {
                    "warning"
                };
                let extra_uncached =
                    ((cur.input_tokens as f64) * (drop / 100.0)).round().max(0.0) as u64;
                let summary = format!(
                    "{target_label} 缓存命中率较近{CACHE_BASELINE_DAYS}天历史基线异常下降 {drop:.1} 个百分点（{base_rate:.1}% -> {cur_rate:.1}%），{} 次调用额外未命中约 {} Token",
                    cur.calls,
                    format_compact_tokens(extra_uncached)
                );
                push_item(
                    CacheAnomalyItem {
                        id: format!("historical_drop:{scope}:{target_key}"),
                        kind: "historical_drop".to_string(),
                        severity: severity.to_string(),
                        scope: scope.to_string(),
                        target_key: target_key.clone(),
                        target_label: target_label.clone(),
                        current_hit_rate: cur_rate,
                        baseline_hit_rate: Some(base_rate),
                        drop_points: Some(drop),
                        calls: cur.calls,
                        input_tokens: cur.input_tokens,
                        extra_uncached_tokens: extra_uncached,
                        summary,
                        attributions: Vec::new(),
                        known_pattern_id: None,
                        known_pattern_reason: None,
                    },
                    auto_reason,
                );
            }
        }

        if !flagged_drop
            && cur.calls >= MIN_CUR_CALLS_LOW
            && cur.input_tokens >= MIN_CUR_INPUT_LOW
            && cur.avg_input() >= MIN_AVG_INPUT_FOR_LOW
            && cur_rate < SUSTAINED_LOW_WARN_RATE
        {
            let severity = if cur_rate < SUSTAINED_LOW_CRIT_RATE {
                "critical"
            } else {
                "warning"
            };
            let target_ref = if base.calls >= MIN_BASE_CALLS_DROP && base_rate >= SUSTAINED_LOW_WARN_RATE {
                base_rate
            } else {
                SUSTAINED_LOW_TARGET_RATE
            };
            let gap = ((target_ref - cur_rate).max(0.0) * 10.0).round() / 10.0;
            let extra_uncached =
                ((cur.input_tokens as f64) * (gap / 100.0)).round().max(0.0) as u64;
            let summary = format!(
                "{target_label} 缓存命中率持续偏低（当前 {cur_rate:.1}%，平均单次输入 {} Token，{} 次调用），低于常规目标约 {gap:.1} 个百分点",
                format_compact_tokens(cur.avg_input()),
                cur.calls
            );
            push_item(
                CacheAnomalyItem {
                    id: format!("sustained_low:{scope}:{target_key}"),
                    kind: "sustained_low".to_string(),
                    severity: severity.to_string(),
                    scope: scope.to_string(),
                    target_key,
                    target_label,
                    current_hit_rate: cur_rate,
                    baseline_hit_rate: if base.calls >= MIN_BASE_CALLS_DROP {
                        Some(base_rate)
                    } else {
                        None
                    },
                    drop_points: None,
                    calls: cur.calls,
                    input_tokens: cur.input_tokens,
                    extra_uncached_tokens: extra_uncached,
                    summary,
                    attributions: Vec::new(),
                    known_pattern_id: None,
                    known_pattern_reason: None,
                },
                auto_reason,
            );
        }
    };

    evaluate_group(
        "global",
        "global".to_string(),
        "全局总缓存".to_string(),
        cur_global,
        base_global,
        false,
    );

    for ((pid, model), cur) in &cur_pm {
        let base = base_pm.get(&(pid.clone(), model.clone())).copied().unwrap_or_default();
        evaluate_group(
            "provider_model",
            format!("{pid}::{model}"),
            format!("{pid} / {model}"),
            *cur,
            base,
            true,
        );
    }

    for (proj_id, cur) in &cur_proj {
        let base = base_proj.get(proj_id).copied().unwrap_or_default();
        let label = project_names
            .get(proj_id)
            .cloned()
            .unwrap_or_else(|| if proj_id.is_empty() { "未归属项目".to_string() } else { proj_id.clone() });
        evaluate_group("project", proj_id.clone(), format!("项目 {label}"), *cur, base, false);
    }

    for ((cat, role), cur) in &cur_role {
        let base = base_role.get(&(cat.clone(), role.clone())).copied().unwrap_or_default();
        let label = format!("{} / {}", agent_category_label(cat), work_role_label(role));
        evaluate_group(
            "agent_role",
            format!("{cat}::{role}"),
            label,
            *cur,
            base,
            false,
        );
    }

    // Intra-window time-bucket sudden drop check
    let mut bucket_rates: Vec<f64> = time_series
        .iter()
        .filter(|b| b.calls >= MIN_BUCKET_CALLS && b.input_tokens >= MIN_BUCKET_INPUT)
        .map(|b| {
            let r = ((b.cached_input_tokens as f64 / b.input_tokens as f64) * 100.0).min(100.0);
            (r * 10.0).round() / 10.0
        })
        .collect();
    let ref_bucket_rate = if base_global.calls >= MIN_BASE_CALLS_DROP
        && base_global.input_tokens >= MIN_BASE_INPUT_DROP
        && base_global.hit_rate() >= MIN_BASE_HIT_RATE_FOR_DROP
    {
        Some(base_global.hit_rate())
    } else if bucket_rates.len() >= 3 {
        bucket_rates.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let med = bucket_rates[bucket_rates.len() / 2];
        if med >= MIN_BASE_HIT_RATE_FOR_DROP {
            Some(med)
        } else {
            None
        }
    } else {
        None
    };

    if let Some(ref_rate) = ref_bucket_rate {
        for b in time_series {
            if b.calls < MIN_BUCKET_CALLS || b.input_tokens < MIN_BUCKET_INPUT {
                continue;
            }
            let b_rate = (((b.cached_input_tokens as f64 / b.input_tokens as f64) * 100.0).min(100.0)
                * 10.0)
                .round()
                / 10.0;
            let drop = ((ref_rate - b_rate) * 10.0).round() / 10.0;
            if drop >= BUCKET_DROP_WARN_POINTS {
                let severity = if drop >= BUCKET_DROP_CRIT_POINTS {
                    "critical"
                } else {
                    "warning"
                };
                let extra_uncached =
                    ((b.input_tokens as f64) * (drop / 100.0)).round().max(0.0) as u64;
                let summary = format!(
                    "时段 {} 缓存命中率骤降 {drop:.1} 个百分点（基线 {ref_rate:.1}% -> {b_rate:.1}%），{} 次调用额外未命中约 {} Token",
                    b.label,
                    b.calls,
                    format_compact_tokens(extra_uncached)
                );
                push_item(
                    CacheAnomalyItem {
                        id: format!("bucket_drop:time_bucket:{}", b.label),
                        kind: "bucket_drop".to_string(),
                        severity: severity.to_string(),
                        scope: "time_bucket".to_string(),
                        target_key: b.label.clone(),
                        target_label: format!("时段 {}", b.label),
                        current_hit_rate: b_rate,
                        baseline_hit_rate: Some(ref_rate),
                        drop_points: Some(drop),
                        calls: b.calls,
                        input_tokens: b.input_tokens,
                        extra_uncached_tokens: extra_uncached,
                        summary,
                        attributions: Vec::new(),
                        known_pattern_id: None,
                        known_pattern_reason: None,
                    },
                    None,
                );
            }
        }
    }

    // Populate deterministic automatic root-cause attributions for each active alert.
    let bucket_ranges: BTreeMap<&str, (i64, i64)> = time_series
        .iter()
        .enumerate()
        .map(|(idx, b)| {
            let end_ms = time_series
                .get(idx + 1)
                .map(|n| n.bucket_start_ms)
                .unwrap_or(filter.end_ms.saturating_add(1));
            (b.label.as_str(), (b.bucket_start_ms, end_ms))
        })
        .collect();
    const CACHE_ALERT_SCOPE_MATCH_TABLE: &[(&str, fn(&UsageLedgerRecord, &str, Option<(i64, i64)>) -> bool)] = &[
        ("global", |_, _, _| true),
        ("provider_model", |r, key, _| {
            let (pid, model) = key.split_once("::").unwrap_or(("", ""));
            r.provider_id == pid && r.model == model
        }),
        ("project", |r, key, _| r.project_id == key),
        ("agent_role", |r, key, _| {
            let (cat, role) = key.split_once("::").unwrap_or(("", ""));
            r.agent_category == cat && r.work_role == role
        }),
        ("time_bucket", |r, _, range_opt| {
            range_opt.is_some_and(|(bs, be)| r.ts_ms >= bs && r.ts_ms < be)
        }),
    ];

    for item in &mut active_alerts {
        let range_opt = bucket_ranges.get(item.target_key.as_str()).copied();
        let matched: Vec<&UsageLedgerRecord> = CACHE_ALERT_SCOPE_MATCH_TABLE
            .iter()
            .find(|(scope, _)| *scope == item.scope.as_str())
            .map(|(_, pred)| {
                cur_records
                    .iter()
                    .copied()
                    .filter(|r| pred(r, &item.target_key, range_opt))
                    .collect()
            })
            .unwrap_or_default();
        item.attributions = attribute_cache_drop_causes(&matched);
    }

    let sort_items = |items: &mut Vec<CacheAnomalyItem>| {
        items.sort_by(|a, b| {
            let sev_rank = |s: &str| if s == "critical" { 0 } else { 1 };
            sev_rank(&a.severity)
                .cmp(&sev_rank(&b.severity))
                .then_with(|| b.extra_uncached_tokens.cmp(&a.extra_uncached_tokens))
        });
    };
    sort_items(&mut active_alerts);
    sort_items(&mut suppressed_items);

    let critical_count = active_alerts.iter().filter(|a| a.severity == "critical").count();
    let warning_count = active_alerts.iter().filter(|a| a.severity == "warning").count();
    let status = if critical_count > 0 {
        "critical"
    } else if warning_count > 0 {
        "warning"
    } else {
        "healthy"
    }
    .to_string();

    CacheAnomalyReport {
        status,
        warning_count,
        critical_count,
        suppressed_count: suppressed_items.len(),
        baseline_days: CACHE_BASELINE_DAYS,
        active_alerts,
        suppressed_items,
        known_patterns: known_patterns.to_vec(),
    }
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
            classify_usage_role(ConsoleAgentRole::Implicit, Some(SubagentRole::Planner), true),
            ("subagent", "planner")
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
    let u_out = usage.and_then(|u| u.output_tokens).unwrap_or(0);
    let ttft_ms = first_token_ms.unwrap_or(model_duration_ms);
    let stream_ms = model_duration_ms.saturating_sub(ttft_ms);
    let (out_tokens_eff, tokens_estimated) = if u_out > 0 {
        (u_out, false)
    } else {
        let gen_chars = text.chars().count()
            + tool_calls
                .iter()
                .map(|tc| {
                    tc.name.len()
                        + serde_json::to_string(&tc.arguments)
                            .map(|s| s.chars().count())
                            .unwrap_or(0)
                })
                .sum::<usize>();
        let est = ((gen_chars as f64 / 3.5).ceil() as u64).max(if gen_chars > 0 { 1 } else { 0 });
        (est, true)
    };
    let tokens_per_sec = if out_tokens_eff > 0 {
        let denom_ms = if stream_ms >= 250 {
            stream_ms
        } else {
            model_duration_ms.max(1)
        };
        ((out_tokens_eff as f64 / (denom_ms as f64 / 1000.0)) * 10.0).round() / 10.0
    } else {
        0.0
    };
    let cache_hit_rate = usage.and_then(|u| match (u.input_tokens, u.cached_input_tokens) {
        (Some(i), Some(c)) if i > 0 => Some(((c as f64 / i as f64) * 1000.0).round() / 10.0),
        (Some(i), None) if i > 0 => Some(0.0),
        _ => None,
    });
    serde_json::json!({
        "durationMs": model_duration_ms,
        "ttftMs": ttft_ms,
        "streamMs": stream_ms,
        "outputTokens": out_tokens_eff,
        "tokensPerSec": tokens_per_sec,
        "estimated": tokens_estimated,
        "cacheHitRate": cache_hit_rate,
        "model": model,
    })
}
