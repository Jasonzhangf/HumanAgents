use ha_operators::tool_action_tables::{
    resolve_hot_override_manage_action, resolve_hot_override_telemetry_action,
    resolve_zterm_file_hub_action, resolve_zterm_sync_action, HotOverrideManageAction,
    HotOverrideTelemetryAction, ZtermFileHubAction, ZtermSyncAction,
};

#[test]
fn zterm_action_tables_normalize_aliases_and_cli_policy() {
    let upload = resolve_zterm_file_hub_action("UPLOAD").unwrap();
    assert_eq!(upload.action, ZtermFileHubAction::Put);
    assert!(upload.requires_path);
    assert!(!upload.requires_item_id);
    assert_eq!(upload.missing_error, Some("file.hub put requires `path`"));
    assert_eq!(resolve_zterm_file_hub_action("rm").unwrap().action, ZtermFileHubAction::Delete);
    assert!(resolve_zterm_file_hub_action("bogus").is_err());

    let publish = resolve_zterm_sync_action("publish").unwrap();
    assert_eq!(publish.action, ZtermSyncAction::Publish);
    assert_eq!(publish.cli_subcommand, "publish");
    assert_eq!(publish.target_flag, Some("--target"));
    assert!(publish.requires_target);
    let status = resolve_zterm_sync_action("status").unwrap();
    assert_eq!(status.action, ZtermSyncAction::Status);
    assert_eq!(status.target_flag, Some("--dest"));
    assert!(!status.requires_target);
    assert!(status.target_fallback_source);
    assert!(resolve_zterm_sync_action("bogus").is_err());
}

#[test]
fn hot_override_action_tables_declare_required_context() {
    let summary = resolve_hot_override_telemetry_action("summary").unwrap();
    assert_eq!(summary.action, HotOverrideTelemetryAction::Summary);
    assert!(summary.requires_kind);
    assert!(summary.requires_id);
    let samples = resolve_hot_override_telemetry_action("samples").unwrap();
    assert_eq!(samples.action, HotOverrideTelemetryAction::Samples);
    assert!(!samples.requires_kind);
    assert!(!samples.requires_id);
    assert!(resolve_hot_override_telemetry_action("bogus").is_err());

    let inspect = resolve_hot_override_manage_action("inspect").unwrap();
    assert_eq!(inspect.action, HotOverrideManageAction::Inspect);
    assert!(inspect.requires_kind);
    assert!(inspect.requires_id);
    let list = resolve_hot_override_manage_action("list").unwrap();
    assert_eq!(list.action, HotOverrideManageAction::List);
    assert!(!list.requires_kind);
    assert!(!list.requires_id);
    let rollback = resolve_hot_override_manage_action("rollback").unwrap();
    assert_eq!(rollback.action, HotOverrideManageAction::Rollback);
    assert!(resolve_hot_override_manage_action("bogus").is_err());
}
