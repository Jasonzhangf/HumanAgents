//! Legacy `ha-server` / `ha-ui` HTTP parity builders and CORS middleware.
//! Keeps `handlers_core.rs` and `op_query.rs` well under the 1,000-LOC limit.

use crate::projection::project_task_for_ui;
use crate::runtime::MiniRuntime;
use crate::util::now_ms;
use axum::body::Body;
use axum::http::{header, HeaderValue, Method, Request, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use mini_config::{TaskStatus, KERNEL_VERSION};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;

/// Router-wide CORS middleware matching `ha-server` and returning `204` on `OPTIONS` preflight.
pub async fn cors_middleware(req: Request<Body>, next: Next) -> Response {
    let is_preflight = req.method() == Method::OPTIONS;
    let mut resp = if is_preflight {
        Response::builder()
            .status(StatusCode::NO_CONTENT)
            .body(Body::empty())
            .unwrap_or_else(|_| Response::new(Body::empty()))
    } else {
        next.run(req).await
    };
    let h = resp.headers_mut();
    h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    h.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, PATCH, PUT, DELETE, OPTIONS"),
    );
    h.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("Content-Type, Authorization, X-HA-Node-Id, X-HA-Principal, Last-Event-ID"),
    );
    h.insert(
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        HeaderValue::from_static("X-HA-Api-Version, X-HA-Daemon-Version"),
    );
    resp
}

/// Sanitize configured provider pool entries (redacting raw API keys) into both array & map shapes.
pub fn sanitize_provider_pool(rt: &MiniRuntime) -> (Vec<Value>, Map<String, Value>) {
    let cfg = rt.kernel_config.load();
    let mut map = Map::new();
    let mut list = Vec::with_capacity(cfg.provider_pool.len());
    for (id, entry) in &cfg.provider_pool {
        let has_key = entry.api_key.as_deref().is_some_and(|s| !s.trim().is_empty());
        let mut safe_entry = entry.clone();
        safe_entry.api_key = None;
        if let Ok(mut val) = serde_json::to_value(&safe_entry) {
            if let Some(obj) = val.as_object_mut() {
                obj.insert("hasApiKey".to_string(), json!(has_key));
                obj.insert("apiKeyConfigured".to_string(), json!(has_key));
            }
            list.push(val.clone());
            map.insert(id.clone(), val);
        }
    }
    (list, map)
}

/// Read a JSON array file from disk, falling back to an empty vec if absent or invalid.
pub(crate) fn read_json_array_file(path: &std::path::Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
}

/// Exact legacy parity payload for `GET /api/runtime/status`.
pub fn build_runtime_status_json(rt: &MiniRuntime, q: &BTreeMap<String, String>) -> Value {
    let include_tasks = q.get("includeTasks").map(|s| s == "true" || s == "1").unwrap_or(false);
    let status_group = q.get("statusGroup").map(String::as_str);
    let limit = q.get("limit").and_then(|s| s.parse::<usize>().ok()).unwrap_or(50);
    let offset = q.get("offset").and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
    let tasks_version = rt.tasks_version.load(Ordering::SeqCst);
    let boot_ready = rt.boot_ready.load(Ordering::SeqCst);
    let snap = rt.store.snapshot();
    let all_tasks: Vec<_> = snap.tasks.values().collect();
    let projection = crate::projection::build_ui_projection(&all_tasks, tasks_version);
    let cfg = rt.kernel_config.load();
    let (providers_vec, _) = sanitize_provider_pool(rt);
    let pause_state = rt.load_inference_pause_state();
    let startup_gate = rt.load_startup_gate_state();
    let runtime_settings = rt.store.load_runtime_settings().ok().flatten();
    let busy_input_mode = runtime_settings
        .as_ref()
        .and_then(|s| s.get("busyInputMode"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("steer")
        .to_string();
    let sandbox_mode = runtime_settings
        .as_ref()
        .and_then(|s| s.get("sandboxMode"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("normal")
        .to_string();
    let patrol_jobs = read_json_array_file(&rt.data_root().join("patrol-jobs.json"));
    let pending_timers = read_json_array_file(&rt.data_root().join("pending-timers.json"));
    let active_count = all_tasks.iter().filter(|t| t.status == TaskStatus::Running && !crate::projection::is_task_archived(t)).count();
    let queued_count = all_tasks
        .iter()
        .filter(|t| {
            t.status == TaskStatus::Queued
                && !crate::projection::is_task_archived(t)
                && !t.directive.trim().is_empty()
        })
        .count();

    let mut payload = json!({
        "ok": true,
        "engine": "rust",
        "kernel": "mini-daemon",
        "version": KERNEL_VERSION,
        "bootReady": boot_ready,
        "booting": !boot_ready,
        "fullHydrationComplete": rt.full_hydration_complete.load(Ordering::SeqCst),
        "activeCount": active_count,
        "queuedCount": queued_count,
        "maxConcurrent": rt.scheduler.global_limit,
        "maxConcurrentTasks": rt.scheduler.global_limit,
        "defaultProvider": cfg.default_provider_id,
        "defaultModel": cfg.default_model_id,
        "providers": providers_vec,
        "pauseState": pause_state,
        "busyInputMode": busy_input_mode,
        "contextWindowTokens": 262_144,
        "restartingFreeze": rt.restarting_freeze.load(Ordering::SeqCst),
        "sandboxMode": sandbox_mode,
        "patrolJobs": patrol_jobs,
        "pendingTimers": pending_timers,
        "startupGate": startup_gate,
        "uptimeMs": now_ms().saturating_sub(rt.started_at_ms),
        "tasksVersion": tasks_version,
        "projection": projection,
        "declarative": rt.declarative.status(),
        "bootRecovery": rt.boot_report_snapshot(),
        "ota": rt.plugins.upgrade.ota_status(),
        "latestSeq": rt.sse.latest_seq(),
        "providerMode": rt.config.provider_mode,
        "activeExecutions": rt.scheduler.active_tasks(),
        "driftProbe": crate::runtime_probe::build_runtime_probe_json(rt),
    });
    if include_tasks {
        let filtered: Vec<_> = all_tasks
            .into_iter()
            .filter(|t| match status_group {
                Some("active") => matches!(t.status, TaskStatus::Running | TaskStatus::Queued | TaskStatus::Waiting | TaskStatus::ReadyForReview),
                Some("terminal") | Some("completed") => matches!(t.status, TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed),
                _ => true,
            })
            .collect();
        let total = filtered.len();
        let tasks: Vec<Value> = filtered.into_iter().skip(offset).take(limit).map(project_task_for_ui).collect();
        payload["tasksHasMore"] = json!(offset.saturating_add(tasks.len()) < total);
        payload["tasksTotal"] = json!(total);
        payload["tasks"] = json!(tasks);
    }
    payload
}

/// Top-level `GET /api/query/runtime/ui_state` payload.
pub fn build_ui_state_query(rt: &MiniRuntime) -> Value {
    let state = rt.store.load_ui_state().unwrap_or_else(|_| json!({}));
    json!({ "ok": true, "state": state })
}

/// Top-level `GET /api/query/runtime/startup_gate` payload.
pub fn build_startup_gate_query(rt: &MiniRuntime) -> Value {
    let gate = rt.load_startup_gate_state();
    json!({
        "ok": true,
        "gate": gate,
    })
}

/// Top-level `GET /api/query/agent/sessions` payload matching `ha-ui` contract.
pub fn build_agent_sessions_query(rt: &MiniRuntime, agent_key: Option<&str>) -> Value {
    let ledger = rt.store.load_chat_sessions().unwrap_or_default();
    if let Some(key) = agent_key.map(str::trim).filter(|s| !s.is_empty()) {
        let sessions = rt.store.list_chat_sessions_for_agent(key);
        let active_sid = ledger
            .last_active_by_agent
            .get(key)
            .cloned()
            .or_else(|| sessions.first().and_then(|s| s.get("sessionId").and_then(Value::as_str).map(str::to_string)));
        let ext_sid = ledger.external_ingress_by_agent.get(key).cloned();
        return json!({
            "ok": true,
            "agentKey": key,
            "activeSessionId": active_sid,
            "externalIngressSessionId": ext_sid,
            "sessions": sessions,
            "sessionPolicy": { "multiSession": true, "defaultSessionId": "main" },
        });
    }
    let mut by_agent: Map<String, Value> = Map::new();
    let agent_keys: std::collections::BTreeSet<String> = ledger
        .sessions
        .values()
        .map(|rec| rec.agent_key.clone())
        .filter(|ak| !ak.trim().is_empty())
        .collect();
    for ak in agent_keys {
        let sessions = rt.store.list_chat_sessions_for_agent(&ak);
        if !sessions.is_empty() {
            by_agent.insert(ak, Value::Array(sessions));
        }
    }
    json!({ "ok": true, "byAgent": by_agent })
}

/// Top-level `GET /api/query/chat/queue` payload.
pub fn build_chat_queue_query(rt: &MiniRuntime, agent_key: Option<&str>) -> Value {
    let items = rt.scheduler.list_chat_queue(agent_key);
    let settings = super::op_kernel_handlers::load_settings_obj(rt);
    let busy_input_mode = settings
        .get("busyInputMode")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("steer");
    let memory_audit_trigger_mode = settings
        .get("memoryAuditTriggerMode")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("daily");
    json!({
        "ok": true,
        "items": items,
        "busyInputMode": busy_input_mode,
        "memoryAuditTriggerMode": memory_audit_trigger_mode,
    })
}

/// Top-level `GET /api/approvals/inbox` populated from pending approval / waiting human tasks.
pub fn build_approvals_inbox_json(rt: &MiniRuntime) -> Value {
    let inbox = rt.plugins.upgrade.load_inbox().unwrap_or_default();
    let snap = rt.store.snapshot();
    let mut by_project: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut total_items = 0usize;
    for t in snap.tasks.values() {
        if crate::projection::is_task_archived(t) {
            continue;
        }
        let needs_human = t.pending_ask.is_some()
            || t.pending_approval.is_some()
            || t.status == TaskStatus::Waiting;
        if !needs_human {
            continue;
        }
        let pid = t.project_id.clone().unwrap_or_else(|| "global".to_string());
        by_project.entry(pid).or_default().push(json!({
            "taskId": t.task_id,
            "title": t.title,
            "status": t.status,
            "pendingAsk": t.pending_ask,
            "pendingApproval": t.pending_approval,
            "updatedAt": t.updated_at,
        }));
        total_items += 1;
    }
    let projects: Vec<Value> = by_project
        .into_iter()
        .map(|(project_id, items)| json!({ "projectId": project_id, "count": items.len(), "items": items }))
        .collect();
    let tickets: Vec<Value> = snap
        .tickets
        .values()
        .filter(|tk| !matches!(tk.status, mini_config::TicketStatus::Resolved | mini_config::TicketStatus::Rejected))
        .filter_map(|tk| serde_json::to_value(tk).ok())
        .collect();
    let total_tickets = tickets.len();
    json!({
        "ok": true,
        "projects": projects,
        "tickets": tickets,
        "totalItems": total_items,
        "totalTickets": total_tickets,
        "inbox": inbox,
    })
}

/// Exact legacy parity payload for `GET /api/meta`.
pub fn build_meta_json(rt: &MiniRuntime) -> Value {
    let ui_root = rt.resolved_ui_root().map(|p| p.display().to_string());
    let cfg = rt.kernel_config.load();
    let adv = cfg.advertise_url.as_deref();
    let port = rt.gateway_port();
    let candidates = crate::zterm_relay::detect_host_candidate_endpoints(adv, port);
    json!({
        "ok": true,
        "name": "humanagent-mini",
        "service": "humanagent-rs",
        "kernel": "mini-daemon",
        "version": KERNEL_VERSION,
        "daemonVersion": KERNEL_VERSION,
        "apiVersion": 1,
        "apiSemver": "1.0.0",
        "compatibleUiApiRange": ">=1.0.0 <2.0.0",
        "nodeId": rt.node_id,
        "activeCeoNodeId": rt.node_id,
        "role": rt.role,
        "mode": "standalone",
        "ceoUrl": cfg.ceo_url,
        "advertiseUrl": adv,
        "relayHostId": rt.zterm_relay_host_id(),
        "relayConnected": rt.is_zterm_relay_host_connected(),
        "relayBaseUrl": rt.zterm_relay_base_url(),
        "capabilities": ["sse", "streaming", "multi_turn", "scoped_board", "non_blocking_ticket", "declarative_hot_reload"],
        "candidateEndpoints": candidates,
        "acp": { "enabled": true, "endpoint": "/acp", "events": "/acp/events" },
        "uiBundle": { "configured": ui_root.is_some(), "root": ui_root },
        "declarativeRevision": rt.declarative.status().revision,
    })
}

/// Exact legacy parity payload for `GET /api/daemon/update/status`.
pub fn build_daemon_update_status_json(rt: &MiniRuntime) -> Value {
    let ota = rt.plugins.upgrade.ota_status();
    let active_running = rt
        .store
        .snapshot()
        .tasks
        .values()
        .filter(|t| t.status == TaskStatus::Running && !crate::projection::is_task_archived(t))
        .count();
    let pending_ready = ota.pending_version.is_some();
    json!({
        "ok": true,
        "activeRunningTasksCount": active_running,
        "arch": std::env::consts::ARCH,
        "os": std::env::consts::OS,
        "currentReleaseId": ota.active_version.clone().unwrap_or_else(|| KERNEL_VERSION.to_string()),
        "currentVersion": KERNEL_VERSION,
        "pendingRelease": ota.pending_version,
        "pendingUpdateReady": pending_ready,
        "platformPolicy": { "stagedDrain": true, "commitConfirmed": true },
        "ota": ota,
    })
}

/// Exact legacy parity payload for `GET /api/nodes`.
pub fn build_nodes_json(rt: &MiniRuntime) -> Value {
    let cluster = rt.store.load_cluster_state().unwrap_or_default();
    let settings = super::op_kernel_handlers::load_settings_obj(rt);
    let active_ceo = cluster
        .active_ceo_node_id
        .clone()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| rt.node_id.clone());
    let storage_defaults = settings
        .get("storageDefaults")
        .cloned()
        .unwrap_or_else(|| json!({}));
    json!({
        "ok": true,
        "selfNodeId": rt.node_id,
        "activeCeoNodeId": active_ceo,
        "hasActiveCeo": true,
        "canMutateGlobalRegistry": true,
        "storagePool": {
            "mode": if cluster.peers.is_empty() { "local" } else { "cluster" },
            "dataRoot": rt.data_root().display().to_string(),
            "defaults": storage_defaults,
        },
        "nodes": cluster.peers,
    })
}

/// Compute legacy parity enrichment fields for `GET /api/agents/{key}/state`.
pub fn agent_state_extra_fields(rt: &MiniRuntime, key: &str) -> (Value, Vec<String>, usize, usize) {
    let mut ws_paths: Vec<String> = rt
        .store
        .snapshot()
        .workspaces
        .values()
        .map(|w| w.path.clone())
        .collect();
    for p in super::op_kernel_handlers::load_agent_allowed_paths(rt, key) {
        if !ws_paths.iter().any(|existing| existing == &p) {
            ws_paths.push(p);
        }
    }
    let snap = rt.store.snapshot();
    let tickets = &snap.tickets;
    let total = tickets
        .values()
        .filter(|tk| tk.assignee_agent_key == key || tk.from_agent_key == key)
        .count();
    let closed = tickets
        .values()
        .filter(|tk| {
            (tk.assignee_agent_key == key || tk.from_agent_key == key)
                && matches!(tk.status, mini_config::TicketStatus::Resolved | mini_config::TicketStatus::Rejected)
        })
        .count();
    let budget = json!({
        "contextWindowTokens": 262_144,
        "compactThresholdPercent": rt.declarative.snapshot().bundle.reasoning_dag.compact_threshold_percent,
    });
    (budget, ws_paths, total, closed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dag_executor::ProviderMode;
    use crate::runtime::MiniRuntimeConfig;
    use axum::routing::get;
    use axum::Router;
    use mini_config::SseReplayOutcome;
    use std::path::PathBuf;
    use std::sync::Arc;

    fn test_data_root(tag: &str) -> PathBuf {
        let dir = PathBuf::from("/Volumes/extension/tmp/humanagent")
            .join(format!("mini-skeleton-compat-{tag}-{}", now_ms()));
        if dir.exists() {
            if let Err(e) = std::fs::remove_dir_all(&dir) {
                panic!("cleanup old test dir failed: {e}");
            }
        }
        std::fs::create_dir_all(&dir).expect("create test dir");
        dir
    }

    async fn test_runtime(tag: &str) -> (Arc<MiniRuntime>, PathBuf) {
        let dir = test_data_root(tag);
        let mut cfg = MiniRuntimeConfig::for_data_root(dir.clone());
        cfg.provider_mode = ProviderMode::FakeEcho;
        cfg.auto_load_plugins = false;
        cfg.watch_declarative = false;
        let rt = MiniRuntime::boot(cfg).await.expect("boot mini runtime");
        (rt, dir)
    }

    #[tokio::test]
    async fn cors_options_preflight_returns_204_and_headers() {
        let app = Router::new()
            .route("/api/health", get(|| async { "ok" }))
            .layer(axum::middleware::from_fn(cors_middleware));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral port");
        let addr = listener.local_addr().expect("local addr");
        let server = tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, app).await {
                eprintln!("test server error: {e}");
            }
        });
        let resp = reqwest::Client::new()
            .request(reqwest::Method::OPTIONS, format!("http://{addr}/api/health"))
            .send()
            .await
            .expect("send options req");
        assert_eq!(resp.status(), reqwest::StatusCode::NO_CONTENT);
        assert_eq!(
            resp.headers()
                .get("access-control-allow-origin")
                .and_then(|v| v.to_str().ok()),
            Some("*")
        );
        assert!(resp.headers().get("access-control-allow-methods").is_some());
        assert!(resp.headers().get("access-control-allow-headers").is_some());
        assert!(resp.headers().get("access-control-expose-headers").is_some());
        server.abort();
    }

    #[tokio::test]
    async fn legacy_parity_endpoints_and_ui_state_roundtrip() {
        let (rt, dir) = test_runtime("parity").await;

        // runtime/status parity keys
        let rs = build_runtime_status_json(&rt, &BTreeMap::new());
        for key in [
            "bootReady",
            "booting",
            "engine",
            "activeCount",
            "queuedCount",
            "maxConcurrent",
            "maxConcurrentTasks",
            "providers",
            "pauseState",
            "busyInputMode",
            "contextWindowTokens",
            "restartingFreeze",
            "sandboxMode",
            "patrolJobs",
            "pendingTimers",
            "startupGate",
            "uptimeMs",
        ] {
            assert!(rs.get(key).is_some(), "runtime/status missing {key}");
        }
        assert_eq!(rs["engine"], "rust");
        assert_eq!(rs["busyInputMode"], "steer");
        assert_eq!(rs["maxConcurrent"], rt.scheduler.global_limit);
        assert_eq!(rs["maxConcurrentTasks"], rt.scheduler.global_limit);
        assert_eq!(rs["maxConcurrent"], 32);

        // runtime/ui_state save + query roundtrip
        let saved = json!({ "selectedProject": "demo", "sidebarOpen": true });
        rt.store.save_ui_state(&saved).expect("save ui state");
        let ui_q = build_ui_state_query(&rt);
        assert_eq!(ui_q["ok"], true);
        assert_eq!(ui_q["state"], saved);

        // runtime/startup_gate
        let sg = build_startup_gate_query(&rt);
        assert_eq!(sg["ok"], true);
        assert_eq!(sg["gate"]["deferred"], false);
        assert_eq!(sg["gate"]["paused"], false);

        // agent/sessions with & without agentKey
        let sess_all = build_agent_sessions_query(&rt, None);
        assert_eq!(sess_all["ok"], true);
        assert!(sess_all.get("byAgent").is_some());
        let sess_one = build_agent_sessions_query(&rt, Some("global:ceo"));
        assert_eq!(sess_one["ok"], true);
        assert_eq!(sess_one["agentKey"], "global:ceo");
        assert!(sess_one.get("sessions").is_some());
        assert!(sess_one.get("sessionPolicy").is_some());

        // chat/queue
        let cq = build_chat_queue_query(&rt, None);
        assert_eq!(cq["ok"], true);
        assert_eq!(cq["busyInputMode"], "steer");
        assert!(cq.get("items").is_some());

        // approvals/inbox top-level keys with waiting task
        let mut waiting = rt
            .create_task("Need input".into(), "waiting".into(), Some("p1".into()), Some("p1:explicit".into()))
            .expect("create waiting task");
        waiting.status = TaskStatus::Waiting;
        rt.store.update_task_in_memory(waiting);
        let inbox = build_approvals_inbox_json(&rt);
        assert_eq!(inbox["ok"], true);
        assert_eq!(inbox["totalItems"], 1);
        assert!(inbox.get("projects").is_some());
        assert!(inbox.get("tickets").is_some());
        assert!(inbox.get("totalTickets").is_some());

        // meta, daemon/update/status, nodes
        let meta = build_meta_json(&rt);
        assert_eq!(meta["service"], "humanagent-rs");
        assert!(meta.get("apiVersion").is_some());
        assert!(meta.get("compatibleUiApiRange").is_some());

        let upd = build_daemon_update_status_json(&rt);
        assert!(upd.get("activeRunningTasksCount").is_some());
        assert!(upd.get("currentReleaseId").is_some());
        assert!(upd.get("pendingUpdateReady").is_some());

        let nodes = build_nodes_json(&rt);
        assert!(nodes.get("selfNodeId").is_some());
        assert!(nodes.get("activeCeoNodeId").is_some());
        assert!(nodes.get("storagePool").is_some());

        let (budget, _, _, _) = agent_state_extra_fields(&rt, "p1:explicit");
        assert_eq!(budget["contextWindowTokens"], 262_144);

        if let Err(e) = std::fs::remove_dir_all(&dir) {
            eprintln!("cleanup {dir:?} warning: {e}");
        }
    }

    #[tokio::test]
    async fn flat_model_text_sse_and_inline_task_updated_payload() {
        let (rt, dir) = test_runtime("sse-flat").await;
        let task = rt
            .create_task("SSE test".into(), "body".into(), Some("p1".into()), Some("p1:explicit".into()))
            .expect("create task");
        let scope = mini_config::EventScope::from_project_agent(Some("p1"), Some("p1:explicit"));
        let _seq = rt
            .sse
            .publish(
                "model.text",
                scope.clone(),
                &json!({ "taskId": task.task_id, "textDelta": "hello" }),
            )
            .expect("publish model.text");
        crate::turn_telemetry::update_task_live_progress(
            &rt,
            &task.task_id,
            &scope,
            0,
            0,
            None,
            Some("step 1"),
        );

        let frames = match rt.sse.replay_since(0) {
            SseReplayOutcome::Replay { frames, .. } => frames,
            SseReplayOutcome::Gap(g) => panic!("unexpected sse gap: {g:?}"),
        };
        assert!(!frames.is_empty());
        let mut saw_model_text = false;
        let mut saw_task_updated = false;
        for f in frames {
            let v: Value = serde_json::from_slice(&f.json_bytes).expect("parse sse json");
            let kind = v.get("kind").and_then(Value::as_str).unwrap_or("");
            if kind == "model.text" {
                let data = v.get("data").expect("model.text data");
                assert!(data.get("data").is_none(), "model.text must NOT double-nest data.data");
                assert_eq!(data["textDelta"], "hello");
                saw_model_text = true;
            } else if kind == "task.updated" {
                let data = v.get("data").expect("task.updated data");
                assert!(data.get("task").is_some(), "task.updated must inline task");
                assert!(data.get("projection").is_some(), "task.updated must inline projection");
                saw_task_updated = true;
            }
        }
        assert!(saw_model_text, "expected model.text frame");
        assert!(saw_task_updated, "expected task.updated frame");

        if let Err(e) = std::fs::remove_dir_all(&dir) {
            eprintln!("cleanup {dir:?} warning: {e}");
        }
    }

    #[tokio::test]
    async fn runtime_status_surfaces_pending_timers_and_patrol_jobs_from_disk() {
        let (rt, dir) = test_runtime("timers-patrol").await;
        std::fs::write(
            dir.join("pending-timers.json"),
            r#"[{"timerId":"t1","title":"Morning"}]"#,
        )
        .expect("write timers");
        std::fs::write(
            dir.join("patrol-jobs.json"),
            r#"[{"id":"p1","title":"Daily"}]"#,
        )
        .expect("write patrol");
        std::fs::write(
            dir.join("runtime-settings.json"),
            r#"{"busyInputMode":"queue","sandboxMode":"turbo"}"#,
        )
        .expect("write settings");

        let status = build_runtime_status_json(&rt, &BTreeMap::new());
        assert_eq!(status["pendingTimers"].as_array().map(Vec::len), Some(1));
        assert_eq!(status["patrolJobs"].as_array().map(Vec::len), Some(1));
        assert_eq!(status["busyInputMode"], "queue");
        assert_eq!(status["sandboxMode"], "turbo");

        if let Err(e) = std::fs::remove_dir_all(&dir) {
            eprintln!("cleanup {dir:?} warning: {e}");
        }
    }
}
