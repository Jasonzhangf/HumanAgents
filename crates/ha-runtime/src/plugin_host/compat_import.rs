//! One-time idempotent read-only compatibility importer from legacy
//! `~/.humanagent/overrides/state.json` into the unified `~/.humanagent/plugins/` registry.
//!
//! Never modifies or deletes legacy override files.

use super::registry::PluginRegistry;
use ha_operators::fsm::{
    default_risk_tier_for_kind, HotOverrideKind, HotOverrideRegistryState, HotOverrideStatus,
};
use ha_types::{PluginEntryState, PluginKind, PluginLifecycleStatus};
use std::fs;
use std::path::Path;

/// Summary returned by [`import_legacy_hot_overrides`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompatImportReport {
    pub source_found: bool,
    pub imported: usize,
    pub skipped: usize,
    pub warnings: Vec<String>,
}

fn map_override_kind(kind: HotOverrideKind) -> PluginKind {
    match kind {
        HotOverrideKind::Skill => PluginKind::Skill,
        HotOverrideKind::Prompt => PluginKind::Prompt,
        HotOverrideKind::Tool => PluginKind::Tool,
    }
}

fn map_override_status(status: HotOverrideStatus) -> PluginLifecycleStatus {
    match status {
        HotOverrideStatus::Disabled => PluginLifecycleStatus::Staged,
        HotOverrideStatus::Active => PluginLifecycleStatus::Lkg,
        HotOverrideStatus::Verifying => PluginLifecycleStatus::Observing,
        HotOverrideStatus::CircuitBroken => PluginLifecycleStatus::Quarantined,
        HotOverrideStatus::RolledBack => PluginLifecycleStatus::RolledBack,
    }
}

/// Reads `<data_root>/overrides/state.json` (if present) and idempotently imports each entry
/// as `override.<kind>.<id>` into `registry` without touching legacy files.
pub fn import_legacy_hot_overrides(
    data_root: &Path,
    registry: &PluginRegistry,
) -> Result<CompatImportReport, String> {
    let legacy_path = data_root.join("overrides").join("state.json");
    if !legacy_path.is_file() {
        return Ok(CompatImportReport::default());
    }

    let raw = fs::read_to_string(&legacy_path)
        .map_err(|e| format!("failed to read {}: {e}", legacy_path.display()))?;
    let legacy: HotOverrideRegistryState = serde_json::from_str(&raw)
        .map_err(|e| format!("failed to parse {}: {e}", legacy_path.display()))?;

    let mut report = CompatImportReport {
        source_found: true,
        ..Default::default()
    };

    for legacy_entry in legacy.entries.values() {
        let plugin_id = format!("override.{}.{}", legacy_entry.kind.as_str(), legacy_entry.id);
        let plugin_kind = map_override_kind(legacy_entry.kind);
        let mut staged_versions = Vec::new();
        if let Some(ref v) = legacy_entry.active_version {
            staged_versions.push(v.clone());
        }
        if let Some(ref v) = legacy_entry.last_known_good_version {
            if !staged_versions.contains(v) {
                staged_versions.push(v.clone());
            }
        }
        let entry = PluginEntryState {
            plugin_id,
            kind: plugin_kind,
            risk_tier: default_risk_tier_for_kind(plugin_kind),
            active_version: legacy_entry.active_version.clone(),
            lkg_version: legacy_entry.last_known_good_version.clone(),
            staged_versions,
            status: map_override_status(legacy_entry.status),
            observation_started_ms: None,
            consecutive_failures: legacy_entry.consecutive_failures,
            last_receipt: None,
            draining_version: None,
            updated_at_ms: legacy_entry.updated_at_ms,
        };
        if registry.upsert_entry_if_absent(entry)? {
            report.imported += 1;
        } else {
            report.skipped += 1;
        }
    }

    Ok(report)
}
