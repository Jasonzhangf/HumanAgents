use super::*;
use ha_operators::web_search_op::{decide_remote_route_attempt, RemoteAttemptDecision};
impl KernelRuntime {
    pub async fn execute_web_search(
        &self,
        task_id: &str,
        project_id: &str,
        args: &Value,
    ) -> Value {
        if args.get("cleanup").and_then(|v| v.as_bool()) == Some(true) {
            return self.cleanup_web_search_resources().await;
        }

        let mut mem = load_search_route_memory(&self.config.data_root);
        let online_nodes = self.discover_online_remote_search_nodes().await;
        let system_browser = resolve_system_browser_bin();

        if args.get("inspectRoutes").and_then(|v| v.as_bool()) == Some(true) {
            return json!({
                "ok": true,
                "memoryPath": search_route_memory_path(&self.config.data_root).display().to_string(),
                "localEgoBrowserAvailable": ego_browser_available(),
                "localSystemBrowserBin": system_browser,
                "zeroDepDirectHttpFallback": true,
                "onlineRemoteNodes": online_nodes,
                "routeMemory": mem,
            });
        }

        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        if query.is_empty() {
            return json!({
                "ok": false,
                "error": "web.search requires non-empty `query` (or `inspectRoutes: true` / `cleanup: true`)",
            });
        }

        let intent = SearchIntent::parse(args.get("intent").and_then(|v| v.as_str()), query);
        let explicit_engines: Option<Vec<SearchEngineId>> = args
            .get("engines")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().and_then(SearchEngineId::parse))
                    .collect::<Vec<_>>()
            })
            .filter(|v| !v.is_empty());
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
        let max_engines = args
            .get("maxEngines")
            .and_then(|v| v.as_u64())
            .unwrap_or(3)
            .clamp(1, 5) as usize;
        let skip_browser = args
            .get("noBrowser")
            .or_else(|| args.get("no_browser"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let plan = build_search_plan(query, intent, explicit_engines.as_deref());
        let has_ego = !skip_browser && ego_browser_available();
        let has_system_chrome = !skip_browser && system_browser.is_some();
        let mut attempts: Vec<Value> = Vec::new();
        let mut memory_dirty = false;

        for step in plan.into_iter().take(max_engines) {
            let routes = plan_execution_routes(&step.domain, &mem, &online_nodes, forced_device);
            let mut local_failed_first = false;
            let mut remote_tried = 0usize;

            for route in routes {
                match route {
                    ExecutionRoute::Local => {
                        let res = self
                            .run_local_search_fallback_chain(
                                &step.url,
                                Some(&step.result_hint_selectors),
                                timeout_ms,
                                has_ego,
                                has_system_chrome,
                            )
                            .await;

                        match res {
                            Ok((page, route_kind)) => {
                                let qc = evaluate_search_success(
                                    step.engine,
                                    &page.url,
                                    &page.title,
                                    &page.text,
                                    page.links.len(),
                                );
                                if qc.passed {
                                    record_local_success(&mut mem, &step.domain, route_kind, now_ms());
                                    let _ = save_search_route_memory(&self.config.data_root, &mem);
                                    return json!({
                                        "ok": true,
                                        "query": query,
                                        "intent": intent.as_str(),
                                        "engine": step.engine.as_str(),
                                        "engineName": step.name,
                                        "domain": step.domain,
                                        "route": route_kind,
                                        "url": page.url,
                                        "title": page.title,
                                        "source": page.source,
                                        "content": page.text,
                                        "links": page.links,
                                        "quality": qc,
                                        "memoryUpdated": true,
                                        "attempts": attempts,
                                    });
                                }
                                let reason = qc
                                    .blocked_reason
                                    .clone()
                                    .unwrap_or_else(|| "quality_check_failed".into());
                                attempts.push(json!({
                                    "engine": step.engine.as_str(),
                                    "route": route_kind,
                                    "ok": false,
                                    "reason": reason,
                                }));
                                if is_network_or_geo_block_error(&reason) {
                                    local_failed_first = true;
                                    record_local_network_failure(&mut mem, &step.domain, &reason, now_ms());
                                    memory_dirty = true;
                                } else {
                                    break;
                                }
                            }
                            Err(err) => {
                                attempts.push(json!({
                                    "engine": step.engine.as_str(),
                                    "route": "local_fallback_chain",
                                    "ok": false,
                                    "reason": err,
                                }));
                                if is_network_or_geo_block_error(&err) {
                                    local_failed_first = true;
                                    record_local_network_failure(&mut mem, &step.domain, &err, now_ms());
                                    memory_dirty = true;
                                } else {
                                    break;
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
                            .get(&step.domain)
                            .map(|s| s.requires_remote)
                            .unwrap_or(false);

                        match run_remote_vps_extract(
                            &device_id,
                            &step.url,
                            Some(&step.result_hint_selectors),
                            timeout_ms,
                        )
                        .await
                        {
                            Ok((page, route_kind)) => {
                                let qc = evaluate_search_success(
                                    step.engine,
                                    &page.url,
                                    &page.title,
                                    &page.text,
                                    page.links.len(),
                                );
                                if qc.passed {
                                    record_remote_success(
                                        &mut mem,
                                        &step.domain,
                                        &device_id,
                                        &device_name,
                                        &route_kind,
                                        local_failed_first || step.overseas,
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
                                        .get(&step.domain)
                                        .map(|s| s.requires_remote)
                                        .unwrap_or(false);
                                    self.maybe_commit_learned_route_to_stream_memory(
                                        project_id,
                                        task_id,
                                        &step.domain,
                                        &device_id,
                                        &device_name,
                                        &route_kind,
                                        is_overseas_now && !was_overseas_before,
                                        is_remote_site_now && !was_remote_site_before,
                                    );
                                    return json!({
                                        "ok": true,
                                        "query": query,
                                        "intent": intent.as_str(),
                                        "engine": step.engine.as_str(),
                                        "engineName": step.name,
                                        "domain": step.domain,
                                        "route": format!("{route_kind}:{device_id}"),
                                        "remoteDevice": device_id,
                                        "remoteDeviceName": device_name,
                                        "routeReason": route_reason,
                                        "url": page.url,
                                        "title": page.title,
                                        "source": page.source,
                                        "content": page.text,
                                        "links": page.links,
                                        "quality": qc,
                                        "memoryUpdated": true,
                                        "attempts": attempts,
                                    });
                                }
                                let reason = qc
                                    .blocked_reason
                                    .clone()
                                    .unwrap_or_else(|| "quality_check_failed".into());
                                record_remote_failure(&mut mem, &device_id, &device_name, &reason, now_ms());
                                memory_dirty = true;
                                attempts.push(json!({
                                    "engine": step.engine.as_str(),
                                    "route": format!("{route_kind}:{device_id}"),
                                    "ok": false,
                                    "reason": reason,
                                }));
                            }
                            Err(err) => {
                                record_remote_failure(&mut mem, &device_id, &device_name, &err, now_ms());
                                memory_dirty = true;
                                attempts.push(json!({
                                    "engine": step.engine.as_str(),
                                    "route": format!("remote:{device_id}"),
                                    "ok": false,
                                    "reason": err,
                                }));
                            }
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
            "query": query,
            "intent": intent.as_str(),
            "error": "all search engines and routes failed or were blocked",
            "attempts": attempts,
            "onlineRemoteNodes": online_nodes,
        })
    }
}
