use chrono::{TimeZone, Utc};
use ha_operators::patrol_op::{resolve_timezone_offset, TIMEZONE_OFFSET_TABLE};

fn offset_secs(tz: &str, month: u32) -> i32 {
    let reference = Utc.with_ymd_and_hms(2026, month, 15, 12, 0, 0).unwrap();
    resolve_timezone_offset(tz, reference)
        .unwrap_or_else(|err| panic!("resolve {tz} failed: {err}"))
        .local_minus_utc()
}

#[test]
fn timezone_aliases_resolve_from_shared_table() {
    assert_eq!(offset_secs("Asia/Shanghai", 1), 8 * 3600);
    assert_eq!(offset_secs("US/Pacific", 1), -8 * 3600);
    assert_eq!(offset_secs("US/Pacific", 7), -7 * 3600);
    assert_eq!(offset_secs("Europe/Paris", 1), 3600);
    assert_eq!(offset_secs("Europe/Paris", 7), 2 * 3600);
    assert_eq!(offset_secs("Australia/Sydney", 1), 11 * 3600);
    assert_eq!(offset_secs("Australia/Sydney", 7), 10 * 3600);
    assert_eq!(offset_secs("Asia/Kolkata", 1), 5 * 3600 + 1800);
    assert!(resolve_timezone_offset("Mars/Olympus", Utc::now()).is_err());
    let pacific = appsdk_table_engine::find_rule(TIMEZONE_OFFSET_TABLE, |row| row.name == "US/Pacific")
        .unwrap()
        .unwrap();
    assert_eq!(pacific.standard_offset_secs, -8 * 3600);
    let sydney = appsdk_table_engine::find_rule(TIMEZONE_OFFSET_TABLE, |row| row.name == "Australia/Sydney")
        .unwrap()
        .unwrap();
    assert!(sydney.dst_months.is_some());
}
