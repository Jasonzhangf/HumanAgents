use super::http_proxy::proxy_http_client;
use crate::AppState;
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

    let tmp_bin = st.runtime.config.data_root.join("releases").join(format!(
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
        &st.runtime.config.data_root,
        &tmp_bin,
        body.version.as_deref(),
    );
    let _ = std::fs::remove_file(&tmp_bin);
    match staged {
        Ok(val) => {
            let auto_perm = if body.auto_permissions {
                crate::daemon::reconcile_auto_permissions(&st.runtime.config.data_root)
            } else {
                json!({ "ok": true, "autoReconciled": false })
            };
            if body.restart {
                let data_root = st.runtime.config.data_root.clone();
                let ui_root = st.ui_root.clone().unwrap_or_else(|| data_root.join("ui"));
                let port = st.runtime.config.port;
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

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonRollbackBody {
    #[serde(default)]
    restart: bool,
    #[serde(default)]
    target_release_id: Option<String>,
}

pub async fn post_daemon_lkg_promote(State(st): State<AppState>) -> Response {
    match crate::daemon::promote_current_to_lkg(
        &st.runtime.config.data_root,
        "manual",
        st.runtime.uptime_secs(),
        st.runtime.successful_requests_count(),
    ) {
        Ok(res) => Json(res).into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

pub async fn post_daemon_rollback(
    State(st): State<AppState>,
    body: Option<Json<DaemonRollbackBody>>,
) -> Response {
    let (should_restart, target_id) = match body {
        Some(Json(b)) => (b.restart, b.target_release_id),
        None => (false, None),
    };
    let result = if target_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some()
    {
        crate::daemon::rollback_to_lkg_release(
            &st.runtime.config.data_root,
            "manual_lkg_rollback",
            target_id.as_deref(),
        )
    } else {
        crate::daemon::rollback_daemon_release(&st.runtime.config.data_root)
    };
    match result {
        Ok(res) => {
            if should_restart {
                let data_root = st.runtime.config.data_root.clone();
                let ui_root = st.ui_root.clone().unwrap_or_else(|| data_root.join("ui"));
                let port = st.runtime.config.port;
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(350)).await;
                    let _ = crate::daemon::run_daemon_subcommand(
                        "restart", &data_root, &ui_root, port, None, None,
                    );
                });
            }
            Json(json!({
                "ok": true,
                "restartScheduled": should_restart,
                "rollback": res,
            }))
            .into_response()
        }
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

pub async fn post_daemon_rollback_reverse(
    State(st): State<AppState>,
    body: Option<Json<DaemonRollbackBody>>,
) -> Response {
    let should_restart = body.map(|b| b.0.restart).unwrap_or(false);
    match crate::daemon::reverse_rollback_release(&st.runtime.config.data_root) {
        Ok(res) => {
            if should_restart {
                let data_root = st.runtime.config.data_root.clone();
                let ui_root = st.ui_root.clone().unwrap_or_else(|| data_root.join("ui"));
                let port = st.runtime.config.port;
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(350)).await;
                    let _ = crate::daemon::run_daemon_subcommand(
                        "restart", &data_root, &ui_root, port, None, None,
                    );
                });
            }
            Json(json!({
                "ok": true,
                "restartScheduled": should_restart,
                "reverse": res,
            }))
            .into_response()
        }
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeRescueBody {
    /// Strict allowlist: "status" | "logs" | "rollback" | "restart"
    pub action: String,
    #[serde(default)]
    pub device_id: Option<String>,
}

/// Cross-machine rescue over out-of-band ZTerm CLI so a healthy node can diagnose or roll back
/// a peer whose Daemon process has crashed or become HTTP-unreachable.
pub async fn post_node_rescue(
    AxumPath(node_id): AxumPath<String>,
    Json(body): Json<NodeRescueBody>,
) -> Response {
    let remote_cmd = match body.action.trim() {
        "status" => "humanagent-rs daemon status",
        "logs" => "tail -n 80 ~/.humanagent/logs/daemon.err.log ~/.humanagent/logs/daemon.out.log 2>/dev/null || true",
        "rollback" => "humanagent-rs daemon rollback",
        "restart" => "humanagent-rs daemon restart",
        other => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "ok": false,
                    "error": format!("unsupported rescue action `{other}` (expected status|logs|rollback|restart)"),
                })),
            )
                .into_response();
        }
    };
    let target_device = body
        .device_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(node_id.as_str());

    match tokio::process::Command::new("zterm")
        .args([
            "exec",
            "--device",
            target_device,
            "--",
            "sh",
            "-lc",
            remote_cmd,
        ])
        .output()
        .await
    {
        Ok(out) => Json(json!({
            "ok": out.status.success(),
            "nodeId": node_id,
            "deviceId": target_device,
            "action": body.action,
            "exitCode": out.status.code(),
            "stdout": String::from_utf8_lossy(&out.stdout).to_string(),
            "stderr": String::from_utf8_lossy(&out.stderr).to_string(),
        }))
        .into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "ok": false,
                "nodeId": node_id,
                "action": body.action,
                "error": format!("failed to invoke zterm rescue channel: {err}"),
            })),
        )
            .into_response(),
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeExecBody {
    pub command: String,
    #[serde(default)]
    pub use_sudo: bool,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub timeout_sec: Option<u64>,
}

/// Executes a remote shell command on a target machine via ZTerm CLI (`zterm exec`),
/// optionally injecting the machine's stored sudo password from `<data_root>/security/machine-vault.json`.
pub async fn post_node_exec(
    State(st): State<AppState>,
    AxumPath(node_id): AxumPath<String>,
    Json(body): Json<NodeExecBody>,
) -> Response {
    let raw_cmd = body.command.trim();
    if raw_cmd.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "command is required" })),
        )
            .into_response();
    }
    if let Some(reason) = ha_operators::tool_ops::detect_dangerous_shell_command(raw_cmd) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "ok": false, "error": reason })),
        )
            .into_response();
    }
    let target_device = body
        .device_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(node_id.as_str());
    let vault = ha_operators::vault_op::load_machine_vault(&st.runtime.config.data_root);
    let mut secrets_to_redact: Vec<String> = Vec::new();
    let (effective_cmd, used_vault_sudo) = if body.use_sudo {
        if let Some(pw) = ha_operators::vault_op::resolve_vault_sudo_password(&vault, target_device)
            .or_else(|| ha_operators::vault_op::resolve_vault_sudo_password(&vault, &node_id))
        {
            secrets_to_redact.push(pw.to_string());
            (
                ha_operators::vault_op::wrap_command_with_vault_sudo(raw_cmd, pw),
                true,
            )
        } else {
            st.runtime.broadcast_update(
                "vault.credential_required",
                json!({
                    "deviceKey": target_device,
                    "machineName": node_id,
                    "username": "sudo",
                    "credentialKind": "sudo",
                    "reason": format!("远端执行需要 sudo 密码：{}", raw_cmd.chars().take(120).collect::<String>()),
                }),
            );
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "ok": false,
                    "credentialPrompted": true,
                    "error": format!("no sudo password found in local machine vault for `{target_device}`; UI password vault dialog has been triggered"),
                })),
            )
                .into_response();
        }
    } else {
        (raw_cmd.to_string(), false)
    };

    let timeout = std::time::Duration::from_secs(body.timeout_sec.unwrap_or(60).clamp(5, 300));
    let started = std::time::Instant::now();
    let exec_fut = tokio::process::Command::new("zterm")
        .args([
            "exec",
            "--device",
            target_device,
            "--",
            "sh",
            "-lc",
            &effective_cmd,
        ])
        .output();

    match tokio::time::timeout(timeout, exec_fut).await {
        Ok(Ok(out)) => {
            let secret_refs: Vec<&str> = secrets_to_redact.iter().map(String::as_str).collect();
            let stdout = ha_operators::vault_op::redact_secrets_from_output(
                &String::from_utf8_lossy(&out.stdout),
                &secret_refs,
            );
            let stderr = ha_operators::vault_op::redact_secrets_from_output(
                &String::from_utf8_lossy(&out.stderr),
                &secret_refs,
            );
            Json(json!({
                "ok": out.status.success(),
                "nodeId": node_id,
                "deviceId": target_device,
                "usedVaultSudo": used_vault_sudo,
                "exitCode": out.status.code(),
                "durationMs": started.elapsed().as_millis() as u64,
                "stdout": stdout,
                "stderr": stderr,
            }))
            .into_response()
        }
        Ok(Err(err)) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "ok": false,
                "nodeId": node_id,
                "deviceId": target_device,
                "error": format!("failed to run zterm exec: {err}"),
            })),
        )
            .into_response(),
        Err(_) => (
            StatusCode::GATEWAY_TIMEOUT,
            Json(json!({
                "ok": false,
                "nodeId": node_id,
                "deviceId": target_device,
                "error": format!("remote command timed out after {}s", timeout.as_secs()),
            })),
        )
            .into_response(),
    }
}

/// Lists redacted local machine password vault entries (never returns raw passwords).
pub async fn get_security_vault(State(st): State<AppState>) -> Json<Value> {
    let store = ha_operators::vault_op::load_machine_vault(&st.runtime.config.data_root);
    let entries = ha_operators::vault_op::list_vault_entries_redacted(&store);
    Json(json!({
        "ok": true,
        "vaultPath": ha_operators::vault_op::vault_file_path(&st.runtime.config.data_root).display().to_string(),
        "entries": entries,
    }))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PutVaultEntryBody {
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub sudo_password: Option<String>,
    #[serde(default)]
    pub ssh_password: Option<String>,
    #[serde(default)]
    pub env_secrets: BTreeMap<String, String>,
}

pub async fn put_security_vault_entry(
    State(st): State<AppState>,
    AxumPath(device_key): AxumPath<String>,
    Json(body): Json<PutVaultEntryBody>,
) -> Response {
    let key = device_key.trim().to_string();
    if key.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "deviceKey is required" })),
        )
            .into_response();
    }
    let mut store = ha_operators::vault_op::load_machine_vault(&st.runtime.config.data_root);
    let existing = store.machines.get(&key).cloned().unwrap_or_default();
    let entry = ha_operators::vault_op::MachineVaultEntry {
        device_key: key.clone(),
        label: body.label.or(existing.label),
        username: body.username.or(existing.username),
        sudo_password: body.sudo_password.or(existing.sudo_password),
        ssh_password: body.ssh_password.or(existing.ssh_password),
        env_secrets: if body.env_secrets.is_empty() {
            existing.env_secrets
        } else {
            body.env_secrets
        },
        updated_at: Some(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs().to_string())
                .unwrap_or_else(|_| "0".into()),
        ),
    };
    store.machines.insert(key.clone(), entry);
    match ha_operators::vault_op::save_machine_vault(&st.runtime.config.data_root, &store) {
        Ok(()) => Json(json!({
            "ok": true,
            "deviceKey": key,
            "entries": ha_operators::vault_op::list_vault_entries_redacted(&store),
        }))
        .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

pub async fn delete_security_vault_entry(
    State(st): State<AppState>,
    AxumPath(device_key): AxumPath<String>,
) -> Response {
    let mut store = ha_operators::vault_op::load_machine_vault(&st.runtime.config.data_root);
    let removed = store.machines.remove(device_key.trim()).is_some();
    match ha_operators::vault_op::save_machine_vault(&st.runtime.config.data_root, &store) {
        Ok(()) => Json(json!({
            "ok": true,
            "removed": removed,
            "entries": ha_operators::vault_op::list_vault_entries_redacted(&store),
        }))
        .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}
