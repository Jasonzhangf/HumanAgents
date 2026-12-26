//! Owns daemon service setup, permissions, release activation, and rollback operations.
//! Re-exports service_install, ota_upgrade, and lkg_rollback through one module facade.
//! Encapsulates platform service and release-file effects outside task orchestration.
use std::path::PathBuf;

mod lkg_rollback;
mod ota_upgrade;
mod service_install;

pub use lkg_rollback::{
    check_and_trigger_startup_disaster_recovery,
    check_and_trigger_startup_disaster_recovery_with_mode, reverse_rollback_release,
    rollback_daemon_release, rollback_to_lkg_release, run_daemon_subcommand,
};
pub use ota_upgrade::{
    apply_pending_release, detect_network_transport, ensure_node_identity, list_daemon_releases,
    maybe_auto_promote_lkg, node_identity_path, permissions_setup_path, promote_current_to_lkg,
    read_node_identity, releases_dir, set_headless_in_config_toml, stage_and_activate_release,
    sync_ui_root_from_dir,
    stage_pending_release, DaemonReleaseEntry, DaemonReleaseManifest, NodeIdentity,
};
pub use service_install::{
    activate_daemon_permission, complete_daemon_permissions_setup,
    detect_platform_update_policy, ensure_macos_app_bundle, is_openwrt_host,
    macos_app_bundle_path, macos_plist_path, probe_daemon_permissions,
    probe_tcc_in_current_process, read_permissions_setup, reconcile_auto_permissions,
    render_linux_systemd_unit, render_macos_info_plist, render_macos_plist,
    trigger_daemon_self_restart, write_permissions_setup, PermissionCheckItem,
    PermissionsSetupState, LAUNCHD_LABEL, SYSTEMD_SERVICE,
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

