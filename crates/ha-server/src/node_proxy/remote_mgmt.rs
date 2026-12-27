use super::http_proxy::{fetch_remote_ui_bundle_to, origin_base_from_url, proxy_http_client};
use crate::AppState;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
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
        return crate::routes::api_error(StatusCode::BAD_REQUEST, "valid http(s) downloadUrl is required");
    }
    let data_root = st.runtime.data_root().to_path_buf();
    let ui_root = st.ui_root.clone().unwrap_or_else(|| data_root.join("ui"));
    let ui_temp = data_root.join("releases").join(format!(
        "upgrade-ui-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    ));
    let mut ui_bundle_ready = false;
    if let Some(base) = origin_base_from_url(url) {
        match fetch_remote_ui_bundle_to(&base, &ui_temp).await {
            Ok(true) => ui_bundle_ready = true,
            Ok(false) => {}
            Err(err) => {
                super::cleanup_ui_temp(&ui_temp, "remote_mgmt");
                return crate::routes::api_error(
                    StatusCode::BAD_GATEWAY,
                    format!("failed to fetch matching UI bundle: {err}"),
                );
            }
        }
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
                return crate::routes::api_error(StatusCode::BAD_GATEWAY, "downloaded binary is empty");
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
        if let Err(err) = std::fs::create_dir_all(parent) {
            eprintln!("[ha-server][remote_mgmt] create_dir_all failed: {err}");
        }
    }
    if let Err(e) = std::fs::write(&tmp_bin, &bytes) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": format!("failed to write temp binary: {e}") })),
        )
            .into_response();
    }
    let staged = crate::daemon::stage_and_activate_release_with_ui(
        st.runtime.data_root(),
        &tmp_bin,
        ui_bundle_ready.then_some(ui_temp.as_path()),
        body.version.as_deref(),
    );
    if let Err(err) = std::fs::remove_file(&tmp_bin) {
        if err.kind() != std::io::ErrorKind::NotFound {
            eprintln!("[ha-server][remote_mgmt] remove_file failed: {err}");
        }
    }
    let mut ui_synced = false;
    if ui_bundle_ready && staged.is_ok() {
        match crate::daemon::sync_ui_root_from_dir(&ui_root, &ui_temp) {
            Ok(v) => ui_synced = v,
            Err(err) => {
                super::cleanup_ui_temp(&ui_temp, "remote_mgmt");
                return crate::routes::api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to activate UI bundle: {err}"),
                );
            }
        }
    }
    super::cleanup_ui_temp(&ui_temp, "remote_mgmt");
    match staged {
        Ok(val) => {
            let auto_perm = if body.auto_permissions {
                crate::daemon::reconcile_auto_permissions(st.runtime.data_root())
            } else {
                json!({ "ok": true, "autoReconciled": false })
            };
            if body.restart {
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
                        if let Err(err) = crate::daemon::rollback_daemon_release_with_ui(
                            &data_root,
                            Some(&ui_root),
                            "remote_ota_health_probe_failed",
                            None,
                        ) {
                            eprintln!("[ha-server][remote_mgmt] rollback_daemon_release failed: {err}");
                        }
                        if let Err(err) = crate::daemon::run_daemon_subcommand(
                            "restart", &data_root, &ui_root, port, None, None,
                        ) {
                            eprintln!("[ha-server][remote_mgmt] rollback restart failed: {err}");
                        }
                    }
                });
            }
            Json(json!({
                "ok": true,
                "uiSynced": ui_synced,
                "restartScheduled": body.restart,
                "triggerMode": body.trigger_mode.unwrap_or_else(|| if body.force { "remote_force".into() } else { "client_pull".into() }),
                "autoPermissions": auto_perm,
                "platformPolicy": crate::daemon::detect_platform_update_policy(),
                "staged": val,
            }))
            .into_response()
        }
        Err(err) => crate::routes::api_error(StatusCode::INTERNAL_SERVER_ERROR, err),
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
            return crate::routes::api_error(StatusCode::BAD_REQUEST, "downloadUrl is required when primary node has no --advertise-url configured",);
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

    let direct_base = peer
        .and_then(|p| p.endpoint_url.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let headers = BTreeMap::from([("content-type".to_string(), "application/json".to_string())]);
    match super::dispatch_peer_http_or_zterm(
        &st,
        &node_id,
        super::PeerDispatchRequest {
            direct_base,
            method: "POST",
            path: "/api/daemon/upgrade",
            query: None,
            headers,
            body: Some(upgrade_payload.to_string()),
            timeout_secs: 130,
        },
    )
    .await
    {
        Ok(res) => {
            let status = StatusCode::from_u16(res.status).unwrap_or(StatusCode::BAD_GATEWAY);
            let val: Value = serde_json::from_str(&res.body).unwrap_or_else(|_| json!({ "ok": status.is_success() }));
            (status, Json(json!({ "ok": status.is_success(), "transport": res.transport, "nodeId": node_id, "result": val }))).into_response()
        }
        Err(err) => crate::routes::api_error(
            StatusCode::BAD_GATEWAY,
            format!("failed to dispatch upgrade to `{node_id}`: {err}"),
        ),
    }
}

