use chrono::{TimeZone, Utc};
use ha_operators::patrol_op::{
    compute_next_run_at, format_schedule_human, lookup_patrol_schedule_policy, validate_schedule,
};
use ha_operators::stats_op::{
    lookup_stats_time_range_policy, resolve_stats_time_range, StatsTimeRangeKind,
};
use ha_types::{PatrolSchedule, PatrolScheduleKind};

fn schedule(kind: PatrolScheduleKind) -> PatrolSchedule {
    PatrolSchedule {
        kind,
        interval_minutes: None,
        time_of_day: None,
        weekdays: vec![],
        timezone: "UTC".into(),
    }
}

#[test]
fn patrol_schedule_kind_policy_table_drives_validation_defaults_and_format() {
    let interval_policy = lookup_patrol_schedule_policy(PatrolScheduleKind::Interval);
    assert_eq!(interval_policy.default_interval_minutes, Some(30));
    assert_eq!(interval_policy.interval_minutes_min, Some(1));
    assert_eq!(interval_policy.interval_minutes_max, Some(43_200));
    assert_eq!(interval_policy.hour_format_threshold_minutes, Some(60));
    let daily_policy = lookup_patrol_schedule_policy(PatrolScheduleKind::Daily);
    assert_eq!(daily_policy.default_time_of_day, Some("09:00"));
    assert_eq!(daily_policy.weekday_range, Some((1, 7)));
    assert_eq!(daily_policy.default_timezone, Some("Asia/Shanghai"));

    let now = Utc.with_ymd_and_hms(2026, 1, 1, 8, 0, 0).unwrap();
    let mut interval = schedule(PatrolScheduleKind::Interval);
    assert!(validate_schedule(&interval, now).is_err());
    interval.interval_minutes = Some(20);
    assert!(validate_schedule(&interval, now).is_ok());
    assert_eq!(compute_next_run_at(&interval, now).unwrap(), now + chrono::Duration::minutes(20));
    assert_eq!(format_schedule_human(&interval), "每 20 分钟");
    interval.interval_minutes = Some(120);
    assert_eq!(format_schedule_human(&interval), "每 2 小时");

    let daily = schedule(PatrolScheduleKind::Daily);
    assert!(validate_schedule(&daily, now).is_err());
    let mut daily = daily;
    daily.time_of_day = Some("09:30".into());
    assert!(validate_schedule(&daily, now).is_ok());
    assert_eq!(format_schedule_human(&daily), "每天 09:30 (UTC)");
    assert_eq!(
        compute_next_run_at(&daily, now).unwrap(),
        Utc.with_ymd_and_hms(2026, 1, 1, 9, 30, 0).unwrap()
    );
}

#[test]
fn stats_time_range_kind_policy_table_drives_window_and_bucket() {
    let now = Utc.with_ymd_and_hms(2026, 1, 10, 12, 0, 0).unwrap();
    let custom_policy = lookup_stats_time_range_policy(StatsTimeRangeKind::Custom);
    assert_eq!(custom_policy.custom_short_bucket_max_span_hours, Some(48));
    assert_eq!(custom_policy.custom_short_bucket_unit, Some("hour"));

    let short = resolve_stats_time_range(Some("custom"), Some("2026-01-01"), Some("2026-01-02"), "UTC", now);
    assert_eq!(short.bucket_unit, "hour");
    assert!(!short.is_all_history);
    let long = resolve_stats_time_range(Some("custom"), Some("2025-12-01"), Some("2026-01-02"), "UTC", now);
    assert_eq!(long.bucket_unit, "day");
    let history = resolve_stats_time_range(Some("history"), None, None, "UTC", now);
    assert_eq!(history.start_ms, 0);
    assert!(history.is_all_history);
}
