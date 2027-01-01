//! Shared plugin method alias maps and real query handlers extracted from `http/op_query.rs`.

use crate::runtime::MiniRuntime;
use mini_store::RuntimeSnapshot;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;

/// Canonical plugin-plane op method mapping for `POST /api/op/{resource}/{id}`.
pub(crate) fn resolve_plugin_op_method(op_key: &str) -> &str {
    match op_key {
        "qqbot.gateway_start" => "qqbot.start",
        "qqbot.gateway_stop" => "qqbot.stop",
        "provider.health_probe" => "provider.probe",
        "provider.oauth_start" => "oauth.start",
        "provider.oauth_import_local" => "oauth.import_local",
        "provider.oauth_disconnect" => "oauth.disconnect",
        "zterm.deliver" => "zterm.hub_upload",
        "zterm.hub_pull" => "zterm.hub_download",
        other => other,
    }
}

/// Canonical plugin-plane query method mapping for `GET /api/query/{resource}/{view}`.
pub(crate) fn resolve_plugin_query_method(route_key: &str) -> &str {
    match route_key {
        "patrol.jobs" => "patrol.list",
        "qqbot.status" => "qqbot.status",
        "provider.quota" => "provider.list",
        other => other,
    }
}

/// `GET /api/query/task/archived`
pub(crate) fn query_archived_tasks(snap: &RuntimeSnapshot) -> Value {
    let items: Vec<Value> = snap
        .tasks
        .values()
        .filter(|t| crate::projection::is_task_archived(t))
        .map(crate::projection::project_task_for_ui_merged)
        .collect();
    json!({ "items": items, "total": items.len() })
}

/// `GET /api/query/checkpoint/search`
pub(crate) fn query_checkpoint_search(
    rt: &MiniRuntime,
    snap: &RuntimeSnapshot,
    params: &BTreeMap<String, String>,
) -> Value {
    let needle = params
        .get("q")
        .or_else(|| params.get("query"))
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let task_filter = params
        .get("taskId")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let limit = params
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(50)
        .clamp(1, 200);

    let mut matches = Vec::new();
    for tid in snap.tasks.keys() {
        if task_filter.is_some_and(|f| f != tid) {
            continue;
        }
        let Ok(cps) = rt.store.list_checkpoints(tid) else {
            continue;
        };
        for cp in cps {
            if matches.len() >= limit {
                break;
            }
            let hay = format!("{} {}", cp.summary, cp.detail).to_ascii_lowercase();
            if needle.is_empty() || hay.contains(&needle) {
                matches.push(json!({
                    "taskId": tid,
                    "checkpointId": cp.checkpoint_id,
                    "summary": cp.summary,
                    "createdAt": cp.created_at,
                    "turnCount": cp.turn_count,
                    "kind": cp.kind,
                }));
            }
        }
        if matches.len() >= limit {
            break;
        }
    }
    json!({ "items": matches, "total": matches.len(), "query": needle })
}

/// `GET /api/query/plugin/rehearsal_receipts`
pub(crate) fn query_plugin_rehearsal_receipts(rt: &MiniRuntime) -> Value {
    let inbox = rt.plugins.upgrade.load_inbox().unwrap_or_default();
    let items: Vec<Value> = inbox
        .requests
        .into_iter()
        .filter(|r| r.rehearsal_receipt_id.is_some())
        .map(|r| {
            json!({
                "requestId": r.request_id,
                "targetPlugin": r.target_plugin,
                "summary": r.summary,
                "status": r.status,
                "rehearsalReceiptId": r.rehearsal_receipt_id,
                "updatedAtMs": r.updated_at_ms,
            })
        })
        .collect();
    json!({ "items": items, "total": items.len() })
}

/// `GET /api/query/daemon/snapshots`
pub(crate) fn query_daemon_snapshots(rt: &MiniRuntime) -> Value {
    let decl_dir = rt.data_root().join("declarative").join("versions");
    let mut versions = Vec::new();
    if let Ok(rd) = fs::read_dir(&decl_dir) {
        for entry in rd.flatten() {
            if entry.path().is_dir() {
                if let Some(name) = entry.file_name().to_str() {
                    versions.push(name.to_string());
                }
            }
        }
    }
    versions.sort();
    json!({
        "declarative": rt.declarative.status(),
        "declarativeVersions": versions,
        "ota": rt.plugins.upgrade.ota_status(),
    })
}

/// `GET /api/query/connection_route/status`
pub(crate) fn query_connection_route_status(rt: &MiniRuntime) -> Value {
    let cluster = rt.store.load_cluster_state().unwrap_or_default();
    json!({
        "nodeId": rt.node_id,
        "role": rt.role,
        "gatewayUrl": format!("http://127.0.0.1:{}", rt.gateway_port()),
        "relayConnected": rt.zterm_relay_host_connected.load(std::sync::atomic::Ordering::Relaxed),
        "peerCount": cluster.peers.len(),
        "activeCeoNodeId": cluster.active_ceo_node_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::op_query::handle_op;
    use axum::extract::{Path as AxumPath, State};
    use axum::http::StatusCode;
    use axum::Json;
    use mini_config::{RESOURCE_OP_DISPATCH_TABLE, RESOURCE_QUERY_DISPATCH_TABLE};
    use std::path::PathBuf;
    use std::sync::Arc;

    #[test]
    fn plugin_op_and_query_dispatch_tables_map_cleanly_including_qqbot_status() {
        assert_eq!(resolve_plugin_query_method("qqbot.status"), "qqbot.status");
        assert_eq!(resolve_plugin_query_method("patrol.jobs"), "patrol.list");
        assert_eq!(resolve_plugin_query_method("provider.quota"), "provider.list");
        assert_eq!(resolve_plugin_op_method("qqbot.gateway_start"), "qqbot.start");
        assert_eq!(resolve_plugin_op_method("qqbot.gateway_stop"), "qqbot.stop");
        assert_eq!(resolve_plugin_op_method("provider.health_probe"), "provider.probe");
        assert_eq!(resolve_plugin_op_method("provider.oauth_start"), "oauth.start");
        assert_eq!(resolve_plugin_op_method("provider.oauth_import_local"), "oauth.import_local");
        assert_eq!(resolve_plugin_op_method("provider.oauth_disconnect"), "oauth.disconnect");
        assert_eq!(resolve_plugin_op_method("zterm.deliver"), "zterm.hub_upload");
        assert_eq!(resolve_plugin_op_method("zterm.hub_pull"), "zterm.hub_download");

        // Verify every plugin-plane entry resolves to a non-empty method string.
        for spec in RESOURCE_OP_DISPATCH_TABLE {
            if spec.handler_plane.starts_with("plugin-") {
                let mapped = resolve_plugin_op_method(spec.op);
                assert!(!mapped.is_empty(), "empty op mapping for {}", spec.op);
            }
        }
        for spec in RESOURCE_QUERY_DISPATCH_TABLE {
            if spec.handler_plane.starts_with("plugin-") {
                let mapped = resolve_plugin_query_method(spec.route);
                assert!(!mapped.is_empty(), "empty query mapping for {}", spec.route);
                if spec.route == "qqbot.status" {
                    assert_eq!(mapped, "qqbot.status");
                }
            }
        }
    }

    #[tokio::test]
    async fn agent_session_select_restore_revive_and_task_archived_work() {
        let dir = PathBuf::from("/Volumes/extension/tmp/humanagent")
            .join(format!("mini-op-parity-{}", crate::util::now_ms()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let mut cfg = crate::runtime::MiniRuntimeConfig::for_data_root(dir.clone());
        cfg.provider_mode = crate::dag_executor::ProviderMode::FakeEcho;
        let rt = MiniRuntime::boot(cfg).await.expect("boot");

        let (st_c, Json(created)) = handle_op(
            State(Arc::clone(&rt)),
            AxumPath(("agent".into(), "demo:explicit".into())),
            Json(json!({ "op": "session_create", "sessionId": "sess-1", "title": "S1" })),
        )
        .await;
        assert_eq!(st_c, StatusCode::OK);
        assert_eq!(created["session"]["sessionId"], "sess-1");

        let (st_sel, Json(sel)) = handle_op(
            State(Arc::clone(&rt)),
            AxumPath(("agent".into(), "demo:explicit".into())),
            Json(json!({ "op": "session_select", "sessionId": "sess-1" })),
        )
        .await;
        assert_eq!(st_sel, StatusCode::OK);
        assert_eq!(sel["activeSessionId"], "sess-1");

        let (st_a, _) = handle_op(
            State(Arc::clone(&rt)),
            AxumPath(("agent".into(), "demo:explicit".into())),
            Json(json!({ "op": "session_archive", "sessionId": "sess-1" })),
        )
        .await;
        assert_eq!(st_a, StatusCode::OK);

        let (st_r, Json(restored)) = handle_op(
            State(Arc::clone(&rt)),
            AxumPath(("agent".into(), "demo:explicit".into())),
            Json(json!({ "op": "session_restore", "sessionId": "sess-1" })),
        )
        .await;
        assert_eq!(st_r, StatusCode::OK);
        assert_eq!(restored["archived"], false);

        let (st_v, Json(revived)) = handle_op(
            State(Arc::clone(&rt)),
            AxumPath(("agent".into(), "demo:explicit".into())),
            Json(json!({ "op": "session_revive", "sessionId": "sess-1" })),
        )
        .await;
        assert_eq!(st_v, StatusCode::OK);
        assert_eq!(revived["archived"], false);

        // Archive task and verify `query_archived_tasks` returns it.
        let task = rt
            .create_task("Old".into(), "done".into(), Some("demo".into()), Some("demo:explicit".into()))
            .expect("create task");
        let _updated = rt
            .apply_task_op(&task.task_id, "archive", &json!({}))
            .expect("archive task");
        let arch = query_archived_tasks(&rt.store.snapshot());
        assert_eq!(arch["total"], 1);
        assert_eq!(arch["items"][0]["taskId"], task.task_id);

        if let Err(e) = std::fs::remove_dir_all(&dir) {
            eprintln!("cleanup warning: {e}");
        }
    }
}
