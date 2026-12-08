use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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
}

/// Produces a safe, non-reversible redacted key identifier for statistics grouping.
/// NEVER returns raw API keys or OAuth tokens.
pub fn redact_key_identifier(
    kind: &str,
    api_key: Option<&str>,
    account_id: Option<&str>,
) -> String {
    if kind.eq_ignore_ascii_case("codex-oauth") || kind.eq_ignore_ascii_case("codex") {
        if let Some(acct) = account_id.map(str::trim).filter(|s| !s.is_empty()) {
            let prefix: String = acct.chars().take(8).collect();
            return format!("oauth:{prefix}");
        }
        return "oauth:codex".to_string();
    }
    if let Some(raw) = api_key.map(str::trim).filter(|s| !s.is_empty()) {
        let chars: Vec<char> = raw.chars().collect();
        if chars.len() >= 10 {
            let head: String = chars[..4].iter().collect();
            let tail: String = chars[chars.len() - 4..].iter().collect();
            return format!("key:{head}…{tail}");
        }
        let digest = crate::codex_oauth_op::sha256(raw.as_bytes());
        let hex: String = digest[..4].iter().map(|b| format!("{b:02x}")).collect();
        return format!("key:#{hex}");
    }
    "no-key".to_string()
}

pub fn agent_category_label(cat: &str) -> &'static str {
    match cat {
        "ceo" => "总控 CEO",
        "explicit" => "显式 Agent",
        "implicit" => "隐式编排 Agent",
        "subagent" => "子 Agent",
        "memory" => "记忆 Agent",
        "auditor" => "深度审计 Auditor",
        _ => "其他 Agent",
    }
}

pub fn work_role_label(role: &str) -> &'static str {
    match role {
        "planner" => "Planner（规划）",
        "worker" => "Worker（执行）",
        "task_review" => "Task Review（任务审查）",
        "memory_review" => "Memory Review（记忆审查）",
        "reviewer" => "Reviewer（审查）",
        "orchestration" => "隐式编排",
        "interaction" => "显式对话 / 总控",
        "memory" => "记忆整理",
        _ => "其他工作",
    }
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

    UsageStatsReport {
        ok: true,
        start_ms: filter.start_ms,
        end_ms: filter.end_ms,
        bucket_unit: if hourly { "hour".into() } else { "day".into() },
        timezone: tz_name,
        summary,
        time_series: ts_acc.into_values().collect(),
        by_model,
        by_provider_key_model,
        by_project,
        by_agent_category,
        by_work_role,
        by_project_agent_role,
        available_providers: avail_providers.into_iter().collect(),
        available_models: avail_models.into_iter().collect(),
        available_projects: avail_projects.into_iter().collect(),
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
