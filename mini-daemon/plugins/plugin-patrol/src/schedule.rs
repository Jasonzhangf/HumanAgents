//! Pure offline schedule calculator and schema definitions for `plugin-patrol`.
//!
//! Maintains 100% JSON schema parity with:
//! - `~/.humanagent/pending-timers.json`
//! - `~/.humanagent/patrol-jobs.json`
//! - `~/.humanagent/patrol-silence.json`
//! - `~/.humanagent/runtime-settings.json`

use chrono::{
    DateTime, Datelike, Duration as ChronoDuration, FixedOffset, Local, NaiveDate, NaiveDateTime,
    NaiveTime, Offset, TimeZone, Timelike, Utc,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Static table mapping common IANA/alias timezone names to fixed UTC offsets (seconds).
const FIXED_TZ_OFFSETS: &[(&str, i32)] = &[
    ("UTC", 0),
    ("Z", 0),
    ("GMT", 0),
    ("Etc/UTC", 0),
    ("Etc/GMT", 0),
    ("Asia/Shanghai", 8 * 3600),
    ("Asia/Chongqing", 8 * 3600),
    ("Asia/Hong_Kong", 8 * 3600),
    ("Asia/Taipei", 8 * 3600),
    ("Asia/Singapore", 8 * 3600),
    ("CST", 8 * 3600),
    ("Asia/Tokyo", 9 * 3600),
    ("Asia/Seoul", 9 * 3600),
];

/// Static table mapping US DST-aware timezone names to (standard_secs, dst_secs).
const US_DST_TZ_OFFSETS: &[(&str, i32, i32)] = &[
    ("America/Los_Angeles", -8 * 3600, -7 * 3600),
    ("US/Pacific", -8 * 3600, -7 * 3600),
    ("America/New_York", -5 * 3600, -4 * 3600),
    ("US/Eastern", -5 * 3600, -4 * 3600),
    ("America/Chicago", -6 * 3600, -5 * 3600),
    ("US/Central", -6 * 3600, -5 * 3600),
    ("America/Denver", -7 * 3600, -6 * 3600),
    ("US/Mountain", -7 * 3600, -6 * 3600),
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleSpec {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_of_day: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weekdays: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_minutes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cron: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PendingTimer {
    pub timer_id: String,
    pub holder_agent: String,
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub delay_secs: u64,
    #[serde(default)]
    pub reason: String,
    pub fire_at: String,
    #[serde(default)]
    pub recurring: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<ScheduleSpec>,
    #[serde(default)]
    pub fire_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_fired_at: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PatrolJob {
    pub id: String,
    #[serde(default = "default_global")]
    pub project_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub check_prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<ScheduleSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_round_cursor: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_sweep_cursor: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_scope_triaged: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbox_address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deliver_to_agent_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner_agent_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by_agent: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_changed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_delta: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playbook_path: Option<String>,
    #[serde(default)]
    pub run_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_state: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_items: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta_log: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PatrolSilenceEntry {
    pub source_id: String,
    #[serde(default)]
    pub last_wakeup_at: u64,
    #[serde(default)]
    pub silent_until: u64,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub updated_by: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_audit_trigger_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats_timezone: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

fn default_global() -> String {
    "global".to_string()
}

fn default_true() -> bool {
    true
}

pub fn format_utc_rfc3339(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

pub fn parse_rfc3339_utc(raw: &str) -> Result<DateTime<Utc>, String> {
    DateTime::parse_from_rfc3339(raw.trim())
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| format!("invalid RFC3339 timestamp `{raw}`: {e}"))
}

fn nth_sunday(year: i32, month: u32, nth: u32) -> Option<NaiveDate> {
    let first = NaiveDate::from_ymd_opt(year, month, 1)?;
    let offset = (7 - first.weekday().num_days_from_sunday()) % 7;
    first.checked_add_days(chrono::Days::new(u64::from(offset + 7 * (nth - 1))))
}

fn is_us_dst(utc: DateTime<Utc>, std_secs: i32) -> bool {
    let year = utc.year();
    let (Some(march_2nd_sun), Some(nov_1st_sun)) =
        (nth_sunday(year, 3, 2), nth_sunday(year, 11, 1))
    else {
        return false;
    };
    let Some(two_am) = NaiveTime::from_hms_opt(2, 0, 0) else {
        return false;
    };
    let start_local = NaiveDateTime::new(march_2nd_sun, two_am);
    let start_utc = Utc.from_utc_datetime(&(start_local - ChronoDuration::seconds(i64::from(std_secs))));
    let end_local = NaiveDateTime::new(nov_1st_sun, two_am);
    let dst_secs = std_secs + 3600;
    let end_utc = Utc.from_utc_datetime(&(end_local - ChronoDuration::seconds(i64::from(dst_secs))));
    utc >= start_utc && utc < end_utc
}

fn parse_numeric_offset(spec: &str) -> Option<FixedOffset> {
    let bytes = spec.as_bytes();
    if bytes.is_empty() || (bytes[0] != b'+' && bytes[0] != b'-') {
        return None;
    }
    let sign = if bytes[0] == b'-' { -1 } else { 1 };
    let rest = &spec[1..];
    let (hh_str, mm_str) = if let Some((h, m)) = rest.split_once(':') {
        (h, m)
    } else if rest.len() == 4 {
        (&rest[..2], &rest[2..])
    } else if rest.len() == 2 {
        (rest, "00")
    } else {
        return None;
    };
    let hh: i32 = hh_str.parse().ok()?;
    let mm: i32 = mm_str.parse().ok()?;
    if hh > 23 || mm > 59 {
        return None;
    }
    FixedOffset::east_opt(sign * (hh * 3600 + mm * 60))
}

/// Resolve timezone name or `±HH:MM` offset against `reference_utc`.
pub fn parse_tz_offset(tz: Option<&str>, reference_utc: DateTime<Utc>) -> Result<FixedOffset, String> {
    let raw = tz.unwrap_or("UTC").trim();
    if raw.is_empty() {
        return FixedOffset::east_opt(0).ok_or_else(|| "invalid UTC offset".to_string());
    }
    if raw.eq_ignore_ascii_case("local") {
        return Ok(Local::now().offset().fix());
    }
    if let Some((_, secs)) = FIXED_TZ_OFFSETS
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(raw))
    {
        return FixedOffset::east_opt(*secs)
            .ok_or_else(|| format!("invalid fixed offset for timezone `{raw}`"));
    }
    if let Some((_, std_secs, dst_secs)) = US_DST_TZ_OFFSETS
        .iter()
        .find(|(name, _, _)| name.eq_ignore_ascii_case(raw))
    {
        let secs = if is_us_dst(reference_utc, *std_secs) {
            *dst_secs
        } else {
            *std_secs
        };
        return FixedOffset::east_opt(secs)
            .ok_or_else(|| format!("invalid DST offset for timezone `{raw}`"));
    }
    parse_numeric_offset(raw).ok_or_else(|| format!("unsupported timezone `{raw}`"))
}

fn parse_time_of_day(raw: &str) -> Result<NaiveTime, String> {
    let trimmed = raw.trim();
    let mut parts = trimmed.split(':');
    let h: u32 = parts
        .next()
        .ok_or_else(|| format!("invalid timeOfDay `{raw}`"))?
        .parse()
        .map_err(|_| format!("invalid hour in timeOfDay `{raw}`"))?;
    let m: u32 = parts
        .next()
        .ok_or_else(|| format!("invalid timeOfDay `{raw}`"))?
        .parse()
        .map_err(|_| format!("invalid minute in timeOfDay `{raw}`"))?;
    let s: u32 = match parts.next() {
        Some(sec) => sec
            .parse()
            .map_err(|_| format!("invalid second in timeOfDay `{raw}`"))?,
        None => 0,
    };
    if parts.next().is_some() {
        return Err(format!("invalid timeOfDay `{raw}`"));
    }
    NaiveTime::from_hms_opt(h, m, s).ok_or_else(|| format!("out-of-range timeOfDay `{raw}`"))
}

fn parse_cron_field(field: &str, min: u32, max: u32, fold_seven_to_zero: bool) -> Result<Vec<bool>, String> {
    let mut allowed = vec![false; (max + 1) as usize];
    for part in field.split(',') {
        let token = part.trim();
        if token.is_empty() {
            return Err(format!("empty cron token in `{field}`"));
        }
        let (range_part, step) = match token.split_once('/') {
            Some((r, s)) => {
                let st: u32 = s
                    .parse()
                    .map_err(|_| format!("invalid cron step `{s}` in `{field}`"))?;
                if st == 0 {
                    return Err(format!("cron step must be > 0 in `{field}`"));
                }
                (r, st)
            }
            None => (token, 1),
        };
        let (start, end) = if range_part == "*" {
            (min, max)
        } else if let Some((a, b)) = range_part.split_once('-') {
            let lo: u32 = a.parse().map_err(|_| format!("invalid cron start `{a}`"))?;
            let hi: u32 = b.parse().map_err(|_| format!("invalid cron end `{b}`"))?;
            (lo, hi)
        } else {
            let v: u32 = range_part
                .parse()
                .map_err(|_| format!("invalid cron value `{range_part}`"))?;
            if step > 1 {
                (v, max)
            } else {
                (v, v)
            }
        };
        let hi_limit = if fold_seven_to_zero { max.max(7) } else { max };
        if start > end || start < min || end > hi_limit {
            return Err(format!("cron range `{token}` outside [{min}, {hi_limit}]"));
        }
        let mut cur = start;
        while cur <= end {
            let idx = if fold_seven_to_zero && cur == 7 { 0 } else { cur };
            allowed[idx as usize] = true;
            cur += step;
        }
    }
    Ok(allowed)
}

fn next_cron_fire(expr: &str, tz: Option<&str>, after_utc: DateTime<Utc>) -> Result<DateTime<Utc>, String> {
    let fields: Vec<&str> = expr.split_whitespace().collect();
    if fields.len() != 5 {
        return Err(format!("expected 5-field cron expression, got `{expr}`"));
    }
    let mins = parse_cron_field(fields[0], 0, 59, false)?;
    let hours = parse_cron_field(fields[1], 0, 23, false)?;
    let doms = parse_cron_field(fields[2], 1, 31, false)?;
    let months = parse_cron_field(fields[3], 1, 12, false)?;
    let dows = parse_cron_field(fields[4], 0, 6, true)?;
    let dom_any = fields[2] == "*";
    let dow_any = fields[4] == "*";

    let offset = parse_tz_offset(tz, after_utc)?;
    let mut candidate_utc = after_utc
        .with_nanosecond(0)
        .unwrap_or(after_utc)
        .with_second(0)
        .unwrap_or(after_utc)
        + ChronoDuration::minutes(1);

    // Search forward up to 4 years (2,103,840 minutes) to cover leap days.
    let limit = candidate_utc + ChronoDuration::days(366 * 4);
    while candidate_utc <= limit {
        let local_offset = parse_tz_offset(tz, candidate_utc).unwrap_or(offset);
        let local = candidate_utc.with_timezone(&local_offset);
        let month_ok = months[local.month() as usize];
        let dom_ok = doms[local.day() as usize];
        let dow_ok = dows[local.weekday().num_days_from_sunday() as usize];
        let day_match = match (dom_any, dow_any) {
            (true, true) => true,
            (true, false) => dow_ok,
            (false, true) => dom_ok,
            (false, false) => dom_ok || dow_ok,
        };
        if month_ok
            && day_match
            && hours[local.hour() as usize]
            && mins[local.minute() as usize]
        {
            return Ok(candidate_utc);
        }
        candidate_utc += ChronoDuration::minutes(1);
    }
    Err(format!("no matching cron time within 4 years for `{expr}`"))
}

fn next_daily_fire(
    time_of_day: &str,
    tz: Option<&str>,
    weekdays: Option<&[u8]>,
    after_utc: DateTime<Utc>,
) -> Result<DateTime<Utc>, String> {
    let target_time = parse_time_of_day(time_of_day)?;
    let initial_offset = parse_tz_offset(tz, after_utc)?;
    let after_local = after_utc.with_timezone(&initial_offset);
    let mut date = after_local.date_naive();

    for _ in 0..8 {
        let iso_wd = date.weekday().number_from_monday() as u8;
        let weekday_ok = weekdays
            .filter(|w| !w.is_empty())
            .map(|w| w.contains(&iso_wd))
            .unwrap_or(true);
        if weekday_ok {
            let naive_dt = NaiveDateTime::new(date, target_time);
            // Resolve timezone offset near the candidate date (handles US DST transitions).
            let approx_utc = Utc.from_utc_datetime(
                &(naive_dt - ChronoDuration::seconds(i64::from(initial_offset.local_minus_utc()))),
            );
            let offset = parse_tz_offset(tz, approx_utc)?;
            if let Some(candidate_local) = offset.from_local_datetime(&naive_dt).earliest() {
                let candidate_utc = candidate_local.with_timezone(&Utc);
                if candidate_utc > after_utc {
                    return Ok(candidate_utc);
                }
            }
        }
        date = date
            .succ_opt()
            .ok_or_else(|| "date overflow computing next daily fire".to_string())?;
    }
    Err(format!("could not resolve next daily fire for `{time_of_day}`"))
}

#[derive(Clone, Copy)]
enum ScheduleKind {
    Daily,
    Interval,
    Once,
    Cron,
}

// @table:protocols object=ScheduleKind module=plugin_patrol dir=in
const SCHEDULE_KIND_TABLE: &[(&str, ScheduleKind)] = &[
    ("daily", ScheduleKind::Daily),
    ("interval", ScheduleKind::Interval),
    ("once", ScheduleKind::Once),
    ("cron", ScheduleKind::Cron),
];

/// Pure offline next-fire timestamp computation for `daily`, `interval`, `once`, and 5-field `cron`.
pub fn compute_next_fire(
    schedule: &ScheduleSpec,
    after_utc: DateTime<Utc>,
) -> Result<DateTime<Utc>, String> {
    let kind = schedule.kind.trim().to_ascii_lowercase();
    let Some((_, spec_kind)) =
        plugin_common::find_rule(SCHEDULE_KIND_TABLE, |(name, _)| *name == kind.as_str())
            .map_err(|e| format!("schedule table error: {e}"))?
    else {
        return Err(format!("unsupported schedule kind `{kind}`"));
    };
    match spec_kind {
        ScheduleKind::Daily => {
            let tod = schedule.time_of_day.as_deref().unwrap_or("09:00");
            next_daily_fire(
                tod,
                schedule.timezone.as_deref(),
                schedule.weekdays.as_deref(),
                after_utc,
            )
        }
        ScheduleKind::Interval => {
            let secs = schedule
                .interval_secs
                .or_else(|| schedule.interval_minutes.map(|m| m.saturating_mul(60)))
                .or_else(|| schedule.interval_ms.map(|ms| (ms / 1000).max(1)))
                .unwrap_or(0);
            if secs == 0 {
                return Err("interval schedule must specify positive intervalSecs/intervalMinutes/intervalMs".to_string());
            }
            Ok(after_utc + ChronoDuration::seconds(secs as i64))
        }
        ScheduleKind::Once => {
            let at = schedule
                .at
                .as_deref()
                .ok_or_else(|| "once schedule requires `at` RFC3339 timestamp".to_string())?;
            parse_rfc3339_utc(at)
        }
        ScheduleKind::Cron => {
            let expr = schedule
                .cron
                .as_deref()
                .ok_or_else(|| "cron schedule requires `cron` 5-field expression".to_string())?;
            next_cron_fire(expr, schedule.timezone.as_deref(), after_utc)
        }
    }
}

/// Compute local date string (`YYYY-MM-DD`) for `now_utc` in the given timezone.
pub fn local_date_string(now_utc: DateTime<Utc>, tz: Option<&str>) -> String {
    match parse_tz_offset(tz, now_utc).ok().or_else(|| FixedOffset::east_opt(8 * 3600)) {
        Some(offset) => now_utc.with_timezone(&offset).format("%Y-%m-%d").to_string(),
        None => now_utc.format("%Y-%m-%d").to_string(),
    }
}

/// Check if daily memory audit is due under `runtime-settings.json`.
pub fn memory_audit_due_date(
    settings: &RuntimeSettings,
    last_audit_date: Option<&str>,
    now_utc: DateTime<Utc>,
) -> Option<String> {
    let mode = settings.memory_audit_trigger_mode.as_deref()?.trim();
    if !mode.eq_ignore_ascii_case("daily") {
        return None;
    }
    let tz = settings.stats_timezone.as_deref().unwrap_or("Asia/Shanghai");
    let today = local_date_string(now_utc, Some(tz));
    if last_audit_date == Some(today.as_str()) {
        None
    } else {
        Some(today)
    }
}

/// Check whether `source_id` is currently silenced under `patrol-silence.json`.
pub fn is_silenced(
    silence: &BTreeMap<String, PatrolSilenceEntry>,
    source_id: &str,
    now_secs: u64,
) -> bool {
    silence
        .get(source_id)
        .is_some_and(|entry| entry.silent_until > now_secs)
}
