mod http_proxy;
mod remote_mgmt;
mod sse_proxy;

pub(crate) fn new_short_request_id(prefix: &str) -> String {
    format!("{prefix}-{}", &uuid::Uuid::new_v4().simple().to_string()[..12])
}

/// Removes a temporary UI staging directory, logging failures other than an already-absent path.
pub(super) fn cleanup_ui_temp(path: &std::path::Path, tag: &str) {
    if let Err(err) = std::fs::remove_dir_all(path) {
        if err.kind() != std::io::ErrorKind::NotFound {
            eprintln!("[ha-server][{tag}] cleanup ui temp {} failed: {err}", path.display());
        }
    }
}

pub use http_proxy::{get_nodes, get_nodes_metrics, get_ui_bundle};
pub use remote_mgmt::{post_daemon_upgrade, post_node_upgrade};
pub use sse_proxy::{
    download_release_artifact, get_daemon_update_status, list_release_artifacts,
    apply_daemon_update_restart, post_daemon_update_notify, post_daemon_update_pull,
    post_daemon_update_stage, post_nodes_upgrade_all, proxy_to_node, put_release_artifact,
    run_wifi_ota_auto_download_once,
};

/// Unified peer HTTP dispatch: direct HTTP first when endpoint is available, then ZTerm tunnel fallback.
pub(crate) struct PeerDispatchResult {
    pub transport: &'static str,
    pub status: u16,
    pub body: String,
}

pub(crate) struct PeerDispatchRequest<'a> {
    pub direct_base: Option<&'a str>,
    pub method: &'a str,
    pub path: &'a str,
    pub query: Option<String>,
    pub headers: std::collections::BTreeMap<String, String>,
    pub body: Option<String>,
    pub timeout_secs: u64,
}

pub(crate) async fn dispatch_peer_http_or_zterm(
    st: &crate::AppState,
    node_id: &str,
    req: PeerDispatchRequest<'_>,
) -> Result<PeerDispatchResult, String> {
    let PeerDispatchRequest {
        direct_base,
        method,
        path,
        query,
        headers,
        body,
        timeout_secs,
    } = req;
    if let Some(base) = direct_base
        .map(str::trim)
        .map(|s| s.trim_end_matches('/'))
        .filter(|s| !s.is_empty())
    {
        let url = format!("{base}{}{}", path, query.as_deref().map(|q| format!("?{q}")).unwrap_or_default());
        if let Ok(m) = reqwest::Method::from_bytes(method.as_bytes()) {
            let mut builder = http_proxy::proxy_http_client()
                .request(m, &url)
                .timeout(std::time::Duration::from_secs(timeout_secs));
            for (k, v) in &headers {
                builder = builder.header(k.as_str(), v.as_str());
            }
            if let Some(b) = &body {
                builder = builder.body(b.clone());
            }
            if let Ok(resp) = builder.send().await {
                let status = resp.status().as_u16();
                let text = resp.text().await.unwrap_or_default();
                return Ok(PeerDispatchResult { transport: "direct-http", status, body: text });
            }
        }
    }
    let tunnel_req = ha_operators::zterm_bridge_op::ZTermHttpTunnelRequest {
        request_id: new_short_request_id("hreq"),
        method: method.to_string(),
        path: path.to_string(),
        query,
        headers,
        body_utf8: body,
    };
    match st.runtime.proxy_http_via_zterm(node_id, tunnel_req).await {
        Ok(t) => Ok(PeerDispatchResult {
            transport: "zterm-tunnel",
            status: t.status,
            body: t.body_utf8.unwrap_or_default(),
        }),
        Err(err) => Err(err.to_string()),
    }
}
