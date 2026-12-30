use crate::{KernelRuntime};
use ha_operators::acp_op::project_runtime_event_to_acp_notification;
use ha_operators::zterm_bridge_op::{
    build_zterm_exec_args, check_zterm_cli_auth_ready, constant_time_eq,
    delete_standalone_zterm_auth, detect_zterm_shell_kind, extract_delivery_targets_from_directory,
    is_zterm_cli_binary_available, load_standalone_zterm_auth, parse_peer_exec_response,
    parse_zterm_exec_json_output, project_standalone_machines_from_directory, relay_auth_login,
    relay_auth_me, relay_auth_refresh, relay_fetch_directory, relay_peer_exec_http,
    resolve_mobile_delivery_target_ids, resolve_zterm_cli_bin, save_standalone_zterm_auth,
    select_zterm_exec_route, truncate_utf8_capped, zterm_auth_login, zterm_auth_logout,
    zterm_auth_status, zterm_consume_message, zterm_deliver_file, zterm_directory,
    zterm_file_hub_config, zterm_file_hub_delete, zterm_file_hub_list, zterm_file_hub_pull,
    zterm_file_hub_put_file, zterm_get_delivery_status, zterm_health, zterm_heartbeat_app,
    zterm_is_loopback_base_url, zterm_list_deliveries, zterm_register_app, zterm_send_message,
    RelayPeerExecRequest, StandaloneZTermAuth, ZTermDeliverRequest, ZTermEnvelope,
    ZTermExecCliRequest, ZTermExecMode, ZTermHttpTunnelRequest, ZTermHttpTunnelResponse,
    ZTermInboundRecord, ZTermSendResult, ZTermShellKind, ZTermSseTunnelEvent,
    ZTermSseTunnelSubscribe, HUMANAGENT_APP_ID, ZTERM_DEFAULT_RELAY_URL, ZTERM_HTTP_REQ_TOPIC,
    ZTERM_HTTP_RESP_TOPIC, ZTERM_MAX_DELIVERY_BYTES, ZTERM_PEER_EXEC_MAX_OUTPUT_BYTES,
    ZTERM_SSE_EVENT_TOPIC, ZTERM_SSE_SUB_TOPIC,
};
use ha_types::{ConsoleAgentRole, KernelError};
use pipeline_runtime::operators::parse_gate;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// Extended local HTTP tunnel response with selected headers and optional base64 body
/// for binary/Range transfers over the ZTerm Relay WebSocket.
pub struct RelayHttpTunnelResponse {
    pub request_id: String,
    pub status: u16,
    pub content_type: String,
    pub headers: std::collections::BTreeMap<String, String>,
    pub body_utf8: Option<String>,
    pub body_base64: Option<String>,
    pub error: Option<String>,
}

fn is_binary_relay_content_type(content_type: &str) -> bool {
    let ct = content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    matches!(
        ct.as_str(),
        "application/octet-stream"
            | "application/wasm"
            | "application/vnd.android.package-archive"
            | "application/pdf"
    ) || ct.starts_with("image/")
        || ct.starts_with("video/")
        || ct.starts_with("audio/")
}

/// Inputs for one direct zterm remote execution request.
pub struct ZtermExecDirectInput<'a> {
    pub device: &'a str,
    pub raw_cmd: &'a str,
    pub session: Option<&'a str>,
    pub cwd: Option<&'a str>,
    pub ttl: Option<&'a str>,
    pub timeout_secs: Option<u64>,
    pub use_sudo: bool,
}

impl KernelRuntime {
    pub(crate) fn build_zterm_app_metadata(&self) -> Value {
        let reg = self.list_workspaces();
        let projects: Vec<Value> = reg
            .workspaces
            .iter()
            .filter(|w| w.machine_id.is_none())
            .flat_map(|w| {
                w.projects.iter().map(move |p| {
                    json!({
                        "projectId": p.id,
                        "name": p.name,
                        "workspaceName": w.name,
                        "cwd": p.cwd,
                        "explicitAgentKey": ha_types::agent_key_for_project(&p.id, ConsoleAgentRole::Explicit),
                    })
                })
            })
            .collect();
        let (lan_url, tailscale_url, _) = self.local_network_endpoints();
        json!({
            "projects": projects,
            "port": self.gateway_port(),
            "lanUrl": lan_url,
            "tailscaleUrl": tailscale_url,
            "udpPort": self.connection_routes.udp_punch.local_port(),
            "capabilityManifest": self.local_capability_manifest(),
        })
    }

    pub fn remote_machine_for_project(&self, project_id: &str) -> Option<(String, Option<String>)> {
        let workspaces = self.list_workspaces();
        for w in &workspaces.workspaces {
            if let Some(ref mid) = w.machine_id {
                if !mid.trim().is_empty() && w.projects.iter().any(|p| p.id == project_id) {
                    return Some((mid.clone(), w.machine_name.clone()));
                }
            }
        }
        None
    }

    pub(crate) fn load_scoped_zterm_runtime(&self) -> Option<ha_operators::zterm_bridge_op::ZTermDaemonRuntime> {
        ha_operators::zterm_bridge_op::load_zterm_daemon_runtime_for_data_root(
            &self.config.data_root,
        )
    }

    pub fn load_standalone_zterm_auth(&self) -> Option<StandaloneZTermAuth> {
        load_standalone_zterm_auth(&self.config.data_root)
    }

    pub(crate) fn resolve_cluster_secret(&self) -> Option<String> {
        if let Ok(env_secret) = std::env::var("HA_CLUSTER_SECRET") {
            let trimmed = env_secret.trim();
            if !trimmed.is_empty() && !trimmed.contains(['\r', '\n']) {
                return Some(trimmed.to_string());
            }
        }
        let secret_path = self.config.data_root.join("cluster-secret");
        std::fs::read_to_string(secret_path)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && !s.contains(['\r', '\n']))
    }

    /// Fail-closed authorization check for incoming `POST /api/zterm/peer-exec` requests.
    /// Accepts matching `Authorization: Bearer <token>` (cluster secret, standalone ZTerm
    /// `accessToken`, or local daemon `local_token`), matching `X-HA-Cluster-Secret`, or
    /// strictly unproxied loopback requests with no explicit invalid credential header.
    pub fn verify_peer_exec_auth(
        &self,
        bearer_token: Option<&str>,
        cluster_secret_header: Option<&str>,
        is_strict_loopback: bool,
    ) -> Result<&'static str, &'static str> {
        let cluster_secret = self.resolve_cluster_secret();
        let standalone = self.load_standalone_zterm_auth();
        let daemon_rt = self.load_scoped_zterm_runtime();

        if let Some(bearer) = bearer_token.map(str::trim).filter(|s| !s.is_empty()) {
            let bearer_bytes = bearer.as_bytes();
            if cluster_secret
                .as_deref()
                .is_some_and(|s| constant_time_eq(bearer_bytes, s.as_bytes()))
            {
                return Ok("cluster_secret");
            }
            if standalone
                .as_ref()
                .is_some_and(|a| constant_time_eq(bearer_bytes, a.access_token.as_bytes()))
            {
                return Ok("standalone_bearer");
            }
            if daemon_rt
                .as_ref()
                .is_some_and(|d| constant_time_eq(bearer_bytes, d.local_token.as_bytes()))
            {
                return Ok("daemon_local_token");
            }
            return Err("invalid_peer_exec_bearer_token");
        }

        if let Some(hdr_secret) = cluster_secret_header.map(str::trim).filter(|s| !s.is_empty()) {
            if cluster_secret
                .as_deref()
                .is_some_and(|s| constant_time_eq(hdr_secret.as_bytes(), s.as_bytes()))
            {
                return Ok("cluster_secret");
            }
            return Err("invalid_cluster_secret");
        }

        if is_strict_loopback {
            return Ok("loopback");
        }
        Err("missing_peer_exec_auth")
    }

    pub async fn zterm_status(&self) -> Value {
        let cli_auth_ready = check_zterm_cli_auth_ready(None);
        let zterm_bin = resolve_zterm_cli_bin().display().to_string();
        if let Some(rt) = self.load_scoped_zterm_runtime() {
            let health = zterm_health(&self.client, &rt).await;
            let auth = zterm_auth_status(&self.client, &rt).await.ok();
            let dir = zterm_directory(&self.client, &rt, Some(HUMANAGENT_APP_ID))
                .await
                .ok();
            match health {
                Ok(h) => {
                    let logged_in = auth
                        .as_ref()
                        .and_then(|a| a.get("loggedIn").and_then(|v| v.as_bool()))
                        .unwrap_or(false);
                    let username = auth
                        .as_ref()
                        .and_then(|a| a.get("user"))
                        .and_then(|u| u.get("username"))
                        .and_then(Value::as_str);
                    return json!({
                        "ok": true,
                        "authMode": "daemon",
                        "daemonAvailable": true,
                        "deviceId": rt.device_id,
                        "baseUrl": rt.base_url,
                        "health": h,
                        "auth": auth,
                        "username": username,
                        "user": auth.as_ref().and_then(|a| a.get("user")).cloned(),
                        "loggedIn": logged_in,
                        "cliAuthReady": cli_auth_ready,
                        "ztermBin": zterm_bin,
                        "directory": dir.as_ref().and_then(|d| d.get("directory")).cloned(),
                    });
                }
                Err(err) => {
                    if let Some(standalone) = self.load_standalone_zterm_auth() {
                        return self
                            .build_standalone_zterm_status(
                                standalone,
                                cli_auth_ready,
                                zterm_bin,
                                Some(err),
                            )
                            .await;
                    }
                    return json!({
                        "ok": true,
                        "authMode": "logged_out",
                        "daemonAvailable": false,
                        "deviceId": rt.device_id,
                        "baseUrl": rt.base_url,
                        "reason": err,
                        "loggedIn": false,
                        "cliAuthReady": cli_auth_ready,
                        "ztermBin": zterm_bin,
                    });
                }
            }
        }
        if let Some(standalone) = self.load_standalone_zterm_auth() {
            return self
                .build_standalone_zterm_status(standalone, cli_auth_ready, zterm_bin, None)
                .await;
        }
        json!({
            "ok": true,
            "authMode": "logged_out",
            "daemonAvailable": false,
            "reason": "missing_daemon_runtime_json",
            "loggedIn": false,
            "cliAuthReady": cli_auth_ready,
            "ztermBin": zterm_bin,
        })
    }

    async fn build_standalone_zterm_status(
        &self,
        mut auth: StandaloneZTermAuth,
        cli_auth_ready: bool,
        zterm_bin: String,
        daemon_reason: Option<String>,
    ) -> Value {
        let mut me_res = relay_auth_me(&self.client, &auth.relay_base_url, &auth.access_token).await;
        if let Err(ref err) = me_res {
            if err.contains("auth failed") {
                if let Ok(Some(new_token)) =
                    relay_auth_refresh(&self.client, &auth.relay_base_url, &auth.access_token).await
                {
                    auth.access_token = new_token;
                    auth.updated_at = Some(now_epoch_secs_string());
                    if let Err(save_err) = save_standalone_zterm_auth(&self.config.data_root, &auth) {
                        eprintln!("[ha-runtime][zterm] failed to persist refreshed token: {save_err}");
                    }
                    me_res = relay_auth_me(&self.client, &auth.relay_base_url, &auth.access_token).await;
                }
            }
        }
        let mut view = auth.redacted_view();
        let (logged_in, reason) = match me_res {
            Ok(me_val) => {
                if let Some(user_obj) = me_val.get("user") {
                    if let Some(obj) = view.as_object_mut() {
                        obj.insert("user".into(), user_obj.clone());
                    }
                }
                (true, daemon_reason)
            }
            Err(err) => (false, Some(err)),
        };
        json!({
            "ok": true,
            "authMode": "standalone_relay",
            "daemonAvailable": false,
            "deviceId": auth.device_id.clone().unwrap_or_else(|| self.local_node_id()),
            "relayBaseUrl": auth.relay_base_url,
            "username": auth.username,
            "user": view.get("user").cloned(),
            "auth": view,
            "loggedIn": logged_in,
            "reason": reason,
            "cliAuthReady": cli_auth_ready,
            "ztermBin": zterm_bin,
            "relayHostId": self.zterm_relay_host_id(),
            "relayConnected": self.is_zterm_relay_host_connected(),
        })
    }

    pub async fn zterm_list_machines(&self) -> Value {
        const ZTERM_MACHINES_TTL: std::time::Duration = std::time::Duration::from_secs(10);
        let mut cache_guard = self.zterm_machines_cache.lock().await;
        if let Some((at, ref val)) = *cache_guard {
            if at.elapsed() < ZTERM_MACHINES_TTL {
                return val.clone();
            }
        }
        let cli_auth_ready = check_zterm_cli_auth_ready(None);
        let zterm_bin = resolve_zterm_cli_bin().display().to_string();
        let Some(rt) = self.load_scoped_zterm_runtime() else {
            let payload = if let Some(mut standalone) = self.load_standalone_zterm_auth() {
                let mut dir_res =
                    relay_fetch_directory(&self.client, &standalone.relay_base_url, &standalone.access_token)
                        .await;
                if let Err(ref err) = dir_res {
                    if err.contains("auth failed") {
                        if let Ok(Some(new_token)) = relay_auth_refresh(
                            &self.client,
                            &standalone.relay_base_url,
                            &standalone.access_token,
                        )
                        .await
                        {
                            standalone.access_token = new_token;
                            standalone.updated_at = Some(now_epoch_secs_string());
                            if let Err(save_err) =
                                save_standalone_zterm_auth(&self.config.data_root, &standalone)
                            {
                                eprintln!("[ha-runtime][zterm] failed to persist refreshed token: {save_err}");
                            }
                            dir_res = relay_fetch_directory(
                                &self.client,
                                &standalone.relay_base_url,
                                &standalone.access_token,
                            )
                            .await;
                        }
                    }
                }
                let local_dev_id = standalone
                    .device_id
                    .clone()
                    .unwrap_or_else(|| self.local_node_id());
                match dir_res {
                    Ok(dir_json) => {
                        let machines = project_standalone_machines_from_directory(
                            &dir_json,
                            Some(&local_dev_id),
                        );
                        json!({
                            "ok": true,
                            "authMode": "standalone_relay",
                            "daemonAvailable": false,
                            "localDeviceId": local_dev_id,
                            "relayBaseUrl": standalone.relay_base_url,
                            "loggedIn": true,
                            "cliAuthReady": cli_auth_ready,
                            "ztermBin": zterm_bin,
                            "user": { "id": standalone.user_id, "username": standalone.username },
                            "machines": machines,
                        })
                    }
                    Err(err) => json!({
                        "ok": true,
                        "authMode": "standalone_relay",
                        "daemonAvailable": false,
                        "localDeviceId": local_dev_id,
                        "relayBaseUrl": standalone.relay_base_url,
                        "loggedIn": false,
                        "reason": err,
                        "cliAuthReady": cli_auth_ready,
                        "ztermBin": zterm_bin,
                        "user": { "id": standalone.user_id, "username": standalone.username },
                        "machines": [],
                    }),
                }
            } else {
                json!({
                    "ok": true,
                    "authMode": "logged_out",
                    "daemonAvailable": false,
                    "localDeviceId": null,
                    "loggedIn": false,
                    "cliAuthReady": cli_auth_ready,
                    "ztermBin": zterm_bin,
                    "machines": [],
                })
            };
            *cache_guard = Some((std::time::Instant::now(), payload.clone()));
            return payload;
        };
        let (auth_res, dir_res) = tokio::join!(
            zterm_auth_status(&self.client, &rt),
            zterm_directory(&self.client, &rt, None),
        );
        let auth = auth_res.ok();
        let dir_all = dir_res.ok();
        let machines = dir_all
            .as_ref()
            .map(|d| project_standalone_machines_from_directory(d, Some(&rt.device_id)))
            .unwrap_or_default();
        let payload = json!({
            "ok": true,
            "authMode": "daemon",
            "daemonAvailable": true,
            "localDeviceId": rt.device_id,
            "loggedIn": auth.as_ref().and_then(|a| a.get("loggedIn").and_then(|v| v.as_bool())).unwrap_or(false),
            "cliAuthReady": cli_auth_ready,
            "ztermBin": zterm_bin,
            "user": auth.as_ref().and_then(|a| a.get("user")).cloned(),
            "machines": machines,
        });
        *cache_guard = Some((std::time::Instant::now(), payload.clone()));
        payload
    }

    pub async fn resolve_zterm_shell_kind_for_device(&self, device: &str) -> ZTermShellKind {
        let needle = device.trim();
        if needle.is_empty() {
            return ZTermShellKind::Posix;
        }
        let listing = self.zterm_list_machines().await;
        if let Some(arr) = listing.get("machines").and_then(Value::as_array) {
            for m in arr {
                let id_match = m
                    .get("deviceId")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.eq_ignore_ascii_case(needle));
                let name_match = m
                    .get("deviceName")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.eq_ignore_ascii_case(needle));
                if id_match || name_match {
                    return if m.get("shellKind").and_then(Value::as_str) == Some("powershell") {
                        ZTermShellKind::PowerShell
                    } else {
                        ZTermShellKind::Posix
                    };
                }
            }
        }
        detect_zterm_shell_kind(Some(needle), None)
    }

    pub async fn zterm_login(
        &self,
        relay_base_url: Option<&str>,
        username: &str,
        password: &str,
    ) -> Result<Value, KernelError> {
        let Some(rt) = self.load_scoped_zterm_runtime() else {
            let relay_url = parse_gate::first_non_empty(&[relay_base_url])
                .unwrap_or(ZTERM_DEFAULT_RELAY_URL);
            let auth_res = relay_auth_login(&self.client, relay_url, username, password)
                .await
                .map_err(KernelError::Invalid)?;
            let user_id = auth_res
                .user
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let resolved_username = auth_res
                .user
                .get("username")
                .and_then(Value::as_str)
                .unwrap_or(username.trim())
                .trim()
                .to_string();
            if user_id.is_empty() {
                return Err(KernelError::Invalid(
                    "ZTerm Relay login response missing user.id".into(),
                ));
            }
            let persisted = StandaloneZTermAuth {
                relay_base_url: auth_res.relay_base_url.clone(),
                access_token: auth_res.access_token.clone(),
                user_id,
                username: resolved_username,
                device_id: Some(self.local_node_id()),
                device_name: None,
                ws: auth_res.ws.clone(),
                updated_at: Some(now_epoch_secs_string()),
            };
            save_standalone_zterm_auth(&self.config.data_root, &persisted)
                .map_err(KernelError::Invalid)?;
            *self.zterm_machines_cache.lock().await = None;
            self.broadcast_update(
                "zterm.auth_changed",
                json!({
                    "loggedIn": true,
                    "authMode": "standalone_relay",
                    "relayBaseUrl": auth_res.relay_base_url,
                    "cliAuthReady": false,
                }),
            );
            return Ok(json!({
                "ok": true,
                "authMode": "standalone_relay",
                "loggedIn": true,
                "relayBaseUrl": auth_res.relay_base_url,
                "user": auth_res.user,
                "ws": auth_res.ws,
                "directory": auth_res.directory,
                "cliAuthSynced": false,
            }));
        };
        let mut res = zterm_auth_login(&self.client, &rt, relay_base_url, username, password)
            .await
            .map_err(KernelError::Invalid)?;
        let mut cli_auth_synced = check_zterm_cli_auth_ready(None);
        let mut cli_auth_sync_note: Option<String> = None;
        if !cli_auth_synced {
            let bin = resolve_zterm_cli_bin();
            let sync_fut = tokio::process::Command::new(&bin)
                .args(["login", "--from-config"])
                .stdin(std::process::Stdio::null())
                .output();
            match tokio::time::timeout(std::time::Duration::from_secs(15), sync_fut).await {
                Ok(Ok(out)) if out.status.success() => {
                    cli_auth_synced = check_zterm_cli_auth_ready(None);
                }
                Ok(Ok(out)) => {
                    let err_txt = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    cli_auth_sync_note = Some(if err_txt.is_empty() {
                        format!("zterm login --from-config exited {:?}", out.status.code())
                    } else {
                        err_txt
                    });
                }
                Ok(Err(e)) => {
                    cli_auth_sync_note = Some(format!("zterm CLI not invoked ({e})"));
                }
                Err(_) => {
                    cli_auth_sync_note = Some("zterm login --from-config timed out after 15s".into());
                }
            }
        }
        if let Some(obj) = res.as_object_mut() {
            obj.insert("authMode".into(), json!("daemon"));
            obj.insert("cliAuthSynced".into(), json!(cli_auth_synced));
            if let Some(note) = cli_auth_sync_note {
                obj.insert("cliAuthSyncNote".into(), json!(note));
            }
        }
        *self.zterm_machines_cache.lock().await = None;
        self.broadcast_update(
            "zterm.auth_changed",
            json!({ "loggedIn": true, "authMode": "daemon", "cliAuthReady": cli_auth_synced }),
        );
        Ok(res)
    }

    pub async fn zterm_list_remote_sessions(&self, device: &str) -> Result<Value, String> {
        let dev = device.trim();
        if dev.is_empty() {
            return Err("zterm.sessions requires non-empty `device`".to_string());
        }
        let bin = resolve_zterm_cli_bin();
        let fut = tokio::process::Command::new(&bin)
            .args(["session", "list", "--device", dev, "--json"])
            .stdin(std::process::Stdio::null())
            .output();
        let output = tokio::time::timeout(std::time::Duration::from_secs(15), fut)
            .await
            .map_err(|_| format!("zterm session list timed out on `{dev}` after 15s"))?
            .map_err(|e| format!("failed to invoke zterm session list on `{dev}`: {e}"))?;
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if !output.status.success() {
            let detail = if !stderr.is_empty() { stderr } else { stdout };
            return Err(format!(
                "zterm session list failed on `{dev}` (exit {:?}): {detail}",
                output.status.code()
            ));
        }
        if stdout.is_empty() {
            return Ok(json!({ "ok": true, "deviceId": dev, "sessions": [] }));
        }
        serde_json::from_str::<Value>(&stdout).map_err(|e| {
            format!("failed to parse zterm session list JSON on `{dev}`: {e}; raw={stdout}")
        })
    }

    pub async fn zterm_exec_direct(
        self: &Arc<Self>,
        input: ZtermExecDirectInput<'_>,
    ) -> Result<Value, String> {
        let ZtermExecDirectInput {
            device,
            raw_cmd,
            session,
            cwd,
            ttl,
            timeout_secs,
            use_sudo,
        } = input;
        let dev = device.trim();
        let cmd = raw_cmd.trim();
        if dev.is_empty() || cmd.is_empty() {
            return Err("zterm.exec requires non-empty `device` and `command`".to_string());
        }
        if let Some(reason) = ha_operators::tool_ops::detect_dangerous_shell_command(cmd) {
            return Err(format!(
                "turbo safety guard blocked remote command: {reason}"
            ));
        }
        let daemon_available = self.load_scoped_zterm_runtime().is_some();
        let bin = resolve_zterm_cli_bin();
        let cli_available = is_zterm_cli_binary_available(&bin);
        let listing = self.zterm_list_machines().await;
        let matched_machine = listing
            .get("machines")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter().find(|m| {
                    m.get("deviceId")
                        .and_then(Value::as_str)
                        .is_some_and(|s| s.eq_ignore_ascii_case(dev))
                        || m.get("deviceName")
                            .and_then(Value::as_str)
                            .is_some_and(|s| s.eq_ignore_ascii_case(dev))
                })
            });
        let target_device_id = matched_machine
            .and_then(|m| m.get("deviceId").and_then(Value::as_str))
            .unwrap_or(dev)
            .to_string();
        let direct_url_from_arg =
            (dev.starts_with("http://") || dev.starts_with("https://")).then(|| dev.to_string());
        let peer_http_url = direct_url_from_arg.or_else(|| {
            matched_machine.and_then(|m| {
                m.get("tailscaleUrl")
                    .or_else(|| m.get("lanUrl"))
                    .or_else(|| m.get("endpointUrl"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            })
        });
        let cluster_candidates = self.collect_peer_route_candidates(&target_device_id, Some(&listing));
        let has_cluster_route = !cluster_candidates.is_empty();
        let (route_opt, route_reason) = select_zterm_exec_route(
            cfg!(target_os = "android"),
            daemon_available,
            cli_available,
            peer_http_url.is_some(),
            has_cluster_route,
        )?;
        let route_mode = route_opt.ok_or_else(|| {
            format!("no executable route for `{dev}` ({route_reason}); start/log in to ZTerm daemon or pass a direct LAN/Tailscale peer URL (e.g. http://<phone-ip>:10086 started with --host 0.0.0.0)")
        })?;
        let shell_kind = matched_machine
            .and_then(|m| m.get("shellKind").and_then(Value::as_str))
            .map(|s| {
                if s == "powershell" {
                    ZTermShellKind::PowerShell
                } else {
                    ZTermShellKind::Posix
                }
            })
            .unwrap_or_else(|| detect_zterm_shell_kind(Some(dev), None));
        if use_sudo && shell_kind == ZTermShellKind::PowerShell {
            return Err("Windows PowerShell 远端节点不支持 Unix sudo 提权".to_string());
        }
        let mut secrets: Vec<String> = Vec::new();
        let (effective_cmd, used_vault_sudo) = if use_sudo {
            let vault = ha_operators::vault_op::load_machine_vault(&self.config.data_root);
            if let Some(pw) = ha_operators::vault_op::resolve_vault_sudo_password(&vault, dev) {
                secrets.push(pw.to_string());
                (ha_operators::vault_op::wrap_command_with_vault_sudo(cmd, pw), true)
            } else {
                self.broadcast_update(
                    "vault.credential_required",
                    json!({
                        "deviceKey": dev,
                        "machineName": dev,
                        "username": "sudo",
                        "credentialKind": "sudo",
                        "reason": format!("执行远端提权命令：{}", cmd.chars().take(120).collect::<String>()),
                    }),
                );
                return Err(format!(
                    "no sudo password found in local machine vault for `{dev}`; UI password vault dialog has been triggered for user input"
                ));
            }
        } else {
            (cmd.to_string(), false)
        };
        let timeout_s = timeout_secs.unwrap_or(60).clamp(1, 3_600);
        let timeout_ms = timeout_s.saturating_mul(1_000);
        let t0 = std::time::Instant::now();

        match route_mode {
            ZTermExecMode::LocalDaemonCli => {
                let cli_args = build_zterm_exec_args(&ZTermExecCliRequest {
                    device: dev,
                    command: &effective_cmd,
                    shell_kind,
                    session,
                    cwd,
                    ttl,
                    timeout_ms,
                    json_output: true,
                })?;
                let mut child_cmd = tokio::process::Command::new(&bin);
                child_cmd
                    .args(&cli_args)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped())
                    .kill_on_drop(true);
                let output = tokio::time::timeout(
                    std::time::Duration::from_millis(timeout_ms.saturating_add(5_000)),
                    child_cmd.output(),
                )
                .await
                .map_err(|_| format!("zterm exec on `{dev}` timed out after {}s", timeout_ms / 1_000))?
                .map_err(|e| format!("failed to invoke zterm exec on `{dev}`: {e}"))?;
                let raw_stdout = String::from_utf8_lossy(&output.stdout).into_owned();
                let raw_stderr = String::from_utf8_lossy(&output.stderr).into_owned();
                let parsed = parse_zterm_exec_json_output(&raw_stdout, &raw_stderr, output.status.code());
                let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
                let stdout = ha_operators::vault_op::redact_secrets_from_output(&parsed.stdout, &secret_refs);
                let stderr = ha_operators::vault_op::redact_secrets_from_output(&parsed.stderr, &secret_refs);
                let message = parsed
                    .message
                    .as_deref()
                    .map(|m| ha_operators::vault_op::redact_secrets_from_output(m, &secret_refs));
                Ok(json!({
                    "ok": parsed.ok,
                    "device": parsed.device.as_deref().unwrap_or(dev),
                    "deviceId": parsed.device_id.as_deref().unwrap_or(dev),
                    "session": parsed.session.as_deref().or(session),
                    "cwd": parsed.cwd.as_deref().or(cwd),
                    "shellKind": shell_kind.as_str(),
                    "usedVaultSudo": used_vault_sudo,
                    "exitCode": parsed.exit_code,
                    "timedOut": parsed.timed_out,
                    "durationMs": t0.elapsed().as_millis() as u64,
                    "stdout": stdout,
                    "stderr": stderr,
                    "message": message,
                    "routeUsed": ZTermExecMode::LocalDaemonCli.as_str(),
                }))
            }
            ZTermExecMode::DirectPeerHttp => {
                let peer_url = peer_http_url
                    .as_deref()
                    .ok_or_else(|| format!("missing direct peer HTTP endpoint for `{dev}`"))?;
                let standalone_token = self
                    .load_standalone_zterm_auth()
                    .map(|a| a.access_token);
                let cluster_secret = self.resolve_cluster_secret();
                let local_node_id = self.local_node_id();
                let mut res = relay_peer_exec_http(
                    &self.client,
                    &RelayPeerExecRequest {
                        peer_base_url: peer_url,
                        command: &effective_cmd,
                        cwd,
                        timeout_secs: timeout_s.min(300),
                        bearer_token: standalone_token.as_deref(),
                        cluster_secret: cluster_secret.as_deref(),
                        source_node_id: Some(&local_node_id),
                    },
                )
                .await?;
                let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
                if let Some(obj) = res.as_object_mut() {
                    let stdout_raw = obj.get("stdout").and_then(Value::as_str).unwrap_or("").to_string();
                    let stderr_raw = obj.get("stderr").and_then(Value::as_str).unwrap_or("").to_string();
                    obj.insert("device".into(), json!(dev));
                    obj.insert("deviceId".into(), json!(target_device_id));
                    obj.insert("usedVaultSudo".into(), json!(used_vault_sudo));
                    obj.insert("durationMs".into(), json!(t0.elapsed().as_millis() as u64));
                    obj.insert(
                        "stdout".into(),
                        json!(ha_operators::vault_op::redact_secrets_from_output(&stdout_raw, &secret_refs)),
                    );
                    obj.insert(
                        "stderr".into(),
                        json!(ha_operators::vault_op::redact_secrets_from_output(&stderr_raw, &secret_refs)),
                    );
                }
                Ok(res)
            }
            ZTermExecMode::MultiPathCluster => {
                let mut headers = std::collections::BTreeMap::new();
                headers.insert("content-type".to_string(), "application/json".to_string());
                headers.insert("x-ha-node-id".to_string(), self.local_node_id());
                if let Some(auth) = self.load_standalone_zterm_auth() {
                    headers.insert(
                        "authorization".to_string(),
                        format!("Bearer {}", auth.access_token),
                    );
                }
                if let Some(secret) = self.resolve_cluster_secret() {
                    headers.insert("x-ha-cluster-secret".to_string(), secret);
                }
                let mut payload = json!({
                    "command": effective_cmd,
                    "timeoutSecs": timeout_s.min(300),
                });
                if let Some(c) = parse_gate::first_non_empty(&[cwd]) {
                    payload["cwd"] = Value::String(c.to_string());
                }
                let body_bytes = serde_json::to_vec(&payload)
                    .map_err(|e| format!("failed to encode peer-exec payload: {e}"))?;
                let routed = self
                    .execute_routed_node_http(
                        &target_device_id,
                        ("POST", "/api/zterm/peer-exec", None),
                        &headers,
                        &body_bytes,
                        0,
                    )
                    .await?;
                let body_str = String::from_utf8_lossy(&routed.body);
                let route_label = format!(
                    "{}:{}",
                    ZTermExecMode::MultiPathCluster.as_str(),
                    routed.transport.as_wire_header()
                );
                let mut res = parse_peer_exec_response(
                    routed.status,
                    &body_str,
                    &target_device_id,
                    &route_label,
                )?;
                let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
                if let Some(obj) = res.as_object_mut() {
                    let stdout_raw = obj.get("stdout").and_then(Value::as_str).unwrap_or("").to_string();
                    let stderr_raw = obj.get("stderr").and_then(Value::as_str).unwrap_or("").to_string();
                    obj.insert("device".into(), json!(dev));
                    obj.insert("usedVaultSudo".into(), json!(used_vault_sudo));
                    obj.insert("durationMs".into(), json!(t0.elapsed().as_millis() as u64));
                    obj.insert(
                        "stdout".into(),
                        json!(ha_operators::vault_op::redact_secrets_from_output(&stdout_raw, &secret_refs)),
                    );
                    obj.insert(
                        "stderr".into(),
                        json!(ha_operators::vault_op::redact_secrets_from_output(&stderr_raw, &secret_refs)),
                    );
                }
                Ok(res)
            }
        }
    }

    /// Executes an inbound peer-authenticated `POST /api/zterm/peer-exec` command using
    /// `crate::platform::spawn_shell` (`/system/bin/sh` or `HA_PROOT_SHELL` on Android),
    /// with bounded timeout, UTF-8-safe output cap, and secret redaction.
    pub async fn zterm_handle_peer_exec(
        &self,
        raw_cmd: &str,
        cwd: Option<&str>,
        timeout_secs: Option<u64>,
    ) -> Result<Value, String> {
        let cmd = raw_cmd.trim();
        if cmd.is_empty() {
            return Err("peer-exec requires non-empty `command`".to_string());
        }
        if let Some(reason) = ha_operators::tool_ops::detect_dangerous_shell_command(cmd) {
            return Err(format!("safety guard blocked peer command: {reason}"));
        }
        let bounded_timeout = timeout_secs.unwrap_or(60).clamp(1, 300);
        let (shell_name, _) = crate::platform::default_shell();
        let mut req = crate::platform::ShellRequest::new(cmd);
        req.kill_on_drop = true;
        let resolved_cwd = parse_gate::first_non_empty(&[cwd]).map(std::path::PathBuf::from);
        if let Some(ref c) = resolved_cwd {
            if !c.is_dir() {
                return Err(format!("peer-exec cwd does not exist: {}", c.display()));
            }
            req.cwd = Some(c.clone());
        }

        let t0 = std::time::Instant::now();
        let mut child = crate::platform::spawn_shell(&req)
            .map_err(|e| format!("failed to spawn shell `{shell_name}`: {e}"))?;
        let pid = child.id();
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();

        let cap = ZTERM_PEER_EXEC_MAX_OUTPUT_BYTES.saturating_add(1) as u64;
        let stdout_task = tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            let mut buf = Vec::new();
            if let Some(pipe) = stdout_pipe {
                if let Err(err) = pipe.take(cap).read_to_end(&mut buf).await {
                    eprintln!("[ha-runtime][peer-exec] stdout read error: {err}");
                }
            }
            buf
        });
        let stderr_task = tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            let mut buf = Vec::new();
            if let Some(pipe) = stderr_pipe {
                if let Err(err) = pipe.take(cap).read_to_end(&mut buf).await {
                    eprintln!("[ha-runtime][peer-exec] stderr read error: {err}");
                }
            }
            buf
        });

        let wait_res = tokio::time::timeout(
            std::time::Duration::from_secs(bounded_timeout),
            child.wait(),
        )
        .await;

        let (timed_out, exit_code) = match wait_res {
            Ok(Ok(status)) => (false, status.code()),
            Ok(Err(e)) => return Err(format!("peer-exec wait failed: {e}")),
            Err(_) => {
                if let Some(p) = pid {
                    if let Err(err) = crate::platform::kill_process_tree(p) {
                        eprintln!("[ha-runtime][peer-exec] kill_process_tree({p}) failed: {err}");
                    }
                }
                if let Err(err) = child.start_kill() {
                    eprintln!("[ha-runtime][peer-exec] start_kill failed: {err}");
                }
                (true, Some(124))
            }
        };

        let stdout_bytes = tokio::time::timeout(std::time::Duration::from_secs(2), stdout_task)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        let stderr_bytes = tokio::time::timeout(std::time::Duration::from_secs(2), stderr_task)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();

        let stdout_raw = String::from_utf8_lossy(&stdout_bytes);
        let stderr_raw = String::from_utf8_lossy(&stderr_bytes);
        let (stdout_capped, out_trunc) = truncate_utf8_capped(&stdout_raw, ZTERM_PEER_EXEC_MAX_OUTPUT_BYTES);
        let (stderr_capped, err_trunc) = truncate_utf8_capped(&stderr_raw, ZTERM_PEER_EXEC_MAX_OUTPUT_BYTES);

        let mut secrets: Vec<String> = Vec::new();
        if let Some(auth) = self.load_standalone_zterm_auth() {
            secrets.push(auth.access_token);
        }
        if let Some(rt) = self.load_scoped_zterm_runtime() {
            secrets.push(rt.local_token);
        }
        if let Some(cs) = self.resolve_cluster_secret() {
            secrets.push(cs);
        }
        let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
        let stdout = ha_operators::vault_op::redact_secrets_from_output(&stdout_capped, &secret_refs);
        let stderr = ha_operators::vault_op::redact_secrets_from_output(&stderr_capped, &secret_refs);
        let local_id = self.local_node_id();

        Ok(json!({
            "ok": !timed_out && exit_code == Some(0),
            "device": local_id,
            "deviceId": local_id,
            "cwd": resolved_cwd.as_ref().map(|p| p.display().to_string()),
            "shell": shell_name,
            "shellKind": "posix",
            "exitCode": exit_code,
            "timedOut": timed_out,
            "truncated": out_trunc || err_trunc,
            "durationMs": t0.elapsed().as_millis() as u64,
            "stdout": stdout,
            "stderr": stderr,
            "routeUsed": "peer_exec_local",
        }))
    }

    pub async fn zterm_logout(&self) -> Result<Value, KernelError> {
        let Some(rt) = self.load_scoped_zterm_runtime() else {
            let removed = delete_standalone_zterm_auth(&self.config.data_root)
                .map_err(KernelError::Invalid)?;
            *self.zterm_machines_cache.lock().await = None;
            self.broadcast_update(
                "zterm.auth_changed",
                json!({ "loggedIn": false, "authMode": "logged_out" }),
            );
            return Ok(json!({
                "ok": true,
                "authMode": "logged_out",
                "loggedIn": false,
                "removed": removed,
            }));
        };
        let mut res = zterm_auth_logout(&self.client, &rt)
            .await
            .map_err(KernelError::Invalid)?;
        if let Some(obj) = res.as_object_mut() {
            obj.insert("authMode".into(), json!("logged_out"));
        }
        *self.zterm_machines_cache.lock().await = None;
        self.broadcast_update("zterm.auth_changed", json!({ "loggedIn": false, "authMode": "logged_out" }));
        Ok(res)
    }

    pub async fn send_remote_envelope(
        &self,
        target_device_id: &str,
        topic: &str,
        body: Value,
        delivery_mode: &str,
    ) -> Result<ZTermSendResult, KernelError> {
        let rt = self
            .load_scoped_zterm_runtime()
            .ok_or_else(|| KernelError::Invalid("本机未检测到运行中的 zterm-daemon，无法发送跨机器消息".into()))?;
        let env = ZTermEnvelope {
            message_id: format!("ha-msg-{}", Uuid::new_v4().simple()),
            source_app_id: HUMANAGENT_APP_ID.into(),
            target_app_id: HUMANAGENT_APP_ID.into(),
            topic: topic.to_string(),
            content_type: "application/json".into(),
            body,
            correlation_id: None,
            delivery_mode: delivery_mode.to_string(),
            ttl_ms: Some(86_400_000),
        };
        zterm_send_message(&self.client, &rt, target_device_id, &env)
            .await
            .map_err(KernelError::Invalid)
    }

    pub(crate) fn spawn_zterm_bridge_loop(self: &Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let rt_arc = Arc::clone(self);
        let instance_id = format!("ha-{}", std::process::id());
        // 1. Registration + 25s heartbeat loop
        let hb_rt = Arc::clone(&rt_arc);
        let hb_inst = instance_id.clone();
        tokio::spawn(async move {
            let mut registered = false;
            loop {
                if let Some(zt) = hb_rt.load_scoped_zterm_runtime() {
                    let busy = hb_rt.has_active_tasks();
                    let status = if busy { "busy" } else { "online" };
                    let meta = hb_rt.build_zterm_app_metadata();
                    if !registered {
                        if zterm_register_app(&hb_rt.client, &zt, &hb_inst, "0.1.0", status, meta)
                            .await
                            .is_ok()
                        {
                            registered = true;
                        }
                    } else {
                        match zterm_heartbeat_app(&hb_rt.client, &zt, &hb_inst, status, meta).await {
                            Ok(200) => {}
                            _ => registered = false,
                        }
                    }
                } else {
                    registered = false;
                    let idle_secs = if hb_rt.power_mode_config().enabled {
                        120
                    } else {
                        25
                    };
                    tokio::time::sleep(std::time::Duration::from_secs(idle_secs)).await;
                    continue;
                }
                tokio::time::sleep(std::time::Duration::from_secs(25)).await;
            }
        });

        // 2. Inbound SSE stream subscriber for `appId=humanagent`
        tokio::spawn(async move {
            let mut backoff_secs = 2u64;
            loop {
                let Some(zt) = rt_arc.load_scoped_zterm_runtime() else {
                    let idle_secs = if rt_arc.power_mode_config().enabled {
                        120
                    } else {
                        10
                    };
                    tokio::time::sleep(std::time::Duration::from_secs(idle_secs)).await;
                    continue;
                };
                let stream_url = format!("{}/v1/messages/stream?appId={}", zt.base_url, HUMANAGENT_APP_ID);
                let resp = rt_arc
                    .client
                    .get(&stream_url)
                    .bearer_auth(&zt.local_token)
                    .send()
                    .await;
                let Ok(mut resp) = resp else {
                    tokio::time::sleep(std::time::Duration::from_secs(backoff_secs)).await;
                    backoff_secs = (backoff_secs * 2).min(15);
                    continue;
                };
                if !resp.status().is_success() {
                    tokio::time::sleep(std::time::Duration::from_secs(backoff_secs)).await;
                    backoff_secs = (backoff_secs * 2).min(15);
                    continue;
                }
                backoff_secs = 2;
                let mut buf = String::new();
                while let Ok(Some(bytes)) = resp.chunk().await {
                    buf.push_str(&String::from_utf8_lossy(&bytes));
                    while let Some(pos) = buf.find("\n\n") {
                        let block = buf[..pos].to_string();
                        buf.drain(..pos + 2);
                        let mut event_name = String::new();
                        let mut data_lines = Vec::new();
                        for line in block.lines() {
                            if let Some(ev) = line.strip_prefix("event:") {
                                event_name = ev.trim().to_string();
                            } else if let Some(d) = line.strip_prefix("data:") {
                                data_lines.push(d.trim().to_string());
                            }
                        }
                        if event_name == "message" && !data_lines.is_empty() {
                            let joined = data_lines.join("\n");
                            if let Ok(rec) = serde_json::from_str::<ZTermInboundRecord>(&joined) {
                                rt_arc.handle_zterm_inbound_record(&zt, rec).await;
                            }
                        } else if matches!(
                            event_name.as_str(),
                            "file_hub_item" | "file_hub_item_removed"
                        ) && !data_lines.is_empty()
                        {
                            let joined = data_lines.join("\n");
                            let payload = serde_json::from_str::<Value>(&joined)
                                .unwrap_or_else(|_| json!({ "raw": joined }));
                            rt_arc.broadcast_update(
                                "zterm.file_hub_updated",
                                json!({
                                    "event": event_name,
                                    "item": payload,
                                }),
                            );
                        }
                    }
                }
                tokio::time::sleep(std::time::Duration::from_secs(backoff_secs)).await;
            }
        });
    }

    pub(crate) fn dispatch_zterm_topic_message(
        self: &Arc<Self>,
        topic: &str,
        sender_dev: &str,
        body: &Value,
    ) -> Result<bool, KernelError> {
        let Some(row) = ha_operators::zterm_bridge_op::lookup_zterm_topic_route(topic) else {
            return Ok(false);
        };
        if row.guard.is_empty() {
            return Err(KernelError::Invalid(format!(
                "zterm topic `{topic}` missing guard"
            )));
        }
        match row.action {
            ha_operators::zterm_bridge_op::ZTermTopicAction::ClusterEnvelope => {
                zterm_on_cluster_envelope(self, sender_dev, body);
            }
            ha_operators::zterm_bridge_op::ZTermTopicAction::TicketDispatch => {
                zterm_on_ticket_dispatch(self, sender_dev, body)?;
            }
            ha_operators::zterm_bridge_op::ZTermTopicAction::TicketReport => {
                zterm_on_ticket_report(self, sender_dev, body)?;
            }
            ha_operators::zterm_bridge_op::ZTermTopicAction::QqbotSend => {
                zterm_on_qqbot_send(self, sender_dev, body);
            }
            ha_operators::zterm_bridge_op::ZTermTopicAction::QqbotInbound => {
                zterm_on_qqbot_inbound(self, sender_dev, body);
            }
            ha_operators::zterm_bridge_op::ZTermTopicAction::ProviderError => {
                zterm_on_provider_error(self, sender_dev, body);
            }
            ha_operators::zterm_bridge_op::ZTermTopicAction::WorkspaceSync => {
                zterm_on_workspace_sync(self, sender_dev, body);
            }
            ha_operators::zterm_bridge_op::ZTermTopicAction::TicketCreate => {
                zterm_on_ticket_create(self, sender_dev, body)?;
            }
            ha_operators::zterm_bridge_op::ZTermTopicAction::TicketResolved => {
                zterm_on_ticket_resolved(self, sender_dev, body)?;
            }
            ha_operators::zterm_bridge_op::ZTermTopicAction::TicketRejected => {
                zterm_on_ticket_rejected(self, sender_dev, body)?;
            }
            ha_operators::zterm_bridge_op::ZTermTopicAction::CommSend => {
                zterm_on_comm_send(self, sender_dev, body);
            }
            ha_operators::zterm_bridge_op::ZTermTopicAction::HttpTunnelReq => {
                zterm_on_http_tunnel_req(self, sender_dev, body);
            }
            ha_operators::zterm_bridge_op::ZTermTopicAction::HttpTunnelResp => {
                zterm_on_http_tunnel_resp(self, sender_dev, body);
            }
            ha_operators::zterm_bridge_op::ZTermTopicAction::SseSubscribe => {
                zterm_on_sse_subscribe(self, sender_dev, body);
            }
            ha_operators::zterm_bridge_op::ZTermTopicAction::SseEvent => {
                zterm_on_sse_event(self, sender_dev, body);
            }
            ha_operators::zterm_bridge_op::ZTermTopicAction::UdpPunchOffer => {
                if let Err(reason) = ha_config::authorize_route_permission(
                    "cluster_peer",
                    "zterm_envelope",
                    "ZTERM_UDP_OFFER_TOPIC",
                ) {
                    return Err(KernelError::Invalid(reason.to_string()));
                }
                if let Ok(offer) = serde_json::from_value::<ha_operators::fsm::UdpPunchOffer>(body.clone()) {
                    self.connection_routes
                        .udp_punch
                        .clone()
                        .handle_zterm_offer(self, sender_dev, offer);
                }
            }
            ha_operators::zterm_bridge_op::ZTermTopicAction::UdpPunchAnswer => {
                if let Err(reason) = ha_config::authorize_route_permission(
                    "cluster_peer",
                    "zterm_envelope",
                    "ZTERM_UDP_ANSWER_TOPIC",
                ) {
                    return Err(KernelError::Invalid(reason.to_string()));
                }
                if let Ok(answer) = serde_json::from_value::<ha_operators::fsm::UdpPunchAnswer>(body.clone()) {
                    self.connection_routes
                        .udp_punch
                        .clone()
                        .handle_zterm_answer(answer);
                }
            }
        }
        Ok(true)
    }

    async fn handle_zterm_inbound_record(
        self: &Arc<Self>,
        zt: &ha_operators::zterm_bridge_op::ZTermDaemonRuntime,
        rec: ZTermInboundRecord,
    ) {
        if let Err(error) = self.dispatch_zterm_topic_message(
            rec.envelope.topic.as_str(),
            &rec.sender_device_id,
            &rec.envelope.body,
        ) {
            eprintln!("[ha-runtime][zterm] message {} not consumed: {error}", rec.message_id);
            return;
        }
        if let Err(error) = zterm_consume_message(&self.client, zt, &rec.message_id).await {
            eprintln!("[ha-runtime][zterm] consume {} failed: {error}", rec.message_id);
        }
    }

    /// Extended local HTTP tunnel response carrying selected headers and optional base64 body
    /// for binary or HTTP `Range` responses over the ZTerm Relay WebSocket.
    pub async fn execute_local_http_tunnel_request_ext(
        &self,
        req: &ZTermHttpTunnelRequest,
    ) -> RelayHttpTunnelResponse {
        // Entry-level matrix consumption (audit R5): a tunneled request is a cluster-envelope
        // route, and the `Actor × Channel × Target` law must be evaluated here rather than being
        // assumed by the caller. Denial fails closed with 403 and never reaches the local gateway.
        if let Err(reason) =
            ha_config::authorize_route_permission("cluster_peer", "zterm_envelope", "ZTERM_HTTP_REQ_TOPIC")
        {
            return RelayHttpTunnelResponse {
                request_id: req.request_id.clone(),
                status: 403,
                content_type: "application/json; charset=utf-8".into(),
                headers: std::collections::BTreeMap::new(),
                body_utf8: Some(json!({ "ok": false, "error": reason }).to_string()),
                body_base64: None,
                error: Some("route_permission_denied".into()),
            };
        }
        let clean_path = req.path.trim_start_matches('/');
        let query = req
            .query
            .as_deref()
            .filter(|q| !q.is_empty())
            .map(|q| format!("?{q}"))
            .unwrap_or_default();
        let url = format!("http://127.0.0.1:{}/{clean_path}{query}", self.gateway_port());
        let method = match reqwest::Method::from_bytes(req.method.as_bytes()) {
            Ok(m) => m,
            Err(_) => {
                return RelayHttpTunnelResponse {
                    request_id: req.request_id.clone(),
                    status: 405,
                    content_type: "application/json; charset=utf-8".into(),
                    headers: std::collections::BTreeMap::new(),
                    body_utf8: Some(json!({ "ok": false, "error": "unsupported method" }).to_string()),
                    body_base64: None,
                    error: Some("unsupported_method".into()),
                };
            }
        };
        let mut builder = self
            .client
            .request(method, &url)
            .timeout(std::time::Duration::from_secs(25))
            .header("x-ha-proxy-hop", "1");
        let mut has_range_header = false;
        for (k, v) in &req.headers {
            let lower = k.to_ascii_lowercase();
            if lower == "range" {
                has_range_header = true;
            }
            if matches!(
                lower.as_str(),
                "content-type"
                    | "accept"
                    | "authorization"
                    | "x-ha-node-id"
                    | "x-ha-principal"
                    | "range"
                    | "if-none-match"
            ) {
                builder = builder.header(k.as_str(), v.as_str());
            }
        }
        if let Some(ref body) = req.body_utf8 {
            if !body.is_empty() {
                builder = builder.body(body.clone());
            }
        }
        match builder.send().await {
            Ok(resp) => {
                let status = resp.status().as_u16();
                let content_type = resp
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("application/json; charset=utf-8")
                    .to_string();
                let mut resp_headers = std::collections::BTreeMap::new();
                for hdr_name in ["content-range", "accept-ranges", "content-length", "etag"] {
                    if let Some(val) = resp.headers().get(hdr_name).and_then(|v| v.to_str().ok()) {
                        resp_headers.insert(hdr_name.to_string(), val.to_string());
                    }
                }
                let use_base64 = has_range_header || is_binary_relay_content_type(&content_type);
                if use_base64 {
                    match resp.bytes().await {
                        Ok(bytes) => RelayHttpTunnelResponse {
                            request_id: req.request_id.clone(),
                            status,
                            content_type,
                            headers: resp_headers,
                            body_utf8: None,
                            body_base64: Some(ha_types::base64_encode(&bytes)),
                            error: None,
                        },
                        Err(e) => RelayHttpTunnelResponse {
                            request_id: req.request_id.clone(),
                            status: 502,
                            content_type: "application/json; charset=utf-8".into(),
                            headers: std::collections::BTreeMap::new(),
                            body_utf8: Some(json!({ "ok": false, "error": e.to_string() }).to_string()),
                            body_base64: None,
                            error: Some(e.to_string()),
                        },
                    }
                } else {
                    match resp.text().await {
                        Ok(text) => RelayHttpTunnelResponse {
                            request_id: req.request_id.clone(),
                            status,
                            content_type,
                            headers: resp_headers,
                            body_utf8: Some(text),
                            body_base64: None,
                            error: None,
                        },
                        Err(e) => RelayHttpTunnelResponse {
                            request_id: req.request_id.clone(),
                            status: 502,
                            content_type: "application/json; charset=utf-8".into(),
                            headers: std::collections::BTreeMap::new(),
                            body_utf8: Some(json!({ "ok": false, "error": e.to_string() }).to_string()),
                            body_base64: None,
                            error: Some(e.to_string()),
                        },
                    }
                }
            }
            Err(e) => RelayHttpTunnelResponse {
                request_id: req.request_id.clone(),
                status: 502,
                content_type: "application/json; charset=utf-8".into(),
                headers: std::collections::BTreeMap::new(),
                body_utf8: Some(json!({ "ok": false, "error": e.to_string() }).to_string()),
                body_base64: None,
                error: Some(e.to_string()),
            },
        }
    }

    /// Executes an inbound ZTerm-tunneled HTTP request against this Daemon's own local HTTP server.
    pub async fn execute_local_http_tunnel_request(
        &self,
        req: &ZTermHttpTunnelRequest,
    ) -> ZTermHttpTunnelResponse {
        let ext = self.execute_local_http_tunnel_request_ext(req).await;
        ZTermHttpTunnelResponse {
            request_id: ext.request_id,
            status: ext.status,
            content_type: ext.content_type,
            body_utf8: ext.body_utf8.or(ext.body_base64),
            error: ext.error,
        }
    }

    /// Sends an HTTP request to a remote peer Daemon transparently through the ZTerm envelope tunnel.
    pub async fn proxy_http_via_zterm(
        &self,
        target_device_id: &str,
        req: ZTermHttpTunnelRequest,
    ) -> Result<ZTermHttpTunnelResponse, String> {
        let req_id = req.request_id.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        {
            self.pending_http_tunnels
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(req_id.clone(), tx);
        }
        let payload = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
        if let Err(err) = self
            .send_remote_envelope(target_device_id, ZTERM_HTTP_REQ_TOPIC, payload, "best_effort")
            .await
        {
            self.pending_http_tunnels
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&req_id);
            return Err(format!("zterm tunnel send failed: {err}"));
        }
        match tokio::time::timeout(std::time::Duration::from_secs(30), rx).await {
            Ok(Ok(resp)) => Ok(resp),
            Ok(Err(_)) => Err("zterm tunnel response channel closed".into()),
            Err(_) => {
                self.pending_http_tunnels
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                Err("zterm tunnel request timed out (30s)".into())
            }
        }
    }

    fn handle_zterm_sse_subscribe(self: &Arc<Self>, requester_device_id: &str, sub: ZTermSseTunnelSubscribe) {
        let stream_id = sub.stream_id.clone();
        {
            let mut relays = self
                .active_sse_relays
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(old) = relays.remove(&stream_id) {
                old.abort();
            }
            if !sub.active {
                return;
            }
        }
        let rt_clone = Arc::clone(self);
        let target_dev = requester_device_id.to_string();
        let is_acp = sub.path.contains("acp/events");
        let session_filter = sub.session_id.clone();
        let sid_key = stream_id.clone();
        let handle = tokio::spawn(async move {
            let mut rx = rt_clone.subscribe_events();
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(1800);
            let mut consecutive_errs = 0u8;
            loop {
                let recv = tokio::time::timeout_at(deadline, rx.recv()).await;
                let Ok(Ok(frame)) = recv else {
                    break;
                };
                let (event_name, data_str) = if is_acp {
                    let ev_val: Value = match serde_json::from_slice(&frame.json_bytes) {
                        Ok(v) => v,
                        Err(_) => continue,
                    };
                    let Some(notif) = project_runtime_event_to_acp_notification(&ev_val, session_filter.as_deref()) else {
                        continue;
                    };
                    ("acp".to_string(), notif.to_string())
                } else {
                    ("update".to_string(), String::from_utf8_lossy(&frame.json_bytes).into_owned())
                };
                let msg = ZTermSseTunnelEvent {
                    stream_id: stream_id.clone(),
                    event: event_name,
                    data: data_str,
                };
                let payload = serde_json::to_value(&msg).unwrap_or_else(|_| json!({}));
                if rt_clone
                    .send_remote_envelope(&target_dev, ZTERM_SSE_EVENT_TOPIC, payload, "best_effort")
                    .await
                    .is_ok()
                {
                    consecutive_errs = 0;
                } else {
                    consecutive_errs = consecutive_errs.saturating_add(1);
                    if consecutive_errs >= 3 {
                        break;
                    }
                }
            }
            rt_clone
                .active_sse_relays
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&stream_id);
        });
        self.active_sse_relays
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(sid_key, handle);
    }

    pub fn subscribe_zterm_sse_tunnel(&self) -> tokio::sync::broadcast::Receiver<ZTermSseTunnelEvent> {
        self.sse_tunnel_tx.subscribe()
    }

    pub async fn start_zterm_sse_tunnel(
        &self,
        target_device_id: &str,
        stream_id: &str,
        path: &str,
        session_id: Option<String>,
    ) -> Result<(), String> {
        let sub = ZTermSseTunnelSubscribe {
            stream_id: stream_id.to_string(),
            path: path.to_string(),
            session_id,
            active: true,
        };
        let payload = serde_json::to_value(&sub).unwrap_or_else(|_| json!({}));
        self.send_remote_envelope(target_device_id, ZTERM_SSE_SUB_TOPIC, payload, "best_effort")
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    pub async fn stop_zterm_sse_tunnel(
        &self,
        target_device_id: &str,
        stream_id: &str,
    ) -> Result<(), String> {
        let sub = ZTermSseTunnelSubscribe {
            stream_id: stream_id.to_string(),
            path: String::new(),
            session_id: None,
            active: false,
        };
        let payload = serde_json::to_value(&sub).unwrap_or_else(|_| json!({}));
        self.send_remote_envelope(target_device_id, ZTERM_SSE_SUB_TOPIC, payload, "best_effort")
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    pub async fn zterm_delivery_targets(&self) -> Value {
        let Some(rt) = self.load_scoped_zterm_runtime() else {
            return json!({
                "ok": true,
                "daemonAvailable": false,
                "fileHubConfigured": false,
                "targets": [],
                "mobileTargets": [],
            });
        };
        let (health_res, dir_res) = tokio::join!(
            zterm_health(&self.client, &rt),
            zterm_directory(&self.client, &rt, None),
        );
        let health = health_res.ok();
        let file_hub_configured = health
            .as_ref()
            .and_then(|h| h.get("fileHubConfigured"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let targets = dir_res
            .as_ref()
            .map(extract_delivery_targets_from_directory)
            .unwrap_or_default();
        let mobile_targets: Vec<_> = targets
            .iter()
            .filter(|t| t.kind == "mobile")
            .cloned()
            .collect();
        json!({
            "ok": true,
            "daemonAvailable": health.is_some(),
            "fileHubConfigured": file_hub_configured,
            "deviceId": rt.device_id,
            "targets": targets,
            "mobileTargets": mobile_targets,
        })
    }

    pub async fn zterm_deliver_local_file(
        &self,
        file_path: &std::path::Path,
        target: Option<&str>,
        message: Option<&str>,
        sender_name: Option<&str>,
        source_session: Option<&str>,
    ) -> Result<Value, String> {
        let rt = self
            .load_scoped_zterm_runtime()
            .ok_or_else(|| "ZTerm daemon 不可用（未找到 daemon-runtime.json）".to_string())?;
        let canonical = std::fs::canonicalize(file_path)
            .map_err(|e| format!("无法访问待投递文件 {}: {e}", file_path.display()))?;
        let meta = std::fs::metadata(&canonical)
            .map_err(|e| format!("无法读取文件元数据 {}: {e}", canonical.display()))?;
        if !meta.is_file() {
            return Err(format!("待投递目标不是文件：{}", canonical.display()));
        }
        if meta.len() > ZTERM_MAX_DELIVERY_BYTES {
            return Err(format!(
                "文件超过 ZTerm 投递上限（64 MiB）：{} bytes，建议改用 file.hub 上传",
                meta.len()
            ));
        }
        let file_name = canonical
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .ok_or_else(|| "无法解析文件名".to_string())?;
        let dir_json = zterm_directory(&self.client, &rt, None).await.ok();
        let targets = dir_json
            .as_ref()
            .map(extract_delivery_targets_from_directory)
            .unwrap_or_default();
        let target_device_ids = resolve_mobile_delivery_target_ids(&targets, target);
        let is_local = zterm_is_loopback_base_url(&rt.base_url);
        let (file_path_opt, data_base64_opt) = if is_local {
            (Some(canonical.to_string_lossy().to_string()), None)
        } else {
            let bytes = std::fs::read(&canonical)
                .map_err(|e| format!("读取待投递文件失败 {}: {e}", canonical.display()))?;
            (None, Some(ha_types::base64_encode(&bytes)))
        };
        let req = ZTermDeliverRequest {
            file_name: file_name.clone(),
            target_device_ids: target_device_ids.clone(),
            sender_agent_id: "humanagent".to_string(),
            sender_name: sender_name
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("HumanAgent")
                .to_string(),
            source_session: source_session.map(ToString::to_string),
            message: message
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            client_request_id: Some(format!("ha-del-{}", Uuid::new_v4().simple())),
            file_path: file_path_opt,
            data_base64: data_base64_opt,
        };
        let resp = zterm_deliver_file(&self.client, &rt, &req).await?;
        let online_clients = resp
            .get("onlineClients")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let attachment_id = resp
            .get("attachmentId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let queued_offline = online_clients == 0;
        Ok(json!({
            "ok": true,
            "attachmentId": attachment_id,
            "fileName": file_name,
            "bytes": meta.len(),
            "targetDeviceIds": target_device_ids,
            "onlineClients": online_clients,
            "queuedOffline": queued_offline,
            "delivery": resp.get("delivery").cloned().unwrap_or(resp),
        }))
    }

    pub async fn zterm_list_deliveries_state(&self) -> Value {
        let Some(rt) = self.load_scoped_zterm_runtime() else {
            return json!({
                "ok": true,
                "daemonAvailable": false,
                "count": 0,
                "deliveries": [],
            });
        };
        match zterm_list_deliveries(&self.client, &rt).await {
            Ok(val) => val,
            Err(err) => json!({
                "ok": false,
                "daemonAvailable": true,
                "error": err,
                "deliveries": [],
            }),
        }
    }

    pub async fn zterm_delivery_status(&self, attachment_id: &str) -> Result<Value, String> {
        let rt = self
            .load_scoped_zterm_runtime()
            .ok_or_else(|| "ZTerm daemon 不可用".to_string())?;
        zterm_get_delivery_status(&self.client, &rt, attachment_id).await
    }

    pub async fn zterm_file_hub_state(&self) -> Value {
        let Some(rt) = self.load_scoped_zterm_runtime() else {
            return json!({
                "ok": true,
                "daemonAvailable": false,
                "configured": false,
                "items": [],
            });
        };
        let (cfg_res, list_res) = tokio::join!(
            zterm_file_hub_config(&self.client, &rt),
            zterm_file_hub_list(&self.client, &rt),
        );
        json!({
            "ok": cfg_res.is_ok() || list_res.is_ok(),
            "daemonAvailable": true,
            "config": cfg_res.ok(),
            "items": list_res.as_ref().ok().and_then(|v| v.get("items")).cloned().unwrap_or_else(|| json!([])),
            "storage": list_res.as_ref().ok().and_then(|v| v.get("storage")).cloned(),
            "error": list_res.err(),
        })
    }

    pub async fn zterm_file_hub_op(
        &self,
        action: &str,
        file_path: Option<&std::path::Path>,
        file_name: Option<&str>,
        item_id: Option<&str>,
        dest_dir: Option<&str>,
        note: Option<&str>,
    ) -> Result<Value, String> {
        let rt = self
            .load_scoped_zterm_runtime()
            .ok_or_else(|| "ZTerm daemon 不可用（未找到 daemon-runtime.json）".to_string())?;
        let route = ha_operators::tool_action_tables::resolve_zterm_file_hub_action(action)?;
        if route.requires_path && file_path.is_none() {
            return Err(route
                .missing_error
                .expect("file.hub action rows requiring path must declare missing_error")
                .to_string());
        }
        if route.requires_item_id && item_id.is_none() {
            return Err(route
                .missing_error
                .expect("file.hub action rows requiring itemId must declare missing_error")
                .to_string());
        }
        match route.action {
            ha_operators::tool_action_tables::ZtermFileHubAction::Config => {
                zterm_file_hub_config(&self.client, &rt).await
            }
            ha_operators::tool_action_tables::ZtermFileHubAction::List => {
                zterm_file_hub_list(&self.client, &rt).await
            }
            ha_operators::tool_action_tables::ZtermFileHubAction::Put => {
                let p = file_path.expect("file.hub put table row requires path");
                zterm_file_hub_put_file(&self.client, &rt, p, file_name, note).await
            }
            ha_operators::tool_action_tables::ZtermFileHubAction::Pull => {
                let id = item_id.expect("file.hub pull table row requires itemId");
                zterm_file_hub_pull(&self.client, &rt, id, dest_dir).await
            }
            ha_operators::tool_action_tables::ZtermFileHubAction::Delete => {
                let id = item_id.expect("file.hub delete table row requires itemId");
                zterm_file_hub_delete(&self.client, &rt, id).await
            }
        }
    }

    pub async fn zterm_sync_op(
        &self,
        action: &str,
        source: Option<&str>,
        target: Option<&str>,
        channel: Option<&str>,
        exclude: Option<&str>,
        preserve: Option<&str>,
    ) -> Result<Value, String> {
        let route = ha_operators::tool_action_tables::resolve_zterm_sync_action(action)?;
        let act = route.wire_action;
        let mut args: Vec<String> = vec!["sync".into(), route.cli_subcommand.into()];
        if let Some(flag) = route.source_flag {
            let src = parse_gate::first_non_empty(&[source])
                .ok_or_else(|| route.missing_source_error.expect("source-flag sync rows declare missing_source_error").to_string())?;
            args.extend([flag.into(), src.into()]);
        }
        let target_raw = if route.target_fallback_source { target.or(source) } else { target };
        let dst = parse_gate::first_non_empty(&[target_raw]);
        if let Some(flag) = route.target_flag {
            if route.requires_target {
                let dst = dst.ok_or_else(|| route.missing_target_error.expect("required-target sync rows declare missing_target_error").to_string())?;
                args.extend([flag.into(), dst.into()]);
            } else if let Some(dst) = dst {
                args.extend([flag.into(), dst.into()]);
            }
        }
        if let Some(flag) = route.channel_flag {
            if let Some(ch) = parse_gate::first_non_empty(&[channel]) {
                args.extend([flag.into(), ch.into()]);
            }
        }
        if let Some(flag) = route.exclude_flag {
            if let Some(ex) = parse_gate::first_non_empty(&[exclude]) {
                args.extend([flag.into(), ex.into()]);
            }
        }
        if let Some(flag) = route.preserve_flag {
            if let Some(pr) = parse_gate::first_non_empty(&[preserve]) {
                args.extend([flag.into(), pr.into()]);
            }
        }
        args.push("--json".into());
        let output = tokio::process::Command::new(resolve_zterm_cli_bin())
            .args(&args)
            .output()
            .await
            .map_err(|e| format!("执行 zterm sync 失败：{e}"))?;
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if !output.status.success() {
            let detail = if !stderr.is_empty() { stderr } else { stdout };
            return Err(format!(
                "zterm sync {act} failed (exit {:?}): {detail}",
                output.status.code()
            ));
        }
        if stdout.is_empty() {
            return Ok(json!({ "ok": true, "action": act }));
        }
        serde_json::from_str::<Value>(&stdout)
            .map_err(|e| format!("解析 zterm sync JSON 输出失败: {e}; raw={stdout}"))
    }
}

// Removed local route table definitions; migrated to ha_operators::zterm_bridge_op

fn zterm_str<'a>(body: &'a Value, key: &str) -> Option<&'a str> {
    body.get(key).and_then(Value::as_str)
}

fn zterm_on_cluster_envelope(rt: &Arc<KernelRuntime>, _: &str, body: &Value) {
    if let Ok(env) = serde_json::from_value::<ha_operators::cluster_op::ClusterEnvelope>(body.clone()) {
        if let Err(err) = rt.receive_cluster_envelope(env) {
            eprintln!("[ha-runtime][zterm_bridge] receive_cluster_envelope failed: {err}");
        }
    }
}

fn zterm_on_ticket_dispatch(rt: &Arc<KernelRuntime>, sender_dev: &str, body: &Value) -> Result<(), KernelError> {
    let dispatch = serde_json::from_value::<ha_operators::cluster_op::ClusterTicketDispatch>(body.clone())?;
    if dispatch.issuer_node_id != sender_dev {
        return Err(KernelError::Invalid("ticket dispatch issuer does not match transport sender".into()));
    }
    rt.receive_cross_machine_ticket_dispatch(dispatch)?;
    Ok(())
}

fn zterm_on_ticket_report(rt: &Arc<KernelRuntime>, sender_dev: &str, body: &Value) -> Result<(), KernelError> {
    let report = serde_json::from_value::<ha_operators::cluster_op::ClusterTicketReport>(body.clone())?;
    if report.executor_node_id != sender_dev {
        return Err(KernelError::Invalid("ticket report executor does not match transport sender".into()));
    }
    rt.receive_cross_machine_ticket_report(report)?;
    Ok(())
}

fn zterm_on_qqbot_send(rt: &Arc<KernelRuntime>, _: &str, body: &Value) {
    let text = zterm_str(body, "text").map(ToString::to_string);
    let image_path = zterm_str(body, "imagePath").map(ToString::to_string);
    let file_path = zterm_str(body, "filePath").map(ToString::to_string);
    let file_name = zterm_str(body, "fileName").map(ToString::to_string);
    let sender_meta = body
        .get("senderMeta")
        .cloned()
        .and_then(|v| serde_json::from_value::<ha_types::QqbotOutboundSenderMeta>(v).ok());
    let rt_clone = Arc::clone(rt);
    tokio::spawn(async move {
        if let Err(err) = rt_clone
            .qqbot_send_with_meta(
                text.as_deref(),
                image_path.as_deref(),
                file_path.as_deref(),
                file_name.as_deref(),
                sender_meta.as_ref(),
            )
            .await
        {
            eprintln!("[ha-runtime][zterm_bridge] qqbot_send failed: {err}");
        }
    });
}

fn zterm_on_qqbot_inbound(rt: &Arc<KernelRuntime>, _: &str, body: &Value) {
    if let Ok(payload) = serde_json::from_value::<crate::plugins::QqbotInboundPayload>(body.clone()) {
        let rt_clone = Arc::clone(rt);
        tokio::spawn(async move {
            if let Err(err) = rt_clone.qqbot_receive_inbound(payload).await {
                eprintln!("[ha-runtime][zterm_bridge] qqbot_receive_inbound failed: {err}");
            }
        });
    }
}

fn zterm_on_provider_error(rt: &Arc<KernelRuntime>, sender_dev: &str, body: &Value) {
    if let Ok(mut report) = serde_json::from_value::<crate::cluster::ProviderErrorReport>(body.clone()) {
        if report.source_node_id.trim().is_empty() {
            report.source_node_id = sender_dev.to_string();
        }
        if let Err(err) = rt.receive_provider_error_report(report) {
            eprintln!("[ha-runtime][zterm_bridge] receive_provider_error_report failed: {err}");
        }
    }
}

fn zterm_on_workspace_sync(rt: &Arc<KernelRuntime>, _: &str, body: &Value) {
    let cwd = zterm_str(body, "cwd").unwrap_or("");
    if !cwd.trim().is_empty() {
        if let Err(err) = rt.upsert_synced_workspace(
            zterm_str(body, "workspaceId"),
            zterm_str(body, "name").unwrap_or(""),
            cwd,
            zterm_str(body, "projectId"),
            zterm_str(body, "projectName"),
            body.get("createIfMissing").and_then(Value::as_bool).unwrap_or(true),
        ) {
            eprintln!("[ha-runtime][zterm_bridge] upsert_synced_workspace failed: {err}");
        }
    }
}

fn zterm_on_ticket_create(rt: &Arc<KernelRuntime>, sender_dev: &str, body: &Value) -> Result<(), KernelError> {
    let required = |key| zterm_str(body, key).filter(|s| !s.trim().is_empty())
        .ok_or_else(|| KernelError::Invalid(format!("ticket.create requires {key}")));
    let project_id = required("projectId")?;
    let desc = zterm_str(body, "description").unwrap_or("");
    let bug_ctx = zterm_str(body, "bugContext").unwrap_or("");
    let full_desc = if bug_ctx.trim().is_empty() { desc.to_string() } else { format!("{desc}{bug_ctx}") };
    let from_agent = required("fromAgentKey")?;
    let remote_origin = ha_types::RemoteTicketOrigin {
        node_id: sender_dev.to_string(),
        from_agent_key: from_agent.to_string(),
        origin_ticket_id: required("originTicketId")?.to_string(),
    };
    let bug_ids: Vec<String> = serde_json::from_value(body.get("bugIds").cloned()
        .ok_or_else(|| KernelError::Invalid("ticket.create requires bugIds".into()))?)?;
    let lock_path = rt.data_root().join("cluster-ticket-receive.lock");
    rt.store.with_path_lock(&lock_path, || rt.create_structured_ticket_with_wakeup_opt(
        (project_id, required("kind")?, required("title")?, &full_desc),
        (None, &format!("remote:{sender_dev}:{from_agent}"), None),
        &bug_ids,
        Some(remote_origin),
        false,
    ))?;
    Ok(())
}

fn finish_remote_ticket(
    rt: &Arc<KernelRuntime>,
    sender_dev: &str,
    body: &Value,
    rejected: bool,
) -> Result<(), KernelError> {
    let origin_tkt = zterm_str(body, "originTicketId").unwrap_or("");
    if !origin_tkt.is_empty() {
        let summary = zterm_str(body, "summary").unwrap_or("远端节点已结案");
        rt.resolve_or_reject_ticket(origin_tkt, &format!("remote:{sender_dev}"), rejected, summary)?;
    }
    Ok(())
}

fn zterm_on_ticket_resolved(rt: &Arc<KernelRuntime>, sender_dev: &str, body: &Value) -> Result<(), KernelError> {
    finish_remote_ticket(rt, sender_dev, body, false)
}

fn zterm_on_ticket_rejected(rt: &Arc<KernelRuntime>, sender_dev: &str, body: &Value) -> Result<(), KernelError> {
    finish_remote_ticket(rt, sender_dev, body, true)
}

fn zterm_on_comm_send(rt: &Arc<KernelRuntime>, sender_dev: &str, body: &Value) {
    let to_agent_raw = zterm_str(body, "toAgentKey").unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY);
    let to_agent_resolved = if let Some(ws_name) = to_agent_raw.strip_prefix("workspace:") {
        let q = ws_name.trim();
        let reg = rt.list_workspaces();
        let found_pid = reg.workspaces.iter().find_map(|w| {
            if w.name.eq_ignore_ascii_case(q) {
                w.projects.first().map(|p| p.id.clone())
            } else {
                w.projects
                    .iter()
                    .find(|p| p.name.eq_ignore_ascii_case(q) || p.id.eq_ignore_ascii_case(q))
                    .map(|p| p.id.clone())
            }
        });
        match found_pid {
            Some(pid) => ha_types::agent_key_for_project(&pid, ConsoleAgentRole::Explicit),
            None => ha_types::DEFAULT_CEO_AGENT_KEY.to_string(),
        }
    } else {
        to_agent_raw.to_string()
    };
    // Enforce cross-machine encapsulation: never allow direct remote comm to `:implicit`
    let safe_target = if ConsoleAgentRole::from_agent_key(&to_agent_resolved) == ConsoleAgentRole::Implicit {
        let pid = ha_types::project_id_from_agent_key(&to_agent_resolved);
        ha_types::agent_key_for_project(pid, ConsoleAgentRole::Explicit)
    } else {
        to_agent_resolved
    };
    let from_agent = zterm_str(body, "fromAgentKey")
        .or_else(|| zterm_str(body, "agentKey"))
        .unwrap_or("remote");
    let subject = zterm_str(body, "subject")
        .or_else(|| zterm_str(body, "taskTitle"))
        .unwrap_or("跨机器消息");
    let text = zterm_str(body, "body")
        .or_else(|| zterm_str(body, "question"))
        .unwrap_or("");
    let remote_from = format!("remote:{sender_dev}:{from_agent}");
    if let Err(err) = rt.send_agent_comm(&remote_from, &safe_target, subject, text) {
        eprintln!("[ha-runtime][zterm_bridge] send_agent_comm failed: {err}");
    }
    rt.append_chat(
        "user",
        &format!("[来自机器 {sender_dev} · {from_agent} · {subject}]\n{text}"),
        Some(&safe_target),
        None,
        &[],
    );
}

fn zterm_on_http_tunnel_req(rt: &Arc<KernelRuntime>, sender_dev: &str, body: &Value) {
    if let Ok(req) = serde_json::from_value::<ZTermHttpTunnelRequest>(body.clone()) {
        let rt_clone = Arc::clone(rt);
        let reply_dev = sender_dev.to_string();
        tokio::spawn(async move {
            let resp = rt_clone.execute_local_http_tunnel_request(&req).await;
            let payload = serde_json::to_value(&resp).unwrap_or_else(|_| json!({}));
            if let Err(err) = rt_clone
                .send_remote_envelope(&reply_dev, ZTERM_HTTP_RESP_TOPIC, payload, "best_effort")
                .await
            {
                eprintln!("[ha-runtime][zterm_bridge] send_remote_envelope failed: {err}");
            }
        });
    }
}

fn zterm_on_http_tunnel_resp(rt: &Arc<KernelRuntime>, _: &str, body: &Value) {
    if let Ok(resp) = serde_json::from_value::<ZTermHttpTunnelResponse>(body.clone()) {
        let tx = rt
            .pending_http_tunnels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&resp.request_id);
        if let Some(tx) = tx {
            if let Err(_err) = tx.send(resp) {
                // waiter dropped
            }
        }
    }
}

fn zterm_on_sse_subscribe(rt: &Arc<KernelRuntime>, sender_dev: &str, body: &Value) {
    if let Ok(sub) = serde_json::from_value::<ZTermSseTunnelSubscribe>(body.clone()) {
        rt.handle_zterm_sse_subscribe(sender_dev, sub);
    }
}

fn zterm_on_sse_event(rt: &Arc<KernelRuntime>, _: &str, body: &Value) {
    if let Ok(ev) = serde_json::from_value::<ZTermSseTunnelEvent>(body.clone()) {
        if let Err(_err) = rt.sse_tunnel_tx.send(ev) {
            // no active SSE subscribers
        }
    }
}

fn now_epoch_secs_string() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs().to_string())
        .unwrap_or_else(|_| "0".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    fn make_isolated_runtime() -> (Arc<KernelRuntime>, tempfile::TempDir) {
        let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            std::path::PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir()
        };
        let tmp = tempfile::Builder::new()
            .prefix("ha-zterm-rt-test-")
            .tempdir_in(temp_root)
            .expect("create zterm runtime test tempdir");
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(tmp.path().to_path_buf()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        (KernelRuntime::new(cfg, false), tmp)
    }

    #[tokio::test]
    async fn verify_peer_exec_auth_is_fail_closed() {
        let (rt, tmp) = make_isolated_runtime();
        let auth = StandaloneZTermAuth {
            relay_base_url: "https://relay.example.com".into(),
            access_token: "tok-standalone-123".into(),
            user_id: "u1".into(),
            username: "alice".into(),
            device_id: Some("dev-1".into()),
            device_name: None,
            ws: None,
            updated_at: None,
        };
        save_standalone_zterm_auth(tmp.path(), &auth).unwrap();
        ha_types::atomic_write_str(&tmp.path().join("cluster-secret"), "cluster-sec-xyz\n").unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(ha_operators::zterm_bridge_op::standalone_zterm_auth_path(tmp.path()))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "zterm-standalone-auth.json must have 0600 mode");
        }

        // Non-loopback without auth header -> Fail-Closed
        assert_eq!(
            rt.verify_peer_exec_auth(None, None, false),
            Err("missing_peer_exec_auth")
        );
        // Loopback without auth header -> allowed
        assert_eq!(rt.verify_peer_exec_auth(None, None, true), Ok("loopback"));
        // Bad bearer rejected even on loopback
        assert_eq!(
            rt.verify_peer_exec_auth(Some("wrong-token"), None, true),
            Err("invalid_peer_exec_bearer_token")
        );
        // Valid standalone bearer accepted on non-loopback
        assert_eq!(
            rt.verify_peer_exec_auth(Some("tok-standalone-123"), None, false),
            Ok("standalone_bearer")
        );
        // Valid cluster secret via header or bearer accepted on non-loopback
        assert_eq!(
            rt.verify_peer_exec_auth(None, Some("cluster-sec-xyz"), false),
            Ok("cluster_secret")
        );
        assert_eq!(
            rt.verify_peer_exec_auth(Some("cluster-sec-xyz"), None, false),
            Ok("cluster_secret")
        );
    }

    #[tokio::test]
    async fn zterm_handle_peer_exec_runs_shell_and_redacts_secrets() {
        let (rt, tmp) = make_isolated_runtime();
        let auth = StandaloneZTermAuth {
            relay_base_url: "https://relay.example.com".into(),
            access_token: "super-secret-peer-tok".into(),
            user_id: "u1".into(),
            username: "alice".into(),
            device_id: Some("dev-1".into()),
            device_name: None,
            ws: None,
            updated_at: None,
        };
        save_standalone_zterm_auth(tmp.path(), &auth).unwrap();

        let out = rt
            .zterm_handle_peer_exec("echo ok-peer super-secret-peer-tok", None, Some(5))
            .await
            .unwrap();
        assert_eq!(out["ok"], true);
        assert_eq!(out["exitCode"], 0);
        assert_eq!(out["routeUsed"], "peer_exec_local");
        let stdout = out["stdout"].as_str().unwrap();
        assert!(stdout.contains("ok-peer"));
        assert!(!stdout.contains("super-secret-peer-tok"));

        let blocked = rt.zterm_handle_peer_exec("rm -rf /", None, Some(5)).await;
        assert!(blocked.is_err());

        let timed = rt.zterm_handle_peer_exec("sleep 5", None, Some(1)).await.unwrap();
        assert_eq!(timed["ok"], false);
        assert_eq!(timed["timedOut"], true);
        assert_eq!(timed["exitCode"], 124);

        let logout = rt.zterm_logout().await.unwrap();
        assert_eq!(logout["authMode"], "logged_out");
        assert_eq!(logout["loggedIn"], false);
        assert!(rt.load_standalone_zterm_auth().is_none());

    }
}

