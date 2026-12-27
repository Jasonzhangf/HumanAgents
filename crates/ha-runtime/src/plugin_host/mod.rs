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
pub mod discovery;
pub mod registry;
pub mod rehearsal;
pub mod routing;
pub mod sidecar;
#[cfg(test)]
mod tests;

pub use compat_import::{
    import_legacy_hot_overrides, sync_legacy_overrides_into_plugins, CompatImportReport,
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

use ha_types::{PluginEntryState, RehearsalReceipt};
use rehearsal::RehearsalRunMetrics;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Unified dynamic plugin host attached to `KernelRuntime`.
pub struct PluginHost {
    pub registry: PluginRegistry,
    pub sidecar: SidecarHost,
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
            data_root,
            rehearsal_sessions: Mutex::new(BTreeMap::new()),
        }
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
        rehearsal::promote_plugin_with_drain(self, plugin_id, version, human_confirmed).await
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
    /// probing live Sidecar health automatically for Sidecar-backed versions.
    pub fn resolve_slot_for_project(
        &self,
        project_id: &str,
        plugin_id: &str,
    ) -> Result<ResolvedPluginSlot, String> {
        routing::resolve_plugin_slot_for_project_with_health(
            &self.registry,
            project_id,
            plugin_id,
            |version| self.sidecar.is_healthy(plugin_id, version),
        )
    }
}
