//! Unified RSI Dynamic Plugin Host (`~/.humanagent/plugins/`).
//!
//! Composes five single-owner components:
//! - [`registry::PluginRegistry`]: sole persisted owner for `state.json`, versioned manifests,
//!   and rehearsal receipts.
//! - [`sidecar::SidecarHost`]: out-of-process dual-version Sidecar supervisor (`SidecarUds` and
//!   `SidecarStdio`) with health handshake, in-flight accounting, graceful drain, and RAII cleanup.
//! - [`routing`]: project-scoped routing via `PLUGIN_ROUTING_DECISION_TABLE`.
//! - [`rehearsal`]: isolated rehearsal sub-agent project orchestration, deterministic receipt
//!   gating, risk-tiered promotion drain, and rollback.
//! - [`compat_import`]: idempotent read-only import from legacy `overrides/state.json`.

pub mod compat_import;
pub mod cordis;
pub mod discovery;
pub mod registry;
pub mod rehearsal;
pub mod routing;
pub mod sidecar;
pub mod wasm_sandbox;
#[cfg(test)]
mod tests;

pub use compat_import::{
    import_legacy_hot_overrides, sync_legacy_overrides_into_plugins, CompatImportReport,
};
pub use cordis::{
    CordisBus, CordisFiberSnapshot, CordisGraphSnapshot, CordisMountOutcome, CordisScope,
    CordisServiceBinding, CordisUpgradeOutcome, FiberSpec, ServiceSpec,
};
pub use discovery::{DiscoveredSidecarPlugin, SidecarDiscoveryReport, SidecarPluginDiscovery};
pub use registry::{PluginRegistry, PromotePluginOutcome};
pub use rehearsal::{
    begin_rehearsal, complete_rehearsal, list_rehearsal_receipts, promote_plugin_with_drain,
    rehearsal_project_id, rehearsal_sessions_dir, rehearsal_workspace_dir,
    rollback_plugin_with_drain, RehearsalOutcome, RehearsalSession,
};
pub use routing::ResolvedPluginSlot;
pub use sidecar::{SidecarHost, SidecarSlotKey};
pub use wasm_sandbox::{
    execute_wasm_operator, execute_wasm_operator_bytes, validate_wasm_operator_module,
    DEFAULT_WASM_OPERATOR_FUEL, MAX_WASM_IO_BYTES,
};

use ha_operators::fsm::{is_sidecar_transport, PluginObservationVerdict};
use ha_types::{PluginEntryState, PluginKind, PluginTransport, RehearsalReceipt};
use rehearsal::RehearsalRunMetrics;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Default observation window for `Observing` plugins before auto-promoting to `Lkg`.
pub const DEFAULT_OBSERVATION_WINDOW_MS: u64 = 5 * 60 * 1000;

/// Consecutive runtime failures during `Observing` that trigger automatic rollback to `Lkg`.
pub const DEFAULT_OBSERVING_FAILURE_THRESHOLD: u32 = 3;

/// Unified dynamic plugin host attached to `KernelRuntime`.
pub struct PluginHost {
    pub registry: PluginRegistry,
    pub sidecar: SidecarHost,
    pub cordis: CordisBus,
    data_root: PathBuf,
    pub(crate) rehearsal_sessions: Mutex<BTreeMap<SidecarSlotKey, RehearsalRunMetrics>>,
}

impl PluginHost {
    pub fn new(data_root: impl AsRef<Path>) -> Self {
        let data_root = data_root.as_ref().to_path_buf();
        let plugins_root = data_root.join("plugins");
        let run_dir = plugins_root.join("run");
        Self {
            registry: PluginRegistry::new(plugins_root),
            sidecar: SidecarHost::new(run_dir),
            cordis: CordisBus::new(),
            data_root,
            rehearsal_sessions: Mutex::new(BTreeMap::new()),
        }
    }

    /// Returns a read-only snapshot of the native Cordis composition graph.
    pub fn cordis_snapshot(&self) -> CordisGraphSnapshot {
        self.cordis.snapshot()
    }

    pub fn plugins_dir(&self) -> &Path {
        self.registry.root()
    }

    pub fn data_root(&self) -> &Path {
        &self.data_root
    }

    /// Idempotently imports legacy `~/.humanagent/overrides/state.json` entries into the unified
    /// plugin registry without modifying or deleting legacy files.
    pub fn import_legacy_overrides(&self) -> Result<CompatImportReport, String> {
        import_legacy_hot_overrides(&self.data_root, &self.registry)
    }

    /// Boot-time reconciliation helper unifying legacy `overrides/state.json` into
    /// `~/.humanagent/plugins/` SSOT without mutating legacy files.
    pub fn reconcile_legacy_overrides_on_boot(&self) -> Result<CompatImportReport, String> {
        let overrides_root = self.data_root.join("overrides");
        sync_legacy_overrides_into_plugins(&self.data_root, &overrides_root)
    }

    /// Begins an isolated rehearsal session for `(plugin_id, version)` under
    /// `rehearsal:<plugin_id>:<version>`.
    pub async fn begin_rehearsal(
        &self,
        plugin_id: &str,
        version: &str,
        smoke_directive_override: Option<&str>,
    ) -> Result<RehearsalSession, String> {
        rehearsal::begin_rehearsal(self, plugin_id, version, smoke_directive_override).await
    }

    /// Completes a rehearsal session using deterministic checks (no model self-grading),
    /// persists a version-bound `RehearsalReceipt`, transitions lifecycle, and unbinds the route.
    #[allow(clippy::too_many_arguments)]
    pub async fn complete_rehearsal(
        &self,
        plugin_id: &str,
        version: &str,
        e2e_task_id: &str,
        e2e_task_passed: bool,
        error_count: u32,
        latency_p95_ms: u64,
        summary: &str,
    ) -> Result<RehearsalOutcome, String> {
        rehearsal::complete_rehearsal(
            self,
            plugin_id,
            version,
            e2e_task_id,
            e2e_task_passed,
            error_count,
            latency_p95_ms,
            summary,
        )
        .await
    }

    /// Risk-tiered promotion followed by graceful drain of the previous active Sidecar slot.
    pub async fn promote_plugin(
        &self,
        plugin_id: &str,
        version: &str,
        human_confirmed: bool,
    ) -> Result<PromotePluginOutcome, String> {
        self.promote_plugin_with_gate1(plugin_id, version, human_confirmed, false)
            .await
    }

    /// Risk-tiered promotion honoring Gate 1 `autoPromoteLowRisk` opt-in for `Low` risk plugins.
    pub async fn promote_plugin_with_gate1(
        &self,
        plugin_id: &str,
        version: &str,
        human_confirmed: bool,
        gate1_auto_promote_opted_in: bool,
    ) -> Result<PromotePluginOutcome, String> {
        rehearsal::promote_plugin_with_drain_and_gate1(
            self,
            plugin_id,
            version,
            human_confirmed,
            gate1_auto_promote_opted_in,
        )
        .await
    }

    /// Rolls back `plugin_id` to its `lkg_version`, respawning LKG if needed and draining the
    /// failed version.
    pub async fn rollback_plugin(
        &self,
        plugin_id: &str,
        reason: &str,
    ) -> Result<PluginEntryState, String> {
        rehearsal::rollback_plugin_with_drain(self, plugin_id, reason).await
    }

    /// Lists persisted rehearsal receipts under `<plugins>/rehearsals/`.
    pub fn list_rehearsal_receipts(
        &self,
        plugin_id_filter: Option<&str>,
        limit: usize,
    ) -> Result<Vec<RehearsalReceipt>, String> {
        rehearsal::list_rehearsal_receipts(&self.registry, plugin_id_filter, limit)
    }

    /// Builds a read-only JSON projection of plugin registry state, routes, and live sidecars.
    pub fn status_json(&self) -> Result<Value, String> {
        let state = self.registry.load_state()?;
        let running_sidecars: Vec<Value> = self
            .sidecar
            .running_slots()
            .into_iter()
            .map(|(plugin_id, version)| {
                let healthy = self.sidecar.is_healthy(&plugin_id, &version);
                let in_flight = self.sidecar.in_flight_count(&plugin_id, &version);
                json!({
                    "pluginId": plugin_id,
                    "version": version,
                    "healthy": healthy,
                    "inFlight": in_flight,
                })
            })
            .collect();
        Ok(json!({
            "ok": true,
            "pluginsDir": self.plugins_dir().display().to_string(),
            "plugins": state.plugins,
            "rehearsalRoutes": state.rehearsal_routes,
            "runningSidecars": running_sidecars,
            "updatedAtMs": state.updated_at_ms,
        }))
    }

    /// Resolves the target plugin slot for `project_id` strictly via `PLUGIN_ROUTING_DECISION_TABLE`,
    /// probing live Sidecar health for Track A plugins and on-disk manifest/entrypoint integrity
    /// for Track B (`DeclarativeBundle` / `WasmSandbox`) plugins.
    pub fn resolve_slot_for_project(
        &self,
        project_id: &str,
        plugin_id: &str,
    ) -> Result<ResolvedPluginSlot, String> {
        routing::resolve_plugin_slot_for_project_with_health(
            &self.registry,
            project_id,
            plugin_id,
            |version| {
                let Ok(manifest) = self.registry.load_manifest(plugin_id, version) else {
                    return false;
                };
                if is_sidecar_transport(manifest.transport) {
                    self.sidecar.is_healthy(plugin_id, version)
                } else {
                    let entry = self.registry.version_dir(plugin_id, version).join(&manifest.entrypoint);
                    entry.is_file()
                }
            },
        )
    }

    /// Returns a snapshot of kernel-tracked metrics for an active rehearsal session.
    pub fn rehearsal_metrics_snapshot(
        &self,
        plugin_id: &str,
        version: &str,
    ) -> Option<RehearsalRunMetrics> {
        let key = SidecarSlotKey::new(plugin_id, version);
        self.rehearsal_sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned()
    }

    /// Attaches a kernel-spawned isolated task ID to an active rehearsal session.
    pub fn attach_rehearsal_task_id(
        &self,
        plugin_id: &str,
        version: &str,
        task_id: &str,
    ) {
        let key = SidecarSlotKey::new(plugin_id, version);
        let mut sessions = self
            .rehearsal_sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(metrics) = sessions.get_mut(&key) {
            metrics.rehearsal_task_id = Some(task_id.to_string());
        }
    }

    /// Records a real runtime invocation outcome for `(plugin_id, version)` into both any active
    /// rehearsal session metrics and `Observing` circuit-break / LKG promotion tracking.
    pub async fn record_runtime_call_outcome(
        &self,
        plugin_id: &str,
        version: &str,
        ok: bool,
        latency_ms: u64,
    ) {
        let key = SidecarSlotKey::new(plugin_id, version);
        {
            let mut sessions = self
                .rehearsal_sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(metrics) = sessions.get_mut(&key) {
                metrics.call_count = metrics.call_count.saturating_add(1);
                if !ok {
                    metrics.error_count = metrics.error_count.saturating_add(1);
                }
                if metrics.latency_samples_ms.len() < 512 {
                    metrics.latency_samples_ms.push(latency_ms);
                }
            }
        }

        let is_observing_active = self
            .registry
            .get_entry(plugin_id)
            .ok()
            .flatten()
            .is_some_and(|e| {
                e.status == ha_types::PluginLifecycleStatus::Observing
                    && e.active_version.as_deref() == Some(version)
            });
        if !is_observing_active {
            return;
        }
        let now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
        if let Ok((_entry, verdict)) = self.registry.record_observation_outcome(
            plugin_id,
            ok,
            now_ms,
            DEFAULT_OBSERVATION_WINDOW_MS,
            DEFAULT_OBSERVING_FAILURE_THRESHOLD,
        ) {
            if verdict == PluginObservationVerdict::AutoRollbackToLkg {
                if let Err(err) = self
                    .rollback_plugin(plugin_id, "observing_circuit_tripped_auto_rollback")
                    .await
                {
                    eprintln!(
                        "[plugin-host] auto-rollback drain for {plugin_id}@{version} failed: {err}"
                    );
                }
            }
        }
    }

    /// Invokes a Sidecar plugin RPC strictly routed through `PLUGIN_ROUTING_DECISION_TABLE`,
    /// recording authoritative call latency and error outcomes.
    pub async fn call_plugin_for_project(
        &self,
        project_id: &str,
        plugin_id: &str,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<(String, Value), String> {
        let version = match self.resolve_slot_for_project(project_id, plugin_id)? {
            ResolvedPluginSlot::RehearsalCandidate { version }
            | ResolvedPluginSlot::ActiveSlot { version } => version,
            ResolvedPluginSlot::FailClosedUnavailable { reason } => return Err(reason),
        };
        let started = Instant::now();
        let res = self
            .sidecar
            .call_rpc(plugin_id, &version, method, params, timeout)
            .await;
        let elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
        self.record_runtime_call_outcome(plugin_id, &version, res.is_ok(), elapsed_ms)
            .await;
        res.map(|v| (version, v))
    }

    /// Resolves a project-scoped declarative prompt override (`override.prompt.<role>` or
    /// `prompt.<role>`) via `PLUGIN_ROUTING_DECISION_TABLE`.
    pub fn resolve_declarative_prompt_override(
        &self,
        project_id: &str,
        role_id: &str,
    ) -> Result<Option<(String, String)>, String> {
        let candidates = [
            format!("override.prompt.{role_id}"),
            format!("prompt.{role_id}"),
        ];
        self.resolve_declarative_text_plugin(project_id, &candidates)
    }

    /// Resolves a project-scoped declarative skill bundle (`override.skill.<id>` or `skill.<id>`)
    /// via `PLUGIN_ROUTING_DECISION_TABLE`.
    pub fn resolve_declarative_skill_bundle(
        &self,
        project_id: &str,
        skill_id: &str,
    ) -> Result<Option<(String, PathBuf)>, String> {
        let state = self.registry.load_state()?;
        let candidates = [
            format!("override.skill.{skill_id}"),
            format!("skill.{skill_id}"),
        ];
        for plugin_id in candidates {
            let has_entry = state.plugins.contains_key(&plugin_id)
                || state
                    .rehearsal_routes
                    .contains_key(&PluginRegistry::route_key(project_id, &plugin_id));
            if !has_entry {
                continue;
            }
            let version = match self.resolve_slot_for_project(project_id, &plugin_id)? {
                ResolvedPluginSlot::RehearsalCandidate { version }
                | ResolvedPluginSlot::ActiveSlot { version } => version,
                ResolvedPluginSlot::FailClosedUnavailable { reason } => {
                    if project_id.starts_with("rehearsal:") {
                        return Err(reason);
                    }
                    continue;
                }
            };
            let manifest = self.registry.load_manifest(&plugin_id, &version)?;
            if manifest.transport == PluginTransport::DeclarativeBundle {
                let path = self
                    .registry
                    .version_dir(&plugin_id, &version)
                    .join(&manifest.entrypoint);
                if path.is_file() {
                    return Ok(Some((format!("plugin:{plugin_id}@{version}"), path)));
                }
            }
        }
        Ok(None)
    }

    fn resolve_declarative_text_plugin(
        &self,
        project_id: &str,
        candidate_ids: &[String],
    ) -> Result<Option<(String, String)>, String> {
        let state = self.registry.load_state()?;
        for plugin_id in candidate_ids {
            let has_entry = state.plugins.contains_key(plugin_id)
                || state
                    .rehearsal_routes
                    .contains_key(&PluginRegistry::route_key(project_id, plugin_id));
            if !has_entry {
                continue;
            }
            let version = match self.resolve_slot_for_project(project_id, plugin_id)? {
                ResolvedPluginSlot::RehearsalCandidate { version }
                | ResolvedPluginSlot::ActiveSlot { version } => version,
                ResolvedPluginSlot::FailClosedUnavailable { reason } => {
                    if project_id.starts_with("rehearsal:") {
                        return Err(reason);
                    }
                    continue;
                }
            };
            let manifest = self.registry.load_manifest(plugin_id, &version)?;
            if manifest.transport == PluginTransport::DeclarativeBundle {
                let path = self
                    .registry
                    .version_dir(plugin_id, &version)
                    .join(&manifest.entrypoint);
                if path.is_file() {
                    let content = std::fs::read_to_string(&path).map_err(|e| {
                        format!(
                            "failed to read declarative plugin {plugin_id}@{version} ({}): {e}",
                            path.display()
                        )
                    })?;
                    return Ok(Some((content, format!("plugin:{plugin_id}@{version}"))));
                }
            }
        }
        Ok(None)
    }

    /// Dispatches a tool call to a matching dynamic `Tool` (Sidecar) or `WasmOperator` plugin
    /// routed strictly via `PLUGIN_ROUTING_DECISION_TABLE`. Returns `None` if no dynamic plugin
    /// owns `tool_name` for `project_id`.
    pub async fn try_execute_tool_for_project(
        &self,
        project_id: &str,
        tool_name: &str,
        args: &Value,
        task_id: &str,
        role: &str,
        workspace_cwd: Option<&str>,
    ) -> Option<Result<String, String>> {
        let state = self.registry.load_state().ok()?;
        let override_id = format!("override.tool.{tool_name}");
        let capability_tag = format!("tool:{tool_name}");
        let matched_plugin_id = state.plugins.keys().find(|pid| {
            let Some(entry) = state.plugins.get(*pid) else {
                return false;
            };
            if !matches!(entry.kind, PluginKind::Tool | PluginKind::WasmOperator) {
                return false;
            }
            if *pid == tool_name || *pid == &override_id {
                return true;
            }
            let ver_opt = state
                .rehearsal_routes
                .get(&PluginRegistry::route_key(project_id, pid))
                .map(|r| r.candidate_version.as_str())
                .or(entry.active_version.as_deref());
            ver_opt
                .and_then(|ver| self.registry.load_manifest(pid, ver).ok())
                .is_some_and(|m| {
                    m.capabilities
                        .iter()
                        .any(|c| c == tool_name || c == &capability_tag)
                })
        })?.clone();

        let version = match self.resolve_slot_for_project(project_id, &matched_plugin_id) {
            Ok(ResolvedPluginSlot::RehearsalCandidate { version })
            | Ok(ResolvedPluginSlot::ActiveSlot { version }) => version,
            Ok(ResolvedPluginSlot::FailClosedUnavailable { reason }) => {
                return if project_id.starts_with("rehearsal:") {
                    Some(Err(reason))
                } else {
                    None
                };
            }
            Err(err) => return Some(Err(err)),
        };

        let manifest = match self.registry.load_manifest(&matched_plugin_id, &version) {
            Ok(m) => m,
            Err(err) => return Some(Err(err)),
        };
        let payload = json!({
            "toolName": tool_name,
            "arguments": args,
            "taskId": task_id,
            "role": role,
            "projectId": project_id,
            "workspaceCwd": workspace_cwd,
        });

        let started = Instant::now();
        let res = match manifest.transport {
            PluginTransport::WasmSandbox => {
                let wasm_path = self
                    .registry
                    .version_dir(&matched_plugin_id, &version)
                    .join(&manifest.entrypoint);
                wasm_sandbox::execute_wasm_operator(
                    &wasm_path,
                    &payload,
                    DEFAULT_WASM_OPERATOR_FUEL,
                )
                .map(|v| serde_json::to_string(&v).unwrap_or_else(|_| v.to_string()))
            }
            PluginTransport::SidecarUds | PluginTransport::SidecarStdio => self
                .sidecar
                .call_rpc(
                    &matched_plugin_id,
                    &version,
                    "tool.execute",
                    payload,
                    Duration::from_millis(manifest.drain_timeout_ms.clamp(1_000, 120_000)),
                )
                .await
                .map(|v| match v.as_str() {
                    Some(s) => s.to_string(),
                    None => serde_json::to_string(&v).unwrap_or_else(|_| v.to_string()),
                }),
            PluginTransport::DeclarativeBundle => return None,
        };
        let elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
        self.record_runtime_call_outcome(&matched_plugin_id, &version, res.is_ok(), elapsed_ms)
            .await;
        Some(res)
    }
}
