use super::*;
use ha_operators::web_search_op::{
    decide_remote_route_attempt, plan_local_fallback_chain, validate_web_content_length,
    LocalFallbackKind, LocalFallbackMode, RemoteAttemptDecision, WebContentKind,
    WebContentLengthVerdict,
};
impl KernelRuntime {
    pub(crate) async fn discover_online_remote_search_nodes(&self) -> Vec<OnlineRemoteNode> {
        let Some(rt) = load_zterm_daemon_runtime() else {
            return Vec::new();
        };
        let Ok(dir) = zterm_directory(&self.client, &rt, None).await else {
            return Vec::new();
        };
        let devices = dir
            .get("directory")
            .and_then(|d| d.get("devices"))
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        devices
            .into_iter()
            .filter_map(|dev| {
                let device_id = dev
                    .get("deviceId")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())?
                    .to_string();
                if device_id == rt.device_id {
                    return None;
                }
                let online = dev
                    .get("daemon")
                    .and_then(|d| d.get("presence"))
                    .and_then(|p| p.get("connected"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if !online {
                    return None;
                }
                let raw_name = dev
                    .get("deviceName")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&device_id);
                let device_name = raw_name
                    .split('|')
                    .next()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&device_id)
                    .to_string();
                let apps = dev
                    .get("daemon")
                    .and_then(|d| d.get("apps"))
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                let has_browser_bridge = apps.iter().any(|a| {
                    a.get("appId").and_then(|v| v.as_str()) == Some("browser-bridge")
                        && a.get("status").and_then(|v| v.as_str()) != Some("offline")
                });
                Some(OnlineRemoteNode {
                    device_id,
                    device_name,
                    has_browser_bridge,
                })
            })
            .collect()
    }

    async fn fetch_via_local_http_readers(
        &self,
        url: &str,
        timeout_ms: u64,
    ) -> Result<ExtractedPage, String> {
        let timeout = Duration::from_millis(timeout_ms.clamp(4_000, 30_000));
        let readers = [
            ("defuddle", format!("https://defuddle.md/{url}")),
            ("jina_reader", format!("https://r.jina.ai/{url}")),
        ];
        let mut last_err = String::new();
        for (label, reader_url) in readers {
            match self
                .client
                .get(&reader_url)
                .timeout(timeout)
                .header("User-Agent", "HumanAgent/1.0")
                .send()
                .await
            {
                Ok(resp) => {
                    let status = resp.status();
                    if !status.is_success() {
                        last_err = format!("{label} HTTP {}", status.as_u16());
                        continue;
                    }
                    match resp.text().await {
                        Ok(body) => {
                            let trimmed = body.trim();
                            if validate_web_content_length(WebContentKind::HttpReader, trimmed)
                                == WebContentLengthVerdict::TooShort
                            {
                                last_err = format!("{label} returned short content");
                                continue;
                            }
                            if let Some(reason) = detect_block_reason(url, "", trimmed) {
                                last_err = format!("{label} {reason}");
                                continue;
                            }
                            return Ok(ExtractedPage {
                                url: url.to_string(),
                                title: String::new(),
                                text: trimmed.chars().take(MAX_READABLE_CHARS).collect(),
                                source: label.to_string(),
                                links: Vec::new(),
                            });
                        }
                        Err(e) => last_err = format!("{label} read error: {e}"),
                    }
                }
                Err(e) => last_err = format!("{label} request error: {e}"),
            }
        }
        Err(last_err)
    }

    /// Zero-dependency local direct HTTP fetch + pure Rust HTML extraction fallback.
    async fn fetch_via_local_direct_http(
        &self,
        url: &str,
        timeout_ms: u64,
    ) -> Result<ExtractedPage, String> {
        let timeout = Duration::from_millis(timeout_ms.clamp(4_000, 25_000));
        let resp = self
            .client
            .get(url)
            .timeout(timeout)
            .header(
                "User-Agent",
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36",
            )
            .header("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")
            .header("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8")
            .send()
            .await
            .map_err(|e| format!("direct_http request error: {e}"))?;
        let final_url = resp.url().to_string();
        let status = resp.status();
        if !status.is_success() {
            return Err(format!("direct_http HTTP {}", status.as_u16()));
        }
        let body = resp
            .text()
            .await
            .map_err(|e| format!("direct_http read error: {e}"))?;
        let extracted = extract_readable_from_html(&body);
        if validate_web_content_length(WebContentKind::ExtractedPage, &extracted.text)
            == WebContentLengthVerdict::TooShort
        {
            return Err("direct_http extracted empty or too short content".into());
        }
        let links: Vec<Value> = extracted
            .links
            .into_iter()
            .map(|l| json!({ "title": l.title, "url": l.url }))
            .collect();
        Ok(ExtractedPage {
            url: final_url,
            title: extracted.title,
            text: extracted.text,
            source: "direct_http_html".to_string(),
            links,
        })
    }

    pub(super) async fn run_local_search_fallback_chain(
        &self,
        url: &str,
        wait_selector: Option<&str>,
        timeout_ms: u64,
        has_ego: bool,
        has_system_chrome: bool,
    ) -> Result<(ExtractedPage, &'static str), String> {
        let mut errors = Vec::new();
        let chain =
            plan_local_fallback_chain(LocalFallbackMode::Search, has_ego, has_system_chrome);

        for kind in chain {
            let res = match kind {
                LocalFallbackKind::EgoBrowser => {
                    run_local_ego_extract(url, wait_selector, timeout_ms).await
                }
                LocalFallbackKind::SystemChrome => {
                    run_local_system_chrome_extract(url, timeout_ms).await
                }
                LocalFallbackKind::HttpReader => {
                    self.fetch_via_local_http_readers(url, timeout_ms).await
                }
                LocalFallbackKind::DirectHttp => {
                    self.fetch_via_local_direct_http(url, timeout_ms).await
                }
            };
            match res {
                Ok(page) => return Ok((page, kind.route_kind())),
                Err(e) => errors.push(format!("{}:{e}", kind.err_prefix())),
            }
        }

        Err(errors.join(" | "))
    }

    pub(super) fn maybe_commit_learned_route_to_stream_memory(
        &self,
        project_id: &str,
        task_id: &str,
        domain: &str,
        device_id: &str,
        device_name: &str,
        route_kind: &str,
        was_new_overseas_vps: bool,
        was_new_remote_site: bool,
    ) {
        if !was_new_overseas_vps && !was_new_remote_site {
            return;
        }
        let title = format!("海外搜索路由记忆：{domain} -> {device_name}");
        let content = format!(
            "网站 `{domain}` 已验证可通过远端 VPS `{device_name}`（deviceId=`{device_id}`，通道=`{route_kind}`）成功访问；该远端节点已标记具备国外网站搜索能力，后续访问 `{domain}` 将优先走该远端路由。持久记忆文件：`{}`。",
            search_route_memory_path(&self.config.data_root).display()
        );
        self.record_checkpoint_to_stream_memory(
            project_id,
            task_id,
            &format!("mem-search-route-{domain}-{device_id}"),
            &title,
            &content,
        );
    }

    pub async fn execute_web_fetch(
        &self,
        task_id: &str,
        project_id: &str,
        args: &Value,
    ) -> Value {
        let raw_url = args
            .get("url")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        if raw_url.is_empty() {
            return json!({ "ok": false, "error": "web.fetch requires non-empty `url`" });
        }
        let url = if raw_url.starts_with("http://") || raw_url.starts_with("https://") {
            raw_url.to_string()
        } else {
            format!("https://{raw_url}")
        };
        let domain = extract_domain(&url).unwrap_or_else(|| "unknown".into());
        let use_browser = args
            .get("useBrowser")
            .or_else(|| args.get("use_browser"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let skip_browser = args
            .get("noBrowser")
            .or_else(|| args.get("no_browser"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let forced_device = args
            .get("device")
            .or_else(|| args.get("deviceId"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let timeout_ms = args
            .get("timeoutMs")
            .and_then(|v| v.as_u64())
            .unwrap_or(20_000)
            .clamp(5_000, 60_000);

        let mut mem = load_search_route_memory(&self.config.data_root);
        let online_nodes = self.discover_online_remote_search_nodes().await;
        let routes = plan_execution_routes(&domain, &mem, &online_nodes, forced_device);
        let has_ego = !skip_browser && ego_browser_available();
        let has_system_chrome = !skip_browser && resolve_system_browser_bin().is_some();
        let mut attempts: Vec<Value> = Vec::new();
        let mut local_failed_first = false;
        let mut remote_tried = 0usize;
        let mut memory_dirty = false;

        for route in routes {
            match route {
                ExecutionRoute::Local => {
                    // Tier 1: fast headless HTTP readers unless browser explicitly requested
                    if !use_browser {
                        match self.fetch_via_local_http_readers(&url, timeout_ms).await {
                            Ok(page) => {
                                record_local_success(&mut mem, &domain, "local_http_reader", now_ms());
                                let _ = save_search_route_memory(&self.config.data_root, &mem);
                                return json!({
                                    "ok": true,
                                    "url": page.url,
                                    "domain": domain,
                                    "route": "local_http_reader",
                                    "source": page.source,
                                    "title": page.title,
                                    "content": page.text,
                                    "memoryUpdated": true,
                                    "attempts": attempts,
                                });
                            }
                            Err(err) => {
                                attempts.push(json!({
                                    "route": "local_http_reader",
                                    "ok": false,
                                    "reason": err,
                                }));
                            }
                        }
                    }
                    // Tier 2: local ego-browser -> Tier 3: system headless Chrome -> Tier 4: zero-dep direct HTTP
                    let local_candidates = plan_local_fallback_chain(
                        LocalFallbackMode::FetchTier2,
                        has_ego,
                        has_system_chrome,
                    );

                    for kind_enum in local_candidates {
                        let kind = kind_enum.route_kind();
                        let res = match kind_enum {
                            LocalFallbackKind::EgoBrowser => {
                                run_local_ego_extract(&url, None, timeout_ms).await
                            }
                            LocalFallbackKind::SystemChrome => {
                                run_local_system_chrome_extract(&url, timeout_ms).await
                            }
                            LocalFallbackKind::DirectHttp => {
                                self.fetch_via_local_direct_http(&url, timeout_ms).await
                            }
                            LocalFallbackKind::HttpReader => {
                                self.fetch_via_local_http_readers(&url, timeout_ms).await
                            }
                        };
                        match res {
                            Ok(page) => {
                                if let Some(blocked) = detect_block_reason(&page.url, &page.title, &page.text) {
                                    local_failed_first = true;
                                    record_local_network_failure(&mut mem, &domain, &blocked, now_ms());
                                    memory_dirty = true;
                                    attempts.push(json!({
                                        "route": kind,
                                        "ok": false,
                                        "reason": blocked,
                                    }));
                                } else if validate_web_content_length(
                                    WebContentKind::ExtractedPage,
                                    &page.text,
                                ) == WebContentLengthVerdict::Accept
                                {
                                    record_local_success(&mut mem, &domain, kind, now_ms());
                                    let _ = save_search_route_memory(&self.config.data_root, &mem);
                                    return json!({
                                        "ok": true,
                                        "url": page.url,
                                        "domain": domain,
                                        "route": kind,
                                        "source": page.source,
                                        "title": page.title,
                                        "content": page.text,
                                        "links": page.links,
                                        "memoryUpdated": true,
                                        "attempts": attempts,
                                    });
                                } else {
                                    attempts.push(json!({
                                        "route": kind,
                                        "ok": false,
                                        "reason": "empty_page_content",
                                    }));
                                }
                            }
                            Err(err) => {
                                if is_network_or_geo_block_error(&err) {
                                    local_failed_first = true;
                                    record_local_network_failure(&mut mem, &domain, &err, now_ms());
                                    memory_dirty = true;
                                }
                                attempts.push(json!({
                                    "route": kind,
                                    "ok": false,
                                    "reason": err,
                                }));
                            }
                        }
                    }
                }
                ExecutionRoute::Remote {
                    device_id,
                    device_name,
                    reason: route_reason,
                    ..
                } => {
                    if decide_remote_route_attempt(remote_tried)
                        == RemoteAttemptDecision::SkipBudgetExhausted
                    {
                        continue;
                    }
                    remote_tried += 1;
                    let was_overseas_before = mem
                        .vps_nodes
                        .get(&device_id)
                        .map(|v| v.overseas_capable)
                        .unwrap_or(false);
                    let was_remote_site_before = mem
                        .sites
                        .get(&domain)
                        .map(|s| s.requires_remote)
                        .unwrap_or(false);

                    match run_remote_vps_extract(&device_id, &url, None, timeout_ms).await {
                        Ok((page, route_kind)) => {
                            if let Some(blocked) = detect_block_reason(&page.url, &page.title, &page.text) {
                                record_remote_failure(&mut mem, &device_id, &device_name, &blocked, now_ms());
                                memory_dirty = true;
                                attempts.push(json!({
                                    "route": format!("{route_kind}:{device_id}"),
                                    "ok": false,
                                    "reason": blocked,
                                }));
                                continue;
                            }
                            if validate_web_content_length(
                                WebContentKind::ExtractedPage,
                                &page.text,
                            ) == WebContentLengthVerdict::TooShort
                            {
                                record_remote_failure(&mut mem, &device_id, &device_name, "empty_page_content", now_ms());
                                memory_dirty = true;
                                attempts.push(json!({
                                    "route": format!("{route_kind}:{device_id}"),
                                    "ok": false,
                                    "reason": "empty_page_content",
                                }));
                                continue;
                            }
                            let mark_overseas = local_failed_first || is_overseas_domain(&domain);
                            record_remote_success(
                                &mut mem,
                                &domain,
                                &device_id,
                                &device_name,
                                &route_kind,
                                mark_overseas,
                                now_ms(),
                            );
                            let _ = save_search_route_memory(&self.config.data_root, &mem);
                            let is_overseas_now = mem
                                .vps_nodes
                                .get(&device_id)
                                .map(|v| v.overseas_capable)
                                .unwrap_or(false);
                            let is_remote_site_now = mem
                                .sites
                                .get(&domain)
                                .map(|s| s.requires_remote)
                                .unwrap_or(false);
                            self.maybe_commit_learned_route_to_stream_memory(
                                project_id,
                                task_id,
                                &domain,
                                &device_id,
                                &device_name,
                                &route_kind,
                                is_overseas_now && !was_overseas_before,
                                is_remote_site_now && !was_remote_site_before,
                            );
                            return json!({
                                "ok": true,
                                "url": page.url,
                                "domain": domain,
                                "route": format!("{route_kind}:{device_id}"),
                                "remoteDevice": device_id,
                                "remoteDeviceName": device_name,
                                "routeReason": route_reason,
                                "source": page.source,
                                "title": page.title,
                                "content": page.text,
                                "links": page.links,
                                "memoryUpdated": true,
                                "attempts": attempts,
                            });
                        }
                        Err(err) => {
                            record_remote_failure(&mut mem, &device_id, &device_name, &err, now_ms());
                            memory_dirty = true;
                            attempts.push(json!({
                                "route": format!("remote:{device_id}"),
                                "ok": false,
                                "reason": err,
                            }));
                        }
                    }
                }
            }
        }

        if memory_dirty {
            let _ = save_search_route_memory(&self.config.data_root, &mem);
        }
        json!({
            "ok": false,
            "url": url,
            "domain": domain,
            "error": "all local and remote routes failed to fetch page",
            "attempts": attempts,
            "onlineRemoteNodes": online_nodes,
        })
    }
}
