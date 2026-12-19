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

/// Single-source backend UI projection schema value, exported for drift gates
/// (`tests/ui_schema_fixture.rs`) and `GET /api/system/ui-schema`.
pub use routes::build_system_ui_schema_value as ui_schema_value;

use axum::middleware;
use axum::routing::{any, get, post, put};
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
    pub ui_cache: Arc<routes::ui::UiStaticCache>,
}



pub struct HttpRouteRow {
    pub path: &'static str,
    pub build: fn() -> axum::routing::MethodRouter<AppState>,
}

const fn http_route(
    path: &'static str,
    build: fn() -> axum::routing::MethodRouter<AppState>,
) -> HttpRouteRow {
    HttpRouteRow { path, build }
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
    http_route("/api/daemon/update/pull", || post(node_proxy::post_daemon_update_pull)),
    http_route("/api/daemon/upgrade", || post(node_proxy::post_daemon_upgrade)),
    // Cluster, QQBot, Patrol & Browser external/canvas endpoints
    http_route("/api/cluster/envelope", || post(routes::api::post_cluster_envelope)),
    http_route("/api/cluster/provider-error", || post(routes::api::post_cluster_provider_error)),
    http_route("/api/qqbot/inbound", || post(routes::api::post_qqbot_inbound)),
    http_route("/api/patrol/{project_id}/receive", || post(routes::api::post_patrol_project_receive)),
    http_route("/api/patrol/events", || get(routes::api::get_patrol_events).post(routes::api::post_patrol_event)),
    http_route("/api/browser/nodes", || get(routes::api::get_browser_nodes)),
    http_route("/api/browser/op", || post(routes::api::post_browser_op)),
    http_route("/api/browser/frame", || get(routes::api::get_browser_frame)),
    http_route("/api/browser/input", || post(routes::api::post_browser_input)),
    http_route("/api/browser/takeover-intent", || post(routes::api::post_browser_takeover_intent)),
    // System, Governance & Workspaces external/blackbox endpoints
    http_route("/api/health", || get(routes::api::health)),
    http_route("/api/liveness", || get(routes::api::liveness)),
    http_route("/api/state/snapshot", || get(routes::api::get_state_snapshot)),
    http_route("/api/events", || get(routes::api::sse_events)),
    http_route("/api/system/metrics", || get(routes::api::get_system_metrics)),
    http_route("/api/system/ui-schema", || get(routes::api::get_system_ui_schema)),
    http_route("/api/safety-guard", || get(routes::api::get_safety_guard).put(routes::api::put_safety_guard)),
    http_route("/api/workspaces", || get(routes::api::get_workspaces)),
    // Tasks & Chat core contract endpoints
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
        ui_cache: Arc::new(routes::ui::UiStaticCache::default()),
    };
    let mut app_router = Router::new();
    for row in HTTP_PROTOCOL_ROUTE_TABLE {
        app_router = app_router.route(row.path, (row.build)());
    }
    app_router
        .fallback(routes::ui::serve_ui_fallback)
        .with_state(state.clone())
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
    fn every_http_gateway_route_and_acp_method_is_covered_by_permission_matrix() {
        let covered = |target: &str| {
            ha_config::ROUTE_PERMISSION_MATRIX_TABLE.iter().any(|row| {
                row.target == target
                    || row.target.strip_suffix(".*").is_some_and(|prefix| {
                        target.starts_with(prefix)
                            && target.as_bytes().get(prefix.len()) == Some(&b'.')
                    })
            })
        };
        for row in HTTP_PROTOCOL_ROUTE_TABLE {
            assert!(
                covered(row.path),
                "HTTP gateway route `{}` has no RoutePermissionMatrix coverage",
                row.path
            );
            let guard = ha_config::http_gateway_route_guard(row.path);
            assert!(
                ha_config::ROUTE_PERMISSION_MATRIX_TABLE.iter().any(|perm| {
                    perm.channel == "http_gateway"
                        && perm.target == row.path
                        && perm.guard == guard
                }),
                "HTTP gateway route `{}` permission guard `{}` drifted from ROUTE_PERMISSION_MATRIX_TABLE",
                row.path,
                guard
            );
        }
        for row in ha_config::ACP_OP_CONTRACT_TABLE {
            assert!(
                covered(row.method),
                "ACP method `{}` has no RoutePermissionMatrix coverage",
                row.method
            );
            assert!(
                ha_config::ROUTE_PERMISSION_MATRIX_TABLE.iter().any(|perm| {
                    perm.channel == "acp_jsonrpc"
                        && perm.target == row.method
                        && perm.guard == row.guard
                }),
                "ACP method `{}` permission guard `{}` drifted from ROUTE_PERMISSION_MATRIX_TABLE",
                row.method,
                row.guard
            );
        }
    }

    #[test]
    fn acp_method_table_matches_acp_op_contract_methods() {
        let registered: BTreeSet<&str> = acp::ACP_METHOD_TABLE.iter().map(|r| r.method).collect();
        let contracted: BTreeSet<&str> = ha_config::ACP_OP_CONTRACT_TABLE
            .iter()
            .map(|r| r.method)
            .collect();
        assert_eq!(
            registered, contracted,
            "ACP_METHOD_TABLE drifted from ACP_OP_CONTRACT_TABLE"
        );
    }

    #[test]
    fn http_protocol_route_table_paths_are_unique_and_ablate_legacy_duplicates() {
        let mut seen = BTreeSet::new();
        for row in HTTP_PROTOCOL_ROUTE_TABLE {
            assert!(
                seen.insert(row.path),
                "duplicate route path `{}` in HTTP_PROTOCOL_ROUTE_TABLE",
                row.path
            );
            assert!(
                !ha_config::http_gateway_route_guard(row.path).is_empty(),
                "empty guard on HTTP route `{}` in HTTP_PROTOCOL_ROUTE_TABLE",
                row.path
            );
        }
        for ablated in [
            "/api/system/approval-matrix",
            "/api/bugs/{id}/reopen",
            "/api/bugs/{id}/update",
            "/api/tasks/{id}/close",
            "/api/tasks/{id}/approval",
            "/api/tasks/{id}/approval/audit",
            "/api/tasks/{id}/audit",
            "/api/tasks/{id}/stop",
            "/api/tasks/{id}/resume",
            "/api/tasks/{id}/reopen",
            "/api/runtime/status",
            "/api/providers",
            "/api/providers/health",
            "/api/stats/usage",
            "/api/projects/{project_id}/swarm-board",
            "/api/agents/{key}/state",
            "/api/agents/{key}/debug-context",
            "/api/agents/{key}/paths",
            "/api/approvals/inbox",
            "/api/memory/pending",
            "/api/bugs",
            "/api/designs/{design_id}/document",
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
        let app = build_router_with_options(rt, Some(ui_dir), Arc::new(auth::AllowAllPolicy));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();
        let base = format!("http://{addr}");

        let html = client.get(format!("{base}/")).send().await.unwrap().text().await.unwrap();
        assert!(html.contains("HumanAgent"));

        let status: Value = client.get(format!("{base}/api/query/runtime/status")).send().await.unwrap().json().await.unwrap();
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
            .post(format!("{base}/api/op/workspace/new"))
            .json(&json!({ "op": "create", "name": "Demo WS", "cwd": dir.display().to_string() }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let ws_id = ws_res["workspace"]["id"].as_str().unwrap().to_string();
        let ws_patch: Value = client
            .post(format!("{base}/api/op/workspace/{ws_id}"))
            .json(&json!({ "op": "update", "name": "Renamed WS" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(ws_patch["workspace"]["name"], "Renamed WS");
        let proj_res: Value = client
            .post(format!("{base}/api/op/workspace/{ws_id}"))
            .json(&json!({ "op": "create_project", "name": "Sub Proj" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let proj_id = proj_res["id"].as_str().unwrap().to_string();
        let proj_patch: Value = client
            .post(format!("{base}/api/op/project/{proj_id}"))
            .json(&json!({ "op": "update", "name": "Renamed Proj" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(proj_patch["project"]["name"], "Renamed Proj");
        let proj_del = client
            .post(format!("{base}/api/op/project/{proj_id}"))
            .json(&json!({ "op": "delete" }))
            .send()
            .await
            .unwrap();
        assert!(proj_del.status().is_success());
        let ws_del = client
            .post(format!("{base}/api/op/workspace/{ws_id}"))
            .json(&json!({ "op": "delete" }))
            .send()
            .await
            .unwrap();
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
        let app_ceo = build_router_with_options(rt_ceo.clone(), None, Arc::new(auth::AllowAllPolicy));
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
        let app_worker = build_router_with_options(rt_worker.clone(), None, Arc::new(auth::AllowAllPolicy));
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
        let app = build_router_with_options(rt, None, Arc::new(auth::AllowAllPolicy));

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
            .post(format!("{base}/api/op/system/local"))
            .json(&json!({
                "op": "set_power_mode",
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
            .get(format!("{base}/api/query/provider/health"))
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
        let app = build_router_with_options(rt, Some(ui_dir), Arc::new(auth::AllowAllPolicy));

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
            .post(format!("{base}/api/op/bug/new"))
            .json(&json!({ "op": "create", "title": "cache invalidation check", "description": "desc" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(b1["ok"], true);
        let bugs_list: Value = client
            .get(format!("{base}/api/query/bug/list"))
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
        let app = build_router_with_options(rt, Some(dir.join("ui")), Arc::new(auth::AllowAllPolicy));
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
            .post(format!("{base}/api/op/daemon/local"))
            .json(&json!({ "op": "apply_update_restart" }))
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

    #[tokio::test]
    async fn mia_mvp_5_gates_http_in_memory_and_host_isolation_end_to_end() {
        use axum::body::to_bytes;
        use axum::extract::{Path as AxumPath, Query, State};
        use axum::http::{HeaderMap, StatusCode};
        use axum::Json;

        async fn resp_json(resp: axum::response::Response) -> (StatusCode, Value) {
            let status = resp.status();
            let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            let val: Value = serde_json::from_slice(&bytes).unwrap();
            (status, val)
        }

        let dir = std::env::temp_dir().join(format!(
            "ha-mia-5gates-inmem-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let data_root = dir.join("data");
        let ws1_dir = dir.join("ws-alpha");
        let ws2_dir = dir.join("ws-beta");
        fs::create_dir_all(&data_root).unwrap();
        fs::create_dir_all(&ws1_dir).unwrap();
        fs::create_dir_all(&ws2_dir).unwrap();
        fs::write(ws1_dir.join("README.md"), "# Mia Gate 2 Workspace
").unwrap();

        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("workspace root")
            .to_path_buf();
        let ui_root = repo_root.join("docs/ui");

        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(data_root.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let st = AppState {
            runtime: Arc::clone(&rt),
            ui_root: Some(ui_root),
            auth: Arc::new(auth::AllowAllPolicy),
            ui_cache: Arc::new(routes::ui::UiStaticCache::default()),
        };

        // Host Mia Isolation: custom data_root must never inherit host ~/.zterm or host workspaces
        assert!(
            ha_operators::zterm_bridge_op::load_zterm_daemon_runtime_for_data_root(&data_root).is_none(),
            "isolated data_root must not bind to host ~/.zterm/daemon-runtime.json"
        );
        let Json(nodes_body) = node_proxy::get_nodes(State(st.clone())).await;
        assert_eq!(nodes_body["nodes"].as_array().unwrap().len(), 1);
        assert_eq!(nodes_body["nodes"][0]["isSelf"], true);
        let Json(ws_initial) = routes::api::get_workspaces(State(st.clone())).await;
        assert_eq!(ws_initial["workspaces"].as_array().unwrap().len(), 0);

        // Static UI Bundle & Default Board Shell verification (`GET /`)
        let index_resp = routes::ui::serve_index(State(st.clone()), HeaderMap::new()).await;
        assert_eq!(index_resp.status(), StatusCode::OK);
        let index_html = String::from_utf8(
            to_bytes(index_resp.into_body(), usize::MAX).await.unwrap().to_vec(),
        )
        .unwrap();
        assert!(index_html.contains(r#"data-panel="board""#));
        assert!(index_html.contains(r#"data-panel="session""#));
        assert!(index_html.contains(r#"id="agent-tab-panel""#));
        assert!(index_html.contains(r#"id="agent-session""#));

        // Gate 1: Chat intake -> [ask] -> Waiting -> Human reply via task.approve -> Succeeded + Single Main Session reuse
        let ceo_key = ha_types::DEFAULT_CEO_AGENT_KEY.to_string();
        let (st_c1, c1) = resp_json(
            routes::api::post_chat(
                State(st.clone()),
                Json(serde_json::from_value(json!({
                    "agentKey": ceo_key,
                    "input": "请创建执行任务：校验配置表结构完整性"
                })).unwrap()),
            )
            .await,
        )
        .await;
        assert_eq!(st_c1, StatusCode::OK, "{c1}");
        let main_tid = c1["task"]["snapshot"]["taskId"]
            .as_str()
            .or_else(|| c1["task"]["taskId"].as_str())
            .expect("main taskId")
            .to_string();

        for _ in 0..40 {
            if rt.get_task(&main_tid).unwrap().snapshot.status == ha_types::TaskStatus::Succeeded {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }
        assert_eq!(rt.get_task(&main_tid).unwrap().snapshot.turn_count, 1);

        // Second message triggers [ask] while reusing the Single Main Session (`main_tid`)
        let (st_c2, c2) = resp_json(
            routes::api::post_chat(
                State(st.clone()),
                Json(serde_json::from_value(json!({
                    "agentKey": ceo_key,
                    "input": "[ask] 请向我确认输出格式"
                })).unwrap()),
            )
            .await,
        )
        .await;
        assert_eq!(st_c2, StatusCode::OK, "{c2}");
        for _ in 0..40 {
            if rt.get_task(&main_tid).unwrap().snapshot.status == ha_types::TaskStatus::Waiting {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }
        let waiting_snap = rt.get_task(&main_tid).unwrap().snapshot;
        assert_eq!(waiting_snap.status, ha_types::TaskStatus::Waiting);
        assert_eq!(waiting_snap.turn_count, 2);

        // User submits custom answer ("JSON 格式") via unified `/api/op/task/{id}` `approve`
        let (st_ap, ap_body) = resp_json(
            routes::api::post_resource_op(
                State(st.clone()),
                AxumPath(("task".into(), main_tid.clone())),
                Json(json!({
                    "op": "approve",
                    "decision": "approve",
                    "actor": "human",
                    "note": "JSON 格式"
                })),
            )
            .await,
        )
        .await;
        assert_eq!(st_ap, StatusCode::OK, "{ap_body}");
        assert_eq!(ap_body["task"]["status"], "succeeded", "{ap_body}");
        assert_eq!(ap_body["task"]["taskId"], main_tid);

        let (_, hist_after_ap) = resp_json(
            routes::api::get_chat_history(
                State(st.clone()),
                HeaderMap::new(),
                Query(serde_json::from_value(json!({ "agentKey": ceo_key })).unwrap()),
            )
            .await,
        )
        .await;
        let msgs = hist_after_ap["messages"].as_array().unwrap();
        assert!(
            msgs.iter().any(|m| {
                m["data"]["content"]
                    .as_str()
                    .unwrap_or("")
                    .contains("审批通过后已完成任务：JSON 格式")
            }),
            "Gate 1: approving [ask] must emit assistant completion conclusion to chat history: {msgs:?}"
        );

        // Follow-up message continues reusing Single Main Session (`turn_count` -> 3)
        let (st_c3, _) = resp_json(
            routes::api::post_chat(
                State(st.clone()),
                Json(serde_json::from_value(json!({
                    "agentKey": ceo_key,
                    "input": "请继续总结当前状态并落盘收口"
                })).unwrap()),
            )
            .await,
        )
        .await;
        assert_eq!(st_c3, StatusCode::OK);
        for _ in 0..40 {
            let snap = rt.get_task(&main_tid).unwrap().snapshot;
            if snap.status == ha_types::TaskStatus::Succeeded && snap.turn_count >= 3 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }
        assert_eq!(rt.get_task(&main_tid).unwrap().snapshot.turn_count, 3);

        // Gate 2 & Gate 4: Register two isolated workspaces/projects and verify cwd + scope isolation
        let (_, ws1_res) = resp_json(
            routes::api::post_resource_op(
                State(st.clone()),
                AxumPath(("workspace".into(), "new".into())),
                Json(json!({
                    "op": "create",
                    "name": "AlphaWS",
                    "cwd": ws1_dir.to_string_lossy()
                })),
            )
            .await,
        )
        .await;
        let proj1_id = ws1_res["workspace"]["projects"][0]["id"].as_str().unwrap().to_string();
        let proj1_exp = ha_types::default_explicit_agent_for_project(&proj1_id);

        let (_, ws2_res) = resp_json(
            routes::api::post_resource_op(
                State(st.clone()),
                AxumPath(("workspace".into(), "new".into())),
                Json(json!({
                    "op": "create",
                    "name": "BetaWS",
                    "cwd": ws2_dir.to_string_lossy()
                })),
            )
            .await,
        )
        .await;
        let proj2_id = ws2_res["workspace"]["projects"][0]["id"].as_str().unwrap().to_string();
        let proj2_exp = ha_types::default_explicit_agent_for_project(&proj2_id);

        let (_, p1_chat) = resp_json(
            routes::api::post_chat(
                State(st.clone()),
                Json(serde_json::from_value(json!({
                    "agentKey": proj1_exp,
                    "input": "请执行项目 Alpha 工作目录检查任务"
                })).unwrap()),
            )
            .await,
        )
        .await;
        let p1_tid = p1_chat["task"]["snapshot"]["taskId"]
            .as_str()
            .or_else(|| p1_chat["task"]["taskId"].as_str())
            .unwrap()
            .to_string();
        for _ in 0..40 {
            if rt.get_task(&p1_tid).unwrap().snapshot.status == ha_types::TaskStatus::Succeeded {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }
        let (_, p1_paths) = resp_json(
            routes::api::get_resource_query(
                State(st.clone()),
                AxumPath(("agent".into(), "paths".into())),
                Query([("agentKey".to_string(), proj1_exp.clone())].into()),
            )
            .await,
        )
        .await;
        assert_eq!(
            p1_paths["primaryPath"].as_str(),
            Some(ws1_dir.to_string_lossy().as_ref())
        );

        let (_, p2_state) = resp_json(
            routes::api::get_resource_query(
                State(st.clone()),
                AxumPath(("agent".into(), "state".into())),
                Query([("agentKey".to_string(), proj2_exp)].into()),
            )
            .await,
        )
        .await;
        assert!(
            p2_state["tasks"].as_array().unwrap().is_empty(),
            "Gate 4: BetaWS project must stay strictly isolated from AlphaWS tasks"
        );

        // Gate 3: 5-layer Context Inspection & Committed Checkpoints
        let (_, dbg_ctx) = resp_json(
            routes::api::get_resource_query(
                State(st.clone()),
                AxumPath(("agent".into(), "debug_context".into())),
                Query([("agentKey".to_string(), ceo_key)].into()),
            )
            .await,
        )
        .await;
        assert_eq!(dbg_ctx["taskLayers"].as_array().unwrap().len(), 5);
        assert_eq!(dbg_ctx["view"]["contextBudget"]["windowTokens"], 262_144);
        assert!(!dbg_ctx["view"]["checkpoints"].as_array().unwrap().is_empty());

        // Gate 4 Dashboard & Gate 5 Read-only Trace Journal
        let (_, rt_status) = resp_json(
            routes::api::get_resource_query(
                State(st.clone()),
                AxumPath(("runtime".into(), "status".into())),
                Query(Default::default()),
            )
            .await,
        )
        .await;
        assert_eq!(rt_status["engine"], "rust");
        assert!(rt_status["tasksTotal"].as_u64().unwrap() >= 2);

        let Json(j_body) = routes::api::get_journal(
            State(st.clone()),
            AxumPath(main_tid),
        )
        .await.unwrap();
        let j_entries = j_body["entries"].as_array().unwrap();
        assert!(j_entries.iter().any(|e| e["kind"] == "task.created"));
        assert!(j_entries.iter().any(|e| e["kind"] == "task.waiting"));
        assert!(j_entries.iter().any(|e| e["kind"] == "task.approval_resolved"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn debug_context_projects_task_scoped_usage_without_trace_and_live_tool_policy() {
        use axum::body::to_bytes;
        use axum::extract::{Path as AxumPath, Query, State};
        async fn q_json(resp: axum::response::Response) -> Value {
            let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            serde_json::from_slice(&bytes).unwrap()
        }

        let dir = std::env::temp_dir().join(format!("ha-debug-context-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let task_id = "task-debug-usage";
        let agent_key = "proj-debug:explicit";
        rt.create_task(
            ha_operators::task_ops::TaskCreateInput {
                task_id: Some(task_id.into()),
                title: "debug usage".into(),
                directive: "inspect usage".into(),
                project_id: Some("proj-debug".into()),
                creator_id: Some(agent_key.into()),
                initial_owner: Some(agent_key.into()),
                agent_key: Some(agent_key.into()),
                ..Default::default()
            },
            false,
            ha_runtime::CreateTrustLevel::Internal,
        ).unwrap();
        let rec = ha_operators::stats_op::UsageLedgerRecord {
            ts: "2026-12-12T00:00:00Z".into(), ts_ms: 1_800_000_000_000,
            provider_id: "fake".into(), key_id: "no-key".into(), model: "test".into(),
            project_id: "proj-debug".into(), agent_key: agent_key.into(),
            agent_category: "explicit".into(), work_role: "interaction".into(),
            task_id: Some(task_id.into()), ok: true, error_code: None,
            input_tokens: 300_000, output_tokens: 10, cached_input_tokens: 0,
            total_tokens: 300_010, latency_ms: 1,
        };
        rt.record_model_usage(&rec);
        let st = AppState { runtime: Arc::clone(&rt), ui_root: None, auth: Arc::new(auth::AllowAllPolicy), ui_cache: Arc::new(routes::ui::UiStaticCache::default()) };
        let body = q_json(routes::api::get_resource_query(
            State(st.clone()),
            AxumPath(("agent".into(), "debug_context".into())),
            Query([("agentKey".to_string(), agent_key.to_string())].into()),
        ).await).await;
        assert_eq!(body["view"]["contextBudget"]["liveTurnTokens"], 300_000);
        assert_eq!(body["view"]["contextBudget"]["usageSource"], "task_usage_ledger");
        assert!(body["view"]["contextBudget"]["usedPercent"].as_f64().unwrap() > 100.0);
        let projected_tools: Vec<_> = body["view"]["staticSections"]["tools"]
            .as_array().unwrap().iter().filter_map(|tool| tool["name"].as_str()).collect();
        let expected_policy = ha_operators::fsm::resolve_turn_tool_policy(
            &ha_operators::fsm::TurnToolPolicyInput {
                role: ha_types::ConsoleAgentRole::Explicit,
                subagent_role: None,
                is_design_agent: false,
                write_scope: &[],
                is_active_ceo_node: rt.is_active_ceo_node(),
            project_has_inflight_execution: false,
            },
        );
        let expected_tools: Vec<_> = expected_policy.tools.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(projected_tools, expected_tools);
        let inspect = |index: usize| {
            let st_c = st.clone();
            async move {
                q_json(routes::api::get_resource_query(
                    State(st_c),
                    AxumPath(("agent".into(), "debug_context".into())),
                    Query([
                        ("agentKey".to_string(), agent_key.to_string()),
                        ("taskId".to_string(), task_id.to_string()),
                        ("reqIndex".to_string(), index.to_string()),
                    ].into()),
                ).await).await
            }
        };
        assert_eq!(inspect(0).await["view"]["contextBudget"]["usageSource"], "unavailable");
        rt.store.append(&rt.agent_debug_trace_path(agent_key), "model.request", [
            ("taskId".into(), json!(task_id)),
            ("response".into(), json!({"usage":{"inputTokens":1234}})),
        ].into()).unwrap();
        assert_eq!(inspect(0).await["view"]["contextBudget"]["usedTokens"], 1234);
        let stale = inspect(1).await;
        assert_eq!(stale["view"]["contextBudget"]["usageSource"], "unavailable");
        assert!(stale["activeRequest"].is_null());
        let other = q_json(routes::api::get_resource_query(
            State(st),
            AxumPath(("agent".into(), "debug_context".into())),
            Query([("agentKey".to_string(), "proj-other:explicit".to_string())].into()),
        ).await).await;
        assert_eq!(other["view"]["contextBudget"]["liveTurnTokens"], 0);
        assert_eq!(other["view"]["contextBudget"]["usageSource"], "unavailable");
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn wave2_query_bus_and_wave3_project_center_in_memory_end_to_end() {
        use axum::body::to_bytes;
        use axum::extract::{Path as AxumPath, Query, State};
        use axum::http::StatusCode;
        use axum::Json;
        use ha_operators::task_ops::TaskCreateInput;
        use ha_runtime::CreateTrustLevel;
        use ha_types::{
            ApprovalKind, DeliveryOutcome, DesignSession, DesignSessionStatus, SubagentRole,
            TaskKind,
        };
        use std::collections::BTreeMap;

        async fn resp_json(resp: axum::response::Response) -> (StatusCode, Value) {
            let status = resp.status();
            let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            let val: Value = serde_json::from_slice(&bytes).unwrap();
            (status, val)
        }

        let dir = std::env::temp_dir().join(format!(
            "ha-wave23-inmem-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let ws_dir = dir.join("workspace");
        let beta_dir = dir.join("beta");
        fs::create_dir_all(ws_dir.join(".appsdk")).unwrap();
        fs::create_dir_all(&beta_dir).unwrap();
        fs::write(
            ws_dir.join(".appsdk/requirements.json"),
            json!({
                "changes": [{
                    "request": {
                        "project_id": "humanagent",
                        "requirement_id": "pc-wave3-goal",
                        "text": "HumanAgent Project Center V1\n4 core views"
                    },
                    "result": {
                        "requirement_id": "pc-wave3-goal",
                        "status": "active",
                        "text": "HumanAgent Project Center V1\n4 core views",
                        "version": 1
                    }
                }]
            })
            .to_string(),
        )
        .unwrap();

        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let ws = rt.create_workspace_with_machine("CenterDemo", &ws_dir.display().to_string(), None, None);
        let proj_id = ws.projects[0].id.clone();
        rt.update_project(&proj_id, Some("CenterDemo"), None).unwrap();
        let ws_beta = rt.create_workspace_with_machine("BetaService", &beta_dir.display().to_string(), None, None);
        let beta_id = ws_beta.projects[0].id.clone();
        let explicit = ha_types::default_explicit_agent_for_project(&proj_id);
        let implicit = ha_types::default_implicit_agent_for_project(&proj_id);
        let beta_implicit = ha_types::default_implicit_agent_for_project(&beta_id);

        // Seed Project Center task hierarchy (active root + leader + workers + reviewer + dead upstream + historical root)
        let root_task = rt
            .create_task(
                TaskCreateInput {
                    title: "重构项目中心".into(),
                    directive: "实现 Overview/Board/Members/Graph".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some("user".into()),
                    agent_key: Some(explicit.clone()),
                    initial_owner: Some(explicit.clone()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let leader_task = rt
            .create_task(
                TaskCreateInput {
                    title: "执行项目中心后端与前端".into(),
                    directive: "拆解并推进交付".into(),
                    project_id: Some(proj_id.clone()),
                    parent_task_id: Some(root_task.task_id.clone()),
                    creator_id: Some(explicit.clone()),
                    agent_key: Some(implicit.clone()),
                    initial_owner: Some(implicit.clone()),
                    task_kind: Some(TaskKind::Work),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let worker_running = rt
            .create_task(
                TaskCreateInput {
                    title: "实现后端 Projection API".into(),
                    directive: "编写 s11_projection".into(),
                    project_id: Some(proj_id.clone()),
                    parent_task_id: Some(leader_task.task_id.clone()),
                    creator_id: Some(implicit.clone()),
                    agent_key: Some(implicit.clone()),
                    initial_owner: Some(implicit.clone()),
                    subagent_role: Some(SubagentRole::Worker),
                    task_kind: Some(TaskKind::Work),
                    write_scope: vec!["crates/ha-runtime/src/projection.rs".into()],
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let worker_pending_review = rt
            .create_task(
                TaskCreateInput {
                    title: "表驱动规则收口".into(),
                    directive: "提交审查".into(),
                    project_id: Some(proj_id.clone()),
                    parent_task_id: Some(leader_task.task_id.clone()),
                    creator_id: Some(implicit.clone()),
                    agent_key: Some(implicit.clone()),
                    initial_owner: Some(implicit.clone()),
                    subagent_role: Some(SubagentRole::Worker),
                    task_kind: Some(TaskKind::Work),
                    write_scope: vec!["crates/ha-operators/src/project_center_op.rs".into()],
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        rt.store
            .append(
                &rt.store.journal_path(&worker_pending_review.task_id),
                "task.updated",
                BTreeMap::from([(
                    "deliveryOutcome".into(),
                    Value::String(DeliveryOutcome::ExecutedPendingReview.as_str().into()),
                )]),
            )
            .unwrap();
        rt.store
            .append(
                &rt.store.journal_path(&worker_pending_review.task_id),
                "task.handoff",
                BTreeMap::from([
                    ("fromOwner".into(), json!(implicit)),
                    ("toOwner".into(), json!(implicit)),
                    ("stage".into(), json!("ready_for_review")),
                    ("ownerEpoch".into(), json!(1)),
                ]),
            )
            .unwrap();
        let reviewer_waiting = rt
            .create_task(
                TaskCreateInput {
                    title: "独立审查等待上游".into(),
                    directive: "等待后端 API".into(),
                    project_id: Some(proj_id.clone()),
                    parent_task_id: Some(leader_task.task_id.clone()),
                    creator_id: Some(implicit.clone()),
                    agent_key: Some(implicit.clone()),
                    initial_owner: Some(implicit.clone()),
                    subagent_role: Some(SubagentRole::Reviewer),
                    task_kind: Some(TaskKind::Fast),
                    depends_on: vec![worker_running.task_id.clone()],
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let worker_rich = rt
            .create_task(
                TaskCreateInput {
                    title: "完整产出交付物".into(),
                    directive: "输出完整设计文档".into(),
                    project_id: Some(proj_id.clone()),
                    parent_task_id: Some(leader_task.task_id.clone()),
                    creator_id: Some(implicit.clone()),
                    agent_key: Some(implicit.clone()),
                    initial_owner: Some(implicit.clone()),
                    subagent_role: Some(SubagentRole::Worker),
                    task_kind: Some(TaskKind::Fast),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let rich_md = "# Wave 3 Single-Pass Deliverable\n\nVerified single-pass assembly.";
        rt.store
            .append(
                &rt.store.journal_path(&worker_rich.task_id),
                "model.text",
                BTreeMap::from([("text".into(), json!(rich_md))]),
            )
            .unwrap();
        rt.store
            .append(
                &rt.store.journal_path(&worker_rich.task_id),
                "checkpoint",
                BTreeMap::from([
                    ("checkpointId".into(), json!("ckpt-w3-1")),
                    ("outcome".into(), json!("succeeded")),
                    ("summary".into(), json!("已输出完整架构文档")),
                    ("turnCount".into(), json!(1)),
                ]),
            )
            .unwrap();
        rt.store
            .append(
                &rt.store.journal_path(&worker_rich.task_id),
                "task.closed",
                BTreeMap::from([
                    ("outcome".into(), json!("succeeded")),
                    ("closedBy".into(), json!(implicit)),
                    ("deliveryOutcome".into(), json!("verified_delivered")),
                ]),
            )
            .unwrap();
        let failed_upstream = rt
            .create_task(
                TaskCreateInput {
                    title: "上游构建失败任务".into(),
                    directive: "模拟失败".into(),
                    project_id: Some(proj_id.clone()),
                    parent_task_id: Some(leader_task.task_id.clone()),
                    creator_id: Some(implicit.clone()),
                    agent_key: Some(implicit.clone()),
                    initial_owner: Some(implicit.clone()),
                    subagent_role: Some(SubagentRole::Worker),
                    task_kind: Some(TaskKind::Fast),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        rt.store
            .append(
                &rt.store.journal_path(&failed_upstream.task_id),
                "task.failed",
                BTreeMap::from([
                    ("code".into(), json!("build.failed")),
                    ("message".into(), json!("compile failed")),
                ]),
            )
            .unwrap();
        let blocked_by_dead = rt
            .create_task(
                TaskCreateInput {
                    title: "下游集成验证".into(),
                    directive: "等待上游构建".into(),
                    project_id: Some(proj_id.clone()),
                    parent_task_id: Some(leader_task.task_id.clone()),
                    creator_id: Some(implicit.clone()),
                    agent_key: Some(implicit.clone()),
                    initial_owner: Some(implicit.clone()),
                    subagent_role: Some(SubagentRole::Worker),
                    task_kind: Some(TaskKind::Fast),
                    depends_on: vec![failed_upstream.task_id.clone()],
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let historical_root = rt
            .create_task(
                TaskCreateInput {
                    title: "历史已结案根目标".into(),
                    directive: "历史结案".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some("user".into()),
                    agent_key: Some(explicit.clone()),
                    initial_owner: Some(explicit.clone()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        rt.store
            .append(
                &rt.store.journal_path(&historical_root.task_id),
                "task.closed",
                BTreeMap::from([
                    ("outcome".into(), json!("succeeded")),
                    ("closedBy".into(), json!("user")),
                    ("deliveryOutcome".into(), json!("verified_delivered")),
                ]),
            )
            .unwrap();
        let explicit_ask = rt
            .create_task(
                TaskCreateInput {
                    title: "确认发布策略".into(),
                    directive: "询问用户".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some("user".into()),
                    agent_key: Some(explicit.clone()),
                    initial_owner: Some(explicit.clone()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        rt.escalate_task_blocked_with_options_ex(
            &explicit_ask.task_id,
            ApprovalKind::Feedback,
            "请确认是否启用增量发布？",
            &["立即启用".into(), "暂缓".into()],
            &explicit,
            false,
            None,
        )
        .unwrap();

        // Seed beta running task for global CEO tieredOverview
        let beta_running = rt
            .create_task(
                TaskCreateInput {
                    title: "构建并发调度引擎".into(),
                    directive: "实现调度核心".into(),
                    project_id: Some(beta_id.clone()),
                    creator_id: Some(ha_types::default_explicit_agent_for_project(&beta_id)),
                    agent_key: Some(beta_implicit.clone()),
                    initial_owner: Some(beta_implicit.clone()),
                    workspace_cwd: Some(beta_dir.display().to_string()),
                    task_kind: Some(TaskKind::Work),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        rt.store
            .append(
                &rt.store.journal_path(&beta_running.task_id),
                "task.updated",
                BTreeMap::from([("status".into(), json!(ha_types::TaskStatus::Running))]),
            )
            .unwrap();

        // Seed design session with final markdown document
        let designs_dir = dir.join("designs");
        fs::create_dir_all(&designs_dir).unwrap();
        let design = DesignSession {
            design_id: "design-w23-test".into(),
            project_id: proj_id.clone(),
            workspace_cwd: Some(ws_dir.display().to_string()),
            title: "Wave 2+3 架构方案".into(),
            goal: "验证 query bus 与单遍投影".into(),
            status: DesignSessionStatus::PausedForHuman,
            participants: Vec::new(),
            round_budget: 3,
            current_round: 1,
            active_ticket_holder_id: None,
            active_task_id: None,
            status_message: Some("等待确认方案".into()),
            doc_path: None,
            seed_docs: Vec::new(),
            rounds: Vec::new(),
            human_messages: Vec::new(),
            final_design_markdown: Some("# Final Wave 2+3 Design\nUnified bus.".into()),
            final_design_path: None,
            delivered_ticket_id: None,
            delivered_bug_id: None,
            delivered_bug_kind: None,
            participant_conversations: BTreeMap::new(),
            created_at: "2026-12-18T00:00:00Z".into(),
            updated_at: "2026-12-18T00:00:00Z".into(),
        };
        fs::write(
            designs_dir.join("design-w23-test.json"),
            serde_json::to_string_pretty(&design).unwrap(),
        )
        .unwrap();

        // Seed bug, pending memory, usage ledger, and swarm board post
        let bug = rt
            .create_bug(
                Some(&proj_id),
                ha_types::BugKind::Bug,
                "Wave 2 query bug check",
                "verify bug/list route",
                Some("p1"),
                Some("test"),
                vec![],
                vec![],
                "user",
            )
            .unwrap();

        drop(rt);
        let rt = KernelRuntime::new(
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            })),
            true,
        );
        rt.propose_memory_for_approval_with_skill(
            ha_types::MemoryTargetScope::ProjectMemory,
            Some(&proj_id),
            None,
            "单遍投影经验",
            "避免二次扫描任务快照",
            None,
        );
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64
            - 1_000;
        rt.record_model_usage(&ha_operators::stats_op::UsageLedgerRecord {
            ts: "2026-12-18T00:00:00Z".into(),
            ts_ms: now_ms,
            provider_id: "fake".into(),
            key_id: "no-key".into(),
            model: "fake-model".into(),
            project_id: proj_id.clone(),
            agent_key: explicit.clone(),
            agent_category: "explicit".into(),
            work_role: "interaction".into(),
            task_id: Some(root_task.task_id.clone()),
            ok: true,
            error_code: None,
            input_tokens: 1200,
            output_tokens: 300,
            cached_input_tokens: 0,
            total_tokens: 1500,
            latency_ms: 12,
        });

        let st = AppState {
            runtime: Arc::clone(&rt),
            ui_root: None,
            auth: Arc::new(auth::AllowAllPolicy),
            ui_cache: Arc::new(routes::ui::UiStaticCache::default()),
        };

        // Post swarm board message via unified op bus
        let (st_sw_post, sw_post) = resp_json(
            routes::api::post_resource_op(
                State(st.clone()),
                AxumPath(("project".into(), proj_id.clone())),
                Json(json!({
                    "op": "swarm_post",
                    "rootTaskId": root_task.task_id,
                    "text": "Visual check ok.\nScreenshot: /tmp/w3-shot.png | Board verified"
                })),
            )
            .await,
        )
        .await;
        assert_eq!(st_sw_post, StatusCode::OK, "{sw_post}");

        // ---- Wave 2 Verification: All 11 consolidated `/api/query/{resource}/{view}` routes ----
        let query = |res: &str, view: &str, params: Vec<(&str, String)>| {
            let st_c = st.clone();
            let res_s = res.to_string();
            let view_s = view.to_string();
            let map: BTreeMap<String, String> = params
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect();
            async move {
                resp_json(
                    routes::api::get_resource_query(
                        State(st_c),
                        AxumPath((res_s, view_s)),
                        Query(map),
                    )
                    .await,
                )
                .await
            }
        };

        // 1. provider/list
        let (c_plist, plist) = query("provider", "list", vec![]).await;
        assert_eq!(c_plist, StatusCode::OK, "{plist}");
        assert_eq!(plist["ok"], true, "{plist}");
        assert!(plist["pool"].is_array(), "{plist}");
        assert!(plist["defaultProvider"].is_string(), "{plist}");

        // 2. provider/health (with ProviderCongestion* ablated cleanly)
        let (c_phealth, phealth) = query("provider", "health", vec![]).await;
        assert_eq!(c_phealth, StatusCode::OK, "{phealth}");
        assert_eq!(phealth["ok"], true);
        assert!(phealth["providers"].is_array(), "{phealth}");
        assert_eq!(phealth["poolHealthTier"], "healthy", "{phealth}");
        assert!(phealth["roleFallbackChains"].is_object(), "{phealth}");

        // 3. stats/usage
        let (c_usage, usage) = query(
            "stats",
            "usage",
            vec![("range", "last_week".into()), ("saveTimezone", "false".into())],
        )
        .await;
        assert_eq!(c_usage, StatusCode::OK, "{usage}");
        assert_eq!(usage["ok"], true, "{usage}");
        assert_eq!(usage["summary"]["totalTokens"], 1500, "{usage}");

        // 4. runtime/status
        let (c_rt, rt_body) = query(
            "runtime",
            "status",
            vec![("statusGroup", "active".into()), ("limit", "20".into())],
        )
        .await;
        assert_eq!(c_rt, StatusCode::OK, "{rt_body}");
        assert_eq!(rt_body["engine"], "rust");
        assert!(rt_body["tasks"].is_array());

        // 5. project/swarm_board
        let (c_sw, sw_body) = query(
            "project",
            "swarm_board",
            vec![
                ("projectId", proj_id.clone()),
                ("rootTaskId", root_task.task_id.clone()),
            ],
        )
        .await;
        assert_eq!(c_sw, StatusCode::OK, "{sw_body}");
        assert_eq!(sw_body["headSeq"], 1);
        assert_eq!(sw_body["screenshots"].as_array().unwrap().len(), 1);

        // 6. memory/pending (summaryOnly & full)
        let (c_msum, msum) = query(
            "memory",
            "pending",
            vec![("summaryOnly", "true".into())],
        )
        .await;
        assert_eq!(c_msum, StatusCode::OK, "{msum}");
        assert_eq!(msum["summaryOnly"], true);
        assert_eq!(msum["byProject"][&proj_id], 1);

        let (c_mlist, mlist) = query(
            "memory",
            "pending",
            vec![("projectId", proj_id.clone())],
        )
        .await;
        assert_eq!(c_mlist, StatusCode::OK, "{mlist}");
        assert_eq!(mlist["items"].as_array().unwrap().len(), 1, "{mlist}");

        // 7. design/document (inline markdown view + attachment download markdown view)
        let ddoc_inline_resp = routes::api::get_resource_query(
            State(st.clone()),
            AxumPath(("design".into(), "document".into())),
            Query(BTreeMap::from([("designId".to_string(), design.design_id.clone())])),
        )
        .await;
        assert_eq!(ddoc_inline_resp.status(), StatusCode::OK);
        let inline_text = String::from_utf8(
            to_bytes(ddoc_inline_resp.into_body(), usize::MAX).await.unwrap().to_vec(),
        )
        .unwrap();
        assert!(inline_text.contains("# Final Wave 2+3 Design"));

        let ddoc_dl_resp = routes::api::get_resource_query(
            State(st.clone()),
            AxumPath(("design".into(), "document".into())),
            Query(BTreeMap::from([
                ("designId".to_string(), design.design_id.clone()),
                ("download".to_string(), "true".to_string()),
            ])),
        )
        .await;
        assert_eq!(ddoc_dl_resp.status(), StatusCode::OK);
        let dl_text = String::from_utf8(
            to_bytes(ddoc_dl_resp.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(dl_text.contains("# Final Wave 2+3 Design"));

        // 8. bug/list
        let (c_bugs, bugs_body) = query(
            "bug",
            "list",
            vec![("projectId", proj_id.clone()), ("limit", "10".into())],
        )
        .await;
        assert_eq!(c_bugs, StatusCode::OK, "{bugs_body}");
        assert!(bugs_body["bugs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["bugId"] == bug.bug_id));

        // 9. agent/state
        let (c_astate, astate) = query(
            "agent",
            "state",
            vec![
                ("agentKey", explicit.clone()),
                ("completedLimit", "5".into()),
            ],
        )
        .await;
        assert_eq!(c_astate, StatusCode::OK, "{astate}");
        assert!(astate["tasks"].is_array());
        assert!(astate["tasksVersion"].as_u64().unwrap_or(0) > 0);

        // 10. agent/debug_context
        let (c_adbg, adbg) = query(
            "agent",
            "debug_context",
            vec![("agentKey", explicit.clone())],
        )
        .await;
        assert_eq!(c_adbg, StatusCode::OK, "{adbg}");
        assert_eq!(adbg["taskLayers"].as_array().unwrap().len(), 5);

        // 11. agent/paths
        let (c_apaths, apaths) = query(
            "agent",
            "paths",
            vec![("agentKey", explicit.clone())],
        )
        .await;
        assert_eq!(c_apaths, StatusCode::OK, "{apaths}");
        assert_eq!(
            apaths["primaryPath"].as_str(),
            Some(ws_dir.to_string_lossy().as_ref())
        );

        // 12. approval/inbox (consolidated from legacy Narrow router /api/approvals/inbox)
        let (c_ainbox, ainbox) = query("approval", "inbox", vec![]).await;
        assert_eq!(c_ainbox, StatusCode::OK, "{ainbox}");
        assert!(ainbox["totalItems"].as_u64().unwrap_or(0) >= 1, "{ainbox}");
        assert!(ainbox["tickets"].is_array(), "{ainbox}");

        // ---- Wave 3 Verification: Single-Pass Project Center (`project/center`) ----
        let (c_pc, center) = query("project", "center", vec![("id", proj_id.clone())]).await;
        assert_eq!(c_pc, StatusCode::OK, "{center}");
        assert_eq!(center["ok"], true);
        assert_eq!(center["projectId"], proj_id);
        assert_eq!(center["projectName"], "CenterDemo");
        assert_eq!(
            center["overview"]["goal"]["title"],
            "HumanAgent Project Center V1"
        );
        assert_eq!(center["overview"]["goal"]["source"], "requirements_file");

        // Strict needsAttention: ask_user + design_paused_for_human
        let attention = center["overview"]["needsAttention"].as_array().unwrap();
        assert_eq!(attention.len(), 2, "{attention:?}");
        assert!(attention
            .iter()
            .any(|a| a["kind"] == "ask_user" && a["sourceTaskId"] == explicit_ask.task_id));
        assert!(attention
            .iter()
            .any(|a| a["kind"] == "design_paused_for_human" && a["id"] == design.design_id));

        // Active workGoals vs historicalGoals + deliverables
        assert!(center["overview"]["workGoals"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["rootTaskId"] == root_task.task_id && g["leader"] == implicit));
        assert!(center["overview"]["historicalGoals"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["rootTaskId"] == historical_root.task_id && g["isActive"] == false));
        assert!(center["overview"]["recentDeliverables"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["taskId"] == worker_rich.task_id
                && d["fullContentAvailable"] == true
                && d["deliverableContent"] == rich_md));

        // Board 4 columns + deadProducer
        let board_dead = center["board"]["columns"]["pending"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["taskId"] == blocked_by_dead.task_id)
            .expect("blocked_by_dead in board.columns.pending");
        assert_eq!(board_dead["deadProducer"], true);
        assert!(center["board"]["columns"]["pending_review"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["taskId"] == worker_pending_review.task_id));

        // Members dual status deduplication
        let exec_members = center["members"]["execution"].as_array().unwrap();
        let worker_member = exec_members
            .iter()
            .find(|m| m["agentKey"] == implicit && m["role"] == "worker")
            .expect("deduplicated worker member");
        assert_eq!(worker_member["businessStatus"], "pending_review");
        assert_eq!(worker_member["runtimeStatus"], "released");
        let reviewer_member = exec_members
            .iter()
            .find(|m| m["agentKey"] == implicit && m["role"] == "reviewer")
            .expect("waiting reviewer member");
        assert_eq!(reviewer_member["currentTaskId"], reviewer_waiting.task_id);
        assert_eq!(reviewer_member["businessStatus"], "waiting_dependency");
        assert_eq!(reviewer_member["runtimeStatus"], "not_started");

        // Graph decomposition vs dependency edges, critical path & deadUpstreamAudit
        let edges = center["graph"]["edges"].as_array().unwrap();
        assert!(edges.iter().any(|e| {
            e["kind"] == "decomposition"
                && e["from"] == leader_task.task_id
                && e["to"] == worker_running.task_id
        }));
        assert!(edges.iter().any(|e| {
            e["kind"] == "dependency"
                && e["from"] == worker_running.task_id
                && e["to"] == reviewer_waiting.task_id
        }));
        assert_eq!(
            center["graph"]["globalSummary"]["globalStatus"],
            "critical_blocked"
        );
        assert!(center["graph"]["trees"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["rootTaskId"] == root_task.task_id
                && !t["criticalPathNodeIds"].as_array().unwrap().is_empty()));

        // Incremental section & sinceVersion short-circuit
        let (_, ov_only) = query(
            "project",
            "center",
            vec![
                ("id", proj_id.clone()),
                ("section", "overview".into()),
            ],
        )
        .await;
        assert_eq!(ov_only["section"], "overview");
        assert!(ov_only.get("board").is_none());
        let proj_ver = ov_only["projectVersion"].as_str().unwrap().to_string();
        let (_, ov_unchanged) = query(
            "project",
            "center",
            vec![
                ("id", proj_id.clone()),
                ("section", "overview".into()),
                ("sinceVersion", proj_ver),
            ],
        )
        .await;
        assert_eq!(ov_unchanged["unchanged"], true);

        // Global CEO scope tieredOverview
        let (_, global_center) = query("project", "center", vec![("id", "global".into())]).await;
        assert_eq!(global_center["ok"], true);
        assert_eq!(
            global_center["overview"]["tieredOverview"]["isGlobalCeoScope"],
            true
        );
        assert!(global_center["overview"]["tieredOverview"]["runningByProject"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["projectId"] == beta_id));

        fs::remove_dir_all(&dir).unwrap();
    }
}
