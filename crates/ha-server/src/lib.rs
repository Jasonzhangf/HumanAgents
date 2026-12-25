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
mod ui_bundle;
pub mod ui_mode;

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



#[derive(Clone, Copy)]
pub enum HttpRouteMount {
    App(fn() -> axum::routing::MethodRouter<AppState>),
    Narrow(fn(&'static str, &AppState) -> Router),
}

const fn http_route(
    path: &'static str,
    router: fn() -> axum::routing::MethodRouter<AppState>,
) -> (&'static str, HttpRouteMount) {
    (path, HttpRouteMount::App(router))
}

const fn http_narrow_route(
    path: &'static str,
    mount: fn(&'static str, &AppState) -> Router,
) -> (&'static str, HttpRouteMount) {
    (path, HttpRouteMount::Narrow(mount))
}

// @table:protocols protocol=http_gateway module=ha_server
pub static HTTP_PROTOCOL_ROUTE_TABLE: &[(&'static str, HttpRouteMount)] = &[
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
    // System, Governance, Providers & Workspaces external/blackbox endpoints
    http_route("/api/health", || get(routes::api::health)),
    http_route("/api/liveness", || get(routes::api::liveness)),
    http_route("/api/state/snapshot", || get(routes::api::get_state_snapshot)),
    http_route("/api/runtime/status", || get(routes::api::runtime_status)),
    http_route("/api/events", || get(routes::api::sse_events)),
    http_route("/api/providers", || get(routes::api::get_providers)),
    http_route("/api/providers/health", || get(routes::api::get_providers_health)),
    http_route("/api/stats/usage", || get(routes::api::get_usage_stats)),
    http_route("/api/system/metrics", || get(routes::api::get_system_metrics)),
    http_route("/api/system/ui-schema", || get(routes::api::get_system_ui_schema)),
    http_route("/api/projects/{project_id}/swarm-board", || get(routes::api::get_project_swarm_board)),
    http_route("/api/safety-guard", || get(routes::api::get_safety_guard).put(routes::api::put_safety_guard)),
    http_route("/api/mcp/servers", || get(routes::api::get_mcp_servers)),
    http_route("/api/skills", || get(routes::api::get_skills)),
    http_route("/api/mcp/servers/{name}", || axum::routing::put(routes::api::put_mcp_server).delete(routes::api::delete_mcp_server)),
    http_route("/api/mcp/servers/{name}/probe", || post(routes::api::post_probe_mcp_server)),
    http_route("/api/mcp/external-candidates", || get(routes::api::get_mcp_external_candidates)),
    http_route("/api/mcp/import", || post(routes::api::post_import_mcp_server)),
    http_route("/api/workspaces", || get(routes::api::get_workspaces)),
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
    http_route("/api/bugs", || get(routes::api::get_bugs)),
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
    http_route("/api/ui/mode", || get(routes::ui::get_ui_mode).put(routes::ui::put_ui_mode)),
    http_route("/updates/{file}", || get(routes::ui::serve_update_artifact)),
];

pub fn build_router_with_options(
    runtime: Arc<KernelRuntime>,
    ui_root: Option<PathBuf>,
    auth_policy: Arc<dyn auth::AuthPolicy>,
) -> Router {
    ha_plugins::install_default_plugins(&runtime);
    let state = AppState {
        runtime,
        ui_root,
        auth: auth_policy,
        ui_cache: Arc::new(routes::ui::UiStaticCache::default()),
    };
    let mut app_router = Router::new();
    let mut narrow_router = Router::new();
    for row in HTTP_PROTOCOL_ROUTE_TABLE {
        match row.1 {
            HttpRouteMount::App(build) => app_router = app_router.route(row.0, build()),
            HttpRouteMount::Narrow(mount) => {
                narrow_router = narrow_router.merge(mount(row.0, &state));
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
    use std::path::Path;

    fn spawn_test_server(
        listener: tokio::net::TcpListener,
        app: Router,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            if let Err(err) = axum::serve(listener, app).await {
                eprintln!("[ha-server][lib] test server exited with error: {err}");
            }
        })
    }

    fn cleanup_test_dir(dir: &Path) {
        if let Err(err) = fs::remove_dir_all(dir) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("[ha-server][lib] remove_dir_all failed: {err}");
            }
        }
    }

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
                covered(row.0),
                "HTTP gateway route `{}` has no RoutePermissionMatrix coverage",
                row.0
            );
            let guard = ha_config::http_gateway_route_guard(row.0);
            assert!(
                ha_config::ROUTE_PERMISSION_MATRIX_TABLE.iter().any(|perm| {
                    perm.channel == "http_gateway"
                        && perm.target == row.0
                        && perm.guard == guard
                }),
                "HTTP gateway route `{}` permission guard `{}` drifted from ROUTE_PERMISSION_MATRIX_TABLE",
                row.0,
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
        let registered: BTreeSet<&str> = acp::ACP_METHOD_TABLE.iter().map(|r| r.0).collect();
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
                seen.insert(row.0),
                "duplicate route path `{}` in HTTP_PROTOCOL_ROUTE_TABLE",
                row.0
            );
            assert!(
                !ha_config::http_gateway_route_guard(row.0).is_empty(),
                "empty guard on HTTP route `{}` in HTTP_PROTOCOL_ROUTE_TABLE",
                row.0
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
        let handle = spawn_test_server(listener, app);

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
        cleanup_test_dir(&dir);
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
        let h_ceo = spawn_test_server(listener_ceo, app_ceo);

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
        let h_worker = spawn_test_server(listener_worker, app_worker);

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
        cleanup_test_dir(&dir_ceo);
        cleanup_test_dir(&dir_worker);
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
        let handle = spawn_test_server(listener, app);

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
        cleanup_test_dir(&dir);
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
        let handle = spawn_test_server(listener, app);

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
        cleanup_test_dir(&dir);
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
        let handle = spawn_test_server(listener, app);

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

        // SSE handshake must announce the staged release so reconnecting/cached clients
        // immediately learn about a pending OTA even if they missed the one-shot broadcast.
        let mut sse = client
            .get(format!("{base}/api/events"))
            .send()
            .await
            .unwrap();
        let mut sse_buf = String::new();
        while !sse_buf.contains("daemon.update_ready") {
            let chunk = tokio::time::timeout(std::time::Duration::from_secs(2), sse.chunk())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            sse_buf.push_str(&String::from_utf8_lossy(&chunk));
        }
        assert!(sse_buf.contains(&rel2_id), "SSE handshake must carry pending release id");
        drop(sse);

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
        cleanup_test_dir(&dir);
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

        // V1 entry is retired: `/` redirects into the pure-Rust V2 WASM UI while preserving query.
        let index_resp = routes::ui::serve_index(
            State(st.clone()),
            "/?project=global".parse::<axum::http::Uri>().unwrap(),
        )
        .await;
        assert_eq!(index_resp.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(
            index_resp.headers().get(axum::http::header::LOCATION).and_then(|v| v.to_str().ok()),
            Some("/v2/?project=global")
        );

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
        let Json(p1_paths) = routes::api::get_agent_paths(
            State(st.clone()),
            AxumPath(proj1_exp.clone()),
        )
        .await;
        assert_eq!(
            p1_paths["primaryPath"].as_str(),
            Some(ws1_dir.to_string_lossy().as_ref())
        );

        let Json(p2_state) = routes::api::get_agent_state(
            State(st.clone()),
            AxumPath(proj2_exp),
            Query(Default::default()),
        )
        .await;
        assert!(
            p2_state["tasks"].as_array().unwrap().is_empty(),
            "Gate 4: BetaWS project must stay strictly isolated from AlphaWS tasks"
        );

        // Gate 3: 9-layer Context Inspection & Committed Checkpoints
        let Json(dbg_ctx) = routes::api::get_agent_debug_context(
            State(st.clone()),
            AxumPath(ceo_key),
            Query(Default::default()),
        )
        .await;
        assert_eq!(dbg_ctx["taskLayers"].as_array().unwrap().len(), 9);
        assert_eq!(dbg_ctx["view"]["contextBudget"]["windowTokens"], 262_144);
        assert!(!dbg_ctx["view"]["checkpoints"].as_array().unwrap().is_empty());

        // Gate 4 Dashboard & Gate 5 Read-only Trace Journal
        let Json(rt_status) = routes::api::runtime_status(
            State(st.clone()),
            Query(Default::default()),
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

        cleanup_test_dir(&dir);
    }

    #[tokio::test]
    async fn debug_context_projects_task_scoped_usage_without_trace_and_live_tool_policy() {
        use axum::extract::{Path as AxumPath, Query, State};
        use axum::Json;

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
        let Json(body) = routes::api::get_agent_debug_context(
            State(st.clone()), AxumPath(agent_key.into()), Query(Default::default()),
        ).await;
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
        let inspect = |index: usize| routes::api::get_agent_debug_context(
            State(st.clone()), AxumPath(agent_key.into()),
            Query(serde_json::from_value(json!({"taskId":task_id,"reqIndex":index})).unwrap()),
        );
        assert_eq!(inspect(0).await.0["view"]["contextBudget"]["usageSource"], "unavailable");
        rt.store.append(&rt.agent_debug_trace_path(agent_key), "model.request", [
            ("taskId".into(), json!(task_id)),
            ("response".into(), json!({"usage":{"inputTokens":1234}})),
        ].into()).unwrap();
        assert_eq!(inspect(0).await.0["view"]["contextBudget"]["usedTokens"], 1234);
        let stale = inspect(1).await.0;
        assert_eq!(stale["view"]["contextBudget"]["usageSource"], "unavailable");
        assert!(stale["activeRequest"].is_null());
        let other = routes::api::get_agent_debug_context(
            State(st), AxumPath("proj-other:explicit".into()), Query(Default::default()),
        ).await;
        assert_eq!(other.0["view"]["contextBudget"]["liveTurnTokens"], 0);
        assert_eq!(other.0["view"]["contextBudget"]["usageSource"], "unavailable");
        cleanup_test_dir(&dir);
    }

    #[test]
    fn http_ui_op_contract_table_and_gateway_route_table_contracts_are_consistent() {
        let mut seen_ui_ops = BTreeSet::new();
        for row in ha_config::HTTP_UI_OP_CONTRACT_TABLE {
            assert!(
                !row.route.is_empty() && row.route.contains('.'),
                "HTTP_UI_OP_CONTRACT_TABLE route `{}` must be `<resource>.<op>`",
                row.route
            );
            assert!(
                !row.guard.is_empty(),
                "HTTP_UI_OP_CONTRACT_TABLE route `{}` must declare a non-empty guard",
                row.route
            );
            assert!(
                seen_ui_ops.insert(row.route),
                "duplicate route `{}` in HTTP_UI_OP_CONTRACT_TABLE",
                row.route
            );
            assert!(
                ha_config::lookup_http_ui_op_contract(row.route).is_some(),
                "lookup_http_ui_op_contract failed for `{}`",
                row.route
            );
            assert!(
                ha_config::authorize_route_permission("human", "http_api", row.route).is_ok(),
                "HTTP_UI_OP_CONTRACT_TABLE route `{}` is not authorized in ROUTE_PERMISSION_MATRIX_TABLE",
                row.route
            );
        }
        assert!(
            ha_config::validate_http_ui_op_args("unknown.nonexistent_op", &json!({})).is_err(),
            "unregistered HTTP UI op must fail contract validation"
        );
        assert!(
            ha_config::validate_http_ui_op_args("task.close", &json!({})).is_err(),
            "task.close without required `actor` must fail contract validation"
        );
        assert!(
            ha_config::validate_http_ui_op_args("task.close", &json!({ "actor": "human" })).is_ok(),
            "task.close with required `actor` must pass contract validation"
        );

        let registered_paths: BTreeSet<&str> =
            HTTP_PROTOCOL_ROUTE_TABLE.iter().map(|r| r.0).collect();
        for row in HTTP_PROTOCOL_ROUTE_TABLE {
            assert!(
                row.0.starts_with('/'),
                "HTTP_PROTOCOL_ROUTE_TABLE path `{}` must start with `/`",
                row.0
            );
            assert!(
                ha_config::authorize_route_permission("http_client", "http_gateway", row.0)
                    .is_ok(),
                "HTTP_PROTOCOL_ROUTE_TABLE path `{}` is not authorized in ROUTE_PERMISSION_MATRIX_TABLE",
                row.0
            );
        }
        for perm in ha_config::ROUTE_PERMISSION_MATRIX_TABLE
            .iter()
            .filter(|r| r.channel == "http_gateway")
        {
            assert!(
                registered_paths.contains(perm.target),
                "ROUTE_PERMISSION_MATRIX_TABLE http_gateway target `{}` is missing from HTTP_PROTOCOL_ROUTE_TABLE",
                perm.target
            );
        }

        assert_eq!(
            acp::acp_supported_methods().into_iter().collect::<BTreeSet<_>>(),
            acp::ACP_METHOD_TABLE.iter().map(|r| r.0).collect::<BTreeSet<_>>(),
            "acp_supported_methods() drifted from ACP_METHOD_TABLE"
        );
        assert!(
            ha_config::validate_acp_op_args("unknown/method", &json!({})).is_err(),
            "unregistered ACP method must fail contract validation"
        );
        assert!(
            ha_config::validate_acp_op_args("session/permission_response", &json!({})).is_err(),
            "session/permission_response without required `taskId` must fail contract validation"
        );
        assert!(
            ha_config::validate_acp_op_args(
                "session/permission_response",
                &json!({ "taskId": "task-1", "decision": "approve" })
            )
            .is_ok(),
            "session/permission_response with required `taskId` must pass contract validation"
        );
    }
    #[tokio::test]
    async fn ota_pull_stages_matching_ui_bundle_and_ui_sync_validates_v2_wasm() {
        let up_dir = std::env::temp_dir().join(format!(
            "ha-server-ota-pull-up-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let low_dir = std::env::temp_dir().join(format!(
            "ha-server-ota-pull-low-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let repo_ui = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("workspace root")
            .join("docs/ui");

        let up_cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(up_dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let up_rt = KernelRuntime::new(up_cfg, false);
        let up_app = build_router_with_options(up_rt, Some(repo_ui), Arc::new(auth::AllowAllPolicy));
        let up_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_addr = up_listener.local_addr().unwrap();
        let up_handle = spawn_test_server(up_listener, up_app);

        let low_cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(low_dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let low_rt = KernelRuntime::new(low_cfg, false);
        let low_app = build_router_with_options(
            low_rt,
            Some(low_dir.join("ui")),
            Arc::new(auth::AllowAllPolicy),
        );
        let low_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let low_addr = low_listener.local_addr().unwrap();
        let low_handle = spawn_test_server(low_listener, low_app);

        let client = reqwest::Client::new();
        let up_base = format!("http://{up_addr}");
        let low_base = format!("http://{low_addr}");
        let os = std::env::consts::OS;
        let arch = std::env::consts::ARCH;

        let put: Value = client
            .put(format!(
                "{up_base}/api/daemon/releases/artifacts/{os}/{arch}?version=0.1.88&notes=ui-refresh"
            ))
            .body(vec![b'x'; 4096])
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(put["ok"], true, "{put}");

        let pulled: Value = client
            .post(format!("{low_base}/api/daemon/update/pull"))
            .json(&json!({
                "downloadUrl": format!("{up_base}/api/daemon/releases/download/{os}/{arch}"),
                "version": "0.1.88",
                "restart": false,
                "force": false,
                "autoPermissions": false
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(pulled["ok"], true, "{pulled}");
        let pending_ui = pulled["pendingRelease"]["uiDir"]
            .as_str()
            .expect("pulled pending release must carry a staged UI bundle")
            .to_string();
        let pending_ui_path = PathBuf::from(&pending_ui);
        let wasm_len = fs::metadata(pending_ui_path.join("v2/ha_ui.wasm"))
            .map(|m| m.len())
            .unwrap_or(0);
        assert!(wasm_len >= 50_000, "pulled UI bundle must include v2/ha_ui.wasm");
        let manifest: Value = serde_json::from_str(
            &fs::read_to_string(pending_ui_path.join("v2/ui-version.json")).unwrap(),
        )
        .unwrap();
        let build_id = manifest["buildId"].as_str().unwrap_or("");
        assert!(!build_id.is_empty());
        let index_html = fs::read_to_string(pending_ui_path.join("v2/index.html")).unwrap();
        assert!(
            index_html.contains(&format!("name=\"ha-ui-build-id\" content=\"{build_id}\"")),
            "pulled UI index must carry the same build identity as ui-version.json"
        );

        let broken_ui = low_dir.join("broken-ui");
        fs::create_dir_all(broken_ui.join("v2")).unwrap();
        fs::write(broken_ui.join("v2/index.html"), "<html>broken</html>").unwrap();
        assert!(
            crate::daemon::sync_ui_root_from_dir(&low_dir.join("ui-broken"), &broken_ui).is_err(),
            "UI activation must reject a v2 bundle missing ha_ui.wasm"
        );
        let synced_root = low_dir.join("ui-synced");
        assert_eq!(
            crate::daemon::sync_ui_root_from_dir(&synced_root, &pending_ui_path).unwrap(),
            true
        );
        assert!(synced_root.join("v2/ha_ui.wasm").is_file());

        up_handle.abort();
        low_handle.abort();
        cleanup_test_dir(&up_dir);
        cleanup_test_dir(&low_dir);
    }

    #[tokio::test]
    async fn ui_mode_switch_coexists_between_legacy_v2_and_react_v3() {
        use axum::extract::State;
        use axum::http::StatusCode;
        let dir = std::env::temp_dir().join(format!(
            "ha-ui-mode-e2e-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let ui_root = dir.join("ui");
        let data_root = dir.join("data");
        fs::create_dir_all(ui_root.join("v2")).unwrap();
        fs::create_dir_all(ui_root.join("v3/assets")).unwrap();
        fs::write(
            ui_root.join("v2/index.html"),
            "<!doctype html><html><body><div id=\"legacy-root\">legacy wasm</div></body></html>",
        )
        .unwrap();
        fs::write(
            ui_root.join("v3/index.html"),
            "<!doctype html><html><head><meta name=\"ha-ui-build-id\" content=\"0123456789abcdef\"></head><body><div id=\"root\"></div><script type=\"module\" src=\"/v3/assets/app.js\"></script></body></html>",
        )
        .unwrap();
        fs::write(ui_root.join("v3/assets/app.js"), "console.log('next')").unwrap();

        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(data_root.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let st = AppState {
            runtime: Arc::clone(&rt),
            ui_root: Some(ui_root.clone()),
            auth: Arc::new(auth::AllowAllPolicy),
            ui_cache: Arc::new(routes::ui::UiStaticCache::default()),
        };
        let index_location = |resp: axum::response::Response| {
            resp.headers()
                .get(axum::http::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        };
        let read_body = |resp: axum::response::Response| async move {
            String::from_utf8(
                axum::body::to_bytes(resp.into_body(), usize::MAX)
                    .await
                    .unwrap()
                    .to_vec(),
            )
            .unwrap()
        };

        // 1. default legacy mode -> `/` redirects to `/v2/` preserving query.
        let resp =
            routes::ui::serve_index(State(st.clone()), "/?project=global".parse().unwrap()).await;
        assert_eq!(resp.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(index_location(resp).as_deref(), Some("/v2/?project=global"));

        // 2. browser navigation to the legacy document gets the variant switcher pill injected
        //    while v3 coexists; non-HTML clients (OTA bundle sync) receive byte-exact assets.
        let mut nav_headers = axum::http::HeaderMap::new();
        nav_headers.insert(
            axum::http::header::ACCEPT,
            axum::http::HeaderValue::from_static("text/html,application/xhtml+xml"),
        );
        let resp = routes::ui::serve_ui_fallback(
            State(st.clone()),
            nav_headers.clone(),
            "/v2/".parse().unwrap(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = read_body(resp).await;
        assert!(body.contains("legacy-root"));
        assert!(body.contains(routes::ui::LEGACY_UI_SWITCHER_ID));
        assert!(body.contains("/api/ui/mode"));
        let raw_resp = routes::ui::serve_ui_fallback(
            State(st.clone()),
            axum::http::HeaderMap::new(),
            "/v2/".parse().unwrap(),
        )
        .await;
        assert_eq!(raw_resp.status(), StatusCode::OK);
        let raw_body = read_body(raw_resp).await;
        assert!(!raw_body.contains(routes::ui::LEGACY_UI_SWITCHER_ID));
        assert_eq!(
            raw_body.len(),
            fs::read_to_string(st.ui_root.as_ref().unwrap().join("v2/index.html"))
                .unwrap()
                .len()
        );

        // 3. react bundle is served at /v3/ (and nested assets) without the injected switcher.
        let resp = routes::ui::serve_ui_fallback(
            State(st.clone()),
            axum::http::HeaderMap::new(),
            "/v3/".parse().unwrap(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = read_body(resp).await;
        assert!(body.contains("ha-ui-build-id"));
        assert!(!body.contains(routes::ui::LEGACY_UI_SWITCHER_ID));
        let resp = routes::ui::serve_ui_fallback(
            State(st.clone()),
            axum::http::HeaderMap::new(),
            "/v3/assets/app.js".parse().unwrap(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);

        // 4. `/api/ui/mode` round trip through the real router switches `/` between the two UIs.
        let app = build_router_with_options(
            Arc::clone(&rt),
            Some(ui_root.clone()),
            Arc::new(auth::AllowAllPolicy),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = spawn_test_server(listener, app);
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let base = format!("http://{addr}");

        let mode: Value = client
            .get(format!("{base}/api/ui/mode"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(mode["mode"], "legacy");
        assert_eq!(mode["active"], "legacy");
        assert_eq!(mode["available"]["legacy"], true);
        assert_eq!(mode["available"]["next"], true);

        let switched: Value = client
            .put(format!("{base}/api/ui/mode"))
            .json(&json!({ "mode": "next" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(switched["mode"], "next");
        assert_eq!(switched["active"], "next");
        let resp = routes::ui::serve_index(State(st.clone()), "/".parse().unwrap()).await;
        assert_eq!(index_location(resp).as_deref(), Some("/v3/"));

        let switched_back: Value = client
            .put(format!("{base}/api/ui/mode"))
            .json(&json!({ "mode": "legacy" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(switched_back["active"], "legacy");
        let resp = routes::ui::serve_index(State(st.clone()), "/".parse().unwrap()).await;
        assert_eq!(index_location(resp).as_deref(), Some("/v2/"));

        let bad = client
            .put(format!("{base}/api/ui/mode"))
            .json(&json!({ "mode": "bogus" }))
            .send()
            .await
            .unwrap();
        assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

        // 5. without the v3 bundle: selecting next is rejected, /v3/ 404s and legacy stays untouched.
        fs::remove_dir_all(ui_root.join("v3")).unwrap();
        let rejected = client
            .put(format!("{base}/api/ui/mode"))
            .json(&json!({ "mode": "next" }))
            .send()
            .await
            .unwrap();
        assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
        let v3 = routes::ui::serve_ui_fallback(
            State(st.clone()),
            axum::http::HeaderMap::new(),
            "/v3/".parse().unwrap(),
        )
        .await;
        assert_eq!(v3.status(), StatusCode::NOT_FOUND);
        let legacy_plain = routes::ui::serve_ui_fallback(
            State(st.clone()),
            nav_headers,
            "/v2/".parse().unwrap(),
        )
        .await;
        let body = read_body(legacy_plain).await;
        assert!(
            !body.contains(routes::ui::LEGACY_UI_SWITCHER_ID),
            "legacy bundle alone must stay untouched"
        );

        handle.abort();
        cleanup_test_dir(&dir);
    }

}
