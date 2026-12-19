use super::*;
impl KernelRuntime {
    pub(super) async fn apply_gate_action(
        &self,
        zt: Option<&ZTermDaemonRuntime>,
        stream_target_id: Option<&str>,
        lease_id: &str,
        action: GateAction,
        reason: Option<&str>,
    ) -> Option<u64> {
        let (Some(rt), Some(target_id)) = (zt, stream_target_id) else {
            return None;
        };
        let mode = match action {
            GateAction::None => return None,
            GateAction::LockObserveOnly => RemoteWindowInputGateMode::ObserveOnly,
            GateAction::UnlockOpen => RemoteWindowInputGateMode::Open,
        };
        match zterm_set_remote_window_input_gate(
            &self.client,
            rt,
            target_id,
            mode,
            BROWSER_BRIDGE_APP_ID,
            lease_id,
            DEFAULT_INPUT_GATE_TTL_MS,
            reason,
        )
        .await
        {
            Ok(gate) => Some(gate.lease_revision),
            Err(_) => None,
        }
    }

    pub(super) async fn emit_takeover_request_to_zterm(
        &self,
        zt: Option<&ZTermDaemonRuntime>,
        session: &BrowserSessionRecord,
        reason: Option<String>,
    ) {
        let Some(rt) = zt else {
            return;
        };
        let Some(ref stream_target_id) = session.stream_target_id else {
            return;
        };
        let body = BrowserTakeoverRequestBody {
            device_id: rt.device_id.clone(),
            stream_target_id: stream_target_id.clone(),
            session_id: session.session_id.clone(),
            reason: reason.or_else(|| session.arbitrator.takeover_reason.clone()),
            url: session.last_url.clone(),
            title: session.last_title.clone(),
        };
        let body_val = serde_json::to_value(&body).unwrap_or_else(|_| json!({}));
        // Notify local zterm client
        let _ = zterm_send_browser_envelope(
            &self.client,
            rt,
            &rt.device_id,
            ZTERM_CLIENT_APP_ID,
            BROWSER_TAKEOVER_REQUEST_TOPIC,
            body_val.clone(),
            Some(session.session_id.clone()),
            "durable_queue",
            Some(300_000),
        )
        .await;
        // Also notify remote requester device if different
        if let Some(ref requester) = session.requester_device_id {
            if !requester.is_empty() && requester != &rt.device_id {
                let _ = zterm_send_browser_envelope(
                    &self.client,
                    rt,
                    requester,
                    ZTERM_CLIENT_APP_ID,
                    BROWSER_TAKEOVER_REQUEST_TOPIC,
                    body_val,
                    Some(session.session_id.clone()),
                    "durable_queue",
                    Some(300_000),
                )
                .await;
            }
        }
    }

    pub async fn execute_local_browser_human_input(
        &self,
        req: BrowserHumanInputRequest,
    ) -> BrowserHumanInputResponse {
        let session = {
            self.browser_bridge
                .sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&req.session_id)
                .cloned()
        };
        let Some(rec) = session else {
            return BrowserHumanInputResponse {
                request_id: req.request_id,
                session_id: req.session_id,
                ok: false,
                control_mode: BrowserControlMode::AgentActive,
                locked: false,
                error_code: Some("SESSION_NOT_FOUND".into()),
                error: Some("browser session not found".into()),
            };
        };
        if rec.arbitrator.control_mode != BrowserControlMode::HumanControl {
            return BrowserHumanInputResponse {
                request_id: req.request_id,
                session_id: req.session_id,
                ok: false,
                control_mode: rec.arbitrator.control_mode,
                locked: true,
                error_code: Some("REMOTE_WINDOW_INPUT_LOCKED_BY_APP".into()),
                error: Some(
                    "input locked while agent owns browser session; click request_takeover first"
                        .into(),
                ),
            };
        }
        let cdp_port = rec.cdp_port.unwrap_or(9222);
        let input_res = if rec.backend == "ego-browser" {
            run_ego_browser_input(&rec.space_name, &req.event).await
        } else {
            chrome_cdp_dispatch_input_op(
                &self.client,
                cdp_port,
                rec.cdp_target_id.as_deref(),
                &req.event,
            )
            .await
        };
        match input_res {
            Ok(()) => BrowserHumanInputResponse {
                request_id: req.request_id,
                session_id: req.session_id,
                ok: true,
                control_mode: BrowserControlMode::HumanControl,
                locked: false,
                error_code: None,
                error: None,
            },
            Err(err) => BrowserHumanInputResponse {
                request_id: req.request_id,
                session_id: req.session_id,
                ok: false,
                control_mode: BrowserControlMode::HumanControl,
                locked: false,
                error_code: Some("CDP_INPUT_FAILED".into()),
                error: Some(err),
            },
        }
    }

    pub async fn browser_dispatch_human_input(
        &self,
        target_device_id: Option<&str>,
        req: BrowserHumanInputRequest,
    ) -> Result<BrowserHumanInputResponse, String> {
        let zt = load_zterm_daemon_runtime();
        let target = target_device_id.map(str::trim).unwrap_or("");
        let is_local = target.is_empty()
            || target.eq_ignore_ascii_case("local")
            || zt
                .as_ref()
                .map(|r| r.device_id.eq_ignore_ascii_case(target))
                .unwrap_or(false);
        if is_local {
            return Ok(self.execute_local_browser_human_input(req).await);
        }
        // Fast path: direct Tailscale/LAN Cluster HTTP input delivery (~100ms).
        if let Some(base_url) = self.resolve_browser_peer_http_url(target) {
            let url = format!("{base_url}/api/browser/input");
            let payload = json!({
                "sessionId": req.session_id,
                "event": req.event,
            });
            if let Ok(resp) = self
                .client
                .post(&url)
                .timeout(std::time::Duration::from_secs(12))
                .json(&payload)
                .send()
                .await
            {
                if resp.status().is_success() || resp.status().as_u16() == 423 {
                    if let Ok(parsed) = resp.json::<BrowserHumanInputResponse>().await {
                        return Ok(parsed);
                    }
                }
            }
        }
        let Some(rt) = zt else {
            return Err("zterm-daemon is not available locally".into());
        };
        let req_id = req.request_id.clone();
        let (tx, rx) = oneshot::channel();
        {
            self.browser_bridge
                .pending_remote_inputs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(req_id.clone(), tx);
        }
        let send_res = zterm_send_browser_envelope(
            &self.client,
            &rt,
            target,
            BROWSER_BRIDGE_APP_ID,
            BROWSER_INPUT_REQ_TOPIC,
            serde_json::to_value(&req).unwrap_or_else(|_| json!({})),
            Some(req_id.clone()),
            "fail_fast",
            Some(20_000),
        )
        .await;
        match send_res {
            Err(err) => {
                self.browser_bridge
                    .pending_remote_inputs
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                return Err(format!("failed to send input to {target}: {err}"));
            }
            Ok(res) if !res.ok => {
                self.browser_bridge
                    .pending_remote_inputs
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                return Err(format!(
                    "zterm input delivery to {target} failed: status={}",
                    res.status
                ));
            }
            Ok(_) => {}
        }
        match tokio::time::timeout(std::time::Duration::from_secs(35), rx).await {
            Ok(Ok(resp)) => Ok(resp),
            Ok(Err(_)) => Err("remote browser input channel closed".into()),
            Err(_) => {
                self.browser_bridge
                    .pending_remote_inputs
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                Err(format!("remote browser input timed out on {target}"))
            }
        }
    }

    pub async fn browser_send_takeover_intent(
        &self,
        target_device_id: Option<&str>,
        intent: BrowserTakeoverIntentBody,
    ) -> Result<Value, String> {
        let zt = load_zterm_daemon_runtime();
        let target = target_device_id.map(str::trim).unwrap_or("");
        let is_local = target.is_empty()
            || target.eq_ignore_ascii_case("local")
            || zt
                .as_ref()
                .map(|r| r.device_id.eq_ignore_ascii_case(target))
                .unwrap_or(false);
        if is_local {
            let mode = self.handle_browser_takeover_intent(zt.as_ref(), intent).await?;
            return Ok(json!({ "ok": true, "controlMode": mode, "routed": "local" }));
        }
        let Some(rt) = zt else {
            return Err("zterm-daemon is not available locally".into());
        };
        let res = zterm_send_browser_envelope(
            &self.client,
            &rt,
            target,
            BROWSER_BRIDGE_APP_ID,
            BROWSER_TAKEOVER_INTENT_TOPIC,
            serde_json::to_value(&intent).unwrap_or_else(|_| json!({})),
            Some(intent.session_id.clone()),
            "fail_fast",
            Some(30_000),
        )
        .await?;
        if !res.ok {
            return Err(format!(
                "takeover intent delivery to {target} failed: status={}",
                res.status
            ));
        }
        Ok(json!({ "ok": true, "routed": "zterm", "targetDeviceId": target, "status": res.status }))
    }

    pub async fn browser_wait_takeover_resume(
        &self,
        session_id: &str,
        timeout_secs: u64,
    ) -> Result<BrowserTakeoverResumedBody, String> {
        let (tx, rx) = oneshot::channel();
        {
            self.browser_bridge
                .pending_takeover_resumes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(session_id.to_string())
                .or_default()
                .push(tx);
        }
        let dur = std::time::Duration::from_secs(timeout_secs.clamp(5, 1800));
        match tokio::time::timeout(dur, rx).await {
            Ok(Ok(resumed)) => Ok(resumed),
            Ok(Err(_)) => Err("takeover resume channel closed".into()),
            Err(_) => Err(format!(
                "timed out after {}s waiting for human to release browser session `{session_id}` back to agent",
                dur.as_secs()
            )),
        }
    }

    pub async fn handle_browser_takeover_intent(
        &self,
        zt: Option<&ZTermDaemonRuntime>,
        intent: BrowserTakeoverIntentBody,
    ) -> Result<BrowserControlMode, String> {
        let (mode, action, session_snap, takeover_plan) = {
            let mut sessions = self.browser_bridge.sessions.lock().unwrap_or_else(|e| e.into_inner());
            let Some(rec) = sessions.get_mut(&intent.session_id) else {
                return Err(format!("unknown browser session: {}", intent.session_id));
            };
            if rec.stream_target_id.is_none() && !intent.stream_target_id.is_empty() {
                rec.stream_target_id = Some(intent.stream_target_id.clone());
            }
            use ha_operators::subjects::s9_edge_channels::{
                s9_browser_takeover_plan, BrowserControlPlanMode, BrowserTakeoverPlanAction,
                BrowserTakeoverPlanRequest, DEFAULT_S9_BROWSER_TAKEOVER_POLICY_TABLE,
            };
            use pipeline_runtime::ontology::CompositeChip;
            let plan_action = match intent.action {
                BrowserTakeoverIntentAction::RequestTakeover => {
                    BrowserTakeoverPlanAction::RequestTakeover
                }
                BrowserTakeoverIntentAction::ReleaseToAgent => {
                    BrowserTakeoverPlanAction::ReleaseToAgent
                }
                BrowserTakeoverIntentAction::Cancel => BrowserTakeoverPlanAction::Cancel,
            };
            let current_mode = match rec.arbitrator.control_mode {
                ha_operators::browser_bridge_op::BrowserControlMode::AgentActive => BrowserControlPlanMode::AgentActive,
                ha_operators::browser_bridge_op::BrowserControlMode::HumanControl => BrowserControlPlanMode::HumanControl,
                ha_operators::browser_bridge_op::BrowserControlMode::TakeoverPending => {
                    BrowserControlPlanMode::TakeoverPending
                }
            };
            let takeover_plan = s9_browser_takeover_plan()
                .run(
                    &DEFAULT_S9_BROWSER_TAKEOVER_POLICY_TABLE,
                    BrowserTakeoverPlanRequest {
                        action: plan_action,
                        in_flight_op: rec.arbitrator.in_flight_op_id.is_some(),
                        current_mode,
                    },
                )
                .expect("S9_BROWSER_TAKEOVER_PLAN must plan valid takeover intents");
            let (m, a) = match plan_action {
                BrowserTakeoverPlanAction::RequestTakeover => {
                    rec.arbitrator.request_human_takeover(Some("用户主动请求接管".into()))
                }
                BrowserTakeoverPlanAction::ReleaseToAgent => rec.arbitrator.release_to_agent(),
                BrowserTakeoverPlanAction::Cancel => rec.arbitrator.cancel_takeover(),
            };
            (m, a, rec.clone(), takeover_plan)
        };

        let new_rev = self
            .apply_gate_action(
                zt,
                session_snap.stream_target_id.as_deref(),
                &session_snap.arbitrator.lease_id,
                action,
                ha_operators::browser_bridge_op::browser_control_mode_reason(mode),
            )
            .await
            .unwrap_or(session_snap.arbitrator.lease_revision);

        if let Some(rec) = self
            .browser_bridge
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&intent.session_id)
        {
            rec.arbitrator.lease_revision = new_rev;
        }

        if takeover_plan.requires_fresh_snapshot {
            // Capture fresh state after human takeover so Agent resumes with up-to-date URL/title/snapshot
            let mut fresh_url = session_snap.last_url.clone();
            let mut fresh_title = session_snap.last_title.clone();
            let mut fresh_snapshot = session_snap.last_snapshot.clone();
            let snap_req = BrowserOpRequest {
                request_id: format!("resume-snap-{}", Uuid::new_v4()),
                session_id: session_snap.session_id.clone(),
                op: BrowserOpKind::Snapshot,
                url: None,
                selector: None,
                text: None,
                script: None,
                timeout_ms: Some(10_000),
                reason: None,
                space_name: Some(session_snap.space_name.clone()),
                cdp_port: session_snap.cdp_port,
                requester_device_id: session_snap.requester_device_id.clone(),
            };
            let fresh_res = if session_snap.backend == "ego-browser" {
                run_ego_browser_op(&session_snap.space_name, &snap_req, None).await
            } else {
                run_chrome_cdp_op(
                    &self.client,
                    session_snap.cdp_port.unwrap_or(9222),
                    session_snap.cdp_target_id.as_deref(),
                    &snap_req,
                    None,
                )
                .await
            };
            if let Ok(val) = fresh_res {
                if let Some(u) = val.get("url").and_then(|v| v.as_str()) {
                    fresh_url = Some(u.to_string());
                }
                if let Some(t) = val.get("title").and_then(|v| v.as_str()) {
                    fresh_title = Some(t.to_string());
                }
                if let Some(s) = val.get("snapshot").and_then(|v| v.as_str()) {
                    fresh_snapshot = Some(s.to_string());
                }
            }

            let resumed = BrowserTakeoverResumedBody {
                device_id: zt.map(|r| r.device_id.clone()).unwrap_or_else(|| "local".into()),
                session_id: session_snap.session_id.clone(),
                stream_target_id: session_snap
                    .stream_target_id
                    .clone()
                    .unwrap_or_else(|| intent.stream_target_id.clone()),
                url: fresh_url,
                title: fresh_title,
                snapshot: fresh_snapshot,
                lease_revision: new_rev,
            };

            // Wake local waiters
            if let Some(waiters) = self
                .browser_bridge
                .pending_takeover_resumes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&session_snap.session_id)
            {
                for tx in waiters {
                    let _ = tx.send(resumed.clone());
                }
            }

            // Notify remote calling Agent if session was opened from another device
            if let (Some(rt), Some(ref requester)) = (zt, &session_snap.requester_device_id) {
                if !requester.is_empty() && requester != &rt.device_id {
                    let _ = zterm_send_browser_envelope(
                        &self.client,
                        rt,
                        requester,
                        BROWSER_BRIDGE_APP_ID,
                        BROWSER_TAKEOVER_RESUMED_TOPIC,
                        serde_json::to_value(&resumed).unwrap_or_else(|_| json!({})),
                        Some(session_snap.session_id.clone()),
                        "durable_queue",
                        Some(120_000),
                    )
                    .await;
                }
            }
        }

        Ok(mode)
    }

    pub(super) async fn handle_inbound_browser_bridge_message(
        self: &Arc<Self>,
        zt: &ZTermDaemonRuntime,
        rec: &ZTermInboundRecord,
    ) {
        let topic = rec.envelope.topic.as_str();
        let body = &rec.envelope.body;
        let sender_dev = rec.sender_device_id.clone();

        match topic {
            BROWSER_OP_REQ_TOPIC => {
                if let Ok(mut req) = serde_json::from_value::<BrowserOpRequest>(body.clone()) {
                    if req.requester_device_id.is_none() && !sender_dev.is_empty() {
                        req.requester_device_id = Some(sender_dev.clone());
                    }
                    let rt_clone = Arc::clone(self);
                    let zt_clone = zt.clone();
                    let reply_dev = sender_dev.clone();
                    tokio::spawn(async move {
                        let resp = rt_clone.execute_local_browser_op(req).await;
                        let corr = resp.request_id.clone();
                        let payload = serde_json::to_value(&resp).unwrap_or_else(|_| json!({}));
                        let _ = zterm_send_browser_envelope(
                            &rt_clone.client,
                            &zt_clone,
                            &reply_dev,
                            BROWSER_BRIDGE_APP_ID,
                            BROWSER_OP_RESP_TOPIC,
                            payload,
                            Some(corr),
                            "fail_fast",
                            Some(30_000),
                        )
                        .await;
                    });
                }
            }
            BROWSER_OP_RESP_TOPIC => {
                if let Ok(resp) = serde_json::from_value::<BrowserOpResponse>(body.clone()) {
                    let tx = self
                        .browser_bridge
                        .pending_remote_ops
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&resp.request_id);
                    if let Some(tx) = tx {
                        let _ = tx.send(resp);
                    }
                }
            }
            BROWSER_FRAME_REQ_TOPIC => {
                if let Ok(req) = serde_json::from_value::<BrowserFrameRequest>(body.clone()) {
                    let rt_clone = Arc::clone(self);
                    let zt_clone = zt.clone();
                    let reply_dev = sender_dev.clone();
                    tokio::spawn(async move {
                        let resp = rt_clone.execute_local_browser_frame(req).await;
                        let corr = resp.request_id.clone();
                        let payload = serde_json::to_value(&resp).unwrap_or_else(|_| json!({}));
                        let _ = zterm_send_browser_envelope(
                            &rt_clone.client,
                            &zt_clone,
                            &reply_dev,
                            BROWSER_BRIDGE_APP_ID,
                            BROWSER_FRAME_RESP_TOPIC,
                            payload,
                            Some(corr),
                            "fail_fast",
                            Some(20_000),
                        )
                        .await;
                    });
                }
            }
            BROWSER_FRAME_RESP_TOPIC => {
                if let Ok(resp) = serde_json::from_value::<BrowserFrameResponse>(body.clone()) {
                    let tx = self
                        .browser_bridge
                        .pending_remote_frames
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&resp.request_id);
                    if let Some(tx) = tx {
                        let _ = tx.send(resp);
                    }
                }
            }
            BROWSER_INPUT_REQ_TOPIC => {
                if let Ok(req) = serde_json::from_value::<BrowserHumanInputRequest>(body.clone()) {
                    let rt_clone = Arc::clone(self);
                    let zt_clone = zt.clone();
                    let reply_dev = sender_dev.clone();
                    tokio::spawn(async move {
                        let resp = rt_clone.execute_local_browser_human_input(req).await;
                        let corr = resp.request_id.clone();
                        let payload = serde_json::to_value(&resp).unwrap_or_else(|_| json!({}));
                        let _ = zterm_send_browser_envelope(
                            &rt_clone.client,
                            &zt_clone,
                            &reply_dev,
                            BROWSER_BRIDGE_APP_ID,
                            BROWSER_INPUT_RESP_TOPIC,
                            payload,
                            Some(corr),
                            "fail_fast",
                            Some(15_000),
                        )
                        .await;
                    });
                }
            }
            BROWSER_INPUT_RESP_TOPIC => {
                if let Ok(resp) = serde_json::from_value::<BrowserHumanInputResponse>(body.clone()) {
                    let tx = self
                        .browser_bridge
                        .pending_remote_inputs
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&resp.request_id);
                    if let Some(tx) = tx {
                        let _ = tx.send(resp);
                    }
                }
            }
            BROWSER_TAKEOVER_INTENT_TOPIC => {
                if let Ok(intent) = serde_json::from_value::<BrowserTakeoverIntentBody>(body.clone()) {
                    let rt_clone = Arc::clone(self);
                    let zt_clone = zt.clone();
                    tokio::spawn(async move {
                        let _ = rt_clone
                            .handle_browser_takeover_intent(Some(&zt_clone), intent)
                            .await;
                    });
                }
            }
            BROWSER_TAKEOVER_RESUMED_TOPIC => {
                if let Ok(resumed) = serde_json::from_value::<BrowserTakeoverResumedBody>(body.clone()) {
                    if let Some(waiters) = self
                        .browser_bridge
                        .pending_takeover_resumes
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&resumed.session_id)
                    {
                        for tx in waiters {
                            let _ = tx.send(resumed.clone());
                        }
                    }
                }
            }
            _ => {}
        }
        let _ = zterm_consume_message(&self.client, zt, &rec.message_id).await;
    }

}
