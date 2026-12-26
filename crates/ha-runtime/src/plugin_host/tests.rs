//! Behavioral tests for `PluginHost`, `PluginRegistry`, `SidecarHost`, project-scoped routing,
//! graceful drain, circuit-breaker rollback, and legacy `overrides/state.json` compat import.
//!
//! Uses real Python 3 mock Sidecar subprocesses under `/Volumes/extension/tmp/humanagent/`.

use super::registry::PromotePluginOutcome;
use super::routing::{bind_rehearsal_project, unbind_rehearsal_project, ResolvedPluginSlot};
use super::PluginHost;
use ha_operators::fsm::{
    default_risk_tier_for_kind, HotOverrideEntryState, HotOverrideKind, HotOverrideRegistryState,
    HotOverrideStatus, PluginObservationVerdict,
};
use ha_types::{
    PluginKind, PluginLifecycleStatus, PluginManifest, PluginTransport, RehearsalReceipt,
    DEFAULT_PLUGIN_DRAIN_TIMEOUT_MS, DEFAULT_PLUGIN_HEALTH_TIMEOUT_MS, PLUGIN_PROTOCOL_VERSION,
};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

struct TempTestDir(PathBuf);

impl TempTestDir {
    fn new(prefix: &str) -> Self {
        let base = PathBuf::from("/Volumes/extension/tmp/humanagent");
        let dir = base.join(format!("{prefix}-{}", Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).expect("create test temp dir under /Volumes/extension/tmp/humanagent");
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

fn write_mock_stdio_sidecar(dir: &Path, plugin_id: &str, version: &str) -> PathBuf {
    let script = dir.join(format!("mock_{plugin_id}_{version}.py"));
    let body = r#"#!/usr/bin/env python3
import json, os, sys, time

plugin_id = os.environ.get("HA_PLUGIN_ID", "")
version = os.environ.get("HA_PLUGIN_VERSION", "")

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    rid = req.get("id")
    method = req.get("method")
    params = req.get("params") or {}
    if method == "plugin.health":
        res = {
            "ok": True,
            "pluginId": plugin_id,
            "version": version,
            "protocolVersion": 1,
            "ready": True,
            "detail": "mock-ok",
        }
    elif method == "echo":
        delay_ms = int(params.get("delayMs", 0))
        if delay_ms > 0:
            time.sleep(delay_ms / 1000.0)
        res = {"version": version, "echo": params.get("value"), "pid": os.getpid()}
    elif method == "plugin.shutdown":
        res = {"ok": True}
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": rid, "result": res}) + "\n")
        sys.stdout.flush()
        break
    else:
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": rid, "error": {"code": -32601, "message": "method not found"}}) + "\n")
        sys.stdout.flush()
        continue
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": rid, "result": res}) + "\n")
    sys.stdout.flush()
"#;
    fs::write(&script, body).expect("write mock stdio sidecar script");
    script
}

fn write_mock_uds_sidecar(dir: &Path, plugin_id: &str, version: &str) -> PathBuf {
    let script = dir.join(format!("mock_uds_{plugin_id}_{version}.py"));
    let body = r#"#!/usr/bin/env python3
import json, os, socket, sys, time

plugin_id = os.environ.get("HA_PLUGIN_ID", "")
version = os.environ.get("HA_PLUGIN_VERSION", "")
sock_path = os.environ.get("HA_PLUGIN_SOCKET", "")

if os.path.exists(sock_path):
    os.unlink(sock_path)

srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
srv.bind(sock_path)
os.chmod(sock_path, 0o600)
srv.listen(1)
conn, _ = srv.accept()
rfile = conn.makefile("r", encoding="utf-8")

for line in rfile:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    rid = req.get("id")
    method = req.get("method")
    params = req.get("params") or {}
    if method == "plugin.health":
        res = {
            "ok": True,
            "pluginId": plugin_id,
            "version": version,
            "protocolVersion": 1,
            "ready": True,
            "detail": "mock-uds-ok",
        }
    elif method == "echo":
        delay_ms = int(params.get("delayMs", 0))
        if delay_ms > 0:
            time.sleep(delay_ms / 1000.0)
        res = {"version": version, "transport": "uds", "echo": params.get("value")}
    elif method == "plugin.shutdown":
        payload = json.dumps({"jsonrpc": "2.0", "id": rid, "result": {"ok": True}}) + "\n"
        conn.sendall(payload.encode("utf-8"))
        break
    else:
        payload = json.dumps({"jsonrpc": "2.0", "id": rid, "error": {"code": -32601, "message": "method not found"}}) + "\n"
        conn.sendall(payload.encode("utf-8"))
        continue
    payload = json.dumps({"jsonrpc": "2.0", "id": rid, "result": res}) + "\n"
    conn.sendall(payload.encode("utf-8"))

conn.close()
srv.close()
if os.path.exists(sock_path):
    os.unlink(sock_path)
"#;
    fs::write(&script, body).expect("write mock UDS sidecar script");
    script
}

fn manifest_for(
    plugin_id: &str,
    version: &str,
    kind: PluginKind,
    transport: PluginTransport,
    script: &Path,
) -> PluginManifest {
    PluginManifest {
        plugin_id: plugin_id.to_string(),
        version: version.to_string(),
        kind,
        risk_tier: default_risk_tier_for_kind(kind),
        transport,
        entrypoint: "python3".to_string(),
        args: vec![script.display().to_string()],
        capabilities: vec!["echo".to_string()],
        rehearsal_smoke_directive: Some("echo".to_string()),
        external_channel_rehearsal_mode: if kind == PluginKind::EdgeGateway {
            Some("loopback_mock".to_string())
        } else {
            None
        },
        drain_timeout_ms: DEFAULT_PLUGIN_DRAIN_TIMEOUT_MS,
        health_timeout_ms: DEFAULT_PLUGIN_HEALTH_TIMEOUT_MS,
        protocol_version: PLUGIN_PROTOCOL_VERSION,
    }
}

fn valid_receipt(plugin_id: &str, version: &str) -> RehearsalReceipt {
    RehearsalReceipt {
        receipt_id: format!("rcpt-{plugin_id}-{version}"),
        plugin_id: plugin_id.to_string(),
        version: version.to_string(),
        rehearsal_project_id: format!("rehearsal:{plugin_id}:{version}"),
        rehearsal_task_id: "task-rehearsal-1".to_string(),
        deterministic_checks_passed: true,
        e2e_task_passed: true,
        crash_count: 0,
        error_count: 0,
        latency_p95_ms: 12,
        verified_at_ms: 1_700_000_000_000,
        summary: "all checks passed".to_string(),
    }
}

#[tokio::test]
async fn dual_version_stdio_routing_and_graceful_drain() {
    let tmp = TempTestDir::new("ph-stdio");
    let host = Arc::new(PluginHost::new(tmp.path()));

    let v1_script = write_mock_stdio_sidecar(tmp.path(), "mock-tool", "1.0.0");
    let v2_script = write_mock_stdio_sidecar(tmp.path(), "mock-tool", "2.0.0");
    let v1 = manifest_for("mock-tool", "1.0.0", PluginKind::Tool, PluginTransport::SidecarStdio, &v1_script);
    let v2 = manifest_for("mock-tool", "2.0.0", PluginKind::Tool, PluginTransport::SidecarStdio, &v2_script);

    // Bootstrap v1 as active LKG and stage v2.
    host.registry.bootstrap_lkg_version(&v1).expect("bootstrap v1");
    host.registry.stage_plugin_bundle(&v2, None).expect("stage v2");

    // 1. Spawn v1 and v2 concurrently under SidecarHost.
    let h1 = host.sidecar.spawn_sidecar(&v1, tmp.path(), None).await.expect("spawn v1");
    let h2 = host.sidecar.spawn_sidecar(&v2, tmp.path(), None).await.expect("spawn v2");
    assert_eq!(h1.version, "1.0.0");
    assert_eq!(h2.version, "2.0.0");
    assert_eq!(host.sidecar.running_slots().len(), 2);

    // 2. Production project routes to v1; Rehearsal Project routes to v2.
    let prod_slot = host.resolve_slot_for_project("prod-proj", "mock-tool").expect("resolve prod");
    assert_eq!(prod_slot, ResolvedPluginSlot::ActiveSlot { version: "1.0.0".to_string() });

    bind_rehearsal_project(&host.registry, "rehearsal:mock-tool:2.0.0", "mock-tool", "2.0.0")
        .expect("bind rehearsal route");
    let reh_slot = host
        .resolve_slot_for_project("rehearsal:mock-tool:2.0.0", "mock-tool")
        .expect("resolve rehearsal");
    assert_eq!(
        reh_slot,
        ResolvedPluginSlot::RehearsalCandidate {
            version: "2.0.0".to_string()
        }
    );
    let prod_slot_still_v1 = host.resolve_slot_for_project("prod-proj", "mock-tool").expect("resolve prod");
    assert_eq!(
        prod_slot_still_v1,
        ResolvedPluginSlot::ActiveSlot {
            version: "1.0.0".to_string()
        }
    );

    // 3. Rehearse & promote v2 (medium risk auto-promotes into Draining -> Observing).
    host.registry.begin_rehearsal("mock-tool", "2.0.0").expect("begin rehearsal");
    host.registry
        .record_rehearsal_receipt(&valid_receipt("mock-tool", "2.0.0"))
        .expect("record receipt");
    let promoted = host
        .registry
        .evaluate_and_promote_plugin("mock-tool", "2.0.0", false)
        .expect("promote v2");
    assert!(matches!(
        promoted,
        PromotePluginOutcome::PromotedToDraining {
            previous_active: Some(ref prev),
            ..
        } if prev == "1.0.0"
    ));

    // New traffic now routes to v2 while v1 drains.
    let prod_after = host.resolve_slot_for_project("prod-proj", "mock-tool").expect("resolve prod after promote");
    assert_eq!(
        prod_after,
        ResolvedPluginSlot::ActiveSlot {
            version: "2.0.0".to_string()
        }
    );

    // 4. Start an in-flight RPC on v1, initiate graceful drain concurrently, and verify:
    //    - v1 in-flight RPC finishes cleanly
    //    - new RPC on v2 succeeds during drain
    //    - v1 exits cleanly and leaves only v2 running
    let host_inflight = Arc::clone(&host);
    let inflight_task = tokio::spawn(async move {
        host_inflight
            .sidecar
            .call_rpc(
                "mock-tool",
                "1.0.0",
                "echo",
                json!({ "value": "slow-v1", "delayMs": 250 }),
                Duration::from_secs(5),
            )
            .await
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(host.sidecar.in_flight_count("mock-tool", "1.0.0"), 1);

    let host_drain = Arc::clone(&host);
    let drain_task = tokio::spawn(async move {
        host_drain
            .sidecar
            .drain_and_stop("mock-tool", "1.0.0", Duration::from_secs(5))
            .await
    });

    let v2_reply = host
        .sidecar
        .call_rpc(
            "mock-tool",
            "2.0.0",
            "echo",
            json!({ "value": "fast-v2" }),
            Duration::from_secs(2),
        )
        .await
        .expect("v2 rpc during drain");
    assert_eq!(v2_reply["version"], "2.0.0");
    assert_eq!(v2_reply["echo"], "fast-v2");

    let v1_reply = inflight_task.await.expect("join inflight").expect("v1 inflight rpc succeeds");
    assert_eq!(v1_reply["version"], "1.0.0");
    assert_eq!(v1_reply["echo"], "slow-v1");

    drain_task.await.expect("join drain").expect("drain succeeds with 0 remaining");
    assert_eq!(
        host.sidecar.running_slots(),
        vec![("mock-tool".to_string(), "2.0.0".to_string())]
    );

    // Unbind rehearsal route and fail-closed check if v2 were unhealthy.
    unbind_rehearsal_project(&host.registry, "rehearsal:mock-tool:2.0.0", "mock-tool")
        .expect("unbind");
    let observing = host.registry.complete_plugin_drain("mock-tool").expect("complete drain");
    assert_eq!(observing.status, PluginLifecycleStatus::Observing);

    // 5. Repeated failures during Observing trip circuit breaker and auto-rollback to v1 LKG.
    let (e1, v_1) = host.registry.record_observation_outcome("mock-tool", false, 1_000, 60_000, 3).expect("obs 1");
    assert_eq!(v_1, PluginObservationVerdict::ContinueObserving);
    assert_eq!(e1.consecutive_failures, 1);
    let (_, v_2) = host.registry.record_observation_outcome("mock-tool", false, 2_000, 60_000, 3).expect("obs 2");
    assert_eq!(v_2, PluginObservationVerdict::ContinueObserving);
    let (e3, v_3) = host.registry.record_observation_outcome("mock-tool", false, 3_000, 60_000, 3).expect("obs 3");
    assert_eq!(v_3, PluginObservationVerdict::AutoRollbackToLkg);
    assert_eq!(e3.status, PluginLifecycleStatus::RolledBack);
    assert_eq!(e3.active_version.as_deref(), Some("1.0.0"));
    assert_eq!(e3.lkg_version.as_deref(), Some("1.0.0"));

    // Cleanly stop v2.
    host.sidecar
        .drain_and_stop("mock-tool", "2.0.0", Duration::from_secs(2))
        .await
        .expect("stop v2");
    assert!(host.sidecar.running_slots().is_empty());
}

#[tokio::test]
async fn uds_sidecar_spawn_rpc_and_clean_shutdown() {
    let tmp = TempTestDir::new("ph-uds");
    let host = PluginHost::new(tmp.path());
    let script = write_mock_uds_sidecar(tmp.path(), "uds-tool", "0.1.0");
    let manifest = manifest_for(
        "uds-tool",
        "0.1.0",
        PluginKind::Tool,
        PluginTransport::SidecarUds,
        &script,
    );
    let sock_path = tmp.path().join("u.sock");
    let reply = host
        .sidecar
        .spawn_sidecar(&manifest, tmp.path(), Some(sock_path.clone()))
        .await
        .expect("spawn UDS sidecar");
    assert!(reply.ok && reply.ready);
    assert_eq!(reply.version, "0.1.0");

    let rpc = host
        .sidecar
        .call_rpc(
            "uds-tool",
            "0.1.0",
            "echo",
            json!({ "value": "hello-uds" }),
            Duration::from_secs(2),
        )
        .await
        .expect("UDS rpc call");
    assert_eq!(rpc["transport"], "uds");
    assert_eq!(rpc["echo"], "hello-uds");

    host.sidecar
        .drain_and_stop("uds-tool", "0.1.0", Duration::from_secs(2))
        .await
        .expect("drain UDS sidecar");
    assert!(!sock_path.exists());
}

#[test]
fn promotion_gate_rejects_missing_receipt_and_gates_high_risk_edge_gateway() {
    let tmp = TempTestDir::new("ph-gate");
    let host = PluginHost::new(tmp.path());
    let dummy_script = Path::new("/usr/bin/env");

    // 1. Medium-risk ExecutionBackend without valid receipt is REJECTED fail-closed.
    let exec_v1 = manifest_for(
        "ha-plugin-agy",
        "0.2.0",
        PluginKind::ExecutionBackend,
        PluginTransport::SidecarUds,
        dummy_script,
    );
    host.registry.stage_plugin_bundle(&exec_v1, None).expect("stage exec");
    let rejected = host
        .registry
        .evaluate_and_promote_plugin("ha-plugin-agy", "0.2.0", false)
        .expect("eval missing receipt");
    assert!(matches!(
        rejected,
        PromotePluginOutcome::RejectedMissingRehearsal { .. }
    ));

    // 2. High-risk EdgeGateway (qqbot) with valid receipt requires human confirmation first.
    let qq_v1 = manifest_for(
        "ha-plugin-qqbot",
        "0.2.0",
        PluginKind::EdgeGateway,
        PluginTransport::SidecarUds,
        dummy_script,
    );
    host.registry.stage_plugin_bundle(&qq_v1, None).expect("stage qqbot");
    host.registry.begin_rehearsal("ha-plugin-qqbot", "0.2.0").expect("begin qqbot rehearsal");
    host.registry
        .record_rehearsal_receipt(&valid_receipt("ha-plugin-qqbot", "0.2.0"))
        .expect("record qqbot receipt");

    let needs_human = host
        .registry
        .evaluate_and_promote_plugin("ha-plugin-qqbot", "0.2.0", false)
        .expect("eval qqbot unconfirmed");
    assert!(matches!(
        needs_human,
        PromotePluginOutcome::RequiresHumanApproval { .. }
    ));

    let confirmed = host
        .registry
        .evaluate_and_promote_plugin("ha-plugin-qqbot", "0.2.0", true)
        .expect("eval qqbot confirmed");
    assert!(matches!(
        confirmed,
        PromotePluginOutcome::PromotedToDraining { .. }
    ));
}

#[test]
fn legacy_overrides_compat_import_is_idempotent_and_readonly() {
    let tmp = TempTestDir::new("ph-compat");
    let overrides_dir = tmp.path().join("overrides");
    fs::create_dir_all(&overrides_dir).expect("create overrides dir");
    let mut legacy = HotOverrideRegistryState::default();
    let mut skill_entry = HotOverrideEntryState::new(HotOverrideKind::Skill, "web-search", 100);
    skill_entry.status = HotOverrideStatus::Active;
    skill_entry.enabled = true;
    skill_entry.active_version = Some("v3".to_string());
    skill_entry.last_known_good_version = Some("v2".to_string());
    legacy.entries.insert("skill:web-search".to_string(), skill_entry);

    let legacy_path = overrides_dir.join("state.json");
    let original_json = serde_json::to_string_pretty(&legacy).expect("serialize legacy");
    fs::write(&legacy_path, &original_json).expect("write legacy state.json");

    let host = PluginHost::new(tmp.path());
    let first = host.import_legacy_overrides().expect("first import");
    assert!(first.source_found);
    assert_eq!(first.imported, 1);
    assert_eq!(first.skipped, 0);

    let entry = host
        .registry
        .get_entry("override.skill.web-search")
        .expect("read imported entry")
        .expect("imported entry present");
    assert_eq!(entry.kind, PluginKind::Skill);
    assert_eq!(entry.status, PluginLifecycleStatus::Lkg);
    assert_eq!(entry.active_version.as_deref(), Some("v3"));
    assert_eq!(entry.lkg_version.as_deref(), Some("v2"));

    let second = host.import_legacy_overrides().expect("second import");
    assert!(second.source_found);
    assert_eq!(second.imported, 0);
    assert_eq!(second.skipped, 1);

    // Legacy file must remain completely untouched.
    let after_json = fs::read_to_string(&legacy_path).expect("re-read legacy state.json");
    assert_eq!(after_json, original_json);
}
