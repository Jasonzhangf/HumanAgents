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
        let (zt, target, is_local) = resolve_browser_target_routing(target_device_id);
        if is_local {
            return Ok(self.execute_local_browser_op(req).await);
        }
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
        let wait_ms = req.timeout_ms.unwrap_or(35_000).clamp(5_000, 180_000) + 10_000;
        let req_id = req.request_id.clone();
        let body = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
        self.zterm_browser_rpc_roundtrip(
            &self.browser_bridge.pending_remote_ops,
            ZtermBrowserRpcSpec {
                rt: &rt,
                target,
                topic: BROWSER_OP_REQ_TOPIC,
                body,
                req_id,
                ttl_ms: 60_000,
                wait_ms,
                label: "browser op",
            },
        )
        .await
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
        let frame_res = match ha_operators::runtime_wire_op::classify_local_browser_backend(
            &rec.backend,
        ) {
            ha_operators::runtime_wire_op::LocalBrowserBackendKind::EgoBrowser => {
                run_ego_browser_frame(&rec.space_name, quality).await
            }
            ha_operators::runtime_wire_op::LocalBrowserBackendKind::AndroidWebview => {
                let (st, val) = self
                    .android_browser_op(&json!({ "action": "screenshot", "quality": quality }))
                    .await;
                if (200..300).contains(&st) && val.get("ok").and_then(Value::as_bool) != Some(false)
                {
                    Ok(json!({
                        "url": val.get("url").cloned().unwrap_or(Value::Null),
                        "title": val.get("title").cloned().unwrap_or(Value::Null),
                        "width": val.get("width").cloned().unwrap_or_else(|| json!(720)),
                        "height": val.get("height").cloned().unwrap_or_else(|| json!(1280)),
                        "dataBase64": val.get("screenshotJpegBase64").or_else(|| val.get("dataBase64")).cloned().unwrap_or(Value::Null),
                    }))
                } else {
                    Err(val
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("android webview frame capture failed")
                        .to_string())
                }
            }
            ha_operators::runtime_wire_op::LocalBrowserBackendKind::ChromeCdp => {
                chrome_cdp_capture_frame_op(
                    &self.client,
                    cdp_port,
                    rec.cdp_target_id.as_deref(),
                    quality,
                )
                .await
            }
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
        let (zt, target, is_local) = resolve_browser_target_routing(target_device_id);
        if is_local {
            return Ok(self.execute_local_browser_frame(req).await);
        }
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
        let body = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
        self.zterm_browser_rpc_roundtrip(
            &self.browser_bridge.pending_remote_frames,
            ZtermBrowserRpcSpec {
                rt: &rt,
                target,
                topic: BROWSER_FRAME_REQ_TOPIC,
                body,
                req_id,
                ttl_ms: 25_000,
                wait_ms: 35_000,
                label: "frame",
            },
        )
        .await
    }

}
