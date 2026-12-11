use chrono::{DateTime, Datelike, Duration, FixedOffset, Local, NaiveTime, TimeZone, Utc};
use ha_types::{PatrolJob, PatrolSchedule, PatrolScheduleKind};

/// Resolves default issue-delivery target for a project:
/// - Global control center (`global`) -> `global:ceo`
/// - Any workspace project -> `<project_id>:explicit`
pub fn default_deliver_to_agent(project_id: &str) -> String {
    let pid = project_id.trim();
    if pid.is_empty() || ha_types::is_global_project(pid) {
        ha_types::DEFAULT_CEO_AGENT_KEY.to_string()
    } else {
        ha_types::default_explicit_agent_for_project(pid)
    }
}

/// Resolves an IANA timezone name, `Local`, or fixed offset (`+08:00`, `-08:00`, `UTC+8`) into a `FixedOffset`.
pub fn resolve_timezone_offset(tz_raw: &str, reference_utc: DateTime<Utc>) -> Result<FixedOffset, String> {
    let tz = tz_raw.trim();
    if tz.is_empty() || tz.eq_ignore_ascii_case("local") {
        let secs = Local::now().offset().local_minus_utc();
        return FixedOffset::east_opt(secs).ok_or_else(|| "invalid local timezone offset".into());
    }
    let upper = tz.to_ascii_uppercase();
    if upper == "UTC" || upper == "GMT" || upper == "Z" || upper == "ETC/UTC" {
        return Ok(FixedOffset::east_opt(0).unwrap());
    }
    // Parse UTC+8 / GMT-8 / +08:00 / -07:30
    let offset_candidate = upper
        .strip_prefix("UTC")
        .or_else(|| upper.strip_prefix("GMT"))
        .unwrap_or(&upper);
    if let Some(secs) = parse_fixed_offset_secs(offset_candidate) {
        return FixedOffset::east_opt(secs)
            .ok_or_else(|| format!("timezone offset out of range: {tz}"));
    }

    // Standard IANA zones (with approximate US/EU DST awareness for common zones)
    let month = reference_utc.month();
    let is_northern_dst = (4..=10).contains(&month);
    let secs = match tz {
        "Asia/Shanghai" | "Asia/Chongqing" | "Asia/Hong_Kong" | "Asia/Taipei" | "Asia/Singapore" | "PRC" => 8 * 3600,
        "Asia/Tokyo" | "Asia/Seoul" => 9 * 3600,
        "Asia/Bangkok" | "Asia/Jakarta" => 7 * 3600,
        "Asia/Kolkata" => 5 * 3600 + 1800,
        "Asia/Dubai" => 4 * 3600,
        "Australia/Sydney" => if is_northern_dst { 10 * 3600 } else { 11 * 3600 },
        "Europe/London" => if is_northern_dst { 3600 } else { 0 },
        "Europe/Berlin" | "Europe/Paris" | "Europe/Amsterdam" | "Europe/Zurich" => {
            if is_northern_dst { 2 * 3600 } else { 3600 }
        }
        "America/Los_Angeles" | "US/Pacific" => if is_northern_dst { -7 * 3600 } else { -8 * 3600 },
        "America/Denver" | "US/Mountain" => if is_northern_dst { -6 * 3600 } else { -7 * 3600 },
        "America/Chicago" | "US/Central" => if is_northern_dst { -5 * 3600 } else { -6 * 3600 },
        "America/New_York" | "US/Eastern" => if is_northern_dst { -4 * 3600 } else { -5 * 3600 },
        _ => {
            return Err(format!(
                "unsupported timezone '{tz}' (use e.g. Asia/Shanghai, America/Los_Angeles, America/New_York, UTC, or +08:00)"
            ));
        }
    };
    FixedOffset::east_opt(secs).ok_or_else(|| format!("invalid timezone offset for {tz}"))
}

fn parse_fixed_offset_secs(raw: &str) -> Option<i32> {
    let s = raw.trim();
    let (sign, rest) = if let Some(r) = s.strip_prefix('+') {
        (1, r)
    } else if let Some(r) = s.strip_prefix('-') {
        (-1, r)
    } else {
        return None;
    };
    if let Some((h_str, m_str)) = rest.split_once(':') {
        let h: i32 = h_str.parse().ok()?;
        let m: i32 = m_str.parse().ok()?;
        if !(0..=14).contains(&h) || !(0..=59).contains(&m) {
            return None;
        }
        return Some(sign * (h * 3600 + m * 60));
    }
    let h: i32 = rest.parse().ok()?;
    if !(0..=14).contains(&h) {
        return None;
    }
    Some(sign * h * 3600)
}

pub fn parse_time_of_day(raw: &str) -> Result<NaiveTime, String> {
    let trimmed = raw.trim();
    let (h_str, m_str) = trimmed
        .split_once(':')
        .ok_or_else(|| format!("invalid timeOfDay '{trimmed}' (expected HH:MM)"))?;
    let h: u32 = h_str
        .parse()
        .map_err(|_| format!("invalid hour in timeOfDay '{trimmed}'"))?;
    let m: u32 = m_str
        .parse()
        .map_err(|_| format!("invalid minute in timeOfDay '{trimmed}'"))?;
    NaiveTime::from_hms_opt(h, m, 0)
        .ok_or_else(|| format!("timeOfDay out of range '{trimmed}' (expected 00:00..23:59)"))
}

pub fn validate_schedule(schedule: &PatrolSchedule, now_utc: DateTime<Utc>) -> Result<(), String> {
    resolve_timezone_offset(&schedule.timezone, now_utc)?;
    match schedule.kind {
        PatrolScheduleKind::Interval => {
            let mins = schedule.interval_minutes.unwrap_or(0);
            if mins == 0 || mins > 43_200 {
                return Err("intervalMinutes must be between 1 and 43200 (30 days)".into());
            }
        }
        PatrolScheduleKind::Daily => {
            let tod = schedule
                .time_of_day
                .as_deref()
                .ok_or_else(|| "daily schedule requires timeOfDay (HH:MM)".to_string())?;
            parse_time_of_day(tod)?;
            if schedule.weekdays.iter().any(|&d| !(1..=7).contains(&d)) {
                return Err("weekdays values must be in 1..=7 (1=Mon .. 7=Sun)".into());
            }
        }
    }
    Ok(())
}

/// Computes the next UTC trigger timestamp strictly after `now_utc`.
pub fn compute_next_run_at(
    schedule: &PatrolSchedule,
    now_utc: DateTime<Utc>,
) -> Result<DateTime<Utc>, String> {
    validate_schedule(schedule, now_utc)?;
    match schedule.kind {
        PatrolScheduleKind::Interval => {
            let mins = schedule.interval_minutes.unwrap_or(30).clamp(1, 43_200);
            Ok(now_utc + Duration::minutes(mins as i64))
        }
        PatrolScheduleKind::Daily => {
            let offset = resolve_timezone_offset(&schedule.timezone, now_utc)?;
            let target_time = parse_time_of_day(schedule.time_of_day.as_deref().unwrap_or("09:00"))?;
            let now_local = now_utc.with_timezone(&offset);
            let mut date = now_local.date_naive();
            for _ in 0..8 {
                let weekday_num = date.weekday().number_from_monday() as u8;
                let day_matches =
                    schedule.weekdays.is_empty() || schedule.weekdays.contains(&weekday_num);
                if day_matches {
                    let naive_dt = date.and_time(target_time);
                    if let Some(local_dt) = offset.from_local_datetime(&naive_dt).single() {
                        let utc_dt = local_dt.with_timezone(&Utc);
                        if utc_dt > now_utc {
                            return Ok(utc_dt);
                        }
                    }
                }
                date = date
                    .succ_opt()
                    .ok_or_else(|| "failed to advance calendar date".to_string())?;
            }
            Err("could not find next daily patrol trigger within 8 days".into())
        }
    }
}

pub fn format_schedule_human(schedule: &PatrolSchedule) -> String {
    match schedule.kind {
        PatrolScheduleKind::Interval => {
            let mins = schedule.interval_minutes.unwrap_or(30);
            if mins % 60 == 0 && mins >= 60 {
                format!("每 {} 小时", mins / 60)
            } else {
                format!("每 {mins} 分钟")
            }
        }
        PatrolScheduleKind::Daily => {
            let tod = schedule.time_of_day.as_deref().unwrap_or("09:00");
            let tz = if schedule.timezone.trim().is_empty() {
                "Asia/Shanghai"
            } else {
                schedule.timezone.trim()
            };
            if schedule.weekdays.is_empty() {
                format!("每天 {tod} ({tz})")
            } else {
                let names: Vec<&str> = schedule
                    .weekdays
                    .iter()
                    .filter_map(|d| match d {
                        1 => Some("一"),
                        2 => Some("二"),
                        3 => Some("三"),
                        4 => Some("四"),
                        5 => Some("五"),
                        6 => Some("六"),
                        7 => Some("日"),
                        _ => None,
                    })
                    .collect();
                format!("每周{} {tod} ({tz})", names.join("、"))
            }
        }
    }
}

/// Builds the self-contained patrol execution directive with explicit action items,
/// self-update triggers, and issue-delivery contract.
pub fn build_patrol_execution_directive(job: &PatrolJob) -> String {
    let schedule_desc = format_schedule_human(&job.schedule);
    let runner = job
        .runner_agent_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(job.deliver_to_agent_key.as_str());
    let inbox_addr = if job.inbox_address.trim().is_empty() {
        ha_types::default_patrol_agent_for_project(&job.project_id)
    } else {
        job.inbox_address.clone()
    };
    let check_state_block = match job.check_state.as_ref() {
        Some(cs) => format!(
            "- 上次状态：{:?}（更新时间：{}）\n- 状态摘要：{}\n- 上次变化：{}\n- 本次重点检查：{}",
            cs.status, cs.updated_at, cs.state_summary, cs.last_delta, cs.next_check_focus
        ),
        None => "（尚无检查状态表记录，本轮请通过 `patrol.update(jobId=..., checkState=...)` 初始化）".to_string(),
    };
    let action_items_block = if job.action_items.is_empty() {
        "（当前无未闭环 Action Item）".to_string()
    } else {
        job.action_items
            .iter()
            .map(|a| {
                format!(
                    "- [{}] `{}` | 问题：{} | 修改方案：{} | 负责人：{} | 跟踪单：{} | 下次检查：{}",
                    a.status, a.action_id, a.issue_found, a.remediation_plan, a.owner, a.tracking_id, a.next_check_item
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    format!(
        "[定时巡检触发] 巡检任务「{}」(id={})\n\
        固定接收地址：{}（HTTP 入口：/api/patrol/{}/receive）\n\
        周期规则：{}\n\
        巡检执行体：{}\n\
        问题投递目标：{}\n\n\
        【目标表 · 语义目标】\n{}\n\n\
        【检查状态更新表（上轮基线）】\n{}\n\n\
        【持续行动项表（Action Items）】\n{}\n\n\
        【本次巡检执行要求】\n{}\n\n\
        【三表持续闭环纪律（目标 -> 检查状态表 -> 行动项表）】\n\
        1. 对照上轮检查状态表核实当次真实状态与增量变化（「新增 / 恶化 / 恢复 / 未知原因」）；若字段不可读，必须先核实本地脚本/权限再标明具体缺口原因。\n\
        2. 必须更新检查状态表与行动项表：每轮结束前调用 `patrol.update(jobId=\"{}\", checkState={{status, stateSummary, lastDelta, nextCheckFocus}}, actionItems=[...])` 刷新本轮状态、问题如何修改及下一次检查什么。\n\
        3. 发现新/恶化问题必须落实 Action Item：`bug.search(includeClosed=true)` 查重 -> `bug.create`/`bug.reopen` -> `ticket.create(kind=\"bug\", bugIds=[...], assigneeAgentKey=\"{}\", ...)` 投递给「{}」解决。\n\
        4. 若目标、阈值或检查范围变化，同步更新 `checkPrompt` 与 `plan.update`。\n\
        5. 完成后调用 `turn.end(outcome=\"succeeded\", summary=\"...\")` 汇报本轮状态表变更与 Action Item。",
        job.title,
        job.id,
        inbox_addr,
        job.project_id,
        schedule_desc,
        runner,
        job.deliver_to_agent_key,
        job.description,
        check_state_block,
        action_items_block,
        job.check_prompt,
        job.id,
        job.deliver_to_agent_key,
        job.deliver_to_agent_key,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn default_delivery_target_prefers_project_explicit_and_global_ceo() {
        assert_eq!(default_deliver_to_agent("global"), "global:ceo");
        assert_eq!(default_deliver_to_agent(""), "global:ceo");
        assert_eq!(default_deliver_to_agent("proj-alpha"), "proj-alpha:explicit");
    }

    #[test]
    fn interval_schedule_computes_next_run_accurately() {
        let now = Utc.with_ymd_and_hms(2026, 12, 5, 10, 0, 0).unwrap();
        let sched = PatrolSchedule {
            kind: PatrolScheduleKind::Interval,
            interval_minutes: Some(45),
            time_of_day: None,
            weekdays: vec![],
            timezone: "Asia/Shanghai".into(),
        };
        let next = compute_next_run_at(&sched, now).unwrap();
        assert_eq!(next, Utc.with_ymd_and_hms(2026, 12, 5, 10, 45, 0).unwrap());
        assert_eq!(format_schedule_human(&sched), "每 45 分钟");
    }

    #[test]
    fn daily_schedule_respects_timezone_and_rolls_over_to_next_day() {
        // 2026-12-05 02:00 UTC == 2026-12-05 10:00 Asia/Shanghai
        let now = Utc.with_ymd_and_hms(2026, 12, 5, 2, 0, 0).unwrap();
        let sched_past = PatrolSchedule {
            kind: PatrolScheduleKind::Daily,
            interval_minutes: None,
            time_of_day: Some("09:00".into()),
            weekdays: vec![],
            timezone: "Asia/Shanghai".into(),
        };
        // 09:00 Shanghai already passed at 10:00 Shanghai -> rolls to Dec 6 09:00 Shanghai == Dec 6 01:00 UTC
        let next = compute_next_run_at(&sched_past, now).unwrap();
        assert_eq!(next, Utc.with_ymd_and_hms(2026, 12, 6, 1, 0, 0).unwrap());

        // Same UTC instant in America/Los_Angeles (UTC-8 in Dec): 2026-12-04 18:00 local
        // Target 20:30 local -> same local day Dec 4 20:30 == Dec 5 04:30 UTC
        let sched_la = PatrolSchedule {
            kind: PatrolScheduleKind::Daily,
            interval_minutes: None,
            time_of_day: Some("20:30".into()),
            weekdays: vec![],
            timezone: "America/Los_Angeles".into(),
        };
        let next_la = compute_next_run_at(&sched_la, now).unwrap();
        assert_eq!(next_la, Utc.with_ymd_and_hms(2026, 12, 5, 4, 30, 0).unwrap());
    }

    #[test]
    fn daily_schedule_respects_weekday_filter() {
        // 2026-12-05 is Saturday (weekday=6)
        let now = Utc.with_ymd_and_hms(2026, 12, 5, 0, 0, 0).unwrap();
        let sched = PatrolSchedule {
            kind: PatrolScheduleKind::Daily,
            interval_minutes: None,
            time_of_day: Some("09:00".into()),
            weekdays: vec![1], // Monday only
            timezone: "UTC".into(),
        };
        let next = compute_next_run_at(&sched, now).unwrap();
        // Monday is 2026-12-07
        assert_eq!(next, Utc.with_ymd_and_hms(2026, 12, 7, 9, 0, 0).unwrap());
    }
}
