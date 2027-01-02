//! Table-driven MCP subscription lifecycle and `plugin-cua` VScreen/Android route dispatch.

use crate::http::handlers_plugins::forward_plugin;
use crate::runtime::MiniRuntime;
use crate::util::now_ms;
use axum::body::Bytes;
use axum::extract::{MatchedPath, Query, State};
use axum::http::{Method, StatusCode};
use axum::Json;
use mini_config::McpEventSubscription;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Copy)]
enum McpSubAction {
    Delete,
    SetStatus(&'static str),
}

// @table:decisions object=McpSubRouteRule module=cua_mcp_routes
struct McpSubRouteRule {
    method: Method,
    path: &'static str,
    action: McpSubAction,
}

const MCP_SUB_ACTION_TABLE: &[McpSubRouteRule] = &[
    McpSubRouteRule {
        method: Method::DELETE,
        path: "/api/mcp/event-subscriptions/{id}",
        action: McpSubAction::Delete,
    },
    McpSubRouteRule {
        method: Method::POST,
        path: "/api/mcp/event-subscriptions/{id}/pause",
        action: McpSubAction::SetStatus("paused"),
    },
    McpSubRouteRule {
        method: Method::POST,
        path: "/api/mcp/event-subscriptions/{id}/resume",
        action: McpSubAction::SetStatus("active"),
    },
];

// @table:decisions object=CuaRouteRule module=cua_mcp_routes
struct CuaRouteRule {
    method: Method,
    path: &'static str,
    rpc_method: &'static str,
}

const VSCREEN_ROUTE_TABLE: &[CuaRouteRule] = &[
    CuaRouteRule { method: Method::POST, path: "/api/vscreen/create", rpc_method: "vscreen.create" },
    CuaRouteRule { method: Method::POST, path: "/api/vscreen/destroy", rpc_method: "vscreen.destroy" },
    CuaRouteRule { method: Method::POST, path: "/api/vscreen/launch", rpc_method: "vscreen.launch" },
    CuaRouteRule { method: Method::POST, path: "/api/vscreen/observe", rpc_method: "vscreen.observe" },
    CuaRouteRule { method: Method::POST, path: "/api/vscreen/act", rpc_method: "vscreen.act" },
];

const ANDROID_ROUTE_TABLE: &[CuaRouteRule] = &[
    CuaRouteRule { method: Method::GET, path: "/api/android/storage-policy", rpc_method: "android.storage_policy" },
    CuaRouteRule { method: Method::PUT, path: "/api/android/storage-policy", rpc_method: "android.storage_policy" },
    CuaRouteRule { method: Method::GET, path: "/api/android/storage/usage", rpc_method: "android.storage_usage" },
    CuaRouteRule { method: Method::POST, path: "/api/android/storage/list", rpc_method: "android.storage_list" },
    CuaRouteRule { method: Method::POST, path: "/api/android/storage/read", rpc_method: "android.storage_read" },
    CuaRouteRule { method: Method::POST, path: "/api/android/storage/cleanup", rpc_method: "android.storage_cleanup" },
    CuaRouteRule { method: Method::GET, path: "/api/android/device-security", rpc_method: "android.device_security" },
    CuaRouteRule { method: Method::PUT, path: "/api/android/device-security", rpc_method: "android.device_security" },
    CuaRouteRule { method: Method::GET, path: "/api/android/sandbox/status", rpc_method: "android.sandbox.status" },
    CuaRouteRule { method: Method::POST, path: "/api/android/sandbox/toggle", rpc_method: "android.sandbox.toggle" },
    CuaRouteRule { method: Method::POST, path: "/api/android/sandbox/exec", rpc_method: "android.sandbox.exec" },
    CuaRouteRule { method: Method::POST, path: "/api/android/sandbox/mirror", rpc_method: "android.sandbox.mirror" },
    CuaRouteRule { method: Method::POST, path: "/api/android/sandbox/reset", rpc_method: "android.sandbox.reset" },
    CuaRouteRule { method: Method::GET, path: "/api/android/a11y/status", rpc_method: "android.a11y.status" },
    CuaRouteRule { method: Method::POST, path: "/api/android/a11y/action", rpc_method: "android.a11y.action" },
    CuaRouteRule { method: Method::GET, path: "/api/android/browser/status", rpc_method: "android.browser.status" },
    CuaRouteRule { method: Method::POST, path: "/api/android/browser/op", rpc_method: "android.browser.op" },
    CuaRouteRule { method: Method::POST, path: "/api/android/browser/search", rpc_method: "android.browser.search" },
];

fn resolve_cua_rpc(
    table: &'static [CuaRouteRule],
    method: &Method,
    path: &str,
) -> Result<Option<&'static str>, &'static str> {
    appsdk_table_engine::find_rule(table, |r| &r.method == method && r.path == path)
        .map(|opt| opt.map(|r| r.rpc_method))
}

fn opt_non_empty(body: &Value, keys: &[&str]) -> Option<String> {
    crate::tools::first_non_empty_str(body, keys).map(str::to_string)
}

/// `POST /api/mcp/event-subscriptions` — create and persist a new MCP event subscription.
pub async fn mcp_subscriptions_create(
    State(rt): State<Arc<MiniRuntime>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let Some(server) = opt_non_empty(&body, &["server", "serverName"]) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "MISSING_SERVER" })),
        );
    };
    let Some(event_name) = opt_non_empty(&body, &["eventName", "event_name", "event"]) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "MISSING_EVENT_NAME" })),
        );
    };
    let sub_id = opt_non_empty(&body, &["subscriptionId", "id"])
        .unwrap_or_else(|| format!("sub-{}", uuid::Uuid::new_v4().simple()));
    let mut subs = match rt.store.load_mcp_subscriptions() {
        Ok(list) => list,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": e.to_string() })),
            );
        }
    };
    if subs.iter().any(|s| s.subscription_id == sub_id) {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "ok": false, "error": "SUBSCRIPTION_ALREADY_EXISTS", "subscriptionId": sub_id })),
        );
    }
    let created = McpEventSubscription {
        subscription_id: sub_id.clone(),
        server,
        event_name,
        arguments: body.get("arguments").cloned().unwrap_or_else(|| json!({})),
        project_id: opt_non_empty(&body, &["projectId", "project_id"])
            .unwrap_or_else(|| "default".to_string()),
        target_agent_key: opt_non_empty(&body, &["targetAgentKey", "target_agent_key", "agentKey"])
            .unwrap_or_else(|| "global:ceo".to_string()),
        workspace_cwd: opt_non_empty(&body, &["workspaceCwd", "workspace_cwd"]),
        delivery_mode: opt_non_empty(&body, &["deliveryMode", "delivery_mode"])
            .unwrap_or_else(|| "webhook".to_string()),
        status: opt_non_empty(&body, &["status"]).unwrap_or_else(|| "active".to_string()),
        cursor: opt_non_empty(&body, &["cursor"]),
        callback_url: opt_non_empty(&body, &["callbackUrl", "callback_url"]),
        webhook_secret: opt_non_empty(&body, &["webhookSecret", "webhook_secret"]),
        ttl_ms: body.get("ttlMs").or_else(|| body.get("ttl_ms")).and_then(Value::as_u64),
        poll_interval_ms: body
            .get("pollIntervalMs")
            .or_else(|| body.get("poll_interval_ms"))
            .and_then(Value::as_u64),
        extra: BTreeMap::from([("createdAtMs".to_string(), json!(now_ms()))]),
    };
    subs.push(created.clone());
    if let Err(e) = rt.store.save_mcp_subscriptions(&subs) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        );
    }
    (
        StatusCode::CREATED,
        Json(json!({ "ok": true, "subscriptionId": sub_id, "subscription": created })),
    )
}

/// `DELETE /api/mcp/event-subscriptions/{id}`, `POST .../{id}/pause`, `POST .../{id}/resume`.
pub async fn mcp_subscription_action(
    State(rt): State<Arc<MiniRuntime>>,
    method: Method,
    matched: MatchedPath,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> (StatusCode, Json<Value>) {
    let action = match appsdk_table_engine::find_rule(MCP_SUB_ACTION_TABLE, |r| {
        r.method == method && r.path == matched.as_str()
    }) {
        Ok(Some(rule)) => rule.action,
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "ok": false, "error": "SUBSCRIPTION_ROUTE_NOT_FOUND", "path": matched.as_str() })),
            );
        }
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": e })),
            );
        }
    };
    let mut subs = match rt.store.load_mcp_subscriptions() {
        Ok(list) => list,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": e.to_string() })),
            );
        }
    };
    let Some(pos) = subs.iter().position(|s| s.subscription_id == id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": "SUBSCRIPTION_NOT_FOUND", "subscriptionId": id })),
        );
    };
    let response_body = match action {
        McpSubAction::Delete => {
            let removed = subs.remove(pos);
            json!({ "ok": true, "deleted": true, "subscriptionId": id, "subscription": removed })
        }
        McpSubAction::SetStatus(next_status) => {
            subs[pos].status = next_status.to_string();
            subs[pos].extra.insert("updatedAtMs".to_string(), json!(now_ms()));
            json!({ "ok": true, "subscriptionId": id, "status": next_status, "subscription": subs[pos] })
        }
    };
    if let Err(e) = rt.store.save_mcp_subscriptions(&subs) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        );
    }
    (StatusCode::OK, Json(response_body))
}

fn merge_query_and_body(query: BTreeMap<String, String>, body: &Bytes) -> Result<Value, String> {
    let mut payload = if body.is_empty() {
        Map::new()
    } else {
        match serde_json::from_slice::<Value>(body) {
            Ok(Value::Object(m)) => m,
            Ok(other) => {
                let mut m = Map::new();
                m.insert("value".to_string(), other);
                m
            }
            Err(e) => return Err(format!("INVALID_JSON_BODY: {e}")),
        }
    };
    for (k, v) in query {
        payload.entry(k).or_insert_with(|| Value::String(v));
    }
    Ok(Value::Object(payload))
}

async fn dispatch_cua_route(
    rt: &MiniRuntime,
    table: &'static [CuaRouteRule],
    method: &Method,
    path: &str,
    query: BTreeMap<String, String>,
    body: Bytes,
) -> (StatusCode, Json<Value>) {
    let rpc_method = match resolve_cua_rpc(table, method, path) {
        Ok(Some(rpc)) => rpc,
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "ok": false, "error": "CUA_ROUTE_NOT_FOUND", "method": method.as_str(), "path": path })),
            );
        }
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": e })),
            );
        }
    };
    let mut payload = match merge_query_and_body(query, &body) {
        Ok(v) => v,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": err })),
            );
        }
    };
    if let Some(obj) = payload.as_object_mut() {
        obj.entry("httpMethod".to_string())
            .or_insert_with(|| json!(method.as_str()));
    }
    forward_plugin(rt, "plugin-cua", rpc_method, payload).await
}

/// Table-driven handler for `/api/vscreen/{create,destroy,launch,observe,act}`.
pub async fn vscreen_action(
    State(rt): State<Arc<MiniRuntime>>,
    method: Method,
    matched: MatchedPath,
    Query(q): Query<BTreeMap<String, String>>,
    body: Bytes,
) -> (StatusCode, Json<Value>) {
    dispatch_cua_route(&rt, VSCREEN_ROUTE_TABLE, &method, matched.as_str(), q, body).await
}

/// Table-driven handler for `/api/android/*`.
pub async fn android_forward(
    State(rt): State<Arc<MiniRuntime>>,
    method: Method,
    matched: MatchedPath,
    Query(q): Query<BTreeMap<String, String>>,
    body: Bytes,
) -> (StatusCode, Json<Value>) {
    dispatch_cua_route(&rt, ANDROID_ROUTE_TABLE, &method, matched.as_str(), q, body).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vscreen_and_android_route_tables_resolve_exact_rpc_methods() {
        let vscreen_cases = [
            (Method::POST, "/api/vscreen/create", "vscreen.create"),
            (Method::POST, "/api/vscreen/destroy", "vscreen.destroy"),
            (Method::POST, "/api/vscreen/launch", "vscreen.launch"),
            (Method::POST, "/api/vscreen/observe", "vscreen.observe"),
            (Method::POST, "/api/vscreen/act", "vscreen.act"),
        ];
        for (method, path, expected) in vscreen_cases {
            assert_eq!(
                resolve_cua_rpc(VSCREEN_ROUTE_TABLE, &method, path).expect("table lookup"),
                Some(expected),
                "vscreen route {method} {path}"
            );
        }
        assert_eq!(
            resolve_cua_rpc(VSCREEN_ROUTE_TABLE, &Method::GET, "/api/vscreen/create")
                .expect("table lookup"),
            None
        );

        let android_cases = [
            (Method::GET, "/api/android/storage-policy", "android.storage_policy"),
            (Method::PUT, "/api/android/storage-policy", "android.storage_policy"),
            (Method::GET, "/api/android/storage/usage", "android.storage_usage"),
            (Method::POST, "/api/android/storage/list", "android.storage_list"),
            (Method::POST, "/api/android/storage/read", "android.storage_read"),
            (Method::POST, "/api/android/storage/cleanup", "android.storage_cleanup"),
            (Method::GET, "/api/android/device-security", "android.device_security"),
            (Method::PUT, "/api/android/device-security", "android.device_security"),
            (Method::GET, "/api/android/sandbox/status", "android.sandbox.status"),
            (Method::POST, "/api/android/sandbox/toggle", "android.sandbox.toggle"),
            (Method::POST, "/api/android/sandbox/exec", "android.sandbox.exec"),
            (Method::POST, "/api/android/sandbox/mirror", "android.sandbox.mirror"),
            (Method::POST, "/api/android/sandbox/reset", "android.sandbox.reset"),
            (Method::GET, "/api/android/a11y/status", "android.a11y.status"),
            (Method::POST, "/api/android/a11y/action", "android.a11y.action"),
            (Method::GET, "/api/android/browser/status", "android.browser.status"),
            (Method::POST, "/api/android/browser/op", "android.browser.op"),
            (Method::POST, "/api/android/browser/search", "android.browser.search"),
        ];
        for (method, path, expected) in android_cases {
            assert_eq!(
                resolve_cua_rpc(ANDROID_ROUTE_TABLE, &method, path).expect("table lookup"),
                Some(expected),
                "android route {method} {path}"
            );
        }
    }
}
