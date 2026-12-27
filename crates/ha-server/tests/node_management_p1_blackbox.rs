//! Blackbox tests for Phase 1 Network Node Management:
//! - Default NodeMaster role with zero auto-election
//! - Explicit admin `cluster.designate_ceo` & epoch-fenced demotion
//! - Tier 0 manual registration, layered overrides, archiving, probing
//! - Multi-storage pool 3-level default routing & Fail-Closed offline alert
//! - Global registry write gate on NodeMaster when Active CEO is on another node

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::cluster_op::{
    ClusterEnvelope, ClusterEnvelopeKind, ClusterNodeRole, CLUSTER_PROTOCOL_VERSION,
};
use ha_runtime::KernelRuntime;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

async fn spawn_test_server() -> (String, Arc<KernelRuntime>, PathBuf, tokio::task::JoinHandle<()>) {
    let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from("/Volumes/extension/tmp/humanagent")
    } else {
        std::env::temp_dir().join("humanagent")
    };
    std::fs::create_dir_all(&base).unwrap();
    let dir = base.join(format!("ha-node-mgmt-p1-{}", uuid::Uuid::new_v4().simple()));
    let ui_dir = dir.join("ui");
    std::fs::create_dir_all(&ui_dir).unwrap();
    std::fs::write(ui_dir.join("index.html"), "<!doctype html>").unwrap();

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let app = ha_server::build_router_with_options(
        Arc::clone(&rt),
        Some(ui_dir),
        Arc::new(ha_server::auth::AllowAllPolicy),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        if let Err(err) = axum::serve(listener, app).await {
            eprintln!("test server stopped: {err}");
        }
    });
    (format!("http://{addr}"), rt, dir, handle)
}

#[tokio::test]
async fn phase1_node_registry_designate_ceo_and_fail_closed_storage_pool() {
    let (base, rt, dir, srv) = spawn_test_server().await;
    let client = reqwest::Client::new();

    // 1. Fresh unconfigured node starts as NodeMaster with no Active CEO.
    let initial: Value = client
        .get(format!("{base}/api/nodes"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(initial["ok"], true);
    assert_eq!(initial["hasActiveCeo"], false);
    assert_eq!(initial["canMutateGlobalRegistry"], true);
    assert_eq!(initial["nodes"][0]["role"], "node_master");

    // 2. Designate self as Active CEO explicitly.
    let promoted: Value = client
        .post(format!("{base}/api/op/cluster/global"))
        .json(&json!({ "op": "designate_ceo", "targetNodeId": "" }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(promoted["ok"], true);
    assert_eq!(rt.cluster_status().role, ClusterNodeRole::ActiveCeo);

    // 3. Register a Tier 0 manual NAS node (unreachable port so probe stays offline).
    let reg: Value = client
        .post(format!("{base}/api/op/node/global"))
        .json(&json!({
            "op": "register_manual",
            "nodeId": "t2s-nas",
            "displayName": "T2S NAS",
            "nodeType": "storage",
            "platform": "nas",
            "probeHost": "127.0.0.1",
            "probePort": 1,
            "services": ["smb", "file_hub"],
            "storageSpec": {
                "protocols": ["smb", "zterm_file_hub"],
                "mountHint": "/Volumes/t2s-missing-test",
                "writable": true,
                "priority": 10
            }
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(reg["ok"], true);

    // 4. Apply persistent AdminOverride (rename & note).
    let ov: Value = client
        .post(format!("{base}/api/op/node/t2s-nas"))
        .json(&json!({
            "op": "update_override",
            "nodeId": "t2s-nas",
            "displayName": "主存储 NAS",
            "note": "Primary cold archive",
            "storagePriority": 5
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ov["ok"], true);

    // 5. Bind t2s-nas as global default storage.
    let set_def: Value = client
        .post(format!("{base}/api/op/storage/global"))
        .json(&json!({
            "op": "set_default",
            "scope": "global",
            "nodeId": "t2s-nas"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(set_def["ok"], true);

    // 6. Probe reports offline cleanly & GET /api/nodes surfaces Fail-Closed alert.
    let probe: Value = client
        .post(format!("{base}/api/op/storage/t2s-nas"))
        .json(&json!({ "op": "probe_node", "nodeId": "t2s-nas" }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(probe["ok"], true);
    assert_eq!(probe["online"], false);

    let enriched: Value = client
        .get(format!("{base}/api/nodes"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(enriched["hasActiveCeo"], true);
    let nas_row = enriched["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["nodeId"] == "t2s-nas")
        .expect("manual NAS must appear in /api/nodes");
    assert_eq!(nas_row["displayName"], "主存储 NAS");
    assert_eq!(nas_row["nodeType"], "storage");
    assert_eq!(nas_row["platform"], "nas");
    assert_eq!(nas_row["hasOverride"], true);
    assert_eq!(nas_row["isGlobalDefaultStorage"], true);
    assert_eq!(
        enriched["storagePool"]["failClosedAlert"]["nodeId"],
        "t2s-nas"
    );

    // 7. Archive node cleanly.
    let arch: Value = client
        .post(format!("{base}/api/op/node/t2s-nas"))
        .json(&json!({ "op": "archive", "nodeId": "t2s-nas", "archived": true }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(arch["ok"], true);

    // 8. When a higher-epoch Active CEO takes over, this node demotes to NodeMaster
    //    and blocks global registry writes (409 CONFLICT).
    let next_epoch = rt.cluster_status().lease_epoch + 1;
    rt.receive_cluster_envelope(ClusterEnvelope {
        protocol: CLUSTER_PROTOCOL_VERSION.into(),
        message_id: "ceo-takeover".into(),
        idempotency_key: "ceo-takeover:1".into(),
        kind: ClusterEnvelopeKind::CeoHandover,
        from_node_id: "other-ceo".into(),
        to_node_id: None,
        account_id: None,
        lease_epoch: next_epoch,
        sync_version: 1,
        sent_at_ms: 9_999,
        role: Some(ClusterNodeRole::ActiveCeo),
        os: Some("macos".into()),
        arch: Some("aarch64".into()),
        endpoint_url: None,
        lan_endpoint: None,
        tailscale_endpoint: None,
        udp_candidates: vec![],
        daemon_version: Some("0.1.0".into()),
        live_tasks: 0,
        waiting_tasks: 0,
        open_tickets: 0,
        projects: vec![],
        system_metrics: None,
        power_mode: None,
        throttle: None,
        capability_manifest: None,
        registry_version: 10,
        node_overrides: BTreeMap::new(),
        manual_nodes: BTreeMap::new(),
        storage_routing: None,
        observer_node_id: None,
    })
    .unwrap();

    assert_eq!(rt.cluster_status().role, ClusterNodeRole::NodeMaster);
    let denied = client
        .post(format!("{base}/api/op/storage/global"))
        .json(&json!({ "op": "set_default", "scope": "global", "nodeId": "other" }))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), reqwest::StatusCode::CONFLICT);

    srv.abort();
    let _ = std::fs::remove_dir_all(&dir);
}
