use super::*;
impl KernelRuntime {
    pub(crate) fn resolve_browser_peer_http_url(&self, target: &str) -> Option<String> {
        let clean = target.trim();
        if clean.is_empty() {
            return None;
        }
        let cluster = self.read_cluster();
        cluster
            .peers
            .iter()
            .find(|(k, p)| {
                p.online
                    && (k.eq_ignore_ascii_case(clean) || p.node_id.eq_ignore_ascii_case(clean))
            })
            .and_then(|(_, p)| p.endpoint_url.as_deref())
            .map(|u| u.trim().trim_end_matches('/').to_string())
            .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
    }

    pub async fn browser_exec(
        &self,
        target_device_id: Option<&str>,
        mut req: BrowserOpRequest,
    ) -> Result<BrowserOpResponse, String> {
        let zt = load_zterm_daemon_runtime();
        let target = target_device_id.map(str::trim).unwrap_or("");
        let is_local = target.is_empty()
            || target.eq_ignore_ascii_case("local")
            || zt
                .as_ref()
                .map(|r| r.device_id.eq_ignore_ascii_case(target))
                .unwrap_or(false);

        if is_local {
            return Ok(self.execute_local_browser_op(req).await);
        }

        // Fast path: direct Tailscale/LAN Cluster HTTP RPC (~150ms vs ~20s ZTerm relay).
        // When the remote peer returns a valid BrowserOpResponse JSON (ok or structured error),
        // return it directly instead of falling through to a ZTerm timeout.
        if let Some(base_url) = self.resolve_browser_peer_http_url(target) {
            let wait_ms = req.timeout_ms.unwrap_or(35_000).clamp(5_000, 180_000) + 5_000;
            let url = format!("{base_url}/api/browser/op");
            if let Ok(resp) = self
                .client
                .post(&url)
                .timeout(std::time::Duration::from_millis(wait_ms))
                .json(&req)
                .send()
                .await
            {
                if let Ok(parsed) = resp.json::<BrowserOpResponse>().await {
                    return Ok(parsed);
                }
            }
        }

        let Some(rt) = zt else {
            return Err("zterm-daemon is not available locally; cannot reach remote browser".into());
        };
        req.requester_device_id = Some(rt.device_id.clone());
        let req_id = req.request_id.clone();
        let (tx, rx) = oneshot::channel();
        {
            self.browser_bridge
                .pending_remote_ops
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(req_id.clone(), tx);
        }

        let body = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
        let send_res = zterm_send_browser_envelope(
            &self.client,
            &rt,
            target,
            BROWSER_BRIDGE_APP_ID,
            BROWSER_OP_REQ_TOPIC,
            body,
            Some(req_id.clone()),
            "fail_fast",
            Some(60_000),
        )
        .await;

        match send_res {
            Err(err) => {
                self.browser_bridge
                    .pending_remote_ops
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                return Err(format!("failed to send browser op to {target}: {err}"));
            }
            Ok(res) if !res.ok => {
                self.browser_bridge
                    .pending_remote_ops
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                return Err(format!(
                    "zterm delivery to {target} failed: status={} stage={:?} route={:?}",
                    res.status, res.stage, res.route_kind
                ));
            }
            Ok(_) => {}
        }

        let wait_ms = req.timeout_ms.unwrap_or(35_000).clamp(5_000, 180_000) + 10_000;
        match tokio::time::timeout(std::time::Duration::from_millis(wait_ms), rx).await {
            Ok(Ok(resp)) => Ok(resp),
            Ok(Err(_)) => Err("remote browser op response channel closed".into()),
            Err(_) => {
                self.browser_bridge
                    .pending_remote_ops
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                Err(format!("remote browser op timed out after {wait_ms}ms on {target}"))
            }
        }
    }

    pub async fn execute_local_browser_frame(&self, req: BrowserFrameRequest) -> BrowserFrameResponse {
        let zt = load_zterm_daemon_runtime();
        let local_device_id = zt
            .as_ref()
            .map(|r| r.device_id.clone())
            .unwrap_or_else(|| "local".to_string());
        let session = {
            self.browser_bridge
                .sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&req.session_id)
                .cloned()
        };
        let Some(rec) = session else {
            return BrowserFrameResponse {
                request_id: req.request_id,
                session_id: req.session_id,
                ok: false,
                control_mode: BrowserControlMode::AgentActive,
                device_id: Some(local_device_id),
                url: None,
                title: None,
                width: 0,
                height: 0,
                mime_type: None,
                data_base64: None,
                reason: None,
                lease_revision: 0,
                error: Some("browser session not found".into()),
            };
        };

        let quality = req.quality.unwrap_or(65);
        let cdp_port = rec.cdp_port.unwrap_or(9222);
        let frame_res = if rec.backend == "ego-browser" {
            run_ego_browser_frame(&rec.space_name, quality).await
        } else {
            chrome_cdp_capture_frame_op(
                &self.client,
                cdp_port,
                rec.cdp_target_id.as_deref(),
                quality,
            )
            .await
        };
        match frame_res {
            Ok(val) => {
                if let Some(tid) = val.get("cdpTargetId").and_then(|v| v.as_str()) {
                    if let Some(s) = self
                        .browser_bridge
                        .sessions
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get_mut(&req.session_id)
                    {
                        if s.cdp_target_id.is_none() {
                            s.cdp_target_id = Some(tid.to_string());
                        }
                        if let Some(u) = val.get("url").and_then(|v| v.as_str()) {
                            s.last_url = Some(u.to_string());
                        }
                        if let Some(t) = val.get("title").and_then(|v| v.as_str()) {
                            s.last_title = Some(t.to_string());
                        }
                    }
                }
                BrowserFrameResponse {
                    request_id: req.request_id,
                    session_id: req.session_id,
                    ok: true,
                    control_mode: rec.arbitrator.control_mode,
                    device_id: Some(local_device_id),
                    url: val.get("url").and_then(|v| v.as_str()).map(String::from),
                    title: val.get("title").and_then(|v| v.as_str()).map(String::from),
                    width: val.get("width").and_then(|v| v.as_u64()).unwrap_or(1280) as u32,
                    height: val.get("height").and_then(|v| v.as_u64()).unwrap_or(800) as u32,
                    mime_type: Some("image/jpeg".into()),
                    data_base64: val
                        .get("dataBase64")
                        .and_then(|v| v.as_str())
                        .map(String::from),
                    reason: rec.arbitrator.takeover_reason.clone(),
                    lease_revision: rec.arbitrator.lease_revision,
                    error: None,
                }
            }
            Err(err) => BrowserFrameResponse {
                request_id: req.request_id,
                session_id: req.session_id,
                ok: false,
                control_mode: rec.arbitrator.control_mode,
                device_id: Some(local_device_id),
                url: rec.last_url,
                title: rec.last_title,
                width: 0,
                height: 0,
                mime_type: None,
                data_base64: None,
                reason: rec.arbitrator.takeover_reason,
                lease_revision: rec.arbitrator.lease_revision,
                error: Some(err),
            },
        }
    }

    pub async fn browser_capture_frame(
        &self,
        target_device_id: Option<&str>,
        req: BrowserFrameRequest,
    ) -> Result<BrowserFrameResponse, String> {
        let zt = load_zterm_daemon_runtime();
        let target = target_device_id.map(str::trim).unwrap_or("");
        let is_local = target.is_empty()
            || target.eq_ignore_ascii_case("local")
            || zt
                .as_ref()
                .map(|r| r.device_id.eq_ignore_ascii_case(target))
                .unwrap_or(false);
        if is_local {
            return Ok(self.execute_local_browser_frame(req).await);
        }
        // Fast path: direct Tailscale/LAN Cluster HTTP frame fetch (~150ms, no ZTerm payload/poll delay).
        if let Some(base_url) = self.resolve_browser_peer_http_url(target) {
            let url = format!("{base_url}/api/browser/frame");
            let mut query_params: Vec<(&str, String)> =
                vec![("sessionId", req.session_id.clone())];
            if let Some(q) = req.quality {
                query_params.push(("quality", q.to_string()));
            }
            if let Ok(resp) = self
                .client
                .get(&url)
                .query(&query_params)
                .timeout(std::time::Duration::from_secs(15))
                .send()
                .await
            {
                if resp.status().is_success() {
                    if let Ok(parsed) = resp.json::<BrowserFrameResponse>().await {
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
                .pending_remote_frames
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(req_id.clone(), tx);
        }
        let send_res = zterm_send_browser_envelope(
            &self.client,
            &rt,
            target,
            BROWSER_BRIDGE_APP_ID,
            BROWSER_FRAME_REQ_TOPIC,
            serde_json::to_value(&req).unwrap_or_else(|_| json!({})),
            Some(req_id.clone()),
            "fail_fast",
            Some(25_000),
        )
        .await;
        match send_res {
            Err(err) => {
                self.browser_bridge
                    .pending_remote_frames
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                return Err(format!("failed to request frame from {target}: {err}"));
            }
            Ok(res) if !res.ok => {
                self.browser_bridge
                    .pending_remote_frames
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                return Err(format!(
                    "zterm frame delivery to {target} failed: status={}",
                    res.status
                ));
            }
            Ok(_) => {}
        }
        match tokio::time::timeout(std::time::Duration::from_secs(35), rx).await {
            Ok(Ok(resp)) => Ok(resp),
            Ok(Err(_)) => Err("remote browser frame channel closed".into()),
            Err(_) => {
                self.browser_bridge
                    .pending_remote_frames
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                Err(format!("remote browser frame timed out on {target}"))
            }
        }
    }

}
