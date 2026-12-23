use ha_operators::tool_action_tables::{
    resolve_file_deliver_action, resolve_timer_schedule_action, FileDeliverAction,
    TimerScheduleAction, is_recurring_schedule_kind,
};

#[test]
fn timer_schedule_action_table_normalizes_aliases_and_defaults() {
    assert_eq!(resolve_timer_schedule_action(None).unwrap().action, TimerScheduleAction::Schedule);
    assert_eq!(resolve_timer_schedule_action(Some("")).unwrap().action, TimerScheduleAction::Schedule);
    assert_eq!(resolve_timer_schedule_action(Some("SCHEDULE")).unwrap().action, TimerScheduleAction::Schedule);
    let list = resolve_timer_schedule_action(Some("list")).unwrap();
    assert_eq!(list.action, TimerScheduleAction::List);
    assert!(list.required_arg_aliases.is_empty());
    let cancel = resolve_timer_schedule_action(Some("cancel")).unwrap();
    assert_eq!(cancel.action, TimerScheduleAction::Cancel);
    assert_eq!(cancel.required_arg_aliases, &["timerId", "timer_id", "id"]);
    assert!(resolve_timer_schedule_action(Some("bogus")).is_err());
    assert!(is_recurring_schedule_kind(Some("interval")));
    assert!(is_recurring_schedule_kind(Some("FIXED_TIME")));
    assert!(!is_recurring_schedule_kind(Some("custom")));
}

#[test]
fn file_deliver_action_table_declares_required_args() {
    assert_eq!(resolve_file_deliver_action(None).unwrap().action, FileDeliverAction::Send);
    assert_eq!(resolve_file_deliver_action(Some("")).unwrap().action, FileDeliverAction::Send);
    assert_eq!(resolve_file_deliver_action(Some("list")).unwrap().action, FileDeliverAction::List);
    let status = resolve_file_deliver_action(Some("status")).unwrap();
    assert_eq!(status.action, FileDeliverAction::Status);
    assert_eq!(status.required_arg_aliases, &["attachmentId", "attachment_id", "id"]);
    let send = resolve_file_deliver_action(Some("send")).unwrap();
    assert_eq!(send.action, FileDeliverAction::Send);
    assert_eq!(send.required_arg_aliases, &["path"]);
    assert!(resolve_file_deliver_action(Some("bogus")).is_err());
}
