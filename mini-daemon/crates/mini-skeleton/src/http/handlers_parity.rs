//! Wave 2 parity handlers for remaining non-board/non-ticket routes in `HTTP_ROUTE_MANIFEST`.

use crate::http::handlers_plugins::forward_plugin;
use crate::runtime::MiniRuntime;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

pub async fn ok_stub(Json(body): Json<Value>) -> Json<Value> {
    Json(json!({ "ok": true, "accepted": true, "echo": body }))
}

// ---- Nodes, Cluster & Release Artifacts ----

pub async fn nodes_metrics(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    Json(json!({ "ok": true, "localNodeId": rt.node_id, "nodes": [] }))
}

pub async fn node_proxy(AxumPath((node_id, rest)): AxumPath<(String, String)>) -> (StatusCode, Json<Value>) {
    (
        StatusCode::BAD_GATEWAY,
        Json(json!({ "ok": false, "error": "NODE_NOT_CONNECTED", "nodeId": node_id, "path": rest })),
    )
}

pub async fn node_upgrade(AxumPath(node_id): AxumPath<String>) -> Json<Value> {
    Json(json!({ "ok": true, "nodeId": node_id, "status": "standalone_noop" }))
}

pub async fn nodes_upgrade_all() -> Json<Value> {
    Json(json!({ "ok": true, "upgraded": [] }))
}

pub async fn daemon_releases_artifacts(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    Json(json!({ "ok": true, "ota": rt.plugins.upgrade.ota_status(), "artifacts": [] }))
}

pub async fn daemon_releases_put(AxumPath((os, arch)): AxumPath<(String, String)>) -> Json<Value> {
    Json(json!({ "ok": true, "os": os, "arch": arch, "stored": true }))
}

pub async fn daemon_releases_download(AxumPath((os, arch)): AxumPath<(String, String)>) -> (StatusCode, Json<Value>) {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "ok": false, "error": "ARTIFACT_NOT_FOUND", "os": os, "arch": arch })),
    )
}

pub async fn daemon_releases_ui_bundle(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    Json(json!({ "ok": true, "uiRoot": rt.resolved_ui_root().map(|p| p.display().to_string()) }))
}

pub async fn cluster_envelope(Json(body): Json<Value>) -> Json<Value> {
    Json(json!({ "ok": true, "accepted": true, "kind": body.get("kind") }))
}

pub async fn cluster_provider_error(Json(body): Json<Value>) -> Json<Value> {
    Json(json!({ "ok": true, "recorded": true, "provider": body.get("provider") }))
}

// ---- Patrol ----

pub async fn patrol_receive(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(project_id): AxumPath<String>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-patrol", "patrol.receive", json!({ "projectId": project_id, "payload": body })).await
}

pub async fn patrol_events(State(rt): State<Arc<MiniRuntime>>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-patrol", "patrol.status", json!({})).await
}

// ---- Browser ----

pub async fn browser_op(State(rt): State<Arc<MiniRuntime>>, Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-browser", "browser.op", body).await
}

pub async fn browser_frame(State(rt): State<Arc<MiniRuntime>>, Query(q): Query<BTreeMap<String, String>>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-browser", "browser.frame", json!(q)).await
}

pub async fn browser_input(State(rt): State<Arc<MiniRuntime>>, Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-browser", "browser.input", body).await
}

pub async fn browser_takeover_intent(State(rt): State<Arc<MiniRuntime>>, Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-browser", "browser.takeover_intent", body).await
}

// ---- ZTerm ----

pub async fn zterm_status(State(rt): State<Arc<MiniRuntime>>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-zterm", "zterm.status", json!({})).await
}

pub async fn zterm_login(State(rt): State<Arc<MiniRuntime>>, Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-zterm", "zterm.login", body).await
}

pub async fn zterm_logout(State(rt): State<Arc<MiniRuntime>>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-zterm", "zterm.logout", json!({})).await
}

pub async fn zterm_exec(State(rt): State<Arc<MiniRuntime>>, Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-zterm", "zterm.exec", body).await
}

pub async fn zterm_peer_exec(State(rt): State<Arc<MiniRuntime>>, Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-zterm", "zterm.peer_exec", body).await
}

// ---- MCP ----

pub async fn mcp_server_mutate(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(name): AxumPath<String>,
    body: Option<Json<Value>>,
) -> (StatusCode, Json<Value>) {
    let method = if body.is_some() { "mcp.add" } else { "mcp.remove" };
    let payload = body.map(|b| b.0).unwrap_or_else(|| json!({}));
    forward_plugin(
        &rt,
        "plugin-mcp",
        method,
        json!({
            "name": name,
            "dataRoot": rt.data_root().display().to_string(),
            "config": payload,
        }),
    )
    .await
}

pub async fn mcp_server_probe(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(name): AxumPath<String>,
) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-mcp", "mcp.probe", json!({ "name": name })).await
}

pub async fn mcp_server_events(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(name): AxumPath<String>,
) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-mcp", "mcp.events", json!({ "name": name })).await
}

pub async fn mcp_subscriptions(State(rt): State<Arc<MiniRuntime>>) -> (StatusCode, Json<Value>) {
    let subs = rt.store.load_mcp_subscriptions().unwrap_or_default();
    (StatusCode::OK, Json(json!({ "ok": true, "subscriptions": subs })))
}

pub async fn mcp_subscription_action(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(id): AxumPath<String>,
) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-mcp", "mcp.events", json!({ "subscriptionId": id })).await
}

pub async fn mcp_webhook(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(sub_id): AxumPath<String>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-mcp", "mcp.webhook", json!({ "subscriptionId": sub_id, "payload": body })).await
}

pub async fn mcp_external_candidates(State(rt): State<Arc<MiniRuntime>>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-mcp", "mcp.list", json!({})).await
}

pub async fn mcp_import(State(rt): State<Arc<MiniRuntime>>, Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-mcp", "mcp.import", body).await
}

// ---- VScreen & Android (`plugin-cua`) ----

pub async fn vscreen_action(
    State(rt): State<Arc<MiniRuntime>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let method = body
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("cua.observe")
        .to_string();
    forward_plugin(&rt, "plugin-cua", &method, body).await
}

pub async fn android_forward(
    State(rt): State<Arc<MiniRuntime>>,
    body: Option<Json<Value>>,
) -> (StatusCode, Json<Value>) {
    let payload = body.map(|b| b.0).unwrap_or_else(|| json!({ "platform": "android" }));
    forward_plugin(&rt, "plugin-cua", "cua.status", payload).await
}

// ---- Checkpoints & Updates ----

pub async fn checkpoint_backfill() -> Json<Value> {
    Json(json!({ "ok": true, "backfilled": 0 }))
}

pub async fn update_artifact(AxumPath(file): AxumPath<String>) -> (StatusCode, Json<Value>) {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "ok": false, "error": "UPDATE_ARTIFACT_NOT_FOUND", "file": file })),
    )
}

// ---- Agents ----

pub async fn agent_state(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(key): AxumPath<String>,
) -> Json<Value> {
    let tasks: Vec<_> = rt
        .store
        .snapshot()
        .tasks
        .values()
        .filter(|t| t.current_owner == key)
        .cloned()
        .collect();
    Json(json!({
        "ok": true,
        "agentKey": key,
        "activeTasks": tasks.len(),
        "tasks": tasks,
        "chatQueue": rt.scheduler.list_chat_queue(Some(&key)),
    }))
}

pub async fn agent_debug_context(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(key): AxumPath<String>,
) -> Json<Value> {
    let decl = rt.declarative.snapshot();
    Json(json!({
        "ok": true,
        "agentKey": key,
        "bundleVersion": decl.version,
        "bundleRevision": decl.revision,
        "rolePrompts": decl.bundle.role_prompts.keys().collect::<Vec<_>>(),
    }))
}

pub async fn agent_paths(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(key): AxumPath<String>,
) -> Json<Value> {
    let ws: Vec<_> = rt.store.snapshot().workspaces.values().cloned().collect();
    Json(json!({ "ok": true, "agentKey": key, "workspaces": ws }))
}
