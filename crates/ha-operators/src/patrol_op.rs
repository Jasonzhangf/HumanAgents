use chrono::{DateTime, Datelike, Duration, FixedOffset, Local, NaiveTime, TimeZone, Utc};
use ha_types::{PatrolJob, PatrolSchedule, PatrolScheduleKind};
use pipeline_runtime::operators::parse_gate;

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

// @table:protocols object=ZeroOffsetTimezoneAlias module=patrol_op dir=alias protocol=zero-offset-timezone
const ZERO_OFFSET_TIMEZONE_ALIAS_TABLE: &[(&str, i32)] = &[
    ("UTC", 0),
    ("GMT", 0),
    ("Z", 0),
    ("ETC/UTC", 0),
];

/// Resolves an IANA timezone name, `Local`, or fixed offset (`+08:00`, `-08:00`, `UTC+8`) into a `FixedOffset`.
pub fn resolve_timezone_offset(tz_raw: &str, reference_utc: DateTime<Utc>) -> Result<FixedOffset, String> {
    let tz = tz_raw.trim();
    if tz.is_empty() || tz.eq_ignore_ascii_case("local") {
        let secs = Local::now().offset().local_minus_utc();
        return FixedOffset::east_opt(secs).ok_or_else(|| "invalid local timezone offset".into());
    }
    let upper = tz.to_ascii_uppercase();
    if let Some(offset_secs) =
        appsdk_table_engine::find_rule(ZERO_OFFSET_TIMEZONE_ALIAS_TABLE, |row| {
            row.0 == upper.as_str()
        })
        .expect("ZERO_OFFSET_TIMEZONE_ALIAS_TABLE aliases must be unique")
        .map(|row| row.1)
    {
        return FixedOffset::east_opt(offset_secs)
            .ok_or_else(|| format!("timezone offset out of range: {tz}"));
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

    let month = reference_utc.month() as u8;
    let row = appsdk_table_engine::find_rule(TIMEZONE_OFFSET_TABLE, |row| row.wire == tz)
        .expect("TIMEZONE_OFFSET_TABLE names must be unique")
        .ok_or_else(|| {
            format!(
                "unsupported timezone '{tz}' (use e.g. Asia/Shanghai, America/Los_Angeles, America/New_York, UTC, or +08:00)"
            )
        })?;
    let secs = timezone_offset_secs(row, month);
    FixedOffset::east_opt(secs).ok_or_else(|| format!("invalid timezone offset for {tz}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimezoneOffsetRule {
    pub wire: &'static str,
    pub standard_offset_secs: i32,
    pub dst_offset_secs: i32,
    pub dst_months: Option<(u8, u8)>,
}

// @table:protocols object=TimezoneOffset module=patrol_op dir=lookup protocol=timezone
pub const TIMEZONE_OFFSET_TABLE: &[TimezoneOffsetRule] = &[
    TimezoneOffsetRule { wire: "Asia/Shanghai", standard_offset_secs: 8 * 3600, dst_offset_secs: 8 * 3600, dst_months: None },
    TimezoneOffsetRule { wire: "Asia/Chongqing", standard_offset_secs: 8 * 3600, dst_offset_secs: 8 * 3600, dst_months: None },
    TimezoneOffsetRule { wire: "Asia/Hong_Kong", standard_offset_secs: 8 * 3600, dst_offset_secs: 8 * 3600, dst_months: None },
    TimezoneOffsetRule { wire: "Asia/Taipei", standard_offset_secs: 8 * 3600, dst_offset_secs: 8 * 3600, dst_months: None },
    TimezoneOffsetRule { wire: "Asia/Singapore", standard_offset_secs: 8 * 3600, dst_offset_secs: 8 * 3600, dst_months: None },
    TimezoneOffsetRule { wire: "PRC", standard_offset_secs: 8 * 3600, dst_offset_secs: 8 * 3600, dst_months: None },
    TimezoneOffsetRule { wire: "Asia/Tokyo", standard_offset_secs: 9 * 3600, dst_offset_secs: 9 * 3600, dst_months: None },
    TimezoneOffsetRule { wire: "Asia/Seoul", standard_offset_secs: 9 * 3600, dst_offset_secs: 9 * 3600, dst_months: None },
    TimezoneOffsetRule { wire: "Asia/Bangkok", standard_offset_secs: 7 * 3600, dst_offset_secs: 7 * 3600, dst_months: None },
    TimezoneOffsetRule { wire: "Asia/Jakarta", standard_offset_secs: 7 * 3600, dst_offset_secs: 7 * 3600, dst_months: None },
    TimezoneOffsetRule { wire: "Asia/Kolkata", standard_offset_secs: 5 * 3600 + 1800, dst_offset_secs: 5 * 3600 + 1800, dst_months: None },
    TimezoneOffsetRule { wire: "Asia/Dubai", standard_offset_secs: 4 * 3600, dst_offset_secs: 4 * 3600, dst_months: None },
    TimezoneOffsetRule { wire: "Australia/Sydney", standard_offset_secs: 11 * 3600, dst_offset_secs: 10 * 3600, dst_months: Some((4, 10)) },
    TimezoneOffsetRule { wire: "Europe/London", standard_offset_secs: 0, dst_offset_secs: 3600, dst_months: Some((4, 10)) },
    TimezoneOffsetRule { wire: "Europe/Berlin", standard_offset_secs: 3600, dst_offset_secs: 2 * 3600, dst_months: Some((4, 10)) },
    TimezoneOffsetRule { wire: "Europe/Paris", standard_offset_secs: 3600, dst_offset_secs: 2 * 3600, dst_months: Some((4, 10)) },
    TimezoneOffsetRule { wire: "Europe/Amsterdam", standard_offset_secs: 3600, dst_offset_secs: 2 * 3600, dst_months: Some((4, 10)) },
    TimezoneOffsetRule { wire: "Europe/Zurich", standard_offset_secs: 3600, dst_offset_secs: 2 * 3600, dst_months: Some((4, 10)) },
    TimezoneOffsetRule { wire: "America/Los_Angeles", standard_offset_secs: -8 * 3600, dst_offset_secs: -7 * 3600, dst_months: Some((4, 10)) },
    TimezoneOffsetRule { wire: "US/Pacific", standard_offset_secs: -8 * 3600, dst_offset_secs: -7 * 3600, dst_months: Some((4, 10)) },
    TimezoneOffsetRule { wire: "America/Denver", standard_offset_secs: -7 * 3600, dst_offset_secs: -6 * 3600, dst_months: Some((4, 10)) },
    TimezoneOffsetRule { wire: "US/Mountain", standard_offset_secs: -7 * 3600, dst_offset_secs: -6 * 3600, dst_months: Some((4, 10)) },
    TimezoneOffsetRule { wire: "America/Chicago", standard_offset_secs: -6 * 3600, dst_offset_secs: -5 * 3600, dst_months: Some((4, 10)) },
    TimezoneOffsetRule { wire: "US/Central", standard_offset_secs: -6 * 3600, dst_offset_secs: -5 * 3600, dst_months: Some((4, 10)) },
    TimezoneOffsetRule { wire: "America/New_York", standard_offset_secs: -5 * 3600, dst_offset_secs: -4 * 3600, dst_months: Some((4, 10)) },
    TimezoneOffsetRule { wire: "US/Eastern", standard_offset_secs: -5 * 3600, dst_offset_secs: -4 * 3600, dst_months: Some((4, 10)) },
];

fn timezone_offset_secs(rule: &TimezoneOffsetRule, month: u8) -> i32 {
    match rule.dst_months {
        Some((start, end)) if (start..=end).contains(&month) => rule.dst_offset_secs,
        _ => rule.standard_offset_secs,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PatrolScheduleKindPolicyRow {
    pub kind: PatrolScheduleKind,
    pub default_interval_minutes: Option<u64>,
    pub interval_minutes_min: Option<u64>,
    pub interval_minutes_max: Option<u64>,
    pub hour_format_threshold_minutes: Option<u64>,
    pub requires_time_of_day: bool,
    pub default_time_of_day: Option<&'static str>,
    pub missing_time_of_day_error: Option<&'static str>,
    pub weekday_range: Option<(u8, u8)>,
    pub weekday_error: Option<&'static str>,
    pub default_timezone: Option<&'static str>,
}

// @table:protocols object=PatrolScheduleKindPolicy module=patrol_op dir=schedule protocol=patrol-schedule
pub const PATROL_SCHEDULE_KIND_POLICY_TABLE: &[PatrolScheduleKindPolicyRow] = &[
    PatrolScheduleKindPolicyRow {
        kind: PatrolScheduleKind::Interval,
        default_interval_minutes: Some(30),
        interval_minutes_min: Some(1),
        interval_minutes_max: Some(43_200),
        hour_format_threshold_minutes: Some(60),
        requires_time_of_day: false,
        default_time_of_day: None,
        missing_time_of_day_error: None,
        weekday_range: None,
        weekday_error: None,
        default_timezone: None,
    },
    PatrolScheduleKindPolicyRow {
        kind: PatrolScheduleKind::Daily,
        default_interval_minutes: None,
        interval_minutes_min: None,
        interval_minutes_max: None,
        hour_format_threshold_minutes: None,
        requires_time_of_day: true,
        default_time_of_day: Some("09:00"),
        missing_time_of_day_error: Some("daily schedule requires timeOfDay (HH:MM)"),
        weekday_range: Some((1, 7)),
        weekday_error: Some("weekdays values must be in 1..=7 (1=Mon .. 7=Sun)"),
        default_timezone: Some("Asia/Shanghai"),
    },
];

pub fn lookup_patrol_schedule_policy(kind: PatrolScheduleKind) -> &'static PatrolScheduleKindPolicyRow {
    appsdk_table_engine::find_rule(PATROL_SCHEDULE_KIND_POLICY_TABLE, |row| row.kind == kind)
        .expect("PATROL_SCHEDULE_KIND_POLICY_TABLE kinds must be unique")
        .expect("PATROL_SCHEDULE_KIND_POLICY_TABLE must cover every schedule kind")
}

fn parse_fixed_offset_secs(raw: &str) -> Option<i32> {
    let s = raw.trim();
    let (sign, rest) = if let Some(r) = s.strip_prefix('+') {
        (1, r)
    } else {
        let r = s.strip_prefix('-')?;
        (-1, r)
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
    let policy = lookup_patrol_schedule_policy(schedule.kind);
    if let (Some(min), Some(max)) = (policy.interval_minutes_min, policy.interval_minutes_max) {
        let mins = schedule.interval_minutes.unwrap_or(0);
        if mins < min || mins > max {
            return Err(format!("intervalMinutes must be between {min} and {max} (30 days)"));
        }
    }
    if policy.requires_time_of_day {
        let tod = schedule
            .time_of_day
            .as_deref()
            .ok_or_else(|| policy.missing_time_of_day_error.expect("time-of-day policies declare missing_time_of_day_error").to_string())?;
        parse_time_of_day(tod)?;
    }
    if let Some((min_day, max_day)) = policy.weekday_range {
        if schedule.weekdays.iter().any(|&d| !(min_day..=max_day).contains(&d)) {
            return Err(policy
                .weekday_error
                .expect("weekday policies declare weekday_error")
                .to_string());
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
    let policy = lookup_patrol_schedule_policy(schedule.kind);
    if let Some(default_mins) = policy.default_interval_minutes {
        let min = policy.interval_minutes_min.expect("interval policies declare minimum");
        let max = policy.interval_minutes_max.expect("interval policies declare maximum");
        let mins = schedule.interval_minutes.unwrap_or(default_mins).clamp(min, max);
        return Ok(now_utc + Duration::minutes(mins as i64));
    }
    let offset = resolve_timezone_offset(&schedule.timezone, now_utc)?;
    let target_time = parse_time_of_day(schedule.time_of_day.as_deref().unwrap_or(
        policy
            .default_time_of_day
            .expect("daily policies declare default_time_of_day"),
    ))?;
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

// @table:decisions object=PatrolWeekdayLabel module=patrol_op
const PATROL_WEEKDAY_LABEL_TABLE: &[(u8, &'static str)] = &[
    (1, "一"),
    (2, "二"),
    (3, "三"),
    (4, "四"),
    (5, "五"),
    (6, "六"),
    (7, "日"),
];

pub fn patrol_weekday_label(day: u8) -> Option<&'static str> {
    appsdk_table_engine::find_rule(PATROL_WEEKDAY_LABEL_TABLE, |rule| rule.0 == day)
        .expect("PATROL_WEEKDAY_LABEL_TABLE days must be unique")
        .map(|rule| rule.1)
}

pub fn format_schedule_human(schedule: &PatrolSchedule) -> String {
    let policy = lookup_patrol_schedule_policy(schedule.kind);
    if let Some(default_mins) = policy.default_interval_minutes {
        let mins = schedule.interval_minutes.unwrap_or(default_mins);
        let hour_threshold = policy
            .hour_format_threshold_minutes
            .expect("interval policies declare hour_format_threshold_minutes");
        if mins.is_multiple_of(60) && mins >= hour_threshold {
            return format!("每 {} 小时", mins / 60);
        }
        return format!("每 {mins} 分钟");
    }
    let tod = schedule.time_of_day.as_deref().unwrap_or(
        policy
            .default_time_of_day
            .expect("daily policies declare default_time_of_day"),
    );
    let tz = if schedule.timezone.trim().is_empty() {
        policy
            .default_timezone
            .expect("daily policies declare default_timezone")
    } else {
        schedule.timezone.trim()
    };
    if schedule.weekdays.is_empty() {
        format!("每天 {tod} ({tz})")
    } else {
        let names: Vec<&str> = schedule
            .weekdays
            .iter()
            .filter_map(|d| patrol_weekday_label(*d))
            .collect();
        format!("每周{} {tod} ({tz})", names.join("、"))
    }
}

/// Generates the initial 4-section Markdown playbook persisted when a patrol job is created.
pub fn build_patrol_playbook_template(job: &PatrolJob) -> String {
    let schedule_desc = format_schedule_human(&job.schedule);
    format!(
        "# 巡检手册 · {title} ({job_id})\n\n\
        ## 1. 巡检目标与基线\n\
        - 所属项目：{project_id}\n\
        - 激活周期：{schedule_desc}\n\
        - 目标描述：{description}\n\
        - 默认升级接收方：{deliver_to}\n\n\
        ## 2. 每次例行增量核查步骤\n\
        - 读取上轮 `checkState` 基线与最近增量记录（deltaLog）。\n\
        - 执行本巡检定义的真实只读/安全探测，采集当前实时指标。\n\
        - 严格比对当前状态与上次基线：区分「无变化」「新增变化」「持续恶化」「已恢复」「形成新规律」。\n\n\
        ## 3. 软性处置与升级规则（由巡检根据运行经验持续自更新）\n\
        - 安全自愈边界：仅执行明确授权且可逆的稳态修复；严禁破坏性动作或绕过安全红线。\n\
        - 同项目问题升级：超出自愈边界的缺陷，先 `bug.search(includeClosed=true)` 查重，再 `bug.create` / `bug.reopen` 登记并通过 `comm.send` 通知 `{deliver_to}` 处理（禁止为同项目问题创建内部合成 Ticket）。\n\
        - 跨项目或阻断升级：若属跨项目基础设施问题、或接收方连续未闭环，升级给 `global:ceo`。\n\
        - 人工裁决边界：涉及权限、费用、停机或超出边界的高风险变更，由上游显式 Agent 或 CEO 发起 `ask.user`，巡检绝不直接伪造审批。\n\n\
        ## 4. 巡检技巧与避坑记录（每轮发现新经验后自更新）\n\
        - 初始检查要求：\n{check_prompt}\n",
        title = job.title,
        job_id = job.id,
        project_id = job.project_id,
        schedule_desc = schedule_desc,
        description = job.description,
        deliver_to = job.deliver_to_agent_key,
        check_prompt = job.check_prompt,
    )
}

/// Builds the patrol execution directive with optional persisted playbook Markdown injected.
pub fn build_patrol_execution_directive_with_playbook(
    job: &PatrolJob,
    playbook_content: Option<&str>,
) -> String {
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
    let next_run = job.next_run_at.as_deref().unwrap_or("待计算");
    let last_changed = job.last_changed_at.as_deref().unwrap_or("暂无变更记录");
    let check_state_block = match job.check_state.as_ref() {
        Some(cs) => format!(
            "- 上次状态：{:?}（更新时间：{} | 上次变更：{}）\n- 状态摘要：{}\n- 上次增量：{}\n- 本次重点检查：{}",
            cs.status, cs.updated_at, last_changed, cs.state_summary, cs.last_delta, cs.next_check_focus
        ),
        None => "（尚无检查状态表记录，本轮请通过 `patrol.update(jobId=..., checkState=..., changed=true)` 初始化基线）".to_string(),
    };
    let recent_deltas_block = if job.delta_log.is_empty() {
        "（尚无历史增量日志）".to_string()
    } else {
        job.delta_log
            .iter()
            .rev()
            .take(5)
            .map(|d| {
                let tag = if d.changed { "有变更" } else { "无变化" };
                format!("- [{} | {} | {}] {}", d.checked_at, tag, d.outcome, d.delta_summary)
            })
            .collect::<Vec<_>>()
            .join("\n")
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
    let playbook_path = job
        .playbook_path
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("（首次更新后自动写入 playbook）");
    let playbook_section = match parse_gate::first_non_empty(&[playbook_content.as_deref()]) {
        Some(raw) => {
            let trimmed: String = raw.chars().take(2400).collect();
            let suffix = if raw.chars().count() > 2400 {
                "\n...（完整规则见上述 playbook 文件）"
            } else {
                ""
            };
            format!("{trimmed}{suffix}")
        }
        None => "（尚未写入自定义技巧扩展，可在本轮有新发现时通过 `patrol.update(..., playbookContent=...)` 沉淀）".to_string(),
    };
    let is_global = ha_types::is_global_project(&job.project_id);
    let escalation_rule = if is_global {
        format!(
            "3. **落实 Action Item 与软升级**：能在安全边界内自愈的优先处理；跨项目或全局故障通过 `bug.search` -> `bug.create`/`bug.reopen` + `comm.send` 升级给「{}」。",
            job.deliver_to_agent_key
        )
    } else {
        format!(
            "3. **落实 Action Item 与软升级**：能在安全边界内自愈的优先处理；同项目问题必须 `bug.search(includeClosed=true)` 查重 -> `bug.create`/`bug.reopen` + `comm.send` 通知「{}」（禁止为同项目问题创建内部合成 Ticket）；跨项目或长期未闭环故障升级给 `global:ceo`。",
            job.deliver_to_agent_key
        )
    };
    format!(
        "[定时巡检触发] 巡检任务「{}」(id={})\n\
        接收地址：{} | 周期：{} | 下次计划：{}\n\
        巡检执行体：{} | 默认升级接收方：{}\n\
        Playbook 文件：{}\n\n\
        【1. 目标与基线描述】\n{}\n\n\
        【2. 上轮检查基线（checkState）】\n{}\n\n\
        【3. 最近增量轨迹（最多 5 条）】\n{}\n\n\
        【4. 持续行动项（Action Items）】\n{}\n\n\
        【5. 巡检脚本与具体要求（checkPrompt）】\n{}\n\n\
        【6. 软性处置规则与技巧手册（Playbook）】\n{}\n\n\
        【7. 例行执行与 4 处固定自更新闭环（严格按增量原则执行）】\n\
        1. **增量比对与规律判断**：对照第 2/3 节基线核实当前真实状态，明确判断本轮相对上次「有无变化」、是否形成新规律或连续波动；不可读字段须核实真实命令/文件权限后再注明。\n\
        2. **无变化静默纪律**：若完全无变化且无新规律，严禁写记忆、严禁群发骚扰通知；只需更新 `checkState` 与 `changed=false`。\n\
        {escalation_rule}\n\
        4. **例行结束后的 4 处固定自更新（不必猜写在哪里）**：\n\
           - (a) **更新增量状态与 Action Item**：每轮结束前必须调用 `patrol.update(jobId=\"{}\", changed=true|false, deltaSummary=\"...\", checkState={{status, stateSummary, lastDelta, nextCheckFocus}}, actionItems=[...])`。\n\
           - (b) **更新巡检目标与软规则**：若阈值、观察范围、周期规律或升级对象应调整，直接调用 `patrol.update(jobId=\"{}\", description=..., checkPrompt=..., scheduleKind/intervalMinutes=...)`。\n\
           - (c) **仅在有变化/发现规律时写记忆**：仅当 `changed=true`、状态翻转、发现新规律或故障闭环时，调用 `memory.commit_default(projectId=\"{}\", title=\"...\", content=\"...\")` 记录本次增量事实（无变化禁止写记忆）。\n\
           - (d) **更新巡检技巧/避坑 Playbook**：发现有效排查命令、误报规律或新处置经验时，调用 `patrol.update(jobId=\"{}\", playbookContent=\"<完整更新后的Markdown>\")` 持久化到 `{}`。\n\
        5. **收口交回**：调用 `turn.end(outcome=\"succeeded\", summary=\"...\")`；无变化时 summary 简记「无变化」，有变化时简明列出增量与已落实 Action Item。",
        job.title,
        job.id,
        inbox_addr,
        schedule_desc,
        next_run,
        runner,
        job.deliver_to_agent_key,
        playbook_path,
        job.description,
        check_state_block,
        recent_deltas_block,
        action_items_block,
        job.check_prompt,
        playbook_section,
        job.id,
        job.id,
        job.project_id,
        job.id,
        playbook_path,
    )
}

const PATROL_NO_CHANGE_PHRASES: &[&str] = &[
    "无变化", "无变更", "暂无变化", "暂无变更", "no_change", "no change", "unchanged", "none", "-",
];

pub fn is_meaningful_delta_text(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    !PATROL_NO_CHANGE_PHRASES.contains(&lower.as_str())
}

#[derive(Clone, Copy)]
struct PatrolStaleTimeoutPolicyRule {
    kind: PatrolScheduleKind,
    min_secs: i64,
    max_secs: i64,
    default_interval_minutes: u64,
    use_interval: bool,
}

// @table:decisions object=PatrolStaleTimeoutPolicy module=patrol_op
const PATROL_STALE_TIMEOUT_POLICY_TABLE: &[PatrolStaleTimeoutPolicyRule] = &[
    PatrolStaleTimeoutPolicyRule {
        kind: PatrolScheduleKind::Interval,
        min_secs: 300,
        max_secs: 1_800,
        default_interval_minutes: 30,
        use_interval: true,
    },
    PatrolStaleTimeoutPolicyRule {
        kind: PatrolScheduleKind::Daily,
        min_secs: 1_800,
        max_secs: 1_800,
        default_interval_minutes: 0,
        use_interval: false,
    },
];

pub fn stale_run_timeout_secs_for_schedule(schedule: &PatrolSchedule) -> i64 {
    let rule = appsdk_table_engine::find_rule(PATROL_STALE_TIMEOUT_POLICY_TABLE, |r| {
        r.kind == schedule.kind
    })
    .expect("PATROL_STALE_TIMEOUT_POLICY_TABLE unique")
    .expect("PATROL_STALE_TIMEOUT_POLICY_TABLE total");
    if rule.use_interval {
        let interval_secs = (schedule
            .interval_minutes
            .unwrap_or(rule.default_interval_minutes) as i64)
            .saturating_mul(60);
        interval_secs.clamp(rule.min_secs, rule.max_secs)
    } else {
        rule.max_secs
    }
}

#[derive(Debug, Clone)]
pub struct ParsedPatrolScriptOutput {
    pub reported_alert_status: bool,
    pub severity: Option<String>,
    pub summary: String,
    pub metrics: serde_json::Value,
}

// @table:decisions object=PatrolScriptAlertStatus module=patrol_op
const PATROL_SCRIPT_ALERT_STATUS_TABLE: &[(&'static str, bool)] = &[
    ("ok", false),
    ("healthy", false),
    ("pass", false),
    ("unchanged", false),
    ("alert", true),
    ("error", true),
    ("failed", true),
    ("degraded", true),
    ("blocked", true),
    ("critical", true),
];

/// Parses stdout/stderr of a Track-1 zero-token patrol script.
/// Supports either a JSON object (on full stdout or last non-empty JSON line) with
/// `{"status":"ok"|"alert", "summary":"...", "severity":"P1", "metrics":{...}}`, or plain text.
pub fn parse_patrol_script_output(
    exit_code: Option<i32>,
    stdout: &str,
    stderr: &str,
) -> ParsedPatrolScriptOutput {
    let trimmed_out = stdout.trim();
    let candidate_json = serde_json::from_str::<serde_json::Value>(trimmed_out)
        .ok()
        .filter(|v| v.is_object())
        .or_else(|| {
            trimmed_out
                .lines()
                .rev()
                .map(str::trim)
                .filter(|l| l.starts_with('{') && l.ends_with('}'))
                .find_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
                .filter(|v| v.is_object())
        });

    if let Some(obj) = candidate_json {
        let status_raw = obj
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let status_alert = appsdk_table_engine::find_rule(PATROL_SCRIPT_ALERT_STATUS_TABLE, |r| {
            r.0 == status_raw
        })
        .expect("PATROL_SCRIPT_ALERT_STATUS_TABLE unique")
        .is_some_and(|r| r.1);
        let alert_flag = obj.get("alert").and_then(|v| v.as_bool()).unwrap_or(false)
            || obj
                .get("alerts")
                .and_then(|v| v.as_array())
                .is_some_and(|arr| !arr.is_empty());
        let severity = obj
            .get("severity")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty());
        let summary = obj
            .get("summary")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                if status_alert || alert_flag || exit_code != Some(0) {
                    format!("聚合巡检脚本检测到异常（exit={exit_code:?}）")
                } else {
                    "聚合巡检脚本检查正常".to_string()
                }
            });
        return ParsedPatrolScriptOutput {
            reported_alert_status: status_alert || alert_flag,
            severity,
            summary,
            metrics: obj,
        };
    }

    let summary_line = trimmed_out
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .or_else(|| stderr.trim().lines().rev().find(|l| !l.trim().is_empty()))
        .map(|l| parse_gate::truncate_chars(l.trim(), 240, "").0)
        .unwrap_or_else(|| {
            if exit_code == Some(0) {
                "聚合巡检脚本退出码 0（正常）".to_string()
            } else {
                format!("聚合巡检脚本异常退出（exit={exit_code:?}）")
            }
        });
    let stdout_tail: String = trimmed_out.chars().take(1800).collect();
    let stderr_tail: String = stderr.trim().chars().take(900).collect();
    ParsedPatrolScriptOutput {
        reported_alert_status: false,
        severity: None,
        summary: summary_line,
        metrics: serde_json::json!({
            "exitCode": exit_code,
            "stdout": stdout_tail,
            "stderr": stderr_tail,
        }),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PatrolScopeAdmissionDecision {
    Allow,
    DenyCrossProjectTimer,
    DenyGlobalPatrolSingleton,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PatrolScopeAdmissionRule {
    pub can_manage_global_workspace: Option<bool>,
    pub requested_non_caller_project: Option<bool>,
    pub decision: PatrolScopeAdmissionDecision,
}

#[derive(Debug, Clone, Copy)]
pub struct PatrolScopeAdmissionFacts {
    pub can_manage_global_workspace: bool,
    /// `Some(bool)` for timer.schedule (recurring) where a `projectId` argument may be present;
    /// `None` for global singleton patrol operations that ignore caller project scope.
    pub requested_non_caller_project: Option<bool>,
}

/// @table:decisions module=patrol_op object=PatrolScopeAdmission
pub const PATROL_SCOPE_ADMISSION_TABLE: &[PatrolScopeAdmissionRule] = &[
    PatrolScopeAdmissionRule {
        can_manage_global_workspace: Some(true),
        requested_non_caller_project: None,
        decision: PatrolScopeAdmissionDecision::Allow,
    },
    PatrolScopeAdmissionRule {
        can_manage_global_workspace: Some(false),
        requested_non_caller_project: Some(true),
        decision: PatrolScopeAdmissionDecision::DenyCrossProjectTimer,
    },
    PatrolScopeAdmissionRule {
        can_manage_global_workspace: Some(false),
        requested_non_caller_project: Some(false),
        decision: PatrolScopeAdmissionDecision::Allow,
    },
    PatrolScopeAdmissionRule {
        can_manage_global_workspace: Some(false),
        requested_non_caller_project: None,
        decision: PatrolScopeAdmissionDecision::DenyGlobalPatrolSingleton,
    },
];

pub fn evaluate_patrol_scope_admission(
    facts: PatrolScopeAdmissionFacts,
) -> PatrolScopeAdmissionDecision {
    let PatrolScopeAdmissionFacts {
        can_manage_global_workspace,
        requested_non_caller_project,
    } = facts;
    appsdk_table_engine::decide(
        &(PATROL_SCOPE_ADMISSION_TABLE).iter().collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |__r| {
            let r = *__r;
            {
                r.can_manage_global_workspace
                    .is_none_or(|v| v == can_manage_global_workspace)
                    && r.requested_non_caller_project
                        .is_none_or(|v| Some(v) == requested_non_caller_project)
            }
        },
        |__r| Ok(*__r),
    )
    .ok()
    .and_then(|__v| __v.into_iter().next())
    .expect("PATROL_SCOPE_ADMISSION_TABLE covers every PatrolScopeAdmissionFacts combination")
    .decision
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TimerCallerAdmissionDecision {
    AllowOrchestrator,
    AllowOwnTaskOneShot,
    DenyRecurringForNonOrchestrator,
    DenyCrossTaskForNonOrchestrator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimerCallerAdmissionFacts {
    pub is_orchestrator: bool,
    pub is_recurring: bool,
    pub requests_other_task: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimerCallerAdmissionRule {
    pub is_orchestrator: Option<bool>,
    pub is_recurring: Option<bool>,
    pub requests_other_task: Option<bool>,
    pub decision: TimerCallerAdmissionDecision,
}

// @table:decisions module=patrol_op object=TimerCallerAdmission
pub const TIMER_CALLER_ADMISSION_TABLE: &[TimerCallerAdmissionRule] = &[
    TimerCallerAdmissionRule {
        is_orchestrator: Some(true),
        is_recurring: None,
        requests_other_task: None,
        decision: TimerCallerAdmissionDecision::AllowOrchestrator,
    },
    TimerCallerAdmissionRule {
        is_orchestrator: Some(false),
        is_recurring: Some(true),
        requests_other_task: None,
        decision: TimerCallerAdmissionDecision::DenyRecurringForNonOrchestrator,
    },
    TimerCallerAdmissionRule {
        is_orchestrator: Some(false),
        is_recurring: Some(false),
        requests_other_task: Some(true),
        decision: TimerCallerAdmissionDecision::DenyCrossTaskForNonOrchestrator,
    },
    TimerCallerAdmissionRule {
        is_orchestrator: Some(false),
        is_recurring: Some(false),
        requests_other_task: Some(false),
        decision: TimerCallerAdmissionDecision::AllowOwnTaskOneShot,
    },
];

ha_types::impl_rule_match! {
    TimerCallerAdmissionRule as TimerCallerAdmissionFacts { opt: [is_orchestrator, is_recurring, requests_other_task]; }
}

pub fn evaluate_timer_caller_admission(
    facts: TimerCallerAdmissionFacts,
) -> TimerCallerAdmissionDecision {
    ha_types::table_match::expected(TIMER_CALLER_ADMISSION_TABLE, &facts, "TIMER_CALLER_ADMISSION_TABLE", |r| r.decision)
}

