use ha_operators::daemon_permission_op::{
    plan_daemon_permissions, resolve_daemon_permission_activation,
    resolve_daemon_permission_spec, DaemonPermissionSignal,
};

fn signal(id: &'static str, granted: bool, in_process_granted: bool) -> DaemonPermissionSignal {
    DaemonPermissionSignal {
        id,
        granted,
        in_process_granted,
    }
}

#[test]
fn batch13_macos_catalog_plan_preserves_order_and_restart_delta() {
    let signals = vec![
        signal("full_disk_access", true, false),
        signal("files_and_folders", false, false),
        signal("accessibility", true, true),
        signal("automation", false, false),
        signal("screen_recording", true, false),
        signal("zterm_daemon", false, false),
        signal("rcc_provider", true, true),
    ];
    let plan = plan_daemon_permissions("macos", &signals);
    let ids: Vec<&str> = plan.iter().map(|item| item.id).collect();
    assert_eq!(
        ids,
        vec![
            "full_disk_access",
            "files_and_folders",
            "accessibility",
            "automation",
            "screen_recording",
            "zterm_daemon",
            "rcc_provider",
        ]
    );
    assert_eq!(plan[0].status, "granted");
    assert!(plan[0].needs_restart);
    assert_eq!(plan[1].status, "needs_approval");
    assert!(!plan[1].needs_restart);
    assert_eq!(plan[2].status, "granted");
    assert!(!plan[2].needs_restart);
    assert_eq!(plan[3].status, "needs_approval");
    assert_eq!(plan[4].status, "granted");
    assert!(plan[4].needs_restart);
    assert_eq!(plan[5].status, "unavailable");
    assert_eq!(plan[6].status, "granted");
    assert_eq!(plan[1].name, "桌面与文稿目录访问");
    assert_eq!(plan[1].settings_url, Some("x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders"));
}

#[test]
fn batch13_other_platform_catalog_uses_linux_permission_row() {
    let plan = plan_daemon_permissions(
        "linux",
        &[
            signal("files_and_folders", true, true),
            signal("zterm_daemon", true, true),
            signal("rcc_provider", false, false),
        ],
    );
    let ids: Vec<&str> = plan.iter().map(|item| item.id).collect();
    assert_eq!(ids, vec!["files_and_folders", "zterm_daemon", "rcc_provider"]);
    assert_eq!(plan[0].name, "本地工作区读写权限");
    assert_eq!(plan[0].category, "system_permission");
    assert!(plan[0].required);
    assert_eq!(plan[0].status, "granted");
    assert_eq!(plan[0].settings_url, None);
    assert!(!plan[0].can_activate);
    assert_eq!(plan[1].status, "granted");
    assert_eq!(plan[2].status, "unavailable");
    assert_eq!(plan[2].category, "runtime_service");
}

#[test]
fn batch13_activation_and_catalog_rows_are_unique_and_resolvable() {
    assert!(resolve_daemon_permission_spec("macos", "full_disk_access").is_some());
    assert!(resolve_daemon_permission_spec("linux", "accessibility").is_none());
    assert!(resolve_daemon_permission_spec("linux", "zterm_daemon").is_some());

    for id in [
        "reveal_binary",
        "accessibility",
        "screen_recording",
        "automation",
        "files_and_folders",
        "full_disk_access",
    ] {
        assert!(resolve_daemon_permission_activation(id).is_some(), "missing activation {id}");
    }
    assert!(resolve_daemon_permission_activation("unknown").is_none());

    let fda = resolve_daemon_permission_activation("full_disk_access").unwrap();
    assert!(fda.reveal_binary);
    assert!(fda.open_settings_always);
    assert!(fda.message_template.contains("{target}"));
    let acc = resolve_daemon_permission_activation("accessibility").unwrap();
    assert_eq!(acc.tcc_request, "accessibility");
    assert!(acc.open_settings_if_not_already);
    let automation = resolve_daemon_permission_activation("automation").unwrap();
    assert_eq!(automation.tcc_request, "automation");
    assert!(automation.open_settings_always);
}