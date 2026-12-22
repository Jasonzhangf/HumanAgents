use ha_operators::daemon_permission_op::{
    resolve_daemon_permission_activation, resolve_daemon_permission_spec,
};
use ha_server::daemon::{activate_daemon_permission, probe_daemon_permissions};
use std::path::Path;

#[test]
fn batch13_daemon_permissions_probe_uses_catalog_rows() {
    let root = Path::new("/nonexistent-humanagent-batch13-data-root");
    let value = probe_daemon_permissions(root);
    assert_eq!(value.get("ok").and_then(|v| v.as_bool()), Some(true));
    let platform = if cfg!(target_os = "macos") { "macos" } else { "other" };
    let items = value
        .get("items")
        .and_then(|v| v.as_array())
        .expect("permissions items array");
    let expected_ids: Vec<&str> = if cfg!(target_os = "macos") {
        vec![
            "full_disk_access",
            "files_and_folders",
            "accessibility",
            "automation",
            "screen_recording",
            "zterm_daemon",
            "rcc_provider",
        ]
    } else {
        vec!["files_and_folders", "zterm_daemon", "rcc_provider"]
    };
    let actual_ids: Vec<&str> = items
        .iter()
        .filter_map(|item| item.get("id").and_then(|v| v.as_str()))
        .collect();
    assert_eq!(actual_ids, expected_ids);

    for item in items {
        let id = item.get("id").and_then(|v| v.as_str()).unwrap();
        let spec = resolve_daemon_permission_spec(platform, id)
            .unwrap_or_else(|| panic!("id {id} must resolve from catalog"));
        assert_eq!(item.get("name").and_then(|v| v.as_str()), Some(spec.name));
        assert_eq!(item.get("category").and_then(|v| v.as_str()), Some(spec.category));
        assert_eq!(item.get("required").and_then(|v| v.as_bool()), Some(spec.required));
        assert_eq!(item.get("reason").and_then(|v| v.as_str()), Some(spec.reason));
        assert_eq!(item.get("actionHint").and_then(|v| v.as_str()), Some(spec.action_hint));
        assert_eq!(item.get("canActivate").and_then(|v| v.as_bool()), Some(spec.can_activate));
        let status = item.get("status").and_then(|v| v.as_str()).unwrap();
        assert!(matches!(status, "granted" | "needs_approval" | "unavailable"));
    }

    for id in ["reveal_binary", "accessibility", "full_disk_access"] {
        assert!(resolve_daemon_permission_activation(id).is_some());
    }
    let err = activate_daemon_permission(root, "not-a-permission").unwrap_err();
    assert!(err.contains("unknown permission id"), "unexpected error: {err}");
}

#[test]
fn batch13_activation_spec_message_renders_reveal_target() {
    let spec = resolve_daemon_permission_activation("reveal_binary").unwrap();
    let message = spec.message_template.replace("{target}", "/tmp/humanagent-rs");
    assert_eq!(message, "已在访达中定位：/tmp/humanagent-rs");
}