//! Unified RSI Dynamic Plugin Host (`~/.humanagent/plugins/`).
//!
//! Composes four single-owner components:
//! - [`registry::PluginRegistry`]: sole persisted owner for `state.json`, versioned manifests,
//!   and rehearsal receipts.
//! - [`sidecar::SidecarHost`]: out-of-process dual-version Sidecar supervisor (`SidecarUds` and
//!   `SidecarStdio`) with health handshake, in-flight accounting, graceful drain, and RAII cleanup.
//! - [`routing`]: project-scoped routing via `PLUGIN_ROUTING_DECISION_TABLE`.
//! - [`compat_import`]: one-time idempotent read-only import from legacy `overrides/state.json`.

pub mod compat_import;
pub mod discovery;
pub mod registry;
pub mod routing;
pub mod sidecar;
#[cfg(test)]
mod tests;

pub use compat_import::{import_legacy_hot_overrides, CompatImportReport};
pub use discovery::{DiscoveredSidecarPlugin, SidecarDiscoveryReport, SidecarPluginDiscovery};
pub use registry::{PluginRegistry, PromotePluginOutcome};
pub use routing::ResolvedPluginSlot;
pub use sidecar::{SidecarHost, SidecarSlotKey};

use std::path::{Path, PathBuf};

/// Unified dynamic plugin host attached to `KernelRuntime`.
pub struct PluginHost {
    pub registry: PluginRegistry,
    pub sidecar: SidecarHost,
    data_root: PathBuf,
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
