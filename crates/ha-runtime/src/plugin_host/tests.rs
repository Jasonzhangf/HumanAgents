//! Behavioral tests for `PluginHost`, `PluginRegistry`, `SidecarHost`, project-scoped routing,
//! graceful drain, circuit-breaker rollback, and legacy `overrides/state.json` compat import.
//!
//! Uses real Python 3 mock Sidecar subprocesses under `/Volumes/extension/tmp/humanagent/`.

use super::registry::PromotePluginOutcome;
use super::routing::{bind_rehearsal_project, unbind_rehearsal_project, ResolvedPluginSlot};
use super::PluginHost;
use super::DEFAULT_OBSERVING_FAILURE_THRESHOLD;
use super::rehearsal::CompleteRehearsalInput;
use ha_operators::fsm::{
    default_risk_tier_for_kind, evaluate_hot_override_transition, HotOverrideEntryState,
    HotOverrideKind, HotOverrideOp, HotOverrideRegistryState, HotOverrideStatus,
    PluginObservationVerdict,
};
use ha_types::{
    PluginKind, PluginLifecycleStatus, PluginManifest, PluginRiskTier, PluginTransport,
    RehearsalReceipt, DEFAULT_PLUGIN_DRAIN_TIMEOUT_MS, DEFAULT_PLUGIN_HEALTH_TIMEOUT_MS,
    PLUGIN_PROTOCOL_VERSION,
};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

struct TempTestDir(PathBuf);

fn hot_override_fixture(
    kind: HotOverrideKind,
    id: &str,
    now_ms: u64,
    op: HotOverrideOp,
) -> HotOverrideEntryState {
    let status =
        evaluate_hot_override_transition(HotOverrideStatus::Disabled, op).expect("fixture transition");
    HotOverrideEntryState {
        status,
        ..HotOverrideEntryState::new(kind, id, now_ms)
    }
}

impl TempTestDir {
    fn new(prefix: &str) -> Self {
        let base = PathBuf::from(ha_types::test_tmp_root());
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

    // 3. Rehearse & promote v2 (strict Gate 2: Medium requires explicit human confirmation).
    host.registry.begin_rehearsal("mock-tool", "2.0.0").expect("begin rehearsal");
    host.registry
        .record_rehearsal_receipt(&valid_receipt("mock-tool", "2.0.0"))
        .expect("record receipt");
    let blocked = host
        .registry
        .evaluate_and_promote_plugin("mock-tool", "2.0.0", false)
        .expect("medium without human confirmation requires approval");
    assert!(matches!(
        blocked,
        PromotePluginOutcome::RequiresHumanApproval { .. }
    ));
    let promoted = host
        .registry
        .evaluate_and_promote_plugin("mock-tool", "2.0.0", true)
        .expect("promote v2 with human confirmation");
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
    let mut skill_entry = hot_override_fixture(
        HotOverrideKind::Skill,
        "web-search",
        100,
        HotOverrideOp::Activate,
    );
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

fn write_mode_reporting_stdio_sidecar(dir: &Path, plugin_id: &str, version: &str) -> PathBuf {
    let script = dir.join(format!("mode_{plugin_id}_{version}.py"));
    let body = r#"#!/usr/bin/env python3
import json, os, sys

plugin_id = os.environ.get("HA_PLUGIN_ID", "")
version = os.environ.get("HA_PLUGIN_VERSION", "")
rehearsal_mode = os.environ.get("HA_PLUGIN_REHEARSAL_MODE", "")

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    rid = req.get("id")
    method = req.get("method")
    if method == "plugin.health":
        res = {
            "ok": True,
            "pluginId": plugin_id,
            "version": version,
            "protocolVersion": 1,
            "ready": True,
            "detail": rehearsal_mode,
        }
    elif method == "env":
        res = {
            "rehearsalMode": rehearsal_mode,
            "dataDir": os.environ.get("HA_PLUGIN_DATA_DIR", ""),
            "version": version,
        }
    elif method == "plugin.shutdown":
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": rid, "result": {"ok": True}}) + "\n")
        sys.stdout.flush()
        break
    else:
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": rid, "error": {"code": -32601, "message": "unknown"}}) + "\n")
        sys.stdout.flush()
        continue
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": rid, "result": res}) + "\n")
    sys.stdout.flush()
"#;
    fs::write(&script, body).expect("write mode-reporting stdio sidecar script");
    script
}

#[tokio::test]
async fn rehearsal_orchestrator_routes_vnext_promotes_medium_and_gates_high_risk() {
    let tmp = TempTestDir::new("ph-rehearsal-e2e");
    let host = PluginHost::new(tmp.path());

    let v1_script = write_mode_reporting_stdio_sidecar(tmp.path(), "calc-tool", "1.0.0");
    let v2_script = write_mode_reporting_stdio_sidecar(tmp.path(), "calc-tool", "2.0.0");
    let v1 = manifest_for("calc-tool", "1.0.0", PluginKind::Tool, PluginTransport::SidecarStdio, &v1_script);
    let v2 = manifest_for("calc-tool", "2.0.0", PluginKind::Tool, PluginTransport::SidecarStdio, &v2_script);

    host.registry.bootstrap_lkg_version(&v1).expect("bootstrap v1");
    host.sidecar.spawn_sidecar(&v1, tmp.path(), None).await.expect("spawn v1");
    host.registry.stage_plugin_bundle(&v2, None).expect("stage v2");

    // 1. begin_rehearsal isolates vNext under rehearsal:calc-tool:2.0.0 while prod stays on v1.
    let session = host
        .begin_rehearsal("calc-tool", "2.0.0", Some("smoke-env"))
        .await
        .expect("begin rehearsal");
    assert_eq!(session.rehearsal_project_id, "rehearsal:calc-tool:2.0.0");
    assert!(session.sidecar_spawned);
    assert_eq!(session.rehearsal_mode, "dry_run_sink");
    assert!(Path::new(&session.workspace_dir).is_dir());
    assert!(Path::new(&session.sessions_dir).is_dir());
    assert_eq!(
        session.health_reply.as_ref().and_then(|r| r.detail.as_deref()),
        Some("dry_run_sink")
    );
    assert_eq!(
        host.resolve_slot_for_project("rehearsal:calc-tool:2.0.0", "calc-tool")
            .expect("resolve rehearsal"),
        ResolvedPluginSlot::RehearsalCandidate { version: "2.0.0".to_string() }
    );
    assert_eq!(
        host.resolve_slot_for_project("prod-main", "calc-tool")
            .expect("resolve prod"),
        ResolvedPluginSlot::ActiveSlot { version: "1.0.0".to_string() }
    );

    // 2. complete_rehearsal with passed=true & error_count=0 persists receipt & ReadyToPromote.
    let outcome = host
        .complete_rehearsal(CompleteRehearsalInput {
            plugin_id: "calc-tool",
            version: "2.0.0",
            e2e_task_id: "task-rehearsal-calc-2",
            e2e_task_passed: true,
            error_count: 0,
            latency_p95_ms: 18,
            summary: "deterministic smoke passed",
        })
        .await
        .expect("complete rehearsal pass");
    assert!(outcome.passed);
    assert!(outcome.sidecar_healthy);
    assert_eq!(outcome.crash_count, 0);
    assert!(outcome.route_unbound);
    assert_eq!(outcome.entry.status, PluginLifecycleStatus::ReadyToPromote);
    assert!(host.registry.receipt_path(&outcome.receipt.receipt_id).is_file());
    let receipts = host
        .list_rehearsal_receipts(Some("calc-tool"), 10)
        .expect("list receipts");
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].receipt_id, outcome.receipt.receipt_id);

    // 3. Strict Gate 2 promote: Medium requires explicit human confirmation.
    let needs_human = host
        .promote_plugin("calc-tool", "2.0.0", false)
        .await
        .expect("medium plugin without confirmation");
    assert!(matches!(
        needs_human,
        PromotePluginOutcome::RequiresHumanApproval { .. }
    ));
    let promoted = host
        .promote_plugin("calc-tool", "2.0.0", true)
        .await
        .expect("promote medium plugin with human confirmation");
    let (entry, previous_active) = match promoted {
        PromotePluginOutcome::PromotedToDraining { entry, previous_active } => {
            (Some(entry), previous_active)
        }
        other => {
            assert!(
                matches!(other, PromotePluginOutcome::PromotedToDraining { .. }),
                "expected promotion for confirmed Medium plugin, got {other:?}"
            );
            (None, None)
        }
    };
    let entry = entry.expect("entry present when PromotedToDraining");
    assert_eq!(previous_active.as_deref(), Some("1.0.0"));
    assert_eq!(entry.status, PluginLifecycleStatus::Observing);
    assert_eq!(entry.active_version.as_deref(), Some("2.0.0"));
    assert!(entry.draining_version.is_none());
    assert_eq!(
        host.sidecar.running_slots(),
        vec![("calc-tool".to_string(), "2.0.0".to_string())]
    );

    // Stop v2 cleanly.
    host.sidecar
        .drain_and_stop("calc-tool", "2.0.0", Duration::from_secs(2))
        .await
        .expect("stop v2");

    // 4. High-risk EdgeGateway honors external_channel_rehearsal_mode and requires human approval.
    let qq_script = write_mode_reporting_stdio_sidecar(tmp.path(), "qq-gw", "0.2.0");
    let qq_manifest = manifest_for(
        "qq-gw",
        "0.2.0",
        PluginKind::EdgeGateway,
        PluginTransport::SidecarStdio,
        &qq_script,
    );
    host.registry.stage_plugin_bundle(&qq_manifest, None).expect("stage qq");
    let qq_session = host
        .begin_rehearsal("qq-gw", "0.2.0", None)
        .await
        .expect("begin qq rehearsal");
    assert_eq!(qq_session.rehearsal_mode, "loopback_mock");
    assert_eq!(
        qq_session.health_reply.as_ref().and_then(|r| r.detail.as_deref()),
        Some("loopback_mock")
    );
    let qq_outcome = host
        .complete_rehearsal(CompleteRehearsalInput { plugin_id: "qq-gw", version: "0.2.0", e2e_task_id: "task-qq-1", e2e_task_passed: true, error_count: 0, latency_p95_ms: 11, summary: "loopback ok" })
        .await
        .expect("complete qq rehearsal");
    assert!(qq_outcome.passed);
    assert_eq!(qq_outcome.entry.status, PluginLifecycleStatus::ReadyToPromote);

    let needs_approval = host
        .promote_plugin("qq-gw", "0.2.0", false)
        .await
        .expect("promote qq unconfirmed");
    assert!(matches!(needs_approval, PromotePluginOutcome::RequiresHumanApproval { .. }));
    assert_eq!(
        host.registry.get_entry("qq-gw").unwrap().unwrap().status,
        PluginLifecycleStatus::ReadyToPromote
    );

    let approved = host
        .promote_plugin("qq-gw", "0.2.0", true)
        .await
        .expect("promote qq confirmed");
    assert!(matches!(approved, PromotePluginOutcome::PromotedToDraining { .. }));
    assert_eq!(
        host.registry.get_entry("qq-gw").unwrap().unwrap().status,
        PluginLifecycleStatus::Observing
    );

    host.sidecar
        .drain_and_stop("qq-gw", "0.2.0", Duration::from_secs(2))
        .await
        .expect("stop qq");
}

#[tokio::test]
async fn rehearsal_complete_fails_closed_on_errors_or_failed_task_and_blocks_promote() {
    let tmp = TempTestDir::new("ph-rehearsal-fail");
    let host = PluginHost::new(tmp.path());

    let script = write_mode_reporting_stdio_sidecar(tmp.path(), "flaky-tool", "2.0.0");
    let manifest = manifest_for(
        "flaky-tool",
        "2.0.0",
        PluginKind::Tool,
        PluginTransport::SidecarStdio,
        &script,
    );
    host.registry.stage_plugin_bundle(&manifest, None).expect("stage flaky");

    // Case A: error_count > 0 fails deterministic gate.
    host.begin_rehearsal("flaky-tool", "2.0.0", None).await.expect("begin A");
    let fail_a = host
        .complete_rehearsal(CompleteRehearsalInput { plugin_id: "flaky-tool", version: "2.0.0", e2e_task_id: "task-err", e2e_task_passed: true, error_count: 2, latency_p95_ms: 40, summary: "two errors" })
        .await
        .expect("complete A");
    assert!(!fail_a.passed);
    assert!(!fail_a.receipt.deterministic_checks_passed);
    assert_eq!(fail_a.entry.status, PluginLifecycleStatus::RolledBack);
    assert!(fail_a.route_unbound);
    assert!(host.sidecar.running_slots().is_empty());
    assert!(matches!(
        host.promote_plugin("flaky-tool", "2.0.0", true).await.expect("eval promote A"),
        PromotePluginOutcome::RejectedMissingRehearsal { .. }
    ));

    // Case B: e2e_task_passed == false fails deterministic gate even with 0 errors.
    host.begin_rehearsal("flaky-tool", "2.0.0", None).await.expect("begin B");
    let fail_b = host
        .complete_rehearsal(CompleteRehearsalInput { plugin_id: "flaky-tool", version: "2.0.0", e2e_task_id: "task-fail", e2e_task_passed: false, error_count: 0, latency_p95_ms: 15, summary: "e2e failed" })
        .await
        .expect("complete B");
    assert!(!fail_b.passed);
    assert!(!fail_b.receipt.e2e_task_passed);
    assert_eq!(fail_b.entry.status, PluginLifecycleStatus::RolledBack);
    assert!(host.sidecar.running_slots().is_empty());
    assert!(matches!(
        host.promote_plugin("flaky-tool", "2.0.0", true).await.expect("eval promote B"),
        PromotePluginOutcome::RejectedMissingRehearsal { .. }
    ));
}

#[test]
fn reconcile_legacy_overrides_on_boot_imports_and_materializes_manifests_idempotently() {
    let tmp = TempTestDir::new("ph-reconcile-boot");
    let overrides_dir = tmp.path().join("overrides");
    fs::create_dir_all(&overrides_dir).expect("create overrides dir");

    let mut legacy = HotOverrideRegistryState::default();
    let mut skill = hot_override_fixture(
        HotOverrideKind::Skill,
        "doc-sum",
        10,
        HotOverrideOp::Activate,
    );
    skill.active_version = Some("v1".to_string());
    skill.last_known_good_version = Some("v1".to_string());
    legacy.entries.insert("skill:doc-sum".to_string(), skill);

    let mut prompt = hot_override_fixture(
        HotOverrideKind::Prompt,
        "explicit",
        20,
        HotOverrideOp::EnterVerify,
    );
    prompt.active_version = Some("v2".to_string());
    legacy.entries.insert("prompt:explicit".to_string(), prompt);

    let mut tool = hot_override_fixture(
        HotOverrideKind::Tool,
        "ext-lint",
        30,
        HotOverrideOp::Activate,
    );
    tool.active_version = Some("v3".to_string());
    tool.last_known_good_version = Some("v2".to_string());
    legacy.entries.insert("tool:ext-lint".to_string(), tool);

    let legacy_path = overrides_dir.join("state.json");
    let original_json = serde_json::to_string_pretty(&legacy).expect("serialize");
    fs::write(&legacy_path, &original_json).expect("write legacy state");

    let host = PluginHost::new(tmp.path());
    let first = host.reconcile_legacy_overrides_on_boot().expect("first boot sync");
    assert!(first.source_found);
    assert_eq!(first.imported, 3);
    assert_eq!(first.skipped, 0);
    assert!(first.warnings.is_empty(), "warnings: {:?}", first.warnings);

    // Manifests materialized in ~/.humanagent/plugins/ SSOT.
    assert!(host.registry.manifest_path("override.skill.doc-sum", "v1").is_file());
    assert!(host.registry.manifest_path("override.prompt.explicit", "v2").is_file());
    assert!(host.registry.manifest_path("override.tool.ext-lint", "v3").is_file());
    assert!(host.registry.manifest_path("override.tool.ext-lint", "v2").is_file());

    // Second run is strictly idempotent.
    let second = host.reconcile_legacy_overrides_on_boot().expect("second boot sync");
    assert_eq!(second.imported, 0);
    assert_eq!(second.skipped, 3);

    // Legacy file untouched.
    let after_json = fs::read_to_string(&legacy_path).expect("re-read legacy state");
    assert_eq!(after_json, original_json);
}

#[tokio::test]
async fn declarative_prompt_and_wasm_operator_route_rehearsal_vs_prod_and_observing_auto_rollbacks() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let host = PluginHost::new(tmp.path());

    // 1. Declarative prompt override v1 active, v2 bound to rehearsal project.
    let prompt_v1 = PluginManifest {
        plugin_id: "override.prompt.explicit".to_string(),
        version: "1.0.0".to_string(),
        kind: PluginKind::Prompt,
        risk_tier: PluginRiskTier::Low,
        transport: PluginTransport::DeclarativeBundle,
        entrypoint: "prompt.md".to_string(),
        args: Vec::new(),
        capabilities: Vec::new(),
        rehearsal_smoke_directive: None,
        external_channel_rehearsal_mode: None,
        drain_timeout_ms: 15_000,
        health_timeout_ms: 5_000,
        protocol_version: PLUGIN_PROTOCOL_VERSION,
    };
    host.registry.bootstrap_lkg_version(&prompt_v1).expect("bootstrap prompt v1");
    fs::write(
        host.registry.version_dir("override.prompt.explicit", "1.0.0").join("prompt.md"),
        "PROD_V1",
    )
    .unwrap();

    let mut prompt_v2 = prompt_v1.clone();
    prompt_v2.version = "2.0.0".to_string();
    host.registry
        .stage_plugin_bundle(&prompt_v2, Some(&[("prompt.md", b"REHEARSAL_V2")]))
        .expect("stage prompt v2");
    host.begin_rehearsal("override.prompt.explicit", "2.0.0", None)
        .await
        .expect("begin prompt rehearsal");

    let (prod_text, prod_src) = host
        .resolve_declarative_prompt_override("prod-proj", "explicit")
        .unwrap()
        .unwrap();
    assert_eq!(prod_text, "PROD_V1");
    assert_eq!(prod_src, "plugin:override.prompt.explicit@1.0.0");

    let (reh_text, reh_src) = host
        .resolve_declarative_prompt_override("rehearsal:override.prompt.explicit:2.0.0", "explicit")
        .unwrap()
        .unwrap();
    assert_eq!(reh_text, "REHEARSAL_V2");
    assert_eq!(reh_src, "plugin:override.prompt.explicit@2.0.0");

    // 2. WasmOperator tool execution routed via PluginHost + Observing auto-rollback after 3 failures.
    const ECHO_WAT: &str = r#"
        (module
            (memory (export "memory") 1)
            (global $bump (mut i32) (i32.const 1024))
            (func (export "ha_alloc") (param $len i32) (result i32)
                (local $ptr i32)
                (local.set $ptr (global.get $bump))
                (global.set $bump (i32.add (global.get $bump) (local.get $len)))
                (local.get $ptr)
            )
            (func (export "ha_eval") (param $ptr i32) (param $len i32) (result i64)
                (i64.or
                    (i64.shl (i64.extend_i32_u (local.get $ptr)) (i64.const 32))
                    (i64.extend_i32_u (local.get $len))
                )
            )
        )
    "#;
    let wasm_v1 = PluginManifest {
        plugin_id: "echo-op".to_string(),
        version: "1.0.0".to_string(),
        kind: PluginKind::WasmOperator,
        risk_tier: PluginRiskTier::Low,
        transport: PluginTransport::WasmSandbox,
        entrypoint: "op.wasm".to_string(),
        args: Vec::new(),
        capabilities: vec!["tool:echo_op".to_string()],
        rehearsal_smoke_directive: None,
        external_channel_rehearsal_mode: None,
        drain_timeout_ms: 5_000,
        health_timeout_ms: 5_000,
        protocol_version: PLUGIN_PROTOCOL_VERSION,
    };
    host.registry.bootstrap_lkg_version(&wasm_v1).expect("bootstrap wasm v1");
    fs::write(host.registry.version_dir("echo-op", "1.0.0").join("op.wasm"), ECHO_WAT).unwrap();

    let out = host
        .try_execute_tool_for_project("prod-proj", "echo_op", &json!({"x": 7}), "t1", "worker", None)
        .await
        .expect("matched wasm tool")
        .expect("wasm execution succeeded");
    assert!(out.contains("\"x\":7"), "unexpected wasm tool output: {out}");

    // Stage & rehearse & promote v2 into Observing, then trip 3 failures -> auto-rollback to v1.
    let mut wasm_v2 = wasm_v1.clone();
    wasm_v2.version = "2.0.0".to_string();
    host.registry
        .stage_plugin_bundle(&wasm_v2, Some(&[("op.wasm", ECHO_WAT.as_bytes())]))
        .expect("stage wasm v2");
    host.begin_rehearsal("echo-op", "2.0.0", None).await.expect("begin wasm v2");
    let rcpt = host
        .complete_rehearsal(CompleteRehearsalInput { plugin_id: "echo-op", version: "2.0.0", e2e_task_id: "t-wasm-ok", e2e_task_passed: true, error_count: 0, latency_p95_ms: 5, summary: "wasm ok" })
        .await
        .expect("complete wasm v2");
    assert!(rcpt.passed);
    let low_without_opt_in = host
        .promote_plugin("echo-op", "2.0.0", false)
        .await
        .expect("low risk without Gate 1 opt-in");
    assert!(matches!(
        low_without_opt_in,
        PromotePluginOutcome::RequiresHumanApproval { .. }
    ));
    host.promote_plugin_with_gate1("echo-op", "2.0.0", false, true)
        .await
        .expect("promote wasm v2 with Gate 1 opt-in");

    for _ in 0..DEFAULT_OBSERVING_FAILURE_THRESHOLD {
        host.record_runtime_call_outcome("echo-op", "2.0.0", false, 10).await;
    }
    let after = host.registry.get_entry("echo-op").unwrap().unwrap();
    assert_eq!(after.active_version.as_deref(), Some("1.0.0"));
    assert_eq!(after.status, PluginLifecycleStatus::RolledBack);
}

#[tokio::test]
async fn rsi_auto_evolve_defaults_off_and_rehearsal_complete_ignores_self_grading() {
    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        let p = std::path::PathBuf::from(ha_types::test_tmp_root());
        ha_store::ensure_dir_exists(&p).expect("create test temp dir under /Volumes/extension/tmp/humanagent");
        p
    } else {
        std::env::temp_dir()
    };
    let tmp = tempfile::Builder::new()
        .prefix("ha-rsi-verify-")
        .tempdir_in(temp_root)
        .expect("tempdir");
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(tmp.path().to_path_buf()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = crate::KernelRuntime::new(cfg, true);

    // 1. Autonomous daily self-evolution defaults strictly OFF and blocks retrospective spawn.
    assert!(!rt.is_rsi_auto_evolve_enabled());
    let two_am_cst = chrono::DateTime::parse_from_rfc3339("2026-12-26T18:10:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    assert_eq!(
        rt.maybe_trigger_daily_tech_master_retrospective(two_am_cst).unwrap(),
        None
    );

    // Toggle ON -> persists to runtime-settings.json.
    assert!(rt.set_rsi_auto_evolve_enabled(true).unwrap());
    assert!(rt.is_rsi_auto_evolve_enabled());

    // 2. Kernel-verified rehearsal fails closed when WAL task is missing/not Succeeded.
    let manifest = PluginManifest {
        plugin_id: "verify-bundle".to_string(),
        version: "1.0.0".to_string(),
        kind: PluginKind::Skill,
        risk_tier: PluginRiskTier::Low,
        transport: PluginTransport::DeclarativeBundle,
        entrypoint: "SKILL.md".to_string(),
        args: Vec::new(),
        capabilities: Vec::new(),
        rehearsal_smoke_directive: None,
        external_channel_rehearsal_mode: None,
        drain_timeout_ms: 5_000,
        health_timeout_ms: 5_000,
        protocol_version: PLUGIN_PROTOCOL_VERSION,
    };
    rt.plugin_host
        .registry
        .stage_plugin_bundle(&manifest, Some(&[("SKILL.md", b"# test")]))
        .unwrap();
    let session = rt
        .begin_plugin_rehearsal_with_task("verify-bundle", "1.0.0", Some("smoke check"), true)
        .await
        .expect("begin rehearsal with spawned task");
    let tid = session.rehearsal_task_id.expect("kernel task spawned");

    // Calling complete with a mismatched forged task ID must fail.
    let mismatch = rt
        .complete_plugin_rehearsal_verified("verify-bundle", "1.0.0", Some("forged-id"), "fake")
        .await;
    assert!(mismatch.is_err());

    // Calling complete before the kernel-spawned task reaches Succeeded must record a FAILED receipt.
    let outcome = rt
        .complete_plugin_rehearsal_verified("verify-bundle", "1.0.0", Some(&tid), "premature")
        .await
        .expect("complete returns failed outcome");
    assert!(!outcome.passed);
    assert!(!outcome.receipt.e2e_task_passed);
    assert!(outcome.receipt.error_count >= 1);
}

#[test]
fn cordis_bus_enforces_scopes_upgrades_and_lifo_effect_disposal() {
    use super::cordis::{CordisScope, FiberSpec, ServiceSpec};
    use ha_operators::fsm::{
        CordisFiberStatus, CordisUpgradeStrategy, DEFAULT_PLUGIN_HEALTHY_RETENTION,
    };
    use std::sync::Mutex;

    let tmp = TempTestDir::new("ph-cordis");
    let host = PluginHost::new(tmp.path());

    let reh_scope = host.cordis.fork_scope(CordisScope::Rehearsal {
        plugin_id: "backend-agy".to_string(),
        version: "2.0.0".to_string(),
    });
    let canary_scope = host.cordis.fork_scope(CordisScope::Canary {
        project_id: "proj-canary".to_string(),
    });

    // Mount global provider v1 and a dependent consumer fiber.
    host.cordis
        .mount_fiber(FiberSpec {
            fiber_id: "prov-v1".to_string(),
            plugin_id: "backend-agy".to_string(),
            version: "1.0.0".to_string(),
            scope: CordisScope::Global,
            provides: vec![ServiceSpec {
                name: "llm.backend".to_string(),
                contract_version: "1".to_string(),
            }],
            injects: Vec::new(),
        })
        .expect("mount prov-v1");
    host.cordis
        .mount_fiber(FiberSpec {
            fiber_id: "consumer-1".to_string(),
            plugin_id: "tool-router".to_string(),
            version: "1.0.0".to_string(),
            scope: CordisScope::Global,
            provides: Vec::new(),
            injects: vec![ServiceSpec {
                name: "llm.backend".to_string(),
                contract_version: "1".to_string(),
            }],
        })
        .expect("mount consumer-1");

    // Register effects in order: first, second, third -> LIFO disposal must run third, second, first.
    let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    for label in ["first", "second", "third"] {
        let log = Arc::clone(&order);
        host.cordis
            .register_effect(
                "prov-v1",
                label,
                Box::new(move || log.lock().unwrap().push(label)),
            )
            .expect("register effect");
    }

    // Rehearsal scope provider with same service name is isolated from Global.
    host.cordis
        .mount_fiber(FiberSpec {
            fiber_id: "reh-prov".to_string(),
            plugin_id: "backend-agy".to_string(),
            version: "2.0.0".to_string(),
            scope: reh_scope.clone(),
            provides: vec![ServiceSpec {
                name: "llm.backend".to_string(),
                contract_version: "2".to_string(),
            }],
            injects: Vec::new(),
        })
        .expect("mount isolated rehearsal provider");

    // Upgrade 1: same contract version -> ShadowDrainInPlace (old enters Draining, consumer untouched).
    let same_upgrade = host
        .cordis
        .upgrade_provider(FiberSpec {
            fiber_id: "prov-v1-patch".to_string(),
            plugin_id: "backend-agy".to_string(),
            version: "1.0.1".to_string(),
            scope: CordisScope::Global,
            provides: vec![ServiceSpec {
                name: "llm.backend".to_string(),
                contract_version: "1".to_string(),
            }],
            injects: Vec::new(),
        })
        .expect("shadow drain upgrade");
    assert_eq!(same_upgrade.strategy, CordisUpgradeStrategy::ShadowDrainInPlace);
    assert_eq!(same_upgrade.draining_fibers, vec!["prov-v1".to_string()]);
    assert!(same_upgrade.suspended_and_rebound_dependents.is_empty());

    // Dispose draining old provider -> effects unwind in strict LIFO order.
    let disposed = host.cordis.dispose_fiber("prov-v1").expect("dispose prov-v1");
    assert_eq!(disposed, vec!["third", "second", "first"]);
    assert_eq!(*order.lock().unwrap(), vec!["third", "second", "first"]);

    // Upgrade 2: breaking contract version with dependent -> CascadeSuspendDependents.
    let break_upgrade = host
        .cordis
        .upgrade_provider(FiberSpec {
            fiber_id: "prov-v2".to_string(),
            plugin_id: "backend-agy".to_string(),
            version: "2.0.0".to_string(),
            scope: CordisScope::Global,
            provides: vec![ServiceSpec {
                name: "llm.backend".to_string(),
                contract_version: "2".to_string(),
            }],
            injects: Vec::new(),
        })
        .expect("cascade upgrade");
    assert_eq!(
        break_upgrade.strategy,
        CordisUpgradeStrategy::CascadeSuspendDependents
    );
    assert_eq!(break_upgrade.draining_fibers, vec!["prov-v1-patch".to_string()]);
    assert_eq!(
        break_upgrade.suspended_and_rebound_dependents,
        vec!["consumer-1".to_string()]
    );

    let snap = host.cordis_snapshot();
    assert_eq!(snap.lkg_retention, DEFAULT_PLUGIN_HEALTHY_RETENTION);
    assert!(snap.scopes.contains(&CordisScope::Global));
    assert!(snap.scopes.contains(&reh_scope));
    assert!(snap.scopes.contains(&canary_scope));
    let consumer = snap
        .fibers
        .iter()
        .find(|f| f.fiber_id == "consumer-1")
        .expect("consumer-1 present");
    assert_eq!(consumer.status, CordisFiberStatus::Active);
    assert_eq!(consumer.injects[0].contract_version, "2");

    let wire = serde_json::to_value(&snap).expect("serialize snapshot");
    assert!(wire.get("fibers").is_some());
    assert!(wire.get("services").is_some());
    assert!(wire.get("scopes").is_some());
    assert_eq!(wire["lkgRetention"], DEFAULT_PLUGIN_HEALTHY_RETENTION);
}

#[test]
fn registry_rejects_immutable_overwrite_and_prunes_old_versions_keeping_active_lkg() {
    let tmp = TempTestDir::new("ph-immutable");
    let host = PluginHost::new(tmp.path());
    let dummy_script = Path::new("/usr/bin/env");

    let v1 = manifest_for(
        "ret-tool",
        "1.0.0",
        PluginKind::Tool,
        PluginTransport::SidecarStdio,
        dummy_script,
    );
    host.registry.bootstrap_lkg_version(&v1).expect("bootstrap v1");

    // Attempting to overwrite an existing immutable version directory must fail closed.
    let overwrite_err = host.registry.stage_plugin_bundle(&v1, None).unwrap_err();
    assert!(
        overwrite_err.contains("immutable"),
        "expected immutable overwrite error, got: {overwrite_err}"
    );

    for ver in ["2.0.0", "3.0.0", "4.0.0", "5.0.0"] {
        let m = manifest_for(
            "ret-tool",
            ver,
            PluginKind::Tool,
            PluginTransport::SidecarStdio,
            dummy_script,
        );
        host.registry.stage_plugin_bundle(&m, None).expect("stage version");
    }

    // Active=1.0.0, LKG=1.0.0, newest 3=[3.0.0, 4.0.0, 5.0.0] -> only 2.0.0 is pruned.
    let pruned = host.registry.prune_old_versions("ret-tool", 3).expect("prune old");
    assert_eq!(pruned, vec!["2.0.0".to_string()]);
    assert!(host.registry.version_dir("ret-tool", "1.0.0").is_dir());
    assert!(!host.registry.version_dir("ret-tool", "2.0.0").exists());
    assert!(host.registry.version_dir("ret-tool", "3.0.0").is_dir());
    assert!(host.registry.version_dir("ret-tool", "4.0.0").is_dir());
    assert!(host.registry.version_dir("ret-tool", "5.0.0").is_dir());

    // Promote 5.0.0 to Observing then confirm LKG via observation window -> prunes 1.0.0 automatically.
    host.registry.begin_rehearsal("ret-tool", "5.0.0").expect("begin");
    host.registry
        .record_rehearsal_receipt(&valid_receipt("ret-tool", "5.0.0"))
        .expect("receipt");
    host.registry
        .evaluate_and_promote_plugin("ret-tool", "5.0.0", true)
        .expect("promote 5.0.0");
    host.registry.complete_plugin_drain("ret-tool").expect("complete drain");
    let (_, verdict) = host
        .registry
        .record_observation_outcome("ret-tool", true, u64::MAX / 2, 1_000, 3)
        .expect("confirm lkg");
    assert_eq!(verdict, PluginObservationVerdict::PromoteToLkg);
    // Keep newest 3: 3.0.0, 4.0.0, 5.0.0; old 1.0.0 is no longer pinned and is pruned.
    assert!(!host.registry.version_dir("ret-tool", "1.0.0").exists());
    assert!(host.registry.version_dir("ret-tool", "3.0.0").is_dir());
    assert!(host.registry.version_dir("ret-tool", "4.0.0").is_dir());
    assert!(host.registry.version_dir("ret-tool", "5.0.0").is_dir());
}

#[tokio::test]
async fn sidecar_discovery_skips_declarative_bundle_without_error_while_strict_load_rejects() {
    use crate::plugin_host::SidecarPluginDiscovery;
    let tmp = tempfile::tempdir().expect("tempdir");
    let host = PluginHost::new(tmp.path());

    let decl_manifest = PluginManifest {
        plugin_id: "override.skill.web-search".to_string(),
        version: "v0004".to_string(),
        kind: PluginKind::Skill,
        risk_tier: PluginRiskTier::Low,
        transport: PluginTransport::DeclarativeBundle,
        entrypoint: "SKILL.md".to_string(),
        args: Vec::new(),
        capabilities: Vec::new(),
        rehearsal_smoke_directive: None,
        external_channel_rehearsal_mode: None,
        drain_timeout_ms: 5_000,
        health_timeout_ms: 5_000,
        protocol_version: PLUGIN_PROTOCOL_VERSION,
    };
    host.registry
        .stage_plugin_bundle(&decl_manifest, Some(&[("SKILL.md", b"# web search")]))
        .expect("stage declarative bundle");

    let sidecar_manifest = PluginManifest {
        plugin_id: "ha-plugin-demo-sidecar".to_string(),
        version: "1.0.0".to_string(),
        kind: PluginKind::Tool,
        risk_tier: PluginRiskTier::Medium,
        transport: PluginTransport::SidecarStdio,
        entrypoint: "/bin/echo".to_string(),
        args: Vec::new(),
        capabilities: vec!["demo.ping".to_string()],
        rehearsal_smoke_directive: None,
        external_channel_rehearsal_mode: None,
        drain_timeout_ms: 5_000,
        health_timeout_ms: 5_000,
        protocol_version: PLUGIN_PROTOCOL_VERSION,
    };
    host.registry
        .stage_plugin_bundle(&sidecar_manifest, None)
        .expect("stage sidecar bundle");

    let decl_manifest_path = host
        .registry
        .version_dir("override.skill.web-search", "v0004")
        .join("plugin.manifest.json");
    let strict_err = SidecarPluginDiscovery::load_manifest_at(&decl_manifest_path)
        .expect_err("strict load_manifest_at must still reject non-sidecar transport");
    assert!(strict_err.contains("non-sidecar transport"), "{strict_err}");

    let discovered =
        SidecarPluginDiscovery::discover_installed(&host).expect("discover skips declarative");
    assert_eq!(discovered.len(), 1);
    assert_eq!(discovered[0].manifest.plugin_id, "ha-plugin-demo-sidecar");

    let report = SidecarPluginDiscovery::discover_and_start_active(&host)
        .await
        .expect("discover_and_start_active succeeds");
    assert_eq!(report.discovered, 1);
    assert!(report.errors.is_empty(), "unexpected errors: {:?}", report.errors);
}

#[test]
fn runtime_settings_preserves_rsi_and_bedrock_tunables_and_hot_reloads_plugin_host() {
    let tmp = TempTestDir::new("rt-settings-doc");
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(tmp.path().to_path_buf()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = crate::KernelRuntime::new(cfg, true);

    assert!(!rt.is_rsi_auto_evolve_enabled());
    assert!(rt.set_rsi_auto_evolve_enabled(true).unwrap());

    // Out-of-bounds payload must fail closed without mutating disk or live handle.
    let mut invalid = ha_types::BedrockTunables::default();
    invalid.plugin_host.healthy_version_retention = 0;
    assert!(rt.set_bedrock_tunables(invalid).is_err());
    assert_eq!(
        rt.bedrock_tunables().plugin_host.healthy_version_retention,
        ha_types::BedrockTunables::default().plugin_host.healthy_version_retention
    );

    // Valid hot-reload persists atomically and updates live handle + PluginHost + CordisBus.
    let mut custom = ha_types::BedrockTunables::default();
    custom.plugin_host.observation_window_ms = 12_345;
    custom.plugin_host.healthy_version_retention = 5;
    custom.plugin_host.default_rpc_timeout_ms = 45_000;
    custom.storage_and_boot.auto_archive_after_days = 14;
    let applied = rt.set_bedrock_tunables(custom.clone()).expect("apply valid tunables");
    assert_eq!(applied, custom);
    assert_eq!(rt.bedrock_tunables().plugin_host.observation_window_ms, 12_345);
    assert_eq!(rt.plugin_host.tunables().plugin_host.default_rpc_timeout_ms, 45_000);
    assert_eq!(rt.plugin_host.cordis_snapshot().lkg_retention, 5);

    // Saving unrelated runtime settings MUST preserve both rsiAutoEvolveEnabled and bedrockTunables.
    rt.set_sandbox_mode(ha_types::SandboxMode::Turbo);
    rt.set_busy_input_mode(ha_types::BusyInputMode::Queue);
    rt.set_memory_audit_trigger_mode(ha_types::MemoryAuditTriggerMode::PerTask);
    rt.set_stats_timezone("UTC").expect("set tz");
    assert!(rt.is_rsi_auto_evolve_enabled());
    assert_eq!(rt.bedrock_tunables(), custom);

    // Reload from disk picks up manual out-of-band edit and clamps extremes.
    let settings_path = tmp.path().join("runtime-settings.json");
    let mut raw: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
    raw["bedrockTunables"]["storageAndBoot"]["autoArchiveAfterDays"] = json!(21);
    raw["bedrockTunables"]["pluginHost"]["healthyVersionRetention"] = json!(999);
    fs::write(&settings_path, serde_json::to_string_pretty(&raw).unwrap()).unwrap();

    let reloaded = rt.reload_runtime_settings_from_disk().expect("reload from disk");
    assert_eq!(reloaded.storage_and_boot.auto_archive_after_days, 21);
    assert_eq!(reloaded.plugin_host.healthy_version_retention, 20);
    assert_eq!(rt.plugin_host.cordis_snapshot().lkg_retention, 20);
    assert!(rt.is_rsi_auto_evolve_enabled());

    // Passive bedrock health snapshot returns read-only state without mutating anything.
    let health = rt.bedrock_health_snapshot();
    assert!(health.healthy);
    assert_eq!(health.observing_plugins_count, 0);
    assert_eq!(health.kv_cache_prefix_hit_rate_pct, 0.0);
}

#[tokio::test]
async fn sweep_observing_plugins_promotes_elapsed_idle_and_prunes_and_wires_global_cordis_fibers() {
    use super::cordis::CordisScope;
    use ha_operators::fsm::CordisFiberStatus;

    let tmp = TempTestDir::new("ph-sweep-cordis");
    let host = PluginHost::new(tmp.path());

    // Configure short observation window & retention = 2 via live tunables.
    let mut tun = ha_types::BedrockTunables::default();
    tun.plugin_host.observation_window_ms = 10_000;
    tun.plugin_host.healthy_version_retention = 2;
    host.set_tunables(&tun);

    let v1_script = write_mock_stdio_sidecar(tmp.path(), "cordis-tool", "1.0.0");
    let v2_script = write_mock_stdio_sidecar(tmp.path(), "cordis-tool", "2.0.0");
    let v3_script = write_mock_stdio_sidecar(tmp.path(), "cordis-tool", "3.0.0");
    let v1 = manifest_for("cordis-tool", "1.0.0", PluginKind::Tool, PluginTransport::SidecarStdio, &v1_script);
    let v2 = manifest_for("cordis-tool", "2.0.0", PluginKind::Tool, PluginTransport::SidecarStdio, &v2_script);
    let v3 = manifest_for("cordis-tool", "3.0.0", PluginKind::Tool, PluginTransport::SidecarStdio, &v3_script);

    host.registry.bootstrap_lkg_version(&v1).expect("bootstrap v1");
    host.registry.stage_plugin_bundle(&v2, None).expect("stage v2");
    host.registry.stage_plugin_bundle(&v3, None).expect("stage v3");

    // Mount v1 active via discovery.
    let report = crate::plugin_host::SidecarPluginDiscovery::discover_and_start_active(&host)
        .await
        .expect("discover v1");
    assert_eq!(report.spawned, vec![("cordis-tool".to_string(), "1.0.0".to_string())]);
    assert!(host.cordis_snapshot().fibers.iter().any(|f| {
        f.scope == CordisScope::Global
            && f.plugin_id == "cordis-tool"
            && f.version == "1.0.0"
            && f.status == CordisFiberStatus::Active
    }));

    // Rehearse & promote v3 -> Observing; production Global fiber switches to v3 and v1 fiber is disposed.
    host.begin_rehearsal("cordis-tool", "3.0.0", None).await.expect("begin v3");
    host.complete_rehearsal(CompleteRehearsalInput { plugin_id: "cordis-tool", version: "3.0.0", e2e_task_id: "t-v3", e2e_task_passed: true, error_count: 0, latency_p95_ms: 5, summary: "ok" })
        .await
        .expect("complete v3");
    host.promote_plugin("cordis-tool", "3.0.0", true)
        .await
        .expect("promote v3");

    let snap = host.cordis_snapshot();
    assert!(snap.fibers.iter().any(|f| {
        f.scope == CordisScope::Global
            && f.plugin_id == "cordis-tool"
            && f.version == "3.0.0"
            && f.status == CordisFiberStatus::Active
    }));
    assert!(snap.fibers.iter().any(|f| {
        f.scope == CordisScope::Global
            && f.plugin_id == "cordis-tool"
            && f.version == "1.0.0"
            && f.status == CordisFiberStatus::Disposed
    }));

    // Before observation window elapses, sweep does NOT promote.
    assert!(host.sweep_observing_plugins().expect("sweep early").is_empty());

    // Backdate observation_started_ms in state.json to simulate elapsed window with 0 failures.
    let state_path = host.registry.state_path();
    let mut state: ha_types::PluginRegistryState =
        serde_json::from_str(&fs::read_to_string(&state_path).unwrap()).unwrap();
    state.plugins.get_mut("cordis-tool").unwrap().observation_started_ms = Some(1);
    fs::write(&state_path, serde_json::to_string_pretty(&state).unwrap()).unwrap();

    // Sweep promotes Observing -> Lkg and prunes v1 (keeping newest 2: v2, v3).
    let promoted = host.sweep_observing_plugins().expect("sweep elapsed");
    assert_eq!(promoted, vec!["cordis-tool".to_string()]);

    let entry = host.registry.get_entry("cordis-tool").unwrap().unwrap();
    assert_eq!(entry.status, PluginLifecycleStatus::Lkg);
    assert_eq!(entry.lkg_version.as_deref(), Some("3.0.0"));
    assert!(!host.registry.version_dir("cordis-tool", "1.0.0").exists());
    assert!(host.registry.version_dir("cordis-tool", "2.0.0").is_dir());
    assert!(host.registry.version_dir("cordis-tool", "3.0.0").is_dir());

    host.sidecar
        .drain_and_stop("cordis-tool", "3.0.0", Duration::from_secs(2))
        .await
        .expect("stop v3");
}
