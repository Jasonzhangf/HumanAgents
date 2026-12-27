//! Black-box behavioral tests spawning the REAL compiled standalone Sidecar binaries
//! (`ha-plugin-agy`, `ha-plugin-pi`, `ha-plugin-qqbot`) through
//! `ha_runtime::plugin_host::{SidecarHost, SidecarPluginDiscovery}`.
//!
//! All temporary directories and UDS sockets live strictly under `/Volumes/extension/tmp/humanagent/`.

use ha_runtime::plugin_host::{
    PluginHost, PromotePluginOutcome, ResolvedPluginSlot, SidecarHost, SidecarPluginDiscovery,
};
use ha_types::{
    PluginKind, PluginLifecycleStatus, PluginManifest, PluginRiskTier, PluginTransport,
    DEFAULT_PLUGIN_DRAIN_TIMEOUT_MS, DEFAULT_PLUGIN_HEALTH_TIMEOUT_MS, PLUGIN_PROTOCOL_VERSION,
};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use uuid::Uuid;

struct TempTestDir(PathBuf);

impl TempTestDir {
    fn new(prefix: &str) -> Self {
        let base = PathBuf::from("/Volumes/extension/tmp/humanagent");
        let short_id = &Uuid::new_v4().simple().to_string()[..8];
        let dir = base.join(format!("{prefix}-{short_id}"));
        fs::create_dir_all(&dir).expect("create test temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        if self.0.exists() {
            if let Err(err) = fs::remove_dir_all(&self.0) {
                eprintln!("warning: failed to clean test temp dir {}: {err}", self.0.display());
            }
        }
    }
}

fn manifest_for_bin(
    plugin_id: &str,
    version: &str,
    kind: PluginKind,
    risk_tier: PluginRiskTier,
    bin_path: &str,
    rehearsal_mode: Option<&str>,
) -> PluginManifest {
    PluginManifest {
        plugin_id: plugin_id.to_string(),
        version: version.to_string(),
        kind,
        risk_tier,
        transport: PluginTransport::SidecarUds,
        entrypoint: bin_path.to_string(),
        args: Vec::new(),
        capabilities: vec!["plugin.health".to_string()],
        rehearsal_smoke_directive: None,
        external_channel_rehearsal_mode: rehearsal_mode.map(ToString::to_string),
        drain_timeout_ms: DEFAULT_PLUGIN_DRAIN_TIMEOUT_MS,
        health_timeout_ms: DEFAULT_PLUGIN_HEALTH_TIMEOUT_MS.max(15_000),
        protocol_version: PLUGIN_PROTOCOL_VERSION,
    }
}

#[tokio::test]
async fn all_three_sidecars_pass_health_and_domain_rpcs_via_sidecar_host() {
    let tmp = TempTestDir::new("s3");
    let host = SidecarHost::new(tmp.path().join("r"));

    let agy_dir = tmp.path().join("agy-data");
    let pi_dir = tmp.path().join("pi-data");
    let qq_dir = tmp.path().join("qq-data");
    fs::create_dir_all(&agy_dir).unwrap();
    fs::create_dir_all(&pi_dir).unwrap();
    fs::create_dir_all(&qq_dir).unwrap();

    // Seed fake session files so backend.clear_session proves real deletion.
    let agy_sess = agy_dir.join("tasks").join("t-agy").join("agy-session.json");
    fs::create_dir_all(agy_sess.parent().unwrap()).unwrap();
    fs::write(&agy_sess, "{}").unwrap();

    let pi_sess_meta = pi_dir.join("tasks").join("t-pi").join("pi-session.json");
    let pi_sess_dir = pi_dir.join("tasks").join("t-pi").join("pi-sessions");
    fs::create_dir_all(&pi_sess_dir).unwrap();
    fs::write(&pi_sess_meta, "{}").unwrap();

    let agy_manifest = manifest_for_bin(
        "ha-plugin-agy",
        "1.0.0",
        PluginKind::ExecutionBackend,
        PluginRiskTier::Medium,
        env!("CARGO_BIN_EXE_ha-plugin-agy"),
        Some("loopback_mock"),
    );
    let pi_manifest = manifest_for_bin(
        "ha-plugin-pi",
        "1.0.0",
        PluginKind::ExecutionBackend,
        PluginRiskTier::Medium,
        env!("CARGO_BIN_EXE_ha-plugin-pi"),
        Some("loopback_mock"),
    );
    let qq_manifest = manifest_for_bin(
        "ha-plugin-qqbot",
        "1.0.0",
        PluginKind::EdgeGateway,
        PluginRiskTier::High,
        env!("CARGO_BIN_EXE_ha-plugin-qqbot"),
        Some("loopback_mock"),
    );

    let agy_health = host
        .spawn_sidecar(&agy_manifest, &agy_dir, None)
        .await
        .expect("spawn ha-plugin-agy");
    assert!(agy_health.ok && agy_health.ready);
    assert_eq!(agy_health.plugin_id, "ha-plugin-agy");
    assert_eq!(agy_health.version, "1.0.0");
    assert_eq!(agy_health.protocol_version, PLUGIN_PROTOCOL_VERSION);

    let pi_health = host
        .spawn_sidecar(&pi_manifest, &pi_dir, None)
        .await
        .expect("spawn ha-plugin-pi");
    assert!(pi_health.ok && pi_health.ready);
    assert_eq!(pi_health.plugin_id, "ha-plugin-pi");
    assert_eq!(pi_health.version, "1.0.0");
    assert_eq!(pi_health.protocol_version, PLUGIN_PROTOCOL_VERSION);

    let qq_health = host
        .spawn_sidecar(&qq_manifest, &qq_dir, None)
        .await
        .expect("spawn ha-plugin-qqbot");
    assert!(qq_health.ok && qq_health.ready);
    assert_eq!(qq_health.plugin_id, "ha-plugin-qqbot");
    assert_eq!(qq_health.version, "1.0.0");
    assert_eq!(qq_health.protocol_version, PLUGIN_PROTOCOL_VERSION);

    // AGY domain RPCs
    let agy_desc = host
        .call_rpc(
            "ha-plugin-agy",
            "1.0.0",
            "backend.describe",
            json!({}),
            Duration::from_secs(5),
        )
        .await
        .expect("agy describe");
    assert_eq!(agy_desc["kind"], "execution_backend");
    assert_eq!(agy_desc["riskTier"], "medium");

    let agy_models = host
        .call_rpc(
            "ha-plugin-agy",
            "1.0.0",
            "backend.list_models",
            json!({}),
            Duration::from_secs(5),
        )
        .await
        .expect("agy list_models");
    assert_eq!(agy_models["rehearsal"], true);
    assert!(!agy_models["models"].as_array().unwrap().is_empty());

    let agy_probe = host
        .call_rpc(
            "ha-plugin-agy",
            "1.0.0",
            "backend.invoke_probe",
            json!({ "model": "gemini-2.5-flash" }),
            Duration::from_secs(5),
        )
        .await
        .expect("agy invoke_probe");
    assert_eq!(agy_probe["ok"], true);
    assert_eq!(agy_probe["rehearsal"], true);

    let agy_clear = host
        .call_rpc(
            "ha-plugin-agy",
            "1.0.0",
            "backend.clear_session",
            json!({ "holder": "proj:worker", "taskId": "t-agy", "hasParentTask": true }),
            Duration::from_secs(5),
        )
        .await
        .expect("agy clear_session");
    assert_eq!(agy_clear["cleared"], true);
    assert!(!agy_sess.exists());

    // Pi domain RPCs
    let pi_desc = host
        .call_rpc(
            "ha-plugin-pi",
            "1.0.0",
            "backend.describe",
            json!({}),
            Duration::from_secs(5),
        )
        .await
        .expect("pi describe");
    assert_eq!(pi_desc["kind"], "execution_backend");

    let pi_probe = host
        .call_rpc(
            "ha-plugin-pi",
            "1.0.0",
            "backend.invoke_probe",
            json!({ "model": "mock/pi-default" }),
            Duration::from_secs(5),
        )
        .await
        .expect("pi invoke_probe");
    assert_eq!(pi_probe["ok"], true);
    assert_eq!(pi_probe["rehearsal"], true);

    let pi_clear = host
        .call_rpc(
            "ha-plugin-pi",
            "1.0.0",
            "backend.clear_session",
            json!({ "holder": "proj:worker", "taskId": "t-pi", "hasParentTask": true }),
            Duration::from_secs(5),
        )
        .await
        .expect("pi clear_session");
    assert_eq!(pi_clear["cleared"], true);
    assert!(!pi_sess_meta.exists());
    assert!(!pi_sess_dir.exists());

    // Unknown method returns -32601 error
    let unknown_err = host
        .call_rpc(
            "ha-plugin-agy",
            "1.0.0",
            "nonexistent.method",
            json!({}),
            Duration::from_secs(5),
        )
        .await
        .expect_err("unknown method must fail");
    assert!(unknown_err.contains("-32601"), "unexpected error: {unknown_err}");

    // QQBot loopback_mock rehearsal mode: zero real network traffic, mock receipt recorded.
    let qq_status = host
        .call_rpc(
            "ha-plugin-qqbot",
            "1.0.0",
            "gateway.status",
            json!({}),
            Duration::from_secs(5),
        )
        .await
        .expect("qqbot status");
    assert_eq!(qq_status["networkBlocked"], true);
    assert_eq!(qq_status["rehearsalMode"], "loopback_mock");

    let qq_send = host
        .call_rpc(
            "ha-plugin-qqbot",
            "1.0.0",
            "gateway.send",
            json!({ "text": "hello rehearsal" }),
            Duration::from_secs(5),
        )
        .await
        .expect("qqbot mock send");
    assert_eq!(qq_send["ok"], true);
    assert_eq!(qq_send["rehearsal"], true);
    assert_eq!(qq_send["networkSent"], false);
    assert!(qq_send["receiptId"].as_str().unwrap().starts_with("qq-mock-"));

    let sink_path = qq_dir.join("rehearsal-send-receipts.jsonl");
    let sink_raw = fs::read_to_string(&sink_path).expect("rehearsal sink jsonl persisted");
    assert!(sink_raw.contains("hello rehearsal"));
    assert!(sink_raw.contains("\"networkSent\":false"));

    // Clean drain of all 3 sidecars.
    for id in ["ha-plugin-agy", "ha-plugin-pi", "ha-plugin-qqbot"] {
        host.drain_and_stop(id, "1.0.0", Duration::from_secs(3))
            .await
            .expect("clean drain");
    }
    assert!(host.running_slots().is_empty());
}

#[tokio::test]
async fn agy_sidecar_runs_concurrent_v1_and_v2_and_drains_cleanly() {
    let tmp = TempTestDir::new("sv");
    let run_dir = tmp.path().join("r");
    let host = SidecarHost::new(&run_dir);
    let data_v1 = tmp.path().join("v1");
    let data_v2 = tmp.path().join("v2");
    fs::create_dir_all(&data_v1).unwrap();
    fs::create_dir_all(&data_v2).unwrap();

    let sock_v1 = run_dir.join("ha-plugin-agy-1.0.0.sock");
    let sock_v2 = run_dir.join("ha-plugin-agy-2.0.0.sock");

    let m1 = manifest_for_bin(
        "ha-plugin-agy",
        "1.0.0",
        PluginKind::ExecutionBackend,
        PluginRiskTier::Medium,
        env!("CARGO_BIN_EXE_ha-plugin-agy"),
        Some("loopback_mock"),
    );
    let m2 = manifest_for_bin(
        "ha-plugin-agy",
        "2.0.0",
        PluginKind::ExecutionBackend,
        PluginRiskTier::Medium,
        env!("CARGO_BIN_EXE_ha-plugin-agy"),
        Some("loopback_mock"),
    );

    let h1 = host
        .spawn_sidecar(&m1, &data_v1, Some(sock_v1.clone()))
        .await
        .expect("spawn v1");
    let h2 = host
        .spawn_sidecar(&m2, &data_v2, Some(sock_v2.clone()))
        .await
        .expect("spawn v2");
    assert_eq!(h1.version, "1.0.0");
    assert_eq!(h2.version, "2.0.0");
    assert_eq!(host.running_slots().len(), 2);

    let (d1, d2) = tokio::join!(
        host.call_rpc(
            "ha-plugin-agy",
            "1.0.0",
            "backend.describe",
            json!({}),
            Duration::from_secs(5),
        ),
        host.call_rpc(
            "ha-plugin-agy",
            "2.0.0",
            "backend.describe",
            json!({}),
            Duration::from_secs(5),
        )
    );
    assert_eq!(d1.unwrap()["version"], "1.0.0");
    assert_eq!(d2.unwrap()["version"], "2.0.0");

    host.drain_and_stop("ha-plugin-agy", "1.0.0", Duration::from_secs(3))
        .await
        .expect("drain v1");
    assert!(!sock_v1.exists(), "v1 socket must be removed on drain");
    assert!(host.is_healthy("ha-plugin-agy", "2.0.0"), "v2 must stay healthy");

    host.drain_and_stop("ha-plugin-agy", "2.0.0", Duration::from_secs(3))
        .await
        .expect("drain v2");
    assert!(!sock_v2.exists(), "v2 socket must be removed on drain");
    assert!(host.running_slots().is_empty());
}

#[tokio::test]
async fn qqbot_sidecar_fails_closed_in_production_mode() {
    let tmp = TempTestDir::new("sq");
    let host = SidecarHost::new(tmp.path().join("r"));
    let data_dir = tmp.path().join("data");
    fs::create_dir_all(&data_dir).unwrap();

    // Production mode (None defaults to "production" env in SidecarHost; manifest validation
    // allows loopback_mock, so pass None to spawn_sidecar directly for this negative test).
    let manifest = manifest_for_bin(
        "ha-plugin-qqbot",
        "1.0.0",
        PluginKind::EdgeGateway,
        PluginRiskTier::High,
        env!("CARGO_BIN_EXE_ha-plugin-qqbot"),
        None,
    );
    host.spawn_sidecar(&manifest, &data_dir, None)
        .await
        .expect("spawn qqbot in production mode");

    let send_err = host
        .call_rpc(
            "ha-plugin-qqbot",
            "1.0.0",
            "gateway.send",
            json!({ "text": "must not send" }),
            Duration::from_secs(5),
        )
        .await
        .expect_err("production send without kernel delegation must fail closed");
    assert!(send_err.contains("kernel-delegated"), "unexpected error: {send_err}");
    assert!(!data_dir.join("rehearsal-send-receipts.jsonl").exists());

    host.drain_and_stop("ha-plugin-qqbot", "1.0.0", Duration::from_secs(3))
        .await
        .expect("drain qqbot");
}

#[tokio::test]
async fn sidecar_plugin_discovery_loads_and_starts_active_manifest() {
    let tmp = TempTestDir::new("sd");
    let host = PluginHost::new(tmp.path());

    let m = manifest_for_bin(
        "ha-plugin-agy",
        "1.2.3",
        PluginKind::ExecutionBackend,
        PluginRiskTier::Medium,
        env!("CARGO_BIN_EXE_ha-plugin-agy"),
        Some("loopback_mock"),
    );
    host.registry
        .bootstrap_lkg_version(&m)
        .expect("bootstrap active lkg manifest");

    let discovered = SidecarPluginDiscovery::discover_installed(&host).expect("discover installed");
    assert_eq!(discovered.len(), 1);
    assert_eq!(discovered[0].manifest.plugin_id, "ha-plugin-agy");
    assert_eq!(discovered[0].manifest.version, "1.2.3");

    let report = SidecarPluginDiscovery::discover_and_start_active(&host)
        .await
        .expect("discover and start active");
    assert_eq!(report.discovered, 1);
    assert_eq!(
        report.spawned,
        vec![("ha-plugin-agy".to_string(), "1.2.3".to_string())]
    );
    assert!(report.errors.is_empty());
    assert!(host.sidecar.is_healthy("ha-plugin-agy", "1.2.3"));

    host.sidecar
        .drain_and_stop("ha-plugin-agy", "1.2.3", Duration::from_secs(3))
        .await
        .expect("drain discovered sidecar");
}

#[tokio::test]
async fn real_agy_sidecar_full_rehearsal_promote_drain_and_rollback_e2e() {
    let tmp = TempTestDir::new("re");
    let host = PluginHost::new(tmp.path());

    let v1 = manifest_for_bin(
        "ha-plugin-agy",
        "1.0.0",
        PluginKind::ExecutionBackend,
        PluginRiskTier::Medium,
        env!("CARGO_BIN_EXE_ha-plugin-agy"),
        Some("loopback_mock"),
    );
    let v2 = manifest_for_bin(
        "ha-plugin-agy",
        "2.0.0",
        PluginKind::ExecutionBackend,
        PluginRiskTier::Medium,
        env!("CARGO_BIN_EXE_ha-plugin-agy"),
        Some("loopback_mock"),
    );

    // 1. Bootstrap v1 as LKG and start it via SidecarPluginDiscovery.
    host.registry
        .bootstrap_lkg_version(&v1)
        .expect("bootstrap v1 LKG");
    let boot = SidecarPluginDiscovery::discover_and_start_active(&host)
        .await
        .expect("start active v1");
    assert_eq!(
        boot.spawned,
        vec![("ha-plugin-agy".to_string(), "1.0.0".to_string())]
    );

    // 2. Stage v2 and start isolated rehearsal under rehearsal:ha-plugin-agy:2.0.0.
    host.registry
        .stage_plugin_bundle(&v2, None)
        .expect("stage v2");
    let session = host
        .begin_rehearsal("ha-plugin-agy", "2.0.0", Some("smoke-probe"))
        .await
        .expect("begin rehearsal for real ha-plugin-agy v2");
    assert_eq!(session.rehearsal_project_id, "rehearsal:ha-plugin-agy:2.0.0");
    assert!(session.sidecar_spawned);
    assert_eq!(host.sidecar.running_slots().len(), 2);

    // 3. Project-scoped routing isolates prod vs rehearsal.
    assert_eq!(
        host.resolve_slot_for_project("prod-main", "ha-plugin-agy")
            .expect("resolve prod"),
        ResolvedPluginSlot::ActiveSlot {
            version: "1.0.0".to_string(),
        }
    );
    assert_eq!(
        host.resolve_slot_for_project("rehearsal:ha-plugin-agy:2.0.0", "ha-plugin-agy")
            .expect("resolve rehearsal"),
        ResolvedPluginSlot::RehearsalCandidate {
            version: "2.0.0".to_string(),
        }
    );

    // 4. Invoke real domain RPC on the candidate binary in rehearsal mode.
    let probe = host
        .sidecar
        .call_rpc(
            "ha-plugin-agy",
            "2.0.0",
            "backend.invoke_probe",
            json!({ "model": "gemini-2.5-pro" }),
            Duration::from_secs(5),
        )
        .await
        .expect("invoke_probe on real v2 sidecar");
    assert_eq!(probe["ok"], true);
    assert_eq!(probe["version"], "2.0.0");
    assert_eq!(probe["rehearsal"], true);
    assert_eq!(probe["reply"], "OK (rehearsal)");

    // 5. Complete deterministic rehearsal gate -> ReadyToPromote + receipt persisted.
    let outcome = host
        .complete_rehearsal(ha_runtime::plugin_host::CompleteRehearsalInput {
            plugin_id: "ha-plugin-agy",
            version: "2.0.0",
            e2e_task_id: "task-rehearsal-real-agy",
            e2e_task_passed: true,
            error_count: 0,
            latency_p95_ms: 15,
            summary: "real agy sidecar smoke probe passed",
        })
        .await
        .expect("complete rehearsal");
    assert!(outcome.passed);
    assert!(outcome.route_unbound);
    assert_eq!(outcome.entry.status, PluginLifecycleStatus::ReadyToPromote);

    // 6. Under strict Gate 2, Medium-risk plugins require explicit human confirmation before drain.
    let gated = host
        .promote_plugin("ha-plugin-agy", "2.0.0", false)
        .await
        .expect("check gate 2 for medium risk v2");
    assert!(matches!(gated, PromotePluginOutcome::RequiresHumanApproval { .. }));
    let promoted = host
        .promote_plugin("ha-plugin-agy", "2.0.0", true)
        .await
        .expect("human-confirmed promote medium risk v2");
    assert!(matches!(
        promoted,
        PromotePluginOutcome::PromotedToDraining {
            ref entry,
            previous_active: Some(ref prev),
        } if entry.status == PluginLifecycleStatus::Observing
            && entry.active_version.as_deref() == Some("2.0.0")
            && prev == "1.0.0"
    ));
    assert_eq!(
        host.sidecar.running_slots(),
        vec![("ha-plugin-agy".to_string(), "2.0.0".to_string())]
    );
    assert_eq!(
        host.resolve_slot_for_project("prod-main", "ha-plugin-agy")
            .expect("resolve prod after promote"),
        ResolvedPluginSlot::ActiveSlot {
            version: "2.0.0".to_string(),
        }
    );

    // 7. Rollback respawns LKG v1, drains v2, and restores prod routing to v1.
    let rolled_back = host
        .rollback_plugin("ha-plugin-agy", "e2e-rollback-proof")
        .await
        .expect("rollback to v1 LKG");
    assert_eq!(rolled_back.status, PluginLifecycleStatus::RolledBack);
    assert_eq!(rolled_back.active_version.as_deref(), Some("1.0.0"));
    assert_eq!(
        host.sidecar.running_slots(),
        vec![("ha-plugin-agy".to_string(), "1.0.0".to_string())]
    );
    assert_eq!(
        host.resolve_slot_for_project("prod-main", "ha-plugin-agy")
            .expect("resolve prod after rollback"),
        ResolvedPluginSlot::ActiveSlot {
            version: "1.0.0".to_string(),
        }
    );

    host.sidecar
        .drain_and_stop("ha-plugin-agy", "1.0.0", Duration::from_secs(3))
        .await
        .expect("final cleanup drain v1");
    assert!(host.sidecar.running_slots().is_empty());
}
