//! One-time idempotent read-only compatibility importer from legacy
//! `~/.humanagent/overrides/state.json` into the unified `~/.humanagent/plugins/` registry.
//!
//! Never modifies or deletes legacy override files.

use super::registry::PluginRegistry;
use ha_operators::fsm::{
    default_risk_tier_for_kind, validate_plugin_manifest, HotOverrideKind,
    HotOverrideRegistryState, HotOverrideStatus,
};
use ha_types::atomic_fs::atomic_write_str;
use ha_types::{
    PluginEntryState, PluginKind, PluginLifecycleStatus, PluginManifest, PluginTransport,
    DEFAULT_PLUGIN_DRAIN_TIMEOUT_MS, DEFAULT_PLUGIN_HEALTH_TIMEOUT_MS, PLUGIN_PROTOCOL_VERSION,
};
use std::fs;
use std::path::Path;

/// Summary returned by [`import_legacy_hot_overrides`] and [`sync_legacy_overrides_into_plugins`].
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

fn default_transport_for_override(kind: PluginKind) -> (PluginTransport, &'static str) {
    match kind {
        PluginKind::Skill => (PluginTransport::DeclarativeBundle, "SKILL.md"),
        PluginKind::Prompt => (PluginTransport::DeclarativeBundle, "prompt.md"),
        PluginKind::Tool => (PluginTransport::SidecarStdio, "legacy-hot-override"),
        _ => (PluginTransport::DeclarativeBundle, "bundle"),
    }
}

fn materialize_manifest_if_absent(
    registry: &PluginRegistry,
    plugin_id: &str,
    version: &str,
    kind: PluginKind,
    warnings: &mut Vec<String>,
) {
    let manifest_path = registry.manifest_path(plugin_id, version);
    if manifest_path.exists() {
        return;
    }
    let (transport, entrypoint) = default_transport_for_override(kind);
    let manifest = PluginManifest {
        plugin_id: plugin_id.to_string(),
        version: version.to_string(),
        kind,
        risk_tier: default_risk_tier_for_kind(kind),
        transport,
        entrypoint: entrypoint.to_string(),
        args: Vec::new(),
        capabilities: vec!["legacy_hot_override".to_string()],
        rehearsal_smoke_directive: None,
        external_channel_rehearsal_mode: None,
        drain_timeout_ms: DEFAULT_PLUGIN_DRAIN_TIMEOUT_MS,
        health_timeout_ms: DEFAULT_PLUGIN_HEALTH_TIMEOUT_MS,
        protocol_version: PLUGIN_PROTOCOL_VERSION,
    };
    if let Err(err) = validate_plugin_manifest(&manifest) {
        warnings.push(format!(
            "skipped manifest materialization for {plugin_id}@{version}: {err}"
        ));
        return;
    }
    match serde_json::to_string_pretty(&manifest) {
        Ok(json) => {
            if let Err(err) = atomic_write_str(&manifest_path, &json) {
                warnings.push(format!(
                    "failed to write manifest {}: {err}",
                    manifest_path.display()
                ));
            }
        }
        Err(err) => warnings.push(format!(
            "failed to serialize manifest for {plugin_id}@{version}: {err}"
        )),
    }
}

fn import_from_overrides_root(
    overrides_root: &Path,
    registry: &PluginRegistry,
) -> Result<CompatImportReport, String> {
    let legacy_path = overrides_root.join("state.json");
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
            plugin_id: plugin_id.clone(),
            kind: plugin_kind,
            risk_tier: default_risk_tier_for_kind(plugin_kind),
            active_version: legacy_entry.active_version.clone(),
            lkg_version: legacy_entry.last_known_good_version.clone(),
            staged_versions: staged_versions.clone(),
            status: map_override_status(legacy_entry.status),
            observation_started_ms: None,
            consecutive_failures: legacy_entry.consecutive_failures,
            last_receipt: None,
            draining_version: None,
            updated_at_ms: legacy_entry.updated_at_ms,
        };
        if registry.upsert_entry_if_absent(entry)? {
            for version in &staged_versions {
                materialize_manifest_if_absent(
                    registry,
                    &plugin_id,
                    version,
                    plugin_kind,
                    &mut report.warnings,
                );
            }
            report.imported += 1;
        } else {
            report.skipped += 1;
        }
    }

    Ok(report)
}

/// Reads `<data_root>/overrides/state.json` (if present) and idempotently imports each entry
/// as `override.<kind>.<id>` into `registry` without touching legacy files.
pub fn import_legacy_hot_overrides(
    data_root: &Path,
    registry: &PluginRegistry,
) -> Result<CompatImportReport, String> {
    import_from_overrides_root(&data_root.join("overrides"), registry)
}

/// Idempotently synchronizes legacy `<overrides_root>/state.json` entries (`skill | prompt | tool`)
/// into `<data_root>/plugins/` SSOT without modifying or deleting any legacy file.
pub fn sync_legacy_overrides_into_plugins(
    data_root: &Path,
    overrides_root: &Path,
) -> Result<CompatImportReport, String> {
    let registry = PluginRegistry::new(data_root.join("plugins"));
    import_from_overrides_root(overrides_root, &registry)
}
