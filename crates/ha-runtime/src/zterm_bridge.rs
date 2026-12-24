use crate::{KernelRuntime};
use ha_operators::acp_op::project_runtime_event_to_acp_notification;
use ha_operators::zterm_bridge_op::{
    build_zterm_exec_args, check_zterm_cli_auth_ready, detect_zterm_shell_kind,
    extract_delivery_targets_from_directory, parse_zterm_exec_json_output,
    resolve_mobile_delivery_target_ids, resolve_zterm_cli_bin, zterm_auth_login, zterm_auth_logout,
    zterm_auth_status, zterm_consume_message, zterm_deliver_file, zterm_directory,
    zterm_file_hub_config, zterm_file_hub_delete, zterm_file_hub_list, zterm_file_hub_pull,
    zterm_file_hub_put_file, zterm_get_delivery_status, zterm_health, zterm_heartbeat_app,
    zterm_is_loopback_base_url, zterm_list_deliveries, zterm_register_app, zterm_send_message,
    ZTermDeliverRequest, ZTermEnvelope, ZTermExecCliRequest, ZTermHttpTunnelRequest,
    ZTermHttpTunnelResponse, ZTermInboundRecord, ZTermSendResult, ZTermShellKind,
    ZTermSseTunnelEvent, ZTermSseTunnelSubscribe, HUMANAGENT_APP_ID, ZTERM_HTTP_REQ_TOPIC,
    ZTERM_HTTP_RESP_TOPIC, ZTERM_MAX_DELIVERY_BYTES, ZTERM_SSE_EVENT_TOPIC, ZTERM_SSE_SUB_TOPIC,
};
use ha_types::{ConsoleAgentRole, KernelError};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;
use pipeline_runtime::operators::parse_gate;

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

    fn load_scoped_zterm_runtime(&self) -> Option<ha_operators::zterm_bridge_op::ZTermDaemonRuntime> {
        ha_operators::zterm_bridge_op::load_zterm_daemon_runtime_for_data_root(
            &self.config.data_root,
        )
    }

    pub async fn zterm_status(&self) -> Value {
        let cli_auth_ready = check_zterm_cli_auth_ready(None);
        let zterm_bin = resolve_zterm_cli_bin().display().to_string();
        let Some(rt) = self.load_scoped_zterm_runtime() else {
            return json!({
                "ok": true,
                "daemonAvailable": false,
                "reason": "missing_daemon_runtime_json",
                "loggedIn": false,
                "cliAuthReady": cli_auth_ready,
                "ztermBin": zterm_bin,
            });
        };
        let health = zterm_health(&self.client, &rt).await;
        let auth = zterm_auth_status(&self.client, &rt).await.ok();
        let dir = zterm_directory(&self.client, &rt, Some(HUMANAGENT_APP_ID))
            .await
            .ok();
        match health {
            Ok(h) => json!({
                "ok": true,
                "daemonAvailable": true,
                "deviceId": rt.device_id,
                "baseUrl": rt.base_url,
                "health": h,
                "auth": auth,
                "loggedIn": auth.as_ref().and_then(|a| a.get("loggedIn").and_then(|v| v.as_bool())).unwrap_or(false),
                "cliAuthReady": cli_auth_ready,
                "ztermBin": zterm_bin,
                "directory": dir.as_ref().and_then(|d| d.get("directory")).cloned(),
            }),
            Err(err) => json!({
                "ok": true,
                "daemonAvailable": false,
                "deviceId": rt.device_id,
                "baseUrl": rt.base_url,
                "reason": err,
                "loggedIn": false,
                "cliAuthReady": cli_auth_ready,
                "ztermBin": zterm_bin,
            }),
        }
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
            return json!({
                "ok": true,
                "daemonAvailable": false,
                "localDeviceId": null,
                "cliAuthReady": cli_auth_ready,
                "ztermBin": zterm_bin,
                "machines": [],
            });
        };
        let (auth_res, dir_res) = tokio::join!(
            zterm_auth_status(&self.client, &rt),
            zterm_directory(&self.client, &rt, None),
        );
        let auth = auth_res.ok();
        let dir_all = dir_res.ok();
        let devices = dir_all
            .as_ref()
            .and_then(|d| d.get("directory"))
            .and_then(|d| d.get("devices"))
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let machines: Vec<Value> = devices
            .into_iter()
            .filter_map(|dev| {
                // Exclude pure client-only entries (phones/browsers) without a daemon.
                let daemon = dev.get("daemon").and_then(Value::as_object)?;
                let device_id = dev
                    .get("deviceId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if device_id.is_empty() {
                    return None;
                }
                let raw_name = dev
                    .get("deviceName")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&device_id)
                    .to_string();
                let platform = dev.get("platform").and_then(|v| v.as_str());
                let device_name = raw_name
                    .split('|')
                    .next()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&device_id)
                    .to_string();
                let online = daemon
                    .get("presence")
                    .and_then(|p| p.get("connected"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let apps = daemon
                    .get("apps")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                let ha_app = apps
                    .iter()
                    .find(|a| a.get("appId").and_then(|v| v.as_str()) == Some(HUMANAGENT_APP_ID));
                let has_humanagent = ha_app
                    .and_then(|a| a.get("status").and_then(|v| v.as_str()))
                    .map(|s| s != "offline")
                    .unwrap_or(false);
                let ha_port = ha_app
                    .and_then(|a| a.get("metadata"))
                    .and_then(|m| m.get("port"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(10086);
                let endpoints = daemon
                    .get("endpoints")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                let pick_host = |kind: &str| -> Option<String> {
                    endpoints.iter().find_map(|ep| {
                        if ep.get("kind").and_then(|v| v.as_str()) == Some(kind) {
                            ep.get("host")
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .filter(|h| !h.is_empty() && *h != "127.0.0.1" && *h != "localhost")
                                .map(ToString::to_string)
                        } else {
                            None
                        }
                    })
                };
                let tailscale_ip = pick_host("tailscale");
                let lan_ip = pick_host("lan");
                // Prefer Tailscale IP for reliable cross-network direct access, fallback to LAN IP
                let lan_url = if has_humanagent {
                    lan_ip.as_deref().map(|h| format!("http://{h}:{ha_port}"))
                } else {
                    None
                };
                let tailscale_url = if has_humanagent {
                    tailscale_ip.as_deref().map(|h| format!("http://{h}:{ha_port}"))
                } else {
                    None
                };
                // Legacy endpointUrl fallback; path planning uses UDP P2P -> Tailscale -> Relay -> LAN.
                let endpoint_url = lan_url.clone().or_else(|| tailscale_url.clone());
                let remote_projects = if has_humanagent {
                    ha_app
                        .and_then(|a| a.get("metadata"))
                        .and_then(|m| m.get("projects"))
                        .cloned()
                        .unwrap_or_else(|| json!([]))
                } else {
                    json!([])
                };
                let shell_kind = detect_zterm_shell_kind(Some(&raw_name), platform);
                Some(json!({
                    "deviceId": device_id,
                    "deviceName": device_name,
                    "rawDeviceName": raw_name,
                    "isLocal": device_id == rt.device_id,
                    "online": online,
                    "hasHumanAgent": has_humanagent,
                    "ztermExecAvailable": online,
                    "shellKind": shell_kind.as_str(),
                    "tailscaleIp": tailscale_ip,
                    "lanIp": lan_ip,
                    "lanUrl": lan_url,
                    "tailscaleUrl": tailscale_url,
                    "endpointUrl": endpoint_url,
                    "projects": remote_projects,
                }))
            })
            .collect();
        let payload = json!({
            "ok": true,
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
        let rt = self
            .load_scoped_zterm_runtime()
            .ok_or_else(|| KernelError::Invalid("本机未检测到运行中的 zterm-daemon（~/.zterm/daemon-runtime.json 缺失）".into()))?;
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
            obj.insert("cliAuthSynced".into(), json!(cli_auth_synced));
            if let Some(note) = cli_auth_sync_note {
                obj.insert("cliAuthSyncNote".into(), json!(note));
            }
        }
        *self.zterm_machines_cache.lock().await = None;
        self.broadcast_update("zterm.auth_changed", json!({ "loggedIn": true, "cliAuthReady": cli_auth_synced }));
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
        serde_json::from_str::<Value>(&stdout)
            .map_err(|e| format!("failed to parse zterm session list JSON on `{dev}`: {e}; raw={stdout}"))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn zterm_exec_direct(
        &self,
        device: &str,
        raw_cmd: &str,
        session: Option<&str>,
        cwd: Option<&str>,
        ttl: Option<&str>,
        timeout_secs: Option<u64>,
        use_sudo: bool,
    ) -> Result<Value, String> {
        let dev = device.trim();
        let cmd = raw_cmd.trim();
        if dev.is_empty() || cmd.is_empty() {
            return Err("zterm.exec requires non-empty `device` and `command`".to_string());
        }
        if let Some(reason) = ha_operators::tool_ops::detect_dangerous_shell_command(cmd) {
            return Err(format!("turbo safety guard blocked remote command: {reason}"));
        }
        let shell_kind = self.resolve_zterm_shell_kind_for_device(dev).await;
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
        let timeout_ms = timeout_secs.unwrap_or(60).clamp(1, 3_600).saturating_mul(1_000);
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
        let t0 = std::time::Instant::now();
        let bin = resolve_zterm_cli_bin();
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
        }))
    }

    pub async fn zterm_logout(&self) -> Result<Value, KernelError> {
        let rt = self
            .load_scoped_zterm_runtime()
            .ok_or_else(|| KernelError::Invalid("本机未检测到运行中的 zterm-daemon".into()))?;
        let res = zterm_auth_logout(&self.client, &rt)
            .await
            .map_err(KernelError::Invalid)?;
        *self.zterm_machines_cache.lock().await = None;
        self.broadcast_update("zterm.auth_changed", json!({ "loggedIn": false }));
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

    /// Executes an inbound ZTerm-tunneled HTTP request against this Daemon's own local HTTP server.
    pub async fn execute_local_http_tunnel_request(
        &self,
        req: &ZTermHttpTunnelRequest,
    ) -> ZTermHttpTunnelResponse {
        // Entry-level matrix consumption (audit R5): a tunneled request is a cluster-envelope
        // route, and the `Actor × Channel × Target` law must be evaluated here rather than being
        // assumed by the caller. Denial fails closed with 403 and never reaches the local gateway.
        // The matrix declares the symbolic route name, exactly like `task.stop` / `bug.create`
        // do for HTTP ops; the concrete topic string (`ha.http.proxy.req.v1`) is the wire value,
        // not the permission target.
        if let Err(reason) =
            ha_config::authorize_route_permission("cluster_peer", "zterm_envelope", "ZTERM_HTTP_REQ_TOPIC")
        {
            return ZTermHttpTunnelResponse {
                request_id: req.request_id.clone(),
                status: 403,
                content_type: "application/json; charset=utf-8".into(),
                body_utf8: Some(json!({ "ok": false, "error": reason }).to_string()),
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
                return ZTermHttpTunnelResponse {
                    request_id: req.request_id.clone(),
                    status: 405,
                    content_type: "application/json; charset=utf-8".into(),
                    body_utf8: Some(json!({ "ok": false, "error": "unsupported method" }).to_string()),
                    error: Some("unsupported_method".into()),
                };
            }
        };
        let mut builder = self
            .client
            .request(method, &url)
            .timeout(std::time::Duration::from_secs(25))
            .header("x-ha-proxy-hop", "1");
        for (k, v) in &req.headers {
            let lower = k.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "content-type" | "accept" | "authorization" | "x-ha-node-id" | "x-ha-principal"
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
                match resp.text().await {
                    Ok(text) => ZTermHttpTunnelResponse {
                        request_id: req.request_id.clone(),
                        status,
                        content_type,
                        body_utf8: Some(text),
                        error: None,
                    },
                    Err(e) => ZTermHttpTunnelResponse {
                        request_id: req.request_id.clone(),
                        status: 502,
                        content_type: "application/json; charset=utf-8".into(),
                        body_utf8: Some(json!({ "ok": false, "error": e.to_string() }).to_string()),
                        error: Some(e.to_string()),
                    },
                }
            }
            Err(e) => ZTermHttpTunnelResponse {
                request_id: req.request_id.clone(),
                status: 502,
                content_type: "application/json; charset=utf-8".into(),
                body_utf8: Some(json!({ "ok": false, "error": e.to_string() }).to_string()),
                error: Some(e.to_string()),
            },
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
    let rt_clone = Arc::clone(rt);
    tokio::spawn(async move {
        if let Err(err) = rt_clone
            .qqbot_send(text.as_deref(), image_path.as_deref(), file_path.as_deref(), file_name.as_deref())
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
        project_id,
        required("kind")?,
        required("title")?,
        &full_desc,
        None,
        &format!("remote:{sender_dev}:{from_agent}"),
        None,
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

