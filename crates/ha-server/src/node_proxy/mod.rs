mod http_proxy;
mod remote_mgmt;
mod sse_proxy;

pub(crate) fn new_short_request_id(prefix: &str) -> String {
    format!("{prefix}-{}", &uuid::Uuid::new_v4().simple().to_string()[..12])
}

pub use http_proxy::{get_nodes, get_nodes_metrics, get_ui_bundle};
pub use remote_mgmt::{post_daemon_upgrade, post_node_upgrade};
pub use sse_proxy::{
    download_release_artifact, get_daemon_update_status, list_release_artifacts,
    apply_daemon_update_restart, post_daemon_update_notify, post_daemon_update_pull,
    post_daemon_update_stage, post_nodes_upgrade_all, proxy_to_node, put_release_artifact,
    run_wifi_ota_auto_download_once,
};
