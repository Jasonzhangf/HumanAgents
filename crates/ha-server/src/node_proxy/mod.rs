//! Owns node-facing HTTP handlers, stream forwarding, and remote management endpoints.
//! Re-exports http_proxy, sse_proxy, and remote_mgmt for the crate's router assembly.
//! Uses AppState runtime services and HTTP/ZTerm transport at the server boundary.
mod http_proxy;
mod remote_mgmt;
mod sse_proxy;

pub use http_proxy::{get_nodes, get_nodes_metrics, get_ui_bundle, patch_node, PatchNodeBody};
pub use remote_mgmt::{
    delete_security_vault_entry, get_security_vault, post_daemon_lkg_promote, post_daemon_rollback,
    post_daemon_rollback_reverse, post_daemon_upgrade, post_node_exec, post_node_rescue,
    post_node_upgrade, put_security_vault_entry, DaemonRollbackBody, DaemonUpgradeBody,
    NodeExecBody, NodeRescueBody, PushNodeUpgradeBody, PutVaultEntryBody,
};
pub use sse_proxy::{
    download_release_artifact, get_daemon_releases, get_daemon_update_check,
    get_daemon_update_status, list_release_artifacts, post_daemon_update_apply_restart,
    post_daemon_update_notify, post_daemon_update_pull, post_daemon_update_stage,
    post_nodes_upgrade_all, proxy_to_node, put_release_artifact, run_wifi_ota_auto_download_once,
    ClientPullUpdateBody, FleetUpgradeBody, StageUpdateBody,
};
