use std::sync::Arc;
use super::*;
impl KernelRuntime {
    pub async fn browser_list_nodes(&self) -> Value {
        let local_caps = ha_operators::context_op::probe_local_browser_capabilities();
        let local_ego = local_caps.ego_browser_bin.is_some();
        let local_strategy = ha_operators::context_op::resolve_local_browser_strategy(&local_caps)
            .ok()
            .map(|r| r.strategy_id);
        let local_sessions = self.browser_list_local_sessions();
        let Some(rt) = load_zterm_daemon_runtime() else {
            return json!({
                "ok": true,
                "ztermAvailable": false,
                "localDeviceId": "local",
                "egoBrowserAvailable": local_ego,
                "localBrowserCapabilities": local_caps,
                "localWebSearchStrategy": local_strategy,
                "localSessions": local_sessions["sessions"],
                "nodes": [{
                    "deviceId": "local",
                    "deviceName": "local",
                    "isLocal": true,
                    "online": true,
                    "capabilities": if local_ego {
                        json!(["ego-browser", "chrome-cdp"])
                    } else if cfg!(target_os = "android") || std::env::var_os("HA_ANDROID_BRIDGE_URL").is_some() {
                        json!(["android-webview"])
                    } else {
                        json!(["chrome-cdp"])
                    },
                }],
            });
        };

        let dir = zterm_directory(&self.client, &rt, Some(BROWSER_BRIDGE_APP_ID))
            .await
            .ok();
        let local_targets = zterm_list_remote_window_targets(&self.client, &rt, None, None)
            .await
            .unwrap_or_default();
        let devices = dir
            .as_ref()
            .and_then(|d| d.get("directory"))
            .and_then(|d| d.get("devices"))
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        let mut nodes: Vec<Value> = devices
            .into_iter()
            .filter_map(|dev| {
                let device_id = dev.get("deviceId").and_then(|v| v.as_str())?.to_string();
                let device_name = dev
                    .get("deviceName")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&device_id)
                    .to_string();
                let apps = dev
                    .get("daemon")
                    .and_then(|d| d.get("apps"))
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                let bb_app = apps.iter().find(|a| {
                    a.get("appId").and_then(|v| v.as_str()) == Some(BROWSER_BRIDGE_APP_ID)
                        && a.get("status").and_then(|v| v.as_str()) != Some("offline")
                });
                let is_local = device_id == rt.device_id;
                if bb_app.is_none() && !is_local {
                    return None;
                }
                Some(json!({
                    "deviceId": device_id,
                    "deviceName": device_name,
                    "isLocal": is_local,
                    "online": bb_app.is_some() || is_local,
                    "capabilities": bb_app.and_then(|a| a.get("capabilities")).cloned().unwrap_or_else(|| json!([])),
                    "metadata": bb_app.and_then(|a| a.get("metadata")).cloned().unwrap_or_else(|| json!({})),
                }))
            })
            .collect();

        if !nodes.iter().any(|n| n.get("isLocal").and_then(|v| v.as_bool()) == Some(true)) {
            nodes.insert(
                0,
                json!({
                    "deviceId": rt.device_id,
                    "deviceName": rt.device_id,
                    "isLocal": true,
                    "online": true,
                    "capabilities": if local_ego { json!(["ego-browser", "chrome-cdp", "remote-window-takeover"]) } else { json!(["chrome-cdp", "remote-window-takeover"]) },
                }),
            );
        }

        // Also include online Cluster peers with direct HTTP endpoints (e.g. coder2) that may not
        // have a separate ZTerm browser-bridge registration, deduped case-insensitively by deviceId.
        let cluster_peers = self.read_cluster().peers.clone();
        for (peer_key, peer) in cluster_peers {
            if !peer.online {
                continue;
            }
            let has_http = peer
                .endpoint_url
                .as_deref()
                .map(|u| u.starts_with("http://") || u.starts_with("https://"))
                .unwrap_or(false);
            if !has_http {
                continue;
            }
            let peer_id = if !peer.node_id.trim().is_empty() {
                peer.node_id.clone()
            } else {
                peer_key
            };
            let already = nodes.iter().any(|n| {
                n.get("deviceId")
                    .and_then(|v| v.as_str())
                    .map(|id| id.eq_ignore_ascii_case(&peer_id))
                    .unwrap_or(false)
            });
            if !already {
                nodes.push(json!({
                    "deviceId": peer_id,
                    "deviceName": format!("{} ({} {})", peer.node_id, peer.os, peer.arch),
                    "isLocal": false,
                    "online": true,
                    "capabilities": ["ego-browser", "chrome-cdp"],
                    "metadata": {
                        "transport": "cluster-http",
                        "endpointUrl": peer.endpoint_url,
                        "sessions": []
                    }
                }));
            }
        }
        // Always sort local device first so UI defaults to local Mac instead of an OpenWrt router.
        nodes.sort_by_key(|n| {
            if n.get("isLocal").and_then(|v| v.as_bool()) == Some(true) {
                0u8
            } else {
                1u8
            }
        });

        json!({
            "ok": true,
            "ztermAvailable": true,
            "localDeviceId": rt.device_id,
            "egoBrowserAvailable": local_ego,
            "localBrowserCapabilities": local_caps,
            "localWebSearchStrategy": local_strategy,
            "localSessions": local_sessions["sessions"],
            "localRemoteWindowTargets": local_targets,
            "nodes": nodes,
        })
    }

    pub async fn execute_local_browser_op(&self, req: BrowserOpRequest) -> BrowserOpResponse {
        let zt = load_zterm_daemon_runtime();
        let local_device_id = zt
            .as_ref()
            .map(|r| r.device_id.clone())
            .unwrap_or_else(|| "local".to_string());

        // Read-only Status path never blocks on control_mode
        if req.op == BrowserOpKind::Status {
            let sessions = self.browser_bridge.sessions.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(s) = sessions.get(&req.session_id) {
                return BrowserOpResponse {
                    request_id: req.request_id,
                    session_id: req.session_id,
                    ok: true,
                    control_mode: s.arbitrator.control_mode,
                    device_id: Some(local_device_id),
                    stream_target_id: s.stream_target_id.clone(),
                    backend: Some(s.backend.clone()),
                    url: s.last_url.clone(),
                    title: s.last_title.clone(),
                    snapshot: s.last_snapshot.clone(),
                    text: None,
                    screenshot_path: None,
                    takeover_required: s.arbitrator.control_mode != BrowserControlMode::AgentActive,
                    reason: s.arbitrator.takeover_reason.clone(),
                    lease_revision: Some(s.arbitrator.lease_revision),
                    error: None,
                };
            }
            return BrowserOpResponse {
                request_id: req.request_id,
                session_id: req.session_id,
                ok: false,
                control_mode: BrowserControlMode::AgentActive,
                device_id: Some(local_device_id),
                stream_target_id: None,
                backend: None,
                url: None,
                title: None,
                snapshot: None,
                text: None,
                screenshot_path: None,
                takeover_required: false,
                reason: None,
                lease_revision: None,
                error: Some("browser session not found".into()),
            };
        }

        // Ensure session record exists; normalize cdp_port == 0 as unset so ego-browser is preferred
        // when available and retries with valid cdp_port > 0 update the session cleanly.
        // Backend/normalization decision is owned by the S9 browser op chip.
        use ha_operators::subjects::s9_edge_channels::{
            s9_browser_op_plan, BrowserOpPlanRequest, DEFAULT_S9_BROWSER_OP_POLICY_TABLE,
        };
        use pipeline_runtime::ontology::CompositeChip;
        let op_plan = s9_browser_op_plan()
            .run(
                &DEFAULT_S9_BROWSER_OP_POLICY_TABLE,
                BrowserOpPlanRequest { cdp_port: req.cdp_port, ego_browser_available: ego_browser_available(), session_exists: true, },
            )
            .expect("S9_BROWSER_OP_PLAN must plan valid browser requests");
        let valid_cdp_port = op_plan.normalized_cdp_port;
        let (was_new_session, backend, space_name, cdp_port, cdp_target_id, lease_id, mut stream_target_id) = {
            let mut sessions = self.browser_bridge.sessions.lock().unwrap_or_else(|e| e.into_inner());
            let was_new = !sessions.contains_key(&req.session_id);
            let rec = sessions.entry(req.session_id.clone()).or_insert_with(|| {
                let backend = op_plan.backend.as_str().to_string();
                BrowserSessionRecord {
                    session_id: req.session_id.clone(),
                    space_name: req
                        .space_name
                        .clone()
                        .unwrap_or_else(|| format!("ha-{}", req.session_id)),
                    backend,
                    cdp_port: valid_cdp_port,
                    cdp_target_id: None,
                    stream_target_id: None,
                    requester_device_id: req.requester_device_id.clone(),
                    last_url: None,
                    last_title: None,
                    last_snapshot: None,
                    arbitrator: BrowserSessionArbitrator::new(format!("lease-{}", Uuid::new_v4())),
                }
            });
            if let Some(port) = valid_cdp_port {
                rec.cdp_port = Some(port);
                rec.backend = ha_operators::browser_bridge_op::BrowserBackendKind::ChromeCdp
                    .as_str()
                    .to_string();
            } else if rec.cdp_port == Some(0) {
                rec.cdp_port = None;
                rec.backend = s9_browser_op_plan()
                    .run(
                        &DEFAULT_S9_BROWSER_OP_POLICY_TABLE,
                        BrowserOpPlanRequest { cdp_port: None, ego_browser_available: ego_browser_available(), session_exists: true, },
                    )
                    .expect("S9_BROWSER_OP_PLAN must plan normalized browser sessions")
                    .backend
                    .as_str()
                    .to_string();
            }
            if req.requester_device_id.is_some() {
                rec.requester_device_id = req.requester_device_id.clone();
            }
            (
                was_new,
                rec.backend.clone(),
                rec.space_name.clone(),
                rec.cdp_port.filter(|&p| p > 0).unwrap_or(9222),
                rec.cdp_target_id.clone(),
                rec.arbitrator.lease_id.clone(),
                rec.stream_target_id.clone(),
            )
        };

        // Explicit RequestTakeover path
        if req.op == BrowserOpKind::RequestTakeover {
            // Try binding stream_target_id if not yet bound
            if stream_target_id.is_none() {
                if let Some(ref rt) = zt {
                    if let Ok(targets) = zterm_list_remote_window_targets(&self.client, rt, None, None).await {
                        stream_target_id = pick_browser_stream_target(&targets, &backend);
                    }
                }
            }
            let (mode, action, snapshot_rec) = {
                let mut sessions = self.browser_bridge.sessions.lock().unwrap_or_else(|e| e.into_inner());
                let Some(rec) = sessions.get_mut(&req.session_id) else {
                    return BrowserOpResponse {
                        request_id: req.request_id,
                        session_id: req.session_id,
                        ok: false,
                        control_mode: BrowserControlMode::AgentActive,
                        device_id: Some(local_device_id),
                        stream_target_id,
                        backend: Some(backend),
                        url: None,
                        title: None,
                        snapshot: None,
                        text: None,
                        screenshot_path: None,
                        takeover_required: false,
                        reason: req.reason,
                        lease_revision: None,
                        error: Some("browser session closed during operation".into()),
                    };
                };
                if rec.stream_target_id.is_none() {
                    rec.stream_target_id = stream_target_id.clone();
                }
                let (m, a) = rec.arbitrator.request_human_takeover(req.reason.clone());
                (m, a, rec.clone())
            };
            let new_rev = self
                .apply_gate_action(
                    zt.as_ref(),
                    snapshot_rec.stream_target_id.as_deref(),
                    &lease_id,
                    action,
                    req.reason.as_deref(),
                )
                .await;
            if let Some(rev) = new_rev {
                if let Some(rec) = self
                    .browser_bridge
                    .sessions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_mut(&req.session_id)
                {
                    rec.arbitrator.lease_revision = rev;
                }
            }
            if mode == BrowserControlMode::HumanControl {
                self.emit_takeover_request_to_zterm(zt.as_ref(), &snapshot_rec, req.reason.clone())
                    .await;
            }
            return BrowserOpResponse {
                request_id: req.request_id,
                session_id: req.session_id,
                ok: true,
                control_mode: mode,
                device_id: Some(local_device_id),
                stream_target_id: snapshot_rec.stream_target_id,
                backend: Some(snapshot_rec.backend),
                url: snapshot_rec.last_url,
                title: snapshot_rec.last_title,
                snapshot: snapshot_rec.last_snapshot,
                text: None,
                screenshot_path: None,
                takeover_required: true,
                reason: req.reason.or(snapshot_rec.arbitrator.takeover_reason),
                lease_revision: new_rev.or(Some(snapshot_rec.arbitrator.lease_revision)),
                error: None,
            };
        }

        // Acquire atomic op slot on arbitrator
        let begin_res = {
            let mut sessions = self.browser_bridge.sessions.lock().unwrap_or_else(|e| e.into_inner());
            let Some(rec) = sessions.get_mut(&req.session_id) else {
                return BrowserOpResponse {
                    request_id: req.request_id,
                    session_id: req.session_id,
                    ok: false,
                    control_mode: BrowserControlMode::AgentActive,
                    device_id: Some(local_device_id),
                    stream_target_id,
                    backend: Some(backend),
                    url: None,
                    title: None,
                    snapshot: None,
                    text: None,
                    screenshot_path: None,
                    takeover_required: false,
                    reason: None,
                    lease_revision: None,
                    error: Some("browser session closed during operation".into()),
                };
            };
            match rec.arbitrator.begin_agent_op(&req.request_id) {
                Ok(action) => Ok((action, rec.arbitrator.control_mode)),
                Err(msg) => Err((msg, rec.arbitrator.control_mode, rec.arbitrator.takeover_reason.clone())),
            }
        };
        let gate_before = match begin_res {
            Ok((action, _)) => action,
            Err((msg, mode, reason)) => {
                return BrowserOpResponse {
                    request_id: req.request_id,
                    session_id: req.session_id,
                    ok: false,
                    control_mode: mode,
                    device_id: Some(local_device_id),
                    stream_target_id,
                    backend: Some(backend),
                    url: None,
                    title: None,
                    snapshot: None,
                    text: None,
                    screenshot_path: None,
                    takeover_required: mode != BrowserControlMode::AgentActive,
                    reason,
                    lease_revision: None,
                    error: Some(msg),
                };
            }
        };

        // Bind streamTargetId if available and lock window to observe_only
        if stream_target_id.is_none() {
            if let Some(ref rt) = zt {
                if let Ok(targets) = zterm_list_remote_window_targets(&self.client, rt, None, None).await {
                    stream_target_id = pick_browser_stream_target(&targets, &backend);
                    if stream_target_id.is_some() {
                        if let Some(rec) = self
                            .browser_bridge
                            .sessions
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get_mut(&req.session_id)
                        {
                            rec.stream_target_id = stream_target_id.clone();
                        }
                    }
                }
            }
        }
        if let Some(rev) = self
            .apply_gate_action(
                zt.as_ref(),
                stream_target_id.as_deref(),
                &lease_id,
                gate_before,
                Some("Agent 正在自动操作浏览器"),
            )
            .await
        {
            if let Some(rec) = self
                .browser_bridge
                .sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_mut(&req.session_id)
            {
                rec.arbitrator.lease_revision = rev;
            }
        }

        // Prepare screenshot path if requested (stored under playground/.ha-tmp/browser with TTL cleanup)
        let use_android_webview = !ego_browser_available()
            && valid_cdp_port.is_none()
            && (cfg!(target_os = "android") || std::env::var_os("HA_ANDROID_BRIDGE_URL").is_some());
        let shot_path = if req.op == BrowserOpKind::Screenshot {
            let dir = self.playground_dir().join(".ha-tmp").join("browser");
            if let Err(err) = ha_store::ensure_dir_exists(&dir) {
                eprintln!("[ha-runtime][browser_bridge] create screenshot dir failed: {err}");
            }
            let ext = if use_android_webview { "jpg" } else { "png" };
            Some(
                dir.join(format!("{}-{}.{}", req.session_id, Uuid::new_v4(), ext))
                    .to_string_lossy()
                    .to_string(),
            )
        } else {
            None
        };

        // Execute atomic browser operation
        let (exec_res, effective_backend) = if use_android_webview {
            let android_action = match req.op {
                BrowserOpKind::Open | BrowserOpKind::Navigate => "navigate",
                BrowserOpKind::Snapshot => "get_readable",
                BrowserOpKind::Click => "click",
                BrowserOpKind::Fill => "type",
                BrowserOpKind::Extract => "execute_js",
                BrowserOpKind::Wait => "wait_for_dom_stable",
                BrowserOpKind::Screenshot => "screenshot",
                BrowserOpKind::Close => "close_tab",
                BrowserOpKind::Status | BrowserOpKind::RequestTakeover => "get_page_info",
            };
            let mut payload_map = serde_json::Map::new();
            payload_map.insert("action".to_string(), json!(android_action));
            if let Some(u) = req.url.as_deref().filter(|s| !s.is_empty()) {
                payload_map.insert("url".to_string(), json!(u));
            }
            if let Some(s) = req.selector.as_deref().filter(|s| !s.is_empty()) {
                payload_map.insert("selector".to_string(), json!(s));
            }
            if let Some(t) = req.text.as_deref() {
                payload_map.insert("text".to_string(), json!(t));
            }
            if let Some(sc) = req.script.as_deref().filter(|s| !s.is_empty()) {
                payload_map.insert("script".to_string(), json!(sc));
            }
            if let Some(ms) = req.timeout_ms {
                payload_map.insert("timeoutMs".to_string(), json!(ms));
            }
            let payload = Value::Object(payload_map);
            let (st, mut val) = self.android_browser_op(&payload).await;
            let res = if (200..300).contains(&st) && val.get("ok").and_then(Value::as_bool) != Some(false) {
                if req.op == BrowserOpKind::Screenshot {
                    if let (Some(b64), Some(path)) = (
                        val.get("screenshotJpegBase64").and_then(Value::as_str),
                        shot_path.as_deref(),
                    ) {
                        match ha_types::base64_decode(b64) {
                            Ok(bytes) => {
                                if let Err(e) = ha_types::atomic_fs::atomic_write_bytes(
                                    std::path::Path::new(path),
                                    &bytes,
                                ) {
                                    Err(format!("failed to write android webview screenshot {path}: {e}"))
                                } else {
                                    if let Some(obj) = val.as_object_mut() {
                                        obj.insert("screenshotPath".to_string(), json!(path));
                                    }
                                    Ok(val)
                                }
                            }
                            Err(e) => Err(format!("invalid screenshotJpegBase64: {e}")),
                        }
                    } else {
                        Ok(val)
                    }
                } else {
                    Ok(val)
                }
            } else {
                Err(val
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("android webview browser op failed")
                    .to_string())
            };
            (res, "android-webview".to_string())
        } else {
            let r = match ha_operators::browser_bridge_op::BrowserBackendKind::from_backend_str(&backend) {
                ha_operators::browser_bridge_op::BrowserBackendKind::EgoBrowser => {
                    run_ego_browser_op(&space_name, &req, shot_path.as_deref()).await
                }
                ha_operators::browser_bridge_op::BrowserBackendKind::ChromeCdp => {
                    run_chrome_cdp_op(
                        &self.client,
                        cdp_port,
                        cdp_target_id.as_deref(),
                        &req,
                        shot_path.as_deref(),
                    )
                    .await
                }
            };
            (r, backend)
        };
        let backend = effective_backend;

        // Re-check streamTargetId after Open in case browser window just appeared
        if stream_target_id.is_none() && req.op == BrowserOpKind::Open {
            if let Some(ref rt) = zt {
                if let Ok(targets) = zterm_list_remote_window_targets(&self.client, rt, None, None).await {
                    stream_target_id = pick_browser_stream_target(&targets, &backend);
                }
            }
        }

        // Complete atomic op and check whether TakeoverPending now hands off to HumanControl
        let (post_action, final_mode, final_rev, post_snapshot_rec) = {
            let mut sessions = self.browser_bridge.sessions.lock().unwrap_or_else(|e| e.into_inner());
            if req.op == BrowserOpKind::Close || (was_new_session && req.op == BrowserOpKind::Open && exec_res.is_err()) {
                let removed = sessions.remove(&req.session_id);
                (
                    if req.op == BrowserOpKind::Close { GateAction::UnlockOpen } else { GateAction::None },
                    BrowserControlMode::AgentActive,
                    removed.as_ref().map(|r| r.arbitrator.lease_revision).unwrap_or(0),
                    removed,
                )
            } else if let Some(rec) = sessions.get_mut(&req.session_id) {
                if rec.stream_target_id.is_none() {
                    rec.stream_target_id = stream_target_id.clone();
                }
                if let Ok(ref val) = exec_res {
                    if let Some(tid) = val.get("cdpTargetId").and_then(|v| v.as_str()) {
                        rec.cdp_target_id = Some(tid.to_string());
                    }
                    if let Some(u) = val.get("url").and_then(|v| v.as_str()) {
                        rec.last_url = Some(u.to_string());
                    }
                    if let Some(t) = val.get("title").and_then(|v| v.as_str()) {
                        rec.last_title = Some(t.to_string());
                    }
                    if let Some(s) = val.get("snapshot").and_then(|v| v.as_str()) {
                        rec.last_snapshot = Some(s.to_string());
                    }
                }
                let action = rec.arbitrator.finish_agent_op(&req.request_id);
                (action, rec.arbitrator.control_mode, rec.arbitrator.lease_revision, Some(rec.clone()))
            } else {
                (GateAction::None, BrowserControlMode::AgentActive, 0, None)
            }
        };

        if req.op == BrowserOpKind::Close {
            if let (Some(ref rt), Some(ref tid)) = (&zt, &stream_target_id) {
                if let Err(err) = zterm_delete_remote_window_input_gate(
                    &self.client,
                    rt,
                    tid,
                    BROWSER_BRIDGE_APP_ID,
                    &lease_id,
                )
                .await
                {
                    eprintln!("[ha-runtime][browser_bridge] delete remote window input gate failed: {err}");
                }
            }
        } else if post_action == GateAction::UnlockOpen {
            let _ignored = self
                .apply_gate_action(
                    zt.as_ref(),
                    stream_target_id.as_deref(),
                    &lease_id,
                    GateAction::UnlockOpen,
                    Some("人工接管中"),
                )
                .await;
            if let Some(ref rec) = post_snapshot_rec {
                self.emit_takeover_request_to_zterm(zt.as_ref(), rec, None).await;
            }
        }

        match exec_res {
            Ok(val) => BrowserOpResponse {
                request_id: req.request_id,
                session_id: req.session_id,
                ok: true,
                control_mode: final_mode,
                device_id: Some(local_device_id),
                stream_target_id,
                backend: Some(backend),
                url: val.get("url").and_then(|v| v.as_str()).map(String::from),
                title: val.get("title").and_then(|v| v.as_str()).map(String::from),
                snapshot: val.get("snapshot").and_then(|v| v.as_str()).map(String::from),
                text: val.get("text").and_then(|v| v.as_str()).map(String::from),
                screenshot_path: val
                    .get("screenshotPath")
                    .and_then(|v| v.as_str())
                    .map(String::from),
                takeover_required: final_mode == BrowserControlMode::HumanControl,
                reason: post_snapshot_rec.and_then(|r| r.arbitrator.takeover_reason),
                lease_revision: Some(final_rev),
                error: None,
            },
            Err(err) => BrowserOpResponse {
                request_id: req.request_id,
                session_id: req.session_id,
                ok: false,
                control_mode: final_mode,
                device_id: Some(local_device_id),
                stream_target_id,
                backend: Some(backend),
                url: None,
                title: None,
                snapshot: None,
                text: None,
                screenshot_path: None,
                takeover_required: final_mode == BrowserControlMode::HumanControl,
                reason: None,
                lease_revision: Some(final_rev),
                error: Some(err),
            },
        }
    }

    pub fn spawn_browser_bridge_loop(self: &Arc<Self>) {
        let rt = Arc::clone(self);
        let instance_id = format!("bb-{}", std::process::id());
        // 1. Register + periodic heartbeat + observe_only input-gate lease renewal
        let rt_hb = Arc::clone(&rt);
        let inst_hb = instance_id.clone();
        tokio::spawn(async move {
            let mut registered = false;
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(25));
            loop {
                interval.tick().await;
                let Some(zt) = load_zterm_daemon_runtime() else {
                    registered = false;
                    continue;
                };
                let caps: Vec<&str> = if ego_browser_available() {
                    vec!["ego-browser", "chrome-cdp", "remote-window-takeover"]
                } else {
                    vec!["chrome-cdp", "remote-window-takeover"]
                };
                let meta = rt_hb.build_browser_bridge_metadata();
                if !registered {
                    if zterm_register_browser_bridge(&rt_hb.client, &zt, &inst_hb, &caps, meta.clone())
                        .await
                        .is_ok()
                    {
                        registered = true;
                    }
                } else if let Ok(code) =
                    zterm_heartbeat_browser_bridge(&rt_hb.client, &zt, &inst_hb, "online", meta).await
                {
                    if code == 404 || code == 401 {
                        registered = false;
                    }
                }

                // Renew observe_only input-gates for active AgentActive sessions
                let active_leases: Vec<(String, String)> = rt_hb
                    .browser_bridge
                    .sessions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .values()
                    .filter(|s| s.arbitrator.control_mode == BrowserControlMode::AgentActive)
                    .filter_map(|s| {
                        s.stream_target_id
                            .as_ref()
                            .map(|tid| (tid.clone(), s.arbitrator.lease_id.clone()))
                    })
                    .collect();
                for (tid, lid) in active_leases {
                    if let Err(err) = zterm_set_remote_window_input_gate(
                        &rt_hb.client,
                        &zt,
                        &tid,
                        RemoteWindowInputGateMode::ObserveOnly,
                        BROWSER_BRIDGE_APP_ID,
                        &lid,
                        DEFAULT_INPUT_GATE_TTL_MS,
                        Some("Agent 正在自动操作浏览器"),
                    )
                    .await
                    {
                        eprintln!("[ha-runtime][browser_bridge] renew remote window input gate failed: {err}");
                    }
                }
            }
        });

        // 2. Inbound SSE consumer for appId=browser-bridge
        tokio::spawn(async move {
            loop {
                let Some(zt) = load_zterm_daemon_runtime() else {
                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                    continue;
                };
                let url = format!(
                    "{}/v1/messages/stream?appId={}",
                    zt.base_url.trim_end_matches('/'),
                    BROWSER_BRIDGE_APP_ID
                );
                let mut resp = match rt
                    .client
                    .get(&url)
                    .bearer_auth(&zt.local_token)
                    .header("Accept", "text/event-stream")
                    .send()
                    .await
                {
                    Ok(r) if r.status().is_success() => r,
                    _ => {
                        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                        continue;
                    }
                };
                let mut buf = String::new();
                while let Ok(Some(bytes)) = resp.chunk().await {
                    buf.push_str(&String::from_utf8_lossy(&bytes));
                    while let Some(pos) = buf.find("\n\n") {
                        let frame = buf[..pos].to_string();
                        buf.drain(..pos + 2);
                        let mut event_name = String::new();
                        let mut data_lines = Vec::new();
                        for line in frame.lines() {
                            if let Some(ev) = line.strip_prefix("event:") {
                                event_name = ev.trim().to_string();
                            } else if let Some(d) = line.strip_prefix("data:") {
                                data_lines.push(d.trim());
                            }
                        }
                        if event_name == "message" && !data_lines.is_empty() {
                            let data_str = data_lines.join("\n");
                            if let Ok(parsed) = serde_json::from_str::<Value>(&data_str) {
                                let msg_val = parsed.get("message").cloned().unwrap_or(parsed);
                                if let Ok(rec) = serde_json::from_value::<ZTermInboundRecord>(msg_val) {
                                    rt.handle_inbound_browser_bridge_message(&zt, &rec).await;
                                }
                            }
                        }
                    }
                }
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            }
        });
    }
}
