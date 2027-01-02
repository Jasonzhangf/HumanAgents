use super::*;
use crate::dag_executor::ProviderMode;
use crate::http::op_query::handle_op;
use crate::runtime::MiniRuntimeConfig;
use axum::extract::{Path as AxumPath, State};
use axum::Json;
use std::sync::Arc;

#[tokio::test]
async fn batch2_kernel_ops_persist_and_reject_unimplemented() {
    let dir = PathBuf::from("/Volumes/extension/tmp/humanagent")
        .join(format!("mini-batch2-ops-{}", crate::util::now_ms()));
    fs::create_dir_all(&dir).expect("mkdir");
    fs::write(
        dir.join("workspaces.json"),
        r#"{"globalProjects":[{"id":"g1","name":"Global","cwd":"."}],"workspaces":[]}"#,
    )
    .expect("seed workspaces.json");
    let mut cfg = MiniRuntimeConfig::for_data_root(dir.clone());
    cfg.provider_mode = ProviderMode::FakeEcho;
    let rt = MiniRuntime::boot(cfg).await.expect("boot");

    // Workspace & project ops preserve object shape.
    let (st, _) = handle_op(
        State(Arc::clone(&rt)),
        AxumPath(("workspace".into(), "ws-1".into())),
        Json(json!({ "op": "create", "name": "WS One", "cwd": "/tmp/ws1" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, Json(cp)) = handle_op(
        State(Arc::clone(&rt)),
        AxumPath(("workspace".into(), "ws-1".into())),
        Json(json!({ "op": "create_project", "projectId": "p-1", "name": "P1", "cwd": "/tmp/p1" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "cp={cp}");
    let (st, _) = handle_op(
        State(Arc::clone(&rt)),
        AxumPath(("project".into(), "p-1".into())),
        Json(json!({ "op": "update", "maxConcurrency": 8, "highConcurrency": true, "berserkMode": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let reg = rt.store.load_workspaces_registry_json().expect("load reg");
    assert!(reg.is_object(), "workspaces.json must stay object: {reg}");
    assert_eq!(reg["globalProjects"][0]["id"], "g1");
    assert_eq!(reg["workspaces"][0]["projects"][0]["maxConcurrency"], 8);
    let (st_unconfirmed, _) = handle_op(
        State(Arc::clone(&rt)),
        AxumPath(("project".into(), "p-1".into())),
        Json(json!({ "op": "delete" })),
    )
    .await;
    assert_eq!(st_unconfirmed, StatusCode::FORBIDDEN);
    let (st, _) = handle_op(
        State(Arc::clone(&rt)),
        AxumPath(("project".into(), "p-1".into())),
        Json(json!({ "op": "delete", "confirmed": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = handle_op(
        State(Arc::clone(&rt)),
        AxumPath(("workspace".into(), "ws-1".into())),
        Json(json!({ "op": "delete", "confirmed": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Runtime settings + bedrock tunables + power mode.
    for (res, id, body) in [
        ("runtime", "global", json!({ "op": "set_mode", "mode": "strict" })),
        ("runtime", "global", json!({ "op": "set_busy_input_mode", "mode": "queue" })),
        ("runtime", "global", json!({ "op": "set_memory_audit_trigger_mode", "mode": "hourly" })),
        ("system", "local", json!({ "op": "set_power_mode", "enabled": true, "tier": "low_power" })),
    ] {
        let (st, _) = handle_op(State(Arc::clone(&rt)), AxumPath((res.into(), id.into())), Json(body)).await;
        assert_eq!(st, StatusCode::OK);
    }
    let cq = crate::http::legacy_compat::build_chat_queue_query(&rt, None);
    assert_eq!(cq["busyInputMode"], "queue");
    assert_eq!(cq["memoryAuditTriggerMode"], "hourly");
    let (st, Json(bt)) = handle_op(
        State(Arc::clone(&rt)),
        AxumPath(("runtime".into(), "global".into())),
        Json(json!({ "op": "set_bedrock_tunables", "turnLoop": { "maxTransientRetries": 7 } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "bt={bt}");
    assert_eq!(rt.declarative.snapshot().bundle.tunables.turn_loop.max_transient_retries, 7);

    // Agent paths + sensitive rejection.
    let (st_bad, _) = handle_op(
        State(Arc::clone(&rt)),
        AxumPath(("agent".into(), "p1:explicit".into())),
        Json(json!({ "op": "add_path", "path": "/Users/test/.ssh/id_rsa" })),
    )
    .await;
    assert_eq!(st_bad, StatusCode::FORBIDDEN);
    let (st_add, _) = handle_op(
        State(Arc::clone(&rt)),
        AxumPath(("agent".into(), "p1:explicit".into())),
        Json(json!({ "op": "add_path", "path": dir.display().to_string() })),
    )
    .await;
    assert_eq!(st_add, StatusCode::OK);
    assert_eq!(load_agent_allowed_paths(&rt, "p1:explicit").len(), 1);
    let (st_rm, _) = handle_op(
        State(Arc::clone(&rt)),
        AxumPath(("agent".into(), "p1:explicit".into())),
        Json(json!({ "op": "remove_path", "path": dir.display().to_string() })),
    )
    .await;
    assert_eq!(st_rm, StatusCode::OK);
    assert!(load_agent_allowed_paths(&rt, "p1:explicit").is_empty());

    // Nodes + storage + cluster.designate_ceo.
    let (st, _) = handle_op(
        State(Arc::clone(&rt)),
        AxumPath(("node".into(), "global".into())),
        Json(json!({ "op": "register_manual", "nodeId": "peer-1", "endpointUrl": "http://127.0.0.1:19999" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st_ceo, _) = crate::cluster::post_cluster_op(
        State(Arc::clone(&rt)),
        AxumPath("global".into()),
        Json(json!({ "op": "designate_ceo", "targetNodeId": "peer-1" })),
    )
    .await;
    assert_eq!(st_ceo, StatusCode::OK);
    for (id, body) in [
        ("peer-1", json!({ "op": "update_nickname", "nickname": "Mini" })),
        ("peer-1", json!({ "op": "update_override", "role": "worker" })),
        ("peer-1", json!({ "op": "archive", "archived": true })),
    ] {
        let (st, _) = handle_op(State(Arc::clone(&rt)), AxumPath(("node".into(), id.into())), Json(body)).await;
        assert_eq!(st, StatusCode::OK);
    }
    let nodes = crate::http::legacy_compat::build_nodes_json(&rt);
    assert_eq!(nodes["activeCeoNodeId"], "peer-1");
    assert_eq!(nodes["nodes"][0]["nickname"], "Mini");
    assert_eq!(nodes["nodes"][0]["archived"], true);
    let (st, _) = handle_op(
        State(Arc::clone(&rt)),
        AxumPath(("storage".into(), "global".into())),
        Json(json!({ "op": "set_default", "scope": "global", "nodeId": "peer-1" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, Json(pr)) = handle_op(
        State(Arc::clone(&rt)),
        AxumPath(("storage".into(), "local".into())),
        Json(json!({ "op": "probe_node", "nodeId": "local" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pr["reachable"], true);

    // Design deliver_bug + delete + fs.open + bug.dispatch_batch.
    let (st, Json(db)) = handle_op(
        State(Arc::clone(&rt)),
        AxumPath(("design".into(), "des-1".into())),
        Json(json!({ "op": "deliver_bug", "projectId": "demo", "title": "From design" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "db={db}");
    let bid = db["bug"]["bugId"].as_str().expect("bugId").to_string();
    let (st, Json(batch)) = handle_op(
        State(Arc::clone(&rt)),
        AxumPath(("bug".into(), "batch".into())),
        Json(json!({ "op": "dispatch_batch", "bugIds": [bid] })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "batch={batch}");
    assert_eq!(batch["dispatched"].as_array().map(Vec::len), Some(1));
    let (st, _) = handle_op(
        State(Arc::clone(&rt)),
        AxumPath(("design".into(), "des-1".into())),
        Json(json!({ "op": "delete", "confirmed": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = handle_op(
        State(Arc::clone(&rt)),
        AxumPath(("fs".into(), "open".into())),
        Json(json!({ "op": "open", "path": dir.display().to_string() })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = handle_op(
        State(Arc::clone(&rt)),
        AxumPath(("fs".into(), "open".into())),
        Json(json!({ "op": "open", "path": dir.join("nope").display().to_string() })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = handle_op(
        State(Arc::clone(&rt)),
        AxumPath(("fs".into(), "open".into())),
        Json(json!({ "op": "open", "path": "/Users/test/.ssh/id_rsa" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Unimplemented kernel op returns 501 instead of fake 200 ok:true.
    let (st_unimpl, _) = handle_op(
        State(Arc::clone(&rt)),
        AxumPath(("stats".into(), "global".into())),
        Json(json!({ "op": "add_cache_pattern" })),
    )
    .await;
    assert_eq!(st_unimpl, StatusCode::NOT_IMPLEMENTED);

    if let Err(e) = fs::remove_dir_all(&dir) {
        eprintln!("cleanup warning: {e}");
    }
}
