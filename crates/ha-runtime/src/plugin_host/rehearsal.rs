// @evolution:slow-bedrock
//! Rehearsal Sub-Agent Project Orchestrator for dynamic plugins.
//!
//! Owns isolated rehearsal lifecycle orchestration on top of `PluginRegistry`, `SidecarHost`,
//! and `routing`:
//! - `begin_rehearsal`: validates manifest, transitions `Staged -> Rehearsing` (per FSM), creates
//!   isolated ephemeral workspace/session directories, spawns candidate Sidecar with
//!   `HA_PLUGIN_REHEARSAL_MODE`, runs `plugin.health`, and binds `rehearsal:<plugin_id>:<version>`.
//! - `complete_rehearsal`: executes deterministic checks (live Sidecar health, `crash_count == 0`,
//!   `error_count == 0`, `e2e_task_passed == true`, exact rehearsal project ID), persists a
//!   version-bound `RehearsalReceipt`, transitions lifecycle via FSM, and unbinds the rehearsal
//!   route cleanly.

use super::cordis::{CordisScope, FiberSpec, ServiceSpec};
use super::registry::{PluginRegistry, PromotePluginOutcome};
use super::routing::{bind_rehearsal_project, unbind_rehearsal_project};
use super::sidecar::SidecarSlotKey;
use super::PluginHost;
use chrono::Utc;
use ha_operators::fsm::{is_sidecar_transport, validate_plugin_manifest};
use ha_types::{
    PluginEntryState, PluginManifest, PluginTransport, RehearsalReceipt, SidecarHealthReply,
};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Internal runtime metrics captured between `begin_rehearsal` and `complete_rehearsal`.
#[derive(Debug, Clone)]
pub struct RehearsalRunMetrics {
    pub crash_count: u32,
    pub call_count: u32,
    pub error_count: u32,
    pub latency_samples_ms: Vec<u64>,
    pub health_latency_ms: u64,
    pub rehearsal_task_id: Option<String>,
    pub workspace_dir: PathBuf,
}

/// Computes the p95 latency in milliseconds from recorded call samples (falling back when empty).
pub fn compute_p95_ms(samples: &[u64], fallback: u64) -> u64 {
    if samples.is_empty() {
        return fallback;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let idx = ((sorted.len() * 95).div_ceil(100)).saturating_sub(1);
    sorted[idx.min(sorted.len() - 1)]
}

/// Snapshot returned when a plugin rehearsal session begins successfully.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RehearsalSession {
    pub plugin_id: String,
    pub version: String,
    pub rehearsal_project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rehearsal_task_id: Option<String>,
    pub workspace_dir: String,
    pub sessions_dir: String,
    pub rehearsal_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smoke_directive: Option<String>,
    pub sidecar_spawned: bool,
    pub health_latency_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health_reply: Option<SidecarHealthReply>,
    pub entry: PluginEntryState,
}

/// Deterministic outcome returned when completing a plugin rehearsal session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RehearsalOutcome {
    pub receipt: RehearsalReceipt,
    pub entry: PluginEntryState,
    pub passed: bool,
    pub sidecar_healthy: bool,
    pub crash_count: u32,
    pub route_unbound: bool,
}

pub fn rehearsal_project_id(plugin_id: &str, version: &str) -> String {
    format!("rehearsal:{plugin_id}:{version}")
}

pub fn rehearsal_workspace_dir(data_root: &Path, plugin_id: &str, version: &str) -> PathBuf {
    data_root
        .join("plugins")
        .join("rehearsals")
        .join("workspaces")
        .join(format!("{plugin_id}-{version}"))
}

pub fn rehearsal_sessions_dir(data_root: &Path, plugin_id: &str, version: &str) -> PathBuf {
    data_root
        .join("plugins")
        .join("rehearsals")
        .join(plugin_id)
        .join(version)
        .join("sessions")
}

fn now_ms() -> u64 {
    Utc::now().timestamp_millis().max(0) as u64
}

fn build_rehearsal_manifest(manifest: &PluginManifest, version_dir: &Path) -> PluginManifest {
    let mut rehearsal_manifest = manifest.clone();
    if rehearsal_manifest
        .external_channel_rehearsal_mode
        .as_deref()
        .is_none_or(|s| s.trim().is_empty())
    {
        rehearsal_manifest.external_channel_rehearsal_mode = Some("dry_run_sink".to_string());
    }
    let entry_path = Path::new(&rehearsal_manifest.entrypoint);
    if !entry_path.is_absolute() {
        let candidate = version_dir.join(entry_path);
        if candidate.exists() {
            rehearsal_manifest.entrypoint = candidate.display().to_string();
        }
    }
    rehearsal_manifest.args = rehearsal_manifest
        .args
        .into_iter()
        .map(|arg| {
            if arg.starts_with('-') {
                return arg;
            }
            let p = Path::new(&arg);
            if p.is_absolute() {
                return arg;
            }
            let candidate = version_dir.join(p);
            if candidate.is_file() {
                candidate.display().to_string()
            } else {
                arg
            }
        })
        .collect();
    rehearsal_manifest
}

fn cleanup_dir_best_effort(dir: &Path) {
    if let Err(err) = ha_store::remove_dir_all_if_exists(dir) {
        eprintln!(
            "[plugin-host][rehearsal] failed to remove dir {}: {err}",
            dir.display()
        );
    }
}

/// Begins an isolated rehearsal session for `(plugin_id, version)`.
pub async fn begin_rehearsal(
    host: &PluginHost,
    plugin_id: &str,
    version: &str,
    smoke_directive_override: Option<&str>,
) -> Result<RehearsalSession, String> {
    let manifest = host.registry.load_manifest(plugin_id, version)?;
    validate_plugin_manifest(&manifest)?;

    let project_id = rehearsal_project_id(plugin_id, version);
    let version_dir = host.registry.version_dir(plugin_id, version);
    let workspace_dir = rehearsal_workspace_dir(host.data_root(), plugin_id, version);
    let sessions_dir = rehearsal_sessions_dir(host.data_root(), plugin_id, version);

    let entry = host.registry.begin_rehearsal(plugin_id, version)?;

    if let Err(err) = ha_store::ensure_dir_exists(&workspace_dir)
        .and_then(|()| ha_store::ensure_dir_exists(&sessions_dir))
    {
        let failed_receipt = RehearsalReceipt {
            receipt_id: format!("rcpt-{plugin_id}-{version}-{}", now_ms()),
            plugin_id: plugin_id.to_string(),
            version: version.to_string(),
            rehearsal_project_id: project_id.clone(),
            rehearsal_task_id: "rehearsal-setup".to_string(),
            deterministic_checks_passed: false,
            e2e_task_passed: false,
            crash_count: 1,
            error_count: 1,
            latency_p95_ms: 0,
            verified_at_ms: now_ms(),
            summary: format!("failed to create rehearsal workspace: {err}"),
        };
        if let Err(rec_err) = host.registry.record_rehearsal_receipt(&failed_receipt) {
            eprintln!("[plugin-host][rehearsal] failed to record setup failure receipt: {rec_err}");
        }
        return Err(format!(
            "failed to create isolated rehearsal workspace for {plugin_id}@{version}: {err}"
        ));
    }

    let rehearsal_manifest = build_rehearsal_manifest(&manifest, &version_dir);
    let rehearsal_mode = rehearsal_manifest
        .external_channel_rehearsal_mode
        .clone()
        .unwrap_or_else(|| "dry_run_sink".to_string());
    let smoke_directive = smoke_directive_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| manifest.rehearsal_smoke_directive.clone());

    let (sidecar_spawned, health_latency_ms, health_reply) =
        if is_sidecar_transport(manifest.transport) {
            let started = Instant::now();
            match host
                .sidecar
                .spawn_sidecar(&rehearsal_manifest, &workspace_dir, None)
                .await
            {
                Ok(reply) => {
                    let elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
                    (true, elapsed_ms, Some(reply))
                }
                Err(err) => {
                    let elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
                    let failed_receipt = RehearsalReceipt {
                        receipt_id: format!("rcpt-{plugin_id}-{version}-{}", now_ms()),
                        plugin_id: plugin_id.to_string(),
                        version: version.to_string(),
                        rehearsal_project_id: project_id.clone(),
                        rehearsal_task_id: "rehearsal-health-handshake".to_string(),
                        deterministic_checks_passed: false,
                        e2e_task_passed: false,
                        crash_count: 1,
                        error_count: 1,
                        latency_p95_ms: elapsed_ms,
                        verified_at_ms: now_ms(),
                        summary: format!("candidate sidecar spawn/health failed: {err}"),
                    };
                    if let Err(rec_err) = host.registry.record_rehearsal_receipt(&failed_receipt) {
                        eprintln!("[plugin-host][rehearsal] failed to record spawn failure receipt: {rec_err}");
                    }
                    cleanup_dir_best_effort(&workspace_dir);
                    return Err(format!(
                        "rehearsal sidecar launch failed for {plugin_id}@{version}: {err}"
                    ));
                }
            }
        } else if manifest.transport == PluginTransport::WasmSandbox {
            let started = Instant::now();
            let wasm_path = version_dir.join(&manifest.entrypoint);
            if let Err(err) = super::wasm_sandbox::validate_wasm_operator_module(&wasm_path) {
                let elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
                let failed_receipt = RehearsalReceipt {
                    receipt_id: format!("rcpt-{plugin_id}-{version}-{}", now_ms()),
                    plugin_id: plugin_id.to_string(),
                    version: version.to_string(),
                    rehearsal_project_id: project_id.clone(),
                    rehearsal_task_id: "rehearsal-wasm-validate".to_string(),
                    deterministic_checks_passed: false,
                    e2e_task_passed: false,
                    crash_count: 0,
                    error_count: 1,
                    latency_p95_ms: elapsed_ms,
                    verified_at_ms: now_ms(),
                    summary: format!("wasm operator validation failed: {err}"),
                };
                if let Err(rec_err) = host.registry.record_rehearsal_receipt(&failed_receipt) {
                    eprintln!("[plugin-host][rehearsal] failed to record wasm validation failure receipt: {rec_err}");
                }
                cleanup_dir_best_effort(&workspace_dir);
                return Err(format!(
                    "rehearsal wasm validation failed for {plugin_id}@{version}: {err}"
                ));
            }
            let elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
            (false, elapsed_ms, None)
        } else {
            (false, 0, None)
        };

    if let Err(err) = bind_rehearsal_project(&host.registry, &project_id, plugin_id, version) {
        if sidecar_spawned {
            let drain_timeout = Duration::from_millis(manifest.drain_timeout_ms.min(2_000));
            if let Err(drain_err) = host
                .sidecar
                .drain_and_stop(plugin_id, version, drain_timeout)
                .await
            {
                eprintln!("[plugin-host][rehearsal] cleanup drain_and_stop for {plugin_id}@{version} failed: {drain_err}");
            }
        }
        cleanup_dir_best_effort(&workspace_dir);
        return Err(err);
    }

    let key = SidecarSlotKey::new(plugin_id, version);
    let scope = host.cordis.fork_scope(CordisScope::Rehearsal {
        plugin_id: plugin_id.to_string(),
        version: version.to_string(),
    });
    if host
        .cordis
        .snapshot()
        .fibers
        .iter()
        .any(|f| f.fiber_id == project_id)
    {
        if let Err(err) = host.cordis.dispose_fiber(&project_id) {
            eprintln!("[plugin-host][rehearsal] stale rehearsal fiber dispose for {project_id}: {err}");
        }
    }
    let provides = vec![ServiceSpec {
        name: format!("plugin:{plugin_id}"),
        contract_version: manifest.protocol_version.to_string(),
    }];
    if let Err(err) = host.cordis.mount_fiber(FiberSpec {
        fiber_id: project_id.clone(),
        plugin_id: plugin_id.to_string(),
        version: version.to_string(),
        scope,
        provides,
        injects: Vec::new(),
    }) {
        eprintln!("[plugin-host][rehearsal] failed to mount rehearsal fiber {project_id}: {err}");
    }
    host.rehearsal_sessions
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            key,
            RehearsalRunMetrics {
                crash_count: 0,
                call_count: 0,
                error_count: 0,
                latency_samples_ms: Vec::new(),
                health_latency_ms,
                rehearsal_task_id: None,
                workspace_dir: workspace_dir.clone(),
            },
        );

    Ok(RehearsalSession {
        plugin_id: plugin_id.to_string(),
        version: version.to_string(),
        rehearsal_project_id: project_id,
        rehearsal_task_id: None,
        workspace_dir: workspace_dir.display().to_string(),
        sessions_dir: sessions_dir.display().to_string(),
        rehearsal_mode,
        smoke_directive,
        sidecar_spawned,
        health_latency_ms,
        health_reply,
        entry,
    })
}

/// Inputs for completing an isolated plugin rehearsal session.
#[derive(Debug, Clone, Copy)]
pub struct CompleteRehearsalInput<'a> {
    pub plugin_id: &'a str,
    pub version: &'a str,
    pub e2e_task_id: &'a str,
    pub e2e_task_passed: bool,
    pub error_count: u32,
    pub latency_p95_ms: u64,
    pub summary: &'a str,
}

/// Evaluates deterministic rehearsal gates, persists a version-bound `RehearsalReceipt`,
/// transitions the plugin lifecycle via `PLUGIN_LIFECYCLE_TRANSITIONS`, and unbinds the
/// isolated rehearsal route. On failure, stops the candidate sidecar and cleans its workspace;
/// on pass, keeps the candidate sidecar warm for immediate `promote`.
pub async fn complete_rehearsal(
    host: &PluginHost,
    input: CompleteRehearsalInput<'_>,
) -> Result<RehearsalOutcome, String> {
    let CompleteRehearsalInput {
        plugin_id,
        version,
        e2e_task_id,
        e2e_task_passed,
        error_count,
        latency_p95_ms,
        summary,
    } = input;
    let manifest = host.registry.load_manifest(plugin_id, version)?;
    let is_sidecar = is_sidecar_transport(manifest.transport);
    let project_id = rehearsal_project_id(plugin_id, version);
    let key = SidecarSlotKey::new(plugin_id, version);
    let metrics = host
        .rehearsal_sessions
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&key);

    let sidecar_healthy = if is_sidecar {
        host.sidecar.is_healthy(plugin_id, version)
    } else {
        true
    };
    let recorded_crashes = metrics.as_ref().map_or(0, |m| m.crash_count);
    let crash_count = recorded_crashes.saturating_add(u32::from(is_sidecar && !sidecar_healthy));
    let deterministic_checks_passed = sidecar_healthy && crash_count == 0 && error_count == 0;
    let verified_at_ms = now_ms();
    let effective_task_id = e2e_task_id.trim();

    let receipt = RehearsalReceipt {
        receipt_id: format!("rcpt-{plugin_id}-{version}-{verified_at_ms}"),
        plugin_id: plugin_id.to_string(),
        version: version.to_string(),
        rehearsal_project_id: project_id.clone(),
        rehearsal_task_id: effective_task_id.to_string(),
        deterministic_checks_passed,
        e2e_task_passed,
        crash_count,
        error_count,
        latency_p95_ms,
        verified_at_ms,
        summary: summary.to_string(),
    };

    let entry = host.registry.record_rehearsal_receipt(&receipt)?;
    let route_unbound = unbind_rehearsal_project(&host.registry, &project_id, plugin_id)?.is_some();
    if let Err(err) = host.cordis.dispose_fiber(&project_id) {
        eprintln!("[plugin-host][rehearsal] failed to dispose rehearsal fiber {project_id}: {err}");
    }
    let passed = ha_operators::fsm::is_rehearsal_receipt_valid(&receipt, plugin_id, version);

    if !passed {
        let is_active = entry.active_version.as_deref() == Some(version);
        if is_sidecar && !is_active {
            let drain_timeout = Duration::from_millis(manifest.drain_timeout_ms.max(100));
            if let Err(drain_err) = host
                .sidecar
                .drain_and_stop(plugin_id, version, drain_timeout)
                .await
            {
                eprintln!("[plugin-host][rehearsal] cleanup drain_and_stop for {plugin_id}@{version} failed: {drain_err}");
            }
        }
        let ws_dir = metrics
            .map(|m| m.workspace_dir)
            .unwrap_or_else(|| rehearsal_workspace_dir(host.data_root(), plugin_id, version));
        cleanup_dir_best_effort(&ws_dir);
    }

    Ok(RehearsalOutcome {
        receipt,
        entry,
        passed,
        sidecar_healthy,
        crash_count,
        route_unbound,
    })
}

/// Evaluates risk-tiered promotion (`PLUGIN_PROMOTION_AUTHORITY_TABLE`, defaulting
/// `gate1_auto_promote_opted_in = false`) and, on approval, drains the previous active Sidecar
/// slot and transitions the plugin to `Observing`.
pub async fn promote_plugin_with_drain(
    host: &PluginHost,
    plugin_id: &str,
    version: &str,
    human_confirmed: bool,
) -> Result<PromotePluginOutcome, String> {
    promote_plugin_with_drain_and_gate1(host, plugin_id, version, human_confirmed, false).await
}

/// Evaluates risk-tiered promotion honoring Gate 1 `autoPromoteLowRisk` opt-in for `Low` risk
/// plugins and drains the previous active Sidecar slot on approval.
pub async fn promote_plugin_with_drain_and_gate1(
    host: &PluginHost,
    plugin_id: &str,
    version: &str,
    human_confirmed: bool,
    gate1_auto_promote_opted_in: bool,
) -> Result<PromotePluginOutcome, String> {
    let outcome = host.registry.evaluate_and_promote_plugin_with_gate1(
        plugin_id,
        version,
        human_confirmed,
        gate1_auto_promote_opted_in,
    )?;
    let PromotePluginOutcome::PromotedToDraining {
        previous_active, ..
    } = outcome
    else {
        return Ok(outcome);
    };

    let p_tun = host.tunables().plugin_host;
    let manifest_opt = host.registry.load_manifest(plugin_id, version).ok();
    let drain_timeout_ms = manifest_opt
        .as_ref()
        .map_or(p_tun.default_drain_timeout_ms, |m| m.drain_timeout_ms);
    let contract_ver = manifest_opt
        .as_ref()
        .map(|m| m.protocol_version.to_string())
        .unwrap_or_else(|| ha_types::PLUGIN_PROTOCOL_VERSION.to_string());
    let draining_fibers = match host.mount_or_upgrade_global_fiber(plugin_id, version, &contract_ver) {
        Ok(ids) => ids,
        Err(err) => {
            eprintln!(
                "[plugin-host][rehearsal] global fiber upgrade warning for {plugin_id}@{version}: {err}"
            );
            Vec::new()
        }
    };
    if let Some(ref prev_ver) = previous_active {
        if prev_ver != version {
            host.sidecar
                .drain_and_stop(plugin_id, prev_ver, Duration::from_millis(drain_timeout_ms.max(100)))
                .await?;
            let prev_ws = rehearsal_workspace_dir(host.data_root(), plugin_id, prev_ver);
            cleanup_dir_best_effort(&prev_ws);
        }
    }
    for old_fid in draining_fibers {
        if let Err(err) = host.cordis.dispose_fiber(&old_fid) {
            eprintln!("[plugin-host][rehearsal] dispose draining global fiber {old_fid}: {err}");
        }
    }
    let observing_entry = host.registry.complete_plugin_drain(plugin_id)?;
    Ok(PromotePluginOutcome::PromotedToDraining {
        entry: observing_entry,
        previous_active,
    })
}

/// Rolls back `plugin_id` to its recorded `lkg_version`, respawns the LKG sidecar if needed,
/// and drains the failed version.
pub async fn rollback_plugin_with_drain(
    host: &PluginHost,
    plugin_id: &str,
    reason: &str,
) -> Result<PluginEntryState, String> {
    let before = host
        .registry
        .get_entry(plugin_id)?
        .ok_or_else(|| format!("plugin '{plugin_id}' is not registered"))?;
    let failed_active = before.active_version.clone();
    let rolled_back = host.registry.rollback_plugin(plugin_id, reason)?;

    if let Some(ref lkg_ver) = rolled_back.lkg_version {
        if let Ok(manifest) = host.registry.load_manifest(plugin_id, lkg_ver) {
            if is_sidecar_transport(manifest.transport) && !host.sidecar.is_healthy(plugin_id, lkg_ver)
            {
                let version_dir = host.registry.version_dir(plugin_id, lkg_ver);
                host.sidecar
                    .spawn_sidecar(&manifest, &version_dir, None)
                    .await?;
            }
            if let Err(err) = host.mount_or_upgrade_global_fiber(
                plugin_id,
                lkg_ver,
                &manifest.protocol_version.to_string(),
            ) {
                eprintln!(
                    "[plugin-host][rehearsal] rollback global fiber restore warning for {plugin_id}@{lkg_ver}: {err}"
                );
            }
        }
    }
    host.dispose_global_fibers_for_plugin(plugin_id, rolled_back.lkg_version.as_deref());

    let default_drain_ms = host.tunables().plugin_host.default_drain_timeout_ms;
    if let Some(ref failed_ver) = failed_active {
        if rolled_back.lkg_version.as_deref() != Some(failed_ver.as_str()) {
            let drain_timeout_ms = host
                .registry
                .load_manifest(plugin_id, failed_ver)
                .map_or(default_drain_ms, |m| m.drain_timeout_ms);
            if let Err(drain_err) = host
                .sidecar
                .drain_and_stop(
                    plugin_id,
                    failed_ver,
                    Duration::from_millis(drain_timeout_ms.max(100)),
                )
                .await
            {
                eprintln!("[plugin-host][rehearsal] rollback drain_and_stop for {plugin_id}@{failed_ver} failed: {drain_err}");
            }
        }
    }

    Ok(rolled_back)
}

/// Lists persisted `RehearsalReceipt` JSON files under `<plugins>/rehearsals/`, newest first.
pub fn list_rehearsal_receipts(
    registry: &PluginRegistry,
    plugin_id_filter: Option<&str>,
    limit: usize,
) -> Result<Vec<RehearsalReceipt>, String> {
    let dir = registry.root().join("rehearsals");
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let filter = plugin_id_filter.map(str::trim).filter(|s| !s.is_empty());
    let mut receipts = Vec::new();
    let read_dir = fs::read_dir(&dir)
        .map_err(|e| format!("failed to read rehearsals dir {}: {e}", dir.display()))?;
    for item in read_dir {
        let entry = item.map_err(|e| format!("failed to read rehearsal dir entry: {e}"))?;
        let path = entry.path();
        if !path.is_file() || path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let raw = fs::read_to_string(&path)
            .map_err(|e| format!("failed to read receipt {}: {e}", path.display()))?;
        let receipt: RehearsalReceipt = serde_json::from_str(&raw)
            .map_err(|e| format!("failed to parse receipt {}: {e}", path.display()))?;
        if let Some(pid) = filter {
            if receipt.plugin_id != pid {
                continue;
            }
        }
        receipts.push(receipt);
    }
    receipts.sort_by(|a, b| {
        b.verified_at_ms
            .cmp(&a.verified_at_ms)
            .then_with(|| b.receipt_id.cmp(&a.receipt_id))
    });
    receipts.truncate(limit.max(1));
    Ok(receipts)
}
