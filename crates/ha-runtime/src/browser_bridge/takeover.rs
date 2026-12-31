use std::sync::Arc;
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
        let mode = ha_operators::runtime_policy_tables::remote_window_input_gate_mode_for_action(
            action,
        )?;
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
        if let Err(err) = zterm_send_browser_envelope(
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
        .await
        {
            eprintln!("[ha-runtime][takeover] zterm_send_browser_envelope local failed: {err}");
        }
        // Also notify remote requester device if different
        if let Some(ref requester) = session.requester_device_id {
            if !requester.is_empty() && requester != &rt.device_id {
                if let Err(err) = zterm_send_browser_envelope(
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
                .await
                {
                    eprintln!("[ha-runtime][takeover] zterm_send_browser_envelope requester failed: {err}");
                }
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
        let input_res = match ha_operators::runtime_wire_op::classify_local_browser_backend(
            &rec.backend,
        ) {
            ha_operators::runtime_wire_op::LocalBrowserBackendKind::EgoBrowser => {
                run_ego_browser_input(&rec.space_name, &req.event).await
            }
            ha_operators::runtime_wire_op::LocalBrowserBackendKind::AndroidWebview => {
                use ha_operators::browser_bridge_op::BrowserHumanInputEvent as Ev;
                let payload_opt = match &req.event {
                    Ev::Click { x, y, .. } => Some(json!({ "action": "click", "x": x, "y": y })),
                    Ev::Move { .. } => None,
                    Ev::Wheel { delta_x, delta_y, .. } => Some(json!({ "action": "scroll", "deltaX": delta_x, "deltaY": delta_y })),
                    Ev::InsertText { text } => Some(json!({ "action": "type", "text": text })),
                    Ev::Key { text: Some(text), .. } => Some(json!({ "action": "type", "text": text })),
                    Ev::Key { key, .. } => Some(json!({ "action": "press_key", "key": key })),
                    Ev::Navigate { url } => Some(json!({ "action": "navigate", "url": url })),
                    Ev::Back => Some(json!({ "action": "back" })),
                    Ev::Forward => Some(json!({ "action": "forward" })),
                    Ev::Reload => Some(json!({ "action": "reload" })),
                };
                if let Some(payload) = payload_opt {
                    let (st, val) = self.android_browser_op(&payload).await;
                    if (200..300).contains(&st)
                        && val.get("ok").and_then(Value::as_bool) != Some(false)
                    {
                        Ok(())
                    } else {
                        Err(val
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("android webview input failed")
                            .to_string())
                    }
                } else {
                    Ok(())
                }
            }
            ha_operators::runtime_wire_op::LocalBrowserBackendKind::ChromeCdp => {
                chrome_cdp_dispatch_input_op(
                    &self.client,
                    cdp_port,
                    rec.cdp_target_id.as_deref(),
                    &req.event,
                )
                .await
            }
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
        let (zt, target, is_local) = resolve_browser_target_routing(target_device_id);
        if is_local {
            return Ok(self.execute_local_browser_human_input(req).await);
        }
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
        let body = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
        self.zterm_browser_rpc_roundtrip(
            &self.browser_bridge.pending_remote_inputs,
            ZtermBrowserRpcSpec {
                rt: &rt,
                target,
                topic: BROWSER_INPUT_REQ_TOPIC,
                body,
                req_id,
                ttl_ms: 20_000,
                wait_ms: 35_000,
                label: "input",
            },
        )
        .await
    }

    pub async fn browser_send_takeover_intent(
        &self,
        target_device_id: Option<&str>,
        intent: BrowserTakeoverIntentBody,
    ) -> Result<Value, String> {
        let (zt, target, is_local) = resolve_browser_target_routing(target_device_id);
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
                s9_browser_takeover_plan, BrowserTakeoverPlanAction,
                BrowserTakeoverPlanRequest, DEFAULT_S9_BROWSER_TAKEOVER_POLICY_TABLE,
            };
            use pipeline_runtime::ontology::CompositeChip;
            let plan_action =
                ha_operators::runtime_policy_tables::browser_takeover_plan_action_for_intent(
                    intent.action,
                );
            let current_mode =
                ha_operators::runtime_policy_tables::browser_control_plan_mode_for_mode(
                    rec.arbitrator.control_mode,
                );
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
            let fresh_res = match ha_operators::runtime_wire_op::classify_local_browser_backend(
                &session_snap.backend,
            ) {
                ha_operators::runtime_wire_op::LocalBrowserBackendKind::EgoBrowser => {
                    run_ego_browser_op(&session_snap.space_name, &snap_req, None).await
                }
                ha_operators::runtime_wire_op::LocalBrowserBackendKind::AndroidWebview => {
                    let (st, val) = self
                        .android_browser_op(&json!({ "action": "get_readable" }))
                        .await;
                    if (200..300).contains(&st)
                        && val.get("ok").and_then(Value::as_bool) != Some(false)
                    {
                        Ok(val)
                    } else {
                        Err(val
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("android webview snapshot failed")
                            .to_string())
                    }
                }
                ha_operators::runtime_wire_op::LocalBrowserBackendKind::ChromeCdp => {
                    run_chrome_cdp_op(
                        &self.client,
                        session_snap.cdp_port.unwrap_or(9222),
                        session_snap.cdp_target_id.as_deref(),
                        &snap_req,
                        None,
                    )
                    .await
                }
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
                    if let Err(_err) = tx.send(resumed.clone()) {
                        // waiter dropped
                    }
                }
            }

            // Notify remote calling Agent if session was opened from another device
            if let (Some(rt), Some(ref requester)) = (zt, &session_snap.requester_device_id) {
                if !requester.is_empty() && requester != &rt.device_id {
                    if let Err(err) = zterm_send_browser_envelope(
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
                    .await
                    {
                        eprintln!("[ha-runtime][takeover] zterm_send_browser_envelope requester resumed failed: {err}");
                    }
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

        let spawn_reply = |resp_topic: &'static str, ttl_ms: u64, fut: std::pin::Pin<Box<dyn std::future::Future<Output = (String, Value)> + Send>>| {
            let client = self.client.clone();
            let zt_clone = zt.clone();
            let reply_dev = sender_dev.clone();
            tokio::spawn(async move {
                let (corr, payload) = fut.await;
                if let Err(err) = zterm_send_browser_envelope(
                    &client,
                    &zt_clone,
                    &reply_dev,
                    BROWSER_BRIDGE_APP_ID,
                    resp_topic,
                    payload,
                    Some(corr),
                    "fail_fast",
                    Some(ttl_ms),
                )
                .await
                {
                    eprintln!("[ha-runtime][takeover] zterm_send_browser_envelope spawn_reply failed: {err}");
                }
            });
        };

        match topic {
            BROWSER_OP_REQ_TOPIC => {
                if let Ok(mut req) = serde_json::from_value::<BrowserOpRequest>(body.clone()) {
                    if req.requester_device_id.is_none() && !sender_dev.is_empty() {
                        req.requester_device_id = Some(sender_dev.clone());
                    }
                    let rt_clone = Arc::clone(self);
                    spawn_reply(BROWSER_OP_RESP_TOPIC, 30_000, Box::pin(async move {
                        let resp = rt_clone.execute_local_browser_op(req).await;
                        (resp.request_id.clone(), serde_json::to_value(&resp).unwrap_or_else(|_| json!({})))
                    }));
                }
            }
            BROWSER_OP_RESP_TOPIC => {
                if let Ok(resp) = serde_json::from_value::<BrowserOpResponse>(body.clone()) {
                    if let Some(tx) = self.browser_bridge.pending_remote_ops.lock().unwrap_or_else(|e| e.into_inner()).remove(&resp.request_id) {
                        if let Err(_err) = tx.send(resp) {
                            // requester timed out or dropped
                        }
                    }
                }
            }
            BROWSER_FRAME_REQ_TOPIC => {
                if let Ok(req) = serde_json::from_value::<BrowserFrameRequest>(body.clone()) {
                    let rt_clone = Arc::clone(self);
                    spawn_reply(BROWSER_FRAME_RESP_TOPIC, 20_000, Box::pin(async move {
                        let resp = rt_clone.execute_local_browser_frame(req).await;
                        (resp.request_id.clone(), serde_json::to_value(&resp).unwrap_or_else(|_| json!({})))
                    }));
                }
            }
            BROWSER_FRAME_RESP_TOPIC => {
                if let Ok(resp) = serde_json::from_value::<BrowserFrameResponse>(body.clone()) {
                    if let Some(tx) = self.browser_bridge.pending_remote_frames.lock().unwrap_or_else(|e| e.into_inner()).remove(&resp.request_id) {
                        if let Err(_err) = tx.send(resp) {
                            // requester timed out or dropped
                        }
                    }
                }
            }
            BROWSER_INPUT_REQ_TOPIC => {
                if let Ok(req) = serde_json::from_value::<BrowserHumanInputRequest>(body.clone()) {
                    let rt_clone = Arc::clone(self);
                    spawn_reply(BROWSER_INPUT_RESP_TOPIC, 15_000, Box::pin(async move {
                        let resp = rt_clone.execute_local_browser_human_input(req).await;
                        (resp.request_id.clone(), serde_json::to_value(&resp).unwrap_or_else(|_| json!({})))
                    }));
                }
            }
            BROWSER_INPUT_RESP_TOPIC => {
                if let Ok(resp) = serde_json::from_value::<BrowserHumanInputResponse>(body.clone()) {
                    if let Some(tx) = self.browser_bridge.pending_remote_inputs.lock().unwrap_or_else(|e| e.into_inner()).remove(&resp.request_id) {
                        if let Err(_err) = tx.send(resp) {
                            // requester timed out or dropped
                        }
                    }
                }
            }
            BROWSER_TAKEOVER_INTENT_TOPIC => {
                if let Ok(intent) = serde_json::from_value::<BrowserTakeoverIntentBody>(body.clone()) {
                    let rt_clone = Arc::clone(self);
                    let zt_clone = zt.clone();
                    tokio::spawn(async move {
                        if let Err(err) = rt_clone
                            .handle_browser_takeover_intent(Some(&zt_clone), intent)
                            .await
                        {
                            eprintln!("[ha-runtime][takeover] handle_browser_takeover_intent failed: {err}");
                        }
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
                            if let Err(_err) = tx.send(resumed.clone()) {
                                // waiter dropped
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        if let Err(err) = zterm_consume_message(&self.client, zt, &rec.message_id).await {
            eprintln!("[ha-runtime][takeover] zterm_consume_message failed: {err}");
        }
    }

}
