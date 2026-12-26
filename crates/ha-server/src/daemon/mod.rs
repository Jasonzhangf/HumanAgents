//! Owns daemon service setup, permissions, release activation, and rollback operations.
//! Re-exports service_install, ota_upgrade, and lkg_rollback through one module facade.
//! Encapsulates platform service and release-file effects outside task orchestration.
use std::path::PathBuf;

mod lkg_rollback;
mod ota_upgrade;
mod service_install;

pub use lkg_rollback::{
    check_and_trigger_post_upgrade_watchdog, check_and_trigger_post_upgrade_watchdog_with_options,
    check_and_trigger_startup_disaster_recovery,
    check_and_trigger_startup_disaster_recovery_with_mode, reverse_rollback_release,
    reverse_rollback_release_with_options, rollback_daemon_release,
    rollback_daemon_release_with_options, rollback_daemon_release_with_ui, rollback_to_lkg_release,
    rollback_to_lkg_release_with_options, run_daemon_subcommand, RollbackHooks,
};
pub use ota_upgrade::{
    apply_pending_release, arm_post_upgrade_watchdog, confirm_post_upgrade_boot_healthy,
    create_control_plane_state_snapshot, detect_network_transport, ensure_node_identity,
    list_daemon_releases, list_state_snapshots, list_state_snapshots_json, maybe_auto_promote_lkg,
    node_identity_path, permissions_setup_path, post_upgrade_watchdog_path,
    promote_current_to_lkg, promote_current_to_lkg_with_ui, prune_historical_releases,
    prune_state_snapshots, read_node_identity, read_post_upgrade_watchdog, releases_dir,
    set_headless_in_config_toml, stage_and_activate_release, stage_and_activate_release_with_ui,
    stage_pending_release, state_snapshots_dir, sync_ui_root_from_dir, DaemonReleaseEntry,
    DaemonReleaseManifest, NodeIdentity,
};
pub use service_install::{
    activate_daemon_permission, complete_daemon_permissions_setup,
    detect_platform_update_policy, ensure_macos_app_bundle, is_openwrt_host,
    macos_app_bundle_path, macos_plist_path, probe_daemon_permissions,
    probe_tcc_in_current_process, read_permissions_setup, reconcile_auto_permissions,
    render_linux_systemd_unit, render_macos_info_plist, render_macos_plist,
    sync_macos_plist_tuning_on_disk, trigger_daemon_self_restart, write_permissions_setup,
    PermissionCheckItem, PermissionsSetupState, LAUNCHD_LABEL, SYSTEMD_SERVICE,
};
pub use ota_upgrade::linux_service_path;

pub(super) fn home_dir() -> PathBuf {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
}

pub(super) fn unix_now_string() -> String {
    format!(
        "{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    )
}

pub(super) fn linux_is_root() -> bool {
    ota_upgrade::linux_is_root()
}

pub(super) fn current_uid() -> String {
    ota_upgrade::current_uid()
}

pub(crate) fn atomic_replace_symlink_pub(
    link_path: &std::path::Path,
    target: &std::path::Path,
) -> Result<(), String> {
    ota_upgrade::atomic_replace_symlink(link_path, target)
}

pub(super) fn probe_health(port: u16) -> Option<serde_json::Value> {
    ota_upgrade::probe_health(port)
}

