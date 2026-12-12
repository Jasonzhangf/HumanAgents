//! Owns HTTP/SSE and static-UI route assembly around the kernel runtime.
//! `POST /api/op/{resource}/{id}` and `GET /api/query/{resource}/{view}` provide unified
//! table-driven command/query gateways alongside external/SSE/static protocol endpoints.
pub mod acp;
pub mod auth;
pub mod cli_client;
pub mod daemon;
pub mod macos_tcc;
pub mod node_proxy;
mod routes;

use axum::middleware;
use axum::routing::{any, get, patch, post, put};
use axum::Router;
use ha_runtime::KernelRuntime;
use std::path::PathBuf;
use std::sync::Arc;
use tower_http::compression::Predicate;

#[derive(Clone)]
pub struct AppState {
    pub runtime: Arc<KernelRuntime>,
    pub ui_root: Option<PathBuf>,
    pub auth: Arc<dyn auth::AuthPolicy>,
}

pub fn build_router(runtime: Arc<KernelRuntime>, ui_root: PathBuf) -> Router {
    build_router_with_options(runtime, Some(ui_root), Arc::new(auth::AllowAllPolicy))
}

pub fn build_headless_router(runtime: Arc<KernelRuntime>) -> Router {
    build_router_with_options(runtime, None, Arc::new(auth::AllowAllPolicy))
}

#[derive(Clone, Copy)]
pub enum HttpRouteMount {
    App(fn() -> axum::routing::MethodRouter<AppState>),
    Narrow(fn(&'static str, &AppState) -> Router),
}

pub struct HttpRouteRow {
    pub path: &'static str,
    pub mount: HttpRouteMount,
}

const fn http_route(
    path: &'static str,
    router: fn() -> axum::routing::MethodRouter<AppState>,
) -> HttpRouteRow {
    HttpRouteRow {
        path,
        mount: HttpRouteMount::App(router),
    }
}

const fn http_narrow_route(
    path: &'static str,
    mount: fn(&'static str, &AppState) -> Router,
) -> HttpRouteRow {
    HttpRouteRow {
        path,
        mount: HttpRouteMount::Narrow(mount),
    }
}

// @table:routes protocol=http_gateway module=ha_server
pub static HTTP_PROTOCOL_ROUTE_TABLE: &[HttpRouteRow] = &[
    // Unified declarative Command & Query tables
    http_route("/api/op/{resource}/{id}", || post(routes::api::post_resource_op)),
    http_route("/api/query/{resource}/{view}", || get(routes::api::get_resource_query)),
    // ACP, Node Proxy & OTA protocol endpoints
    http_route("/acp", || post(acp::post_acp_rpc)),
    http_route("/acp/events", || get(acp::get_acp_events)),
    http_route("/api/meta", || get(acp::get_meta)),
    http_route("/api/nodes", || get(node_proxy::get_nodes)),
    http_route("/api/nodes/metrics", || get(node_proxy::get_nodes_metrics)),
    http_route("/api/nodes/{node_id}/proxy/{*rest}", || any(node_proxy::proxy_to_node)),
    http_route("/api/nodes/{node_id}/upgrade", || post(node_proxy::post_node_upgrade)),
    http_route("/api/nodes/upgrade-all", || post(node_proxy::post_nodes_upgrade_all)),
    http_route("/api/daemon/releases/artifacts", || get(node_proxy::list_release_artifacts)),
    http_route("/api/daemon/releases/artifacts/{os}/{arch}", || put(node_proxy::put_release_artifact)),
    http_route("/api/daemon/releases/download/{os}/{arch}", || get(node_proxy::download_release_artifact)),
    http_route("/api/daemon/releases/ui-bundle", || get(node_proxy::get_ui_bundle)),
    http_route("/api/daemon/update/status", || get(node_proxy::get_daemon_update_status)),
    http_route("/api/daemon/update/stage", || post(node_proxy::post_daemon_update_stage)),
    http_route("/api/daemon/update/notify", || post(node_proxy::post_daemon_update_notify)),
    http_route("/api/daemon/update/apply-restart", || post(node_proxy::post_daemon_update_apply_restart)),
    http_route("/api/daemon/update/pull", || post(node_proxy::post_daemon_update_pull)),
    http_route("/api/daemon/upgrade", || post(node_proxy::post_daemon_upgrade)),
    // Cluster, QQBot, Patrol & Browser external/canvas endpoints
    http_route("/api/cluster/envelope", || post(routes::api::post_cluster_envelope)),
    http_route("/api/cluster/provider-error", || post(routes::api::post_cluster_provider_error)),
    http_route("/api/qqbot/send", || post(routes::api::post_qqbot_send)),
    http_route("/api/qqbot/inbound", || post(routes::api::post_qqbot_inbound)),
    http_route("/api/patrol/{project_id}/receive", || post(routes::api::post_patrol_project_receive)),
    http_route("/api/patrol/events", || get(routes::api::get_patrol_events).post(routes::api::post_patrol_event)),
    http_route("/api/browser/nodes", || get(routes::api::get_browser_nodes)),
    http_route("/api/browser/op", || post(routes::api::post_browser_op)),
    http_route("/api/browser/frame", || get(routes::api::get_browser_frame)),
    http_route("/api/browser/input", || post(routes::api::post_browser_input)),
    http_route("/api/browser/takeover-intent", || post(routes::api::post_browser_takeover_intent)),
    // System, Governance, Providers & Workspaces external/blackbox endpoints
    http_route("/api/health", || get(routes::api::health)),
    http_route("/api/liveness", || get(routes::api::liveness)),
    http_route("/api/state/snapshot", || get(routes::api::get_state_snapshot)),
    http_route("/api/runtime/status", || get(routes::api::runtime_status)),
    http_route("/api/dashboard", || get(routes::api::runtime_status)),
    http_route("/api/events", || get(routes::api::sse_events)),
    http_route("/api/providers", || get(routes::api::get_providers).post(routes::api::post_provider)),
    http_route("/api/providers/defaults", || post(routes::api::post_provider_defaults)),
    http_route("/api/providers/health", || get(routes::api::get_providers_health)),
    http_route("/api/stats/usage", || get(routes::api::get_usage_stats)),
    http_route("/api/system/metrics", || get(routes::api::get_system_metrics)),
    http_route("/api/system/approval-matrix", || get(routes::api::get_system_approval_matrix)),
    http_route("/api/system/dag-tables", || get(routes::api::get_system_dag_tables)),
    http_route("/api/system/coupling-table", || get(routes::api::get_system_coupling_table)),
    http_route("/api/system/ui-schema", || get(routes::api::get_system_ui_schema)),
    http_route("/api/system/policy-table", || {
        get(routes::api::get_system_policy_table)
            .put(routes::api::put_system_policy_table)
            .delete(routes::api::delete_system_policy_table)
    }),
    http_route("/api/system/policy-audit", || get(routes::api::get_system_policy_audit)),
    http_route("/api/projects/{project_id}/policy-table", || put(routes::api::put_project_policy_table)),
    http_route("/api/system/power-mode", || put(routes::api::put_system_power_mode)),
    http_route("/api/safety-guard", || get(routes::api::get_safety_guard).put(routes::api::put_safety_guard)),
    http_route("/api/workspaces", || get(routes::api::get_workspaces).post(routes::api::post_workspace)),
    http_route("/api/workspaces/{id}", || patch(routes::api::patch_workspace).delete(routes::api::delete_workspace)),
    http_route("/api/workspaces/{id}/projects", || post(routes::api::post_workspace_project)),
    http_route("/api/projects/{id}", || patch(routes::api::patch_project).delete(routes::api::delete_project)),
    // Agents, Memory, Bugs, Designs & Tasks core contract endpoints
    http_route("/api/agents/{key}/state", || get(routes::api::get_agent_state)),
    http_route("/api/agents/{key}/debug-context", || get(routes::api::get_agent_debug_context)),
    http_route("/api/agents/{key}/paths", || get(routes::api::get_agent_paths)),
    http_narrow_route("/api/approvals/inbox", |path, st| {
        Router::new()
            .route(path, get(routes::api::get_approvals_inbox))
            .with_state(st.runtime.approval_inbox_query_handle())
    }),
    http_route("/api/memory/pending", || get(routes::api::get_memory_pending)),
    http_route("/api/memory/rejection-reflection/flush", || post(routes::api::post_memory_rejection_reflection_flush)),
    http_route("/api/bugs", || get(routes::api::get_bugs).post(routes::api::post_bug)),
    http_route("/api/designs/{design_id}/document", || get(routes::api::get_design_document)),
    http_route("/api/tasks", || get(routes::api::list_tasks).post(routes::api::create_task)),
    http_route("/api/tasks/{id}", || get(routes::api::get_task)),
    http_route("/api/tasks/{id}/kernel-tool", || post(routes::api::post_task_kernel_tool)),
    http_route("/api/tasks/{id}/steer", || post(routes::api::steer_task)),
    http_route("/api/tasks/{id}/journal", || get(routes::api::get_journal)),
    http_route("/api/chat", || post(routes::api::post_chat)),
    http_route("/api/chat/history", || get(routes::api::get_chat_history)),
    // Static UI bundle
    http_route("/", || get(routes::ui::serve_index)),
    http_route("/app.js", || get(routes::ui::serve_app_js)),
    http_route("/styles.css", || get(routes::ui::serve_styles_css)),
    http_route("/updates/{file}", || get(routes::ui::serve_update_artifact)),
];

pub fn build_router_with_options(
    runtime: Arc<KernelRuntime>,
    ui_root: Option<PathBuf>,
    auth_policy: Arc<dyn auth::AuthPolicy>,
) -> Router {
    let state = AppState {
        runtime,
        ui_root,
        auth: auth_policy,
    };
    let mut app_router = Router::new();
    let mut narrow_router = Router::new();
    for row in HTTP_PROTOCOL_ROUTE_TABLE {
        match row.mount {
            HttpRouteMount::App(build) => app_router = app_router.route(row.path, build()),
            HttpRouteMount::Narrow(mount) => {
                narrow_router = narrow_router.merge(mount(row.path, &state));
            }
        }
    }
    app_router
        .fallback(routes::ui::serve_ui_fallback)
        .with_state(state.clone())
        .merge(narrow_router)
        .layer(axum::extract::DefaultBodyLimit::max(64 * 1024 * 1024))
        .layer(
            tower_http::compression::CompressionLayer::new()
                .gzip(true)
                .quality(tower_http::CompressionLevel::Fastest)
                .compress_when(
                    tower_http::compression::predicate::SizeAbove::new(4096)
                        .and(tower_http::compression::predicate::NotForContentType::new(
                            "text/event-stream",
                        ))
                        .and(tower_http::compression::predicate::NotForContentType::new(
                            "application/vnd.android.package-archive",
                        )),
                ),
        )
        .layer(middleware::from_fn_with_state(
            state,
            auth::cors_and_auth_middleware,
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use serde_json::{json, Value};
    use std::collections::BTreeSet;
    use std::fs;

    #[test]
    fn http_protocol_route_table_paths_are_unique_and_ablate_legacy_duplicates() {
        let mut seen = BTreeSet::new();
        for row in HTTP_PROTOCOL_ROUTE_TABLE {
            assert!(
                seen.insert(row.path),
                "duplicate route path `{}` in HTTP_PROTOCOL_ROUTE_TABLE",
                row.path
            );
        }
        for ablated in [
            "/api/bugs/{id}/reopen",
            "/api/bugs/{id}/update",
            "/api/tasks/{id}/close",
            "/api/tasks/{id}/approval",
            "/api/tasks/{id}/approval/audit",
            "/api/tasks/{id}/audit",
            "/api/tasks/{id}/stop",
            "/api/tasks/{id}/resume",
            "/api/tasks/{id}/reopen",
        ] {
            assert!(
                !seen.contains(ablated),
                "legacy duplicate endpoint `{ablated}` must remain ablated in favor of /api/op/{{resource}}/{{id}}"
            );
        }
    }

    #[tokio::test]
    async fn serves_http_api_and_static_ui_end_to_end() {
        let dir = std::env::temp_dir().join(format!("ha-srv-test-{}", uuid::Uuid::new_v4().simple()));
        let ui_dir = dir.join("ui");
        fs::create_dir_all(&ui_dir).unwrap();
        fs::write(ui_dir.join("index.html"), "<!doctype html><title>HumanAgent</title>").unwrap();

        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let app = build_router(rt, ui_dir);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();
        let base = format!("http://{addr}");

        let html = client.get(format!("{base}/")).send().await.unwrap().text().await.unwrap();
        assert!(html.contains("HumanAgent"));

        let status: Value = client.get(format!("{base}/api/runtime/status")).send().await.unwrap().json().await.unwrap();
        assert_eq!(status["engine"], "rust");
        assert_eq!(status["contextWindowTokens"], 262_144);
        assert_eq!(status["maxConcurrent"], 32);

        let created: Value = client
            .post(format!("{base}/api/tasks"))
            .json(&json!({ "title": "smoke", "directive": "hello rust" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let tid = created["taskId"].as_str().unwrap().to_string();
        assert!(!tid.is_empty());

        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        let fetched: Value = client.get(format!("{base}/api/tasks/{tid}")).send().await.unwrap().json().await.unwrap();
        assert_eq!(fetched["task"]["status"], "succeeded");

        // Workspace & Project CRUD
        let ws_res: Value = client
            .post(format!("{base}/api/workspaces"))
            .json(&json!({ "name": "Demo WS", "cwd": dir.display().to_string() }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let ws_id = ws_res["workspace"]["id"].as_str().unwrap().to_string();
        let ws_patch: Value = client
            .patch(format!("{base}/api/workspaces/{ws_id}"))
            .json(&json!({ "name": "Renamed WS" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(ws_patch["workspace"]["name"], "Renamed WS");
        let proj_res: Value = client
            .post(format!("{base}/api/workspaces/{ws_id}/projects"))
            .json(&json!({ "name": "Sub Proj" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let proj_id = proj_res["id"].as_str().unwrap().to_string();
        let proj_patch: Value = client
            .patch(format!("{base}/api/projects/{proj_id}"))
            .json(&json!({ "name": "Renamed Proj" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(proj_patch["project"]["name"], "Renamed Proj");
        let proj_del = client.delete(format!("{base}/api/projects/{proj_id}")).send().await.unwrap();
        assert!(proj_del.status().is_success());
        let ws_del = client.delete(format!("{base}/api/workspaces/{ws_id}")).send().await.unwrap();
        assert!(ws_del.status().is_success());

        handle.abort();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn headless_acp_and_multi_node_ceo_url_sync_end_to_end() {
        let dir_ceo = std::env::temp_dir().join(format!("ha-ceo-{}", uuid::Uuid::new_v4().simple()));
        let dir_worker = std::env::temp_dir().join(format!("ha-worker-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir_ceo).unwrap();
        fs::create_dir_all(&dir_worker).unwrap();
        fs::write(
            dir_ceo.join("node.json"),
            json!({ "nodeId": "node-ceo", "role": "active_ceo", "leaseEpoch": 1 }).to_string(),
        )
        .unwrap();
        fs::write(
            dir_worker.join("node.json"),
            json!({ "nodeId": "node-worker-1", "role": "local_president", "leaseEpoch": 1 }).to_string(),
        )
        .unwrap();

        let cfg_ceo = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir_ceo.clone()),
            provider: Some("fake".into()),
            headless: Some(true),
            ..Default::default()
        }));
        let rt_ceo = KernelRuntime::new(cfg_ceo, false);
        let app_ceo = build_headless_router(rt_ceo.clone());
        let listener_ceo = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ceo_base = format!("http://{}", listener_ceo.local_addr().unwrap());
        let h_ceo = tokio::spawn(async move {
            let _ = axum::serve(listener_ceo, app_ceo).await;
        });

        let client = reqwest::Client::new();
        // 1. Headless root & /api/meta return JSON descriptor + CORS headers without any UI dir
        let meta_resp = client.get(format!("{ceo_base}/api/meta")).send().await.unwrap();
        assert_eq!(meta_resp.headers().get("access-control-allow-origin").unwrap(), "*");
        assert_eq!(meta_resp.headers().get("x-ha-api-version").unwrap(), "v1");
        let meta: Value = meta_resp.json().await.unwrap();
        assert_eq!(meta["mode"], "headless");
        assert_eq!(meta["nodeId"], "node-ceo");
        assert_eq!(meta["acp"]["protocolVersion"], 1);
        assert_eq!(meta["authMethods"], json!([]));

        // 2. Standard ACP JSON-RPC initialize + session/new + session/load
        let init_res: Value = client
            .post(format!("{ceo_base}/acp"))
            .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": 1 } }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(init_res["result"]["protocolVersion"], 1);
        assert_eq!(init_res["result"]["agentInfo"]["name"], "humanagent-daemon");
        assert_eq!(init_res["result"]["_meta"]["humanagent"]["mode"], "headless");

        let sess_res: Value = client
            .post(format!("{ceo_base}/acp"))
            .json(&json!({ "jsonrpc": "2.0", "id": 2, "method": "session/new", "params": {} }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(sess_res["result"]["sessionId"], ha_types::DEFAULT_CEO_AGENT_KEY);

        // 3. Second headless worker daemon configured with --ceo-url & --advertise-url connects directly to CEO
        let listener_worker = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let worker_base = format!("http://{}", listener_worker.local_addr().unwrap());
        let cfg_worker = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir_worker.clone()),
            provider: Some("fake".into()),
            port: Some(listener_worker.local_addr().unwrap().port()),
            headless: Some(true),
            ceo_url: Some(ceo_base.clone()),
            advertise_url: Some(worker_base.clone()),
            ..Default::default()
        }));
        let rt_worker = KernelRuntime::new(cfg_worker, false);
        let app_worker = build_headless_router(rt_worker.clone());
        let h_worker = tokio::spawn(async move {
            let _ = axum::serve(listener_worker, app_worker).await;
        });

        let sync_res = rt_worker.sync_with_ceo_url(&ceo_base).await.unwrap();
        assert_eq!(sync_res["ok"], true);
        let ceo_cluster = rt_ceo.cluster_status();
        assert!(ceo_cluster.peers.contains_key("node-worker-1"));
        assert_eq!(
            ceo_cluster.peers["node-worker-1"].endpoint_url.as_deref(),
            Some(worker_base.as_str())
        );

        // 4. Unified node directory (/api/nodes) lists both CEO and worker with advertised endpointUrl
        let nodes_res: Value = client
            .get(format!("{ceo_base}/api/nodes"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(nodes_res["selfNodeId"], "node-ceo");
        let node_list = nodes_res["nodes"].as_array().unwrap();
        assert!(node_list.len() >= 2);
        assert!(node_list.iter().any(|n| n["nodeId"] == "node-ceo"));
        let worker_entry = node_list
            .iter()
            .find(|n| n["nodeId"] == "node-worker-1")
            .unwrap();
        assert_eq!(worker_entry["endpointUrl"], worker_base);
        assert_eq!(worker_entry["proxyBase"], "/api/nodes/node-worker-1/proxy");

        // 5. Transparent proxy (/api/nodes/node-worker-1/proxy/api/meta & /acp) reaches worker via CEO
        let proxied_meta_resp = client
            .get(format!("{ceo_base}/api/nodes/node-worker-1/proxy/api/meta"))
            .send()
            .await
            .unwrap();
        assert_eq!(
            proxied_meta_resp.headers().get("x-ha-proxied-node").unwrap(),
            "node-worker-1"
        );
        let proxied_meta: Value = proxied_meta_resp.json().await.unwrap();
        assert_eq!(proxied_meta["nodeId"], "node-worker-1");
        assert_eq!(proxied_meta["mode"], "headless");

        let proxied_acp: Value = client
            .post(format!("{ceo_base}/api/nodes/node-worker-1/proxy/acp"))
            .json(&json!({ "jsonrpc": "2.0", "id": 9, "method": "initialize", "params": { "protocolVersion": 1 } }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(proxied_acp["result"]["_meta"]["humanagent"]["nodeId"], "node-worker-1");

        // 6. ZTerm HTTP tunnel executor serves /api/meta and POST /acp identically to direct HTTP
        let tunnel_meta = rt_worker
            .execute_local_http_tunnel_request(&ha_operators::zterm_bridge_op::ZTermHttpTunnelRequest {
                request_id: "hreq-meta".into(),
                method: "GET".into(),
                path: "/api/meta".into(),
                query: None,
                headers: std::collections::BTreeMap::new(),
                body_utf8: None,
            })
            .await;
        assert_eq!(tunnel_meta.status, 200);
        let tm_json: Value = serde_json::from_str(tunnel_meta.body_utf8.as_deref().unwrap()).unwrap();
        assert_eq!(tm_json["nodeId"], "node-worker-1");

        let tunnel_acp = rt_worker
            .execute_local_http_tunnel_request(&ha_operators::zterm_bridge_op::ZTermHttpTunnelRequest {
                request_id: "hreq-acp".into(),
                method: "POST".into(),
                path: "/acp".into(),
                query: None,
                headers: std::collections::BTreeMap::from([("content-type".into(), "application/json".into())]),
                body_utf8: Some(json!({ "jsonrpc": "2.0", "id": 11, "method": "initialize", "params": { "protocolVersion": 1 } }).to_string()),
            })
            .await;
        assert_eq!(tunnel_acp.status, 200);
        let ta_json: Value = serde_json::from_str(tunnel_acp.body_utf8.as_deref().unwrap()).unwrap();
        assert_eq!(ta_json["result"]["_meta"]["humanagent"]["nodeId"], "node-worker-1");

        h_worker.abort();
        h_ceo.abort();
        let _ = fs::remove_dir_all(&dir_ceo);
        let _ = fs::remove_dir_all(&dir_worker);
    }

    #[tokio::test]
    async fn system_metrics_low_power_and_provider_health_e2e() {
        let dir = std::env::temp_dir().join(format!("ha-mon-test-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let app = build_headless_router(rt);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();
        let base = format!("http://{addr}");

        // 1. Local real-time system metrics
        let sys: Value = client
            .get(format!("{base}/api/system/metrics"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(sys["ok"], true);
        assert!(sys["metrics"]["cpuCores"].as_u64().unwrap_or(0) >= 1);
        assert!(sys["metrics"]["disk"]["totalBytes"].as_u64().unwrap_or(0) > 0);
        assert_eq!(sys["powerMode"]["enabled"], false);

        // 2. Hot-switch low-power mode on (max concurrency 1, memory soft limit 512MB, keep-alive preserved)
        let updated: Value = client
            .put(format!("{base}/api/system/power-mode"))
            .json(&json!({
                "enabled": true,
                "maxConcurrentTasks": 1,
                "memorySoftLimitMb": 512,
                "cpuSoftLimitPct": 95.0,
                "gpuSoftLimitPct": 95.0,
                "keepAliveHeartbeatMs": 15000,
                "pauseBackgroundPatrols": true
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(updated["ok"], true);
        assert_eq!(updated["powerMode"]["enabled"], true);
        assert_eq!(updated["powerMode"]["maxConcurrentTasks"], 2);
        assert_eq!(updated["throttle"]["keepAlivePreserved"], true);
        assert!(dir.join("power-mode.json").exists());

        // 3. Nodes metrics aggregation includes self with updated power mode
        let nodes: Value = client
            .get(format!("{base}/api/nodes/metrics"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(nodes["ok"], true);
        let arr = nodes["nodes"].as_array().unwrap();
        assert!(!arr.is_empty());
        assert_eq!(arr[0]["isSelf"], true);
        assert_eq!(arr[0]["powerMode"]["enabled"], true);

        // 4. Provider health report exposes provider pool & multi-level fallback chains
        let health: Value = client
            .get(format!("{base}/api/providers/health"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(health["ok"], true);
        assert!(health["providers"].as_array().map(|a| !a.is_empty()).unwrap_or(false));
        assert!(health["roleFallbackChains"].is_object());

        handle.abort();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn performance_summary_list_etag_and_on_demand_full_detail_e2e() {
        let dir = std::env::temp_dir().join(format!("ha-perf-e2e-{}", uuid::Uuid::new_v4().simple()));
        let ui_dir = dir.join("ui");
        fs::create_dir_all(&ui_dir).unwrap();

        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let tid = "task-perf-cold-1";
        let long_output = "OUT_".repeat(800); // 3200 chars
        let long_detail = "DETAIL_".repeat(400); // 2800 chars
        {
            let seed_rt = KernelRuntime::new(cfg.clone(), true);
            seed_rt
                .store
                .cas_task_transition(tid, 0, "task.created", |_, _| {
                    let mut m = std::collections::BTreeMap::new();
                    m.insert("title".into(), Value::String("cold task".into()));
                    m.insert("directive".into(), Value::String("d".repeat(800)));
                    m.insert("agentKey".into(), Value::String("gp-mvp:ceo".into()));
                    m
                })
                .unwrap();
            let mut out_map = std::collections::BTreeMap::new();
            out_map.insert("text".into(), Value::String(long_output.clone()));
            seed_rt
                .store
                .append(&seed_rt.store.journal_path(tid), "model.text", out_map)
                .unwrap();
            for i in 1..=2u64 {
                let mut cm = std::collections::BTreeMap::new();
                cm.insert("checkpointId".into(), Value::String(format!("ckpt-{i}")));
                cm.insert("outcome".into(), Value::String("succeeded".into()));
                cm.insert("summary".into(), Value::String(format!("summary-{i}")));
                cm.insert("detail".into(), Value::String(long_detail.clone()));
                cm.insert("turnCount".into(), Value::from(i));
                seed_rt
                    .store
                    .append(&seed_rt.store.journal_path(tid), "checkpoint", cm)
                    .unwrap();
            }
            let mut close_m = std::collections::BTreeMap::new();
            close_m.insert("outcome".into(), Value::String("succeeded".into()));
            close_m.insert("closedBy".into(), Value::String("user".into()));
            seed_rt
                .store
                .append(&seed_rt.store.journal_path(tid), "task.closed", close_m)
                .unwrap();
        }
        let rt = KernelRuntime::new(cfg, false);
        let app = build_router(rt, ui_dir);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();
        let base = format!("http://{addr}");

        // 1. List endpoint returns lightweight summary + ETag
        let list_resp = client.get(format!("{base}/api/tasks")).send().await.unwrap();
        assert_eq!(list_resp.status(), reqwest::StatusCode::OK);
        let etag = list_resp
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .expect("ETag header must be present")
            .to_string();
        let list_json: Value = list_resp.json().await.unwrap();
        let t_summary = list_json["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["taskId"] == tid)
            .expect("task in list");
        assert!(t_summary["checkpoints"].as_array().map(|a| a.is_empty()).unwrap_or(true));
        assert!(t_summary["checkpoint"]["detail"].as_str().unwrap_or("").is_empty());
        assert!(t_summary["output"].as_str().unwrap_or("").len() < 400);

        // 2. Zero-clone ETag fast-path returns 304 Not Modified
        let not_mod = client
            .get(format!("{base}/api/tasks"))
            .header(reqwest::header::IF_NONE_MATCH, &etag)
            .send()
            .await
            .unwrap();
        assert_eq!(not_mod.status(), reqwest::StatusCode::NOT_MODIFIED);

        // 3. Single-task detail reloads full checkpoints, detail, and output on demand
        let detail: Value = client
            .get(format!("{base}/api/tasks/{tid}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(detail["task"]["checkpoints"].as_array().unwrap().len(), 2);
        assert_eq!(detail["task"]["checkpoint"]["detail"].as_str().unwrap(), long_detail);
        assert_eq!(detail["task"]["output"].as_str().unwrap(), long_output);

        // 4. Bug cache serves reads and invalidates immediately on write
        let b1: Value = client
            .post(format!("{base}/api/bugs"))
            .json(&json!({ "title": "cache invalidation check", "description": "desc" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(b1["ok"], true);
        let bugs_list: Value = client
            .get(format!("{base}/api/bugs"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(bugs_list["bugs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["title"] == "cache invalidation check"));

        handle.abort();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn ota_stage_supersedes_older_pending_and_exposes_status_without_violent_restart() {
        let dir = std::env::temp_dir().join(format!(
            "ha-server-ota-stage-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let app = build_router(rt, dir.join("ui"));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();
        let base = format!("http://{addr}");

        // 1. Initially no pending update ready, and apply-restart fails closed with 400
        let st0: Value = client
            .get(format!("{base}/api/daemon/update/status"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(st0["ok"], true);
        assert_eq!(st0["pendingUpdateReady"], false);

        let apply_empty = client
            .post(format!("{base}/api/daemon/update/apply-restart"))
            .send()
            .await
            .unwrap();
        assert_eq!(apply_empty.status(), reqwest::StatusCode::BAD_REQUEST);

        // 2. Stage v1, then stage v2 -> v2 supersedes v1 cleanly without restarting
        let bin1 = dir.join("fake-bin-v1");
        let bin2 = dir.join("fake-bin-v2");
        let ui_src = dir.join("ui-v2");
        fs::create_dir_all(&ui_src).unwrap();
        fs::write(&bin1, vec![b'1'; 4096]).unwrap();
        fs::write(&bin2, vec![b'2'; 8192]).unwrap();
        fs::write(ui_src.join("index.html"), "<html>v2</html>").unwrap();

        let r1: Value = client
            .post(format!("{base}/api/daemon/update/stage"))
            .json(&json!({
                "binaryPath": bin1.display().to_string(),
                "version": "0.1.50",
                "notes": "first staged build"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(r1["ok"], true);
        assert_eq!(r1["restartScheduled"], false);
        let rel1_id = r1["pendingRelease"]["releaseId"].as_str().unwrap().to_string();

        let r2: Value = client
            .post(format!("{base}/api/daemon/update/stage"))
            .json(&json!({
                "binaryPath": bin2.display().to_string(),
                "uiDir": ui_src.display().to_string(),
                "version": "0.1.51",
                "notes": "latest staged build"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(r2["ok"], true);
        assert_eq!(r2["pendingRelease"]["version"], "0.1.51");
        let rel2_id = r2["pendingRelease"]["releaseId"].as_str().unwrap().to_string();
        assert_ne!(rel1_id, rel2_id);

        // Old pending directory must be pruned; only latest v2 remains
        let pending_dirs: Vec<String> = fs::read_dir(dir.join("releases").join("pending"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(pending_dirs, vec![rel2_id]);

        // 3. Status endpoint reflects latest pending release
        let st1: Value = client
            .get(format!("{base}/api/daemon/update/status"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(st1["pendingUpdateReady"], true);
        assert_eq!(st1["pendingRelease"]["version"], "0.1.51");
        assert!(st1["pendingRelease"]["uiDir"].as_str().is_some());

        // 4. Artifact upload preserves version metadata for cluster WiFi auto-download
        let put_art: Value = client
            .put(format!("{base}/api/daemon/releases/artifacts/macos/aarch64?version=0.1.51&notes=latest"))
            .body(vec![b'3'; 4096])
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(put_art["ok"], true);
        assert_eq!(put_art["version"], "0.1.51");
        let list_art: Value = client
            .get(format!("{base}/api/daemon/releases/artifacts"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(list_art["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["os"] == "macos" && a["arch"] == "aarch64" && a["version"] == "0.1.51"));

        handle.abort();
        let _ = fs::remove_dir_all(&dir);
    }
}
