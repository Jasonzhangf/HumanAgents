use super::http_proxy::proxy_http_client;
use crate::AppState;
use ha_runtime::OrchestrationGateway;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ha_operators::zterm_bridge_op::ZTermHttpTunnelRequest;
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonUpgradeBody {
    pub download_url: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default = "default_true")]
    pub restart: bool,
    #[serde(default)]
    pub force: bool,
    #[serde(default = "default_true")]
    pub auto_permissions: bool,
    #[serde(default)]
    pub trigger_mode: Option<String>,
}

pub(super) fn default_true() -> bool {
    true
}

/// Target node OTA self-upgrade endpoint: downloads binary from primary node, atomically stages
/// into `releases/current` (preserving `previous`), and optionally restarts with auto-rollback.
pub async fn post_daemon_upgrade(
    State(st): State<AppState>,
    Json(body): Json<DaemonUpgradeBody>,
) -> Response {
    let url = body.download_url.trim();
    if url.is_empty() || (!url.starts_with("http://") && !url.starts_with("https://")) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "valid http(s) downloadUrl is required" })),
        )
            .into_response();
    }
    let bytes = match proxy_http_client()
        .get(url)
        .timeout(std::time::Duration::from_secs(120))
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => match resp.bytes().await {
            Ok(b) if !b.is_empty() => b,
            Ok(_) => {
                return (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({ "ok": false, "error": "downloaded binary is empty" })),
                )
                    .into_response();
            }
            Err(e) => {
                return (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({ "ok": false, "error": format!("download read failed: {e}") })),
                )
                    .into_response();
            }
        },
        Ok(resp) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "ok": false, "error": format!("downloadUrl returned HTTP {}", resp.status()) })),
            )
                .into_response();
        }
        Err(e) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "ok": false, "error": format!("download request failed: {e}") })),
            )
                .into_response();
        }
    };

    let tmp_bin = st.runtime.data_root().join("releases").join(format!(
        "download-{}.bin",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    ));
    if let Some(parent) = tmp_bin.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Err(e) = std::fs::write(&tmp_bin, &bytes) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": format!("failed to write temp binary: {e}") })),
        )
            .into_response();
    }
    let staged = crate::daemon::stage_and_activate_release(
        st.runtime.data_root(),
        &tmp_bin,
        body.version.as_deref(),
    );
    let _ = std::fs::remove_file(&tmp_bin);
    match staged {
        Ok(val) => {
            let auto_perm = if body.auto_permissions {
                crate::daemon::reconcile_auto_permissions(st.runtime.data_root())
            } else {
                json!({ "ok": true, "autoReconciled": false })
            };
            if body.restart {
                let data_root = st.runtime.data_root().to_path_buf();
                let ui_root = st.ui_root.clone().unwrap_or_else(|| data_root.join("ui"));
                let port = st.runtime.gateway_port();
                let can_rb = val
                    .get("canRollback")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                    let restart_res = crate::daemon::run_daemon_subcommand(
                        "restart", &data_root, &ui_root, port, None, None,
                    );
                    let healthy = restart_res
                        .ok()
                        .and_then(|v| v.get("health").cloned())
                        .map(|h| !h.is_null())
                        .unwrap_or(false);
                    if !healthy && can_rb {
                        let _ = crate::daemon::rollback_daemon_release(&data_root);
                        let _ = crate::daemon::run_daemon_subcommand(
                            "restart", &data_root, &ui_root, port, None, None,
                        );
                    }
                });
            }
            Json(json!({
                "ok": true,
                "restartScheduled": body.restart,
                "triggerMode": body.trigger_mode.unwrap_or_else(|| if body.force { "remote_force".into() } else { "client_pull".into() }),
                "autoPermissions": auto_perm,
                "platformPolicy": crate::daemon::detect_platform_update_policy(),
                "staged": val,
            }))
            .into_response()
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushNodeUpgradeBody {
    #[serde(default)]
    pub download_url: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default = "default_true")]
    pub restart: bool,
    #[serde(default = "default_true")]
    pub force: bool,
    #[serde(default = "default_true")]
    pub auto_permissions: bool,
}

/// Primary node push-upgrade orchestrator: dispatches an OTA upgrade command to a target peer node
/// via direct HTTP or ZTerm HTTP tunnel.
pub async fn post_node_upgrade(
    State(st): State<AppState>,
    AxumPath(node_id): AxumPath<String>,
    Json(body): Json<PushNodeUpgradeBody>,
) -> Response {
    let cluster = st.runtime.cluster_status();
    let peer = cluster.peers.get(&node_id);
    let download_url = if let Some(u) = body
        .download_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        u.to_string()
    } else {
        let Some(adv) = st
            .runtime
            .config
            .advertise_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "ok": false,
                    "error": "downloadUrl is required when primary node has no --advertise-url configured",
                })),
            )
                .into_response();
        };
        let os = peer.map(|p| p.os.as_str()).unwrap_or("linux");
        let arch = peer.map(|p| p.arch.as_str()).unwrap_or("x86_64");
        format!(
            "{}/api/daemon/releases/download/{os}/{arch}",
            adv.trim_end_matches('/')
        )
    };
    let upgrade_payload = json!({
        "downloadUrl": download_url,
        "version": body.version,
        "restart": body.restart,
        "force": body.force,
        "autoPermissions": body.auto_permissions,
        "triggerMode": "remote_force",
    });

    // Try direct HTTP first if peer has endpointUrl, otherwise fall back transparently to ZTerm HTTP tunnel
    if let Some(ep) = peer
        .and_then(|p| p.endpoint_url.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let url = format!("{}/api/daemon/upgrade", ep.trim_end_matches('/'));
        if let Ok(resp) = proxy_http_client()
            .post(&url)
            .timeout(std::time::Duration::from_secs(130))
            .json(&upgrade_payload)
            .send()
            .await
        {
            let status =
                StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
            let val = resp
                .json::<Value>()
                .await
                .unwrap_or_else(|_| json!({ "ok": status.is_success() }));
            return (status, Json(json!({ "ok": status.is_success(), "transport": "direct-http", "nodeId": node_id, "result": val }))).into_response();
        }
    }

    let tunnel_req = ZTermHttpTunnelRequest {
        request_id: format!("ota-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]),
        method: "POST".into(),
        path: "/api/daemon/upgrade".into(),
        query: None,
        headers: BTreeMap::from([("content-type".into(), "application/json".into())]),
        body_utf8: Some(upgrade_payload.to_string()),
    };
    match st.runtime.proxy_http_via_zterm(&node_id, tunnel_req).await {
        Ok(tresp) => {
            let status = StatusCode::from_u16(tresp.status).unwrap_or(StatusCode::BAD_GATEWAY);
            let val: Value = tresp
                .body_utf8
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_else(|| json!({ "ok": status.is_success() }));
            (status, Json(json!({ "ok": status.is_success(), "transport": "zterm-tunnel", "nodeId": node_id, "result": val }))).into_response()
        }
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "ok": false,
                "nodeId": node_id,
                "error": format!("failed to dispatch upgrade to `{node_id}`: {err}"),
            })),
        )
            .into_response(),
    }
}

