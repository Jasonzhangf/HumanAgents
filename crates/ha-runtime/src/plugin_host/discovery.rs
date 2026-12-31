//! Filesystem discovery and startup mounting for installed Sidecar plugins under
//! `<data_root>/plugins/<plugin_id>/versions/<version>/plugin.manifest.json`.
//!
//! Keeps optional-capability isolation: if one installed sidecar fails validation or startup
//! handshake, the error is reported in [`SidecarDiscoveryReport::errors`] without crashing
//! healthy plugins or the kernel host.

use super::PluginHost;
use ha_operators::fsm::{is_sidecar_transport, validate_plugin_manifest};
use ha_types::{PluginManifest, SidecarHealthReply};
use std::fs;
use std::path::{Path, PathBuf};

/// Validated Sidecar manifest discovered on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredSidecarPlugin {
    pub manifest: PluginManifest,
    pub version_dir: PathBuf,
    pub manifest_path: PathBuf,
}

/// Summary returned by [`SidecarPluginDiscovery::discover_and_start_active`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SidecarDiscoveryReport {
    pub discovered: usize,
    pub spawned: Vec<(String, String)>,
    pub skipped: Vec<(String, String)>,
    pub errors: Vec<String>,
}

/// Helper discovering and launching Sidecar manifests registered in `<data_root>/plugins/`.
pub struct SidecarPluginDiscovery;

impl SidecarPluginDiscovery {
    /// Loads and validates a single Sidecar `plugin.manifest.json` from disk.
    pub fn load_manifest_at(manifest_path: &Path) -> Result<DiscoveredSidecarPlugin, String> {
        let raw = fs::read_to_string(manifest_path)
            .map_err(|e| format!("failed to read {}: {e}", manifest_path.display()))?;
        let manifest: PluginManifest = serde_json::from_str(&raw)
            .map_err(|e| format!("failed to parse {}: {e}", manifest_path.display()))?;
        validate_plugin_manifest(&manifest)?;
        if !is_sidecar_transport(manifest.transport) {
            return Err(format!(
                "plugin {}@{} uses non-sidecar transport {:?}",
                manifest.plugin_id, manifest.version, manifest.transport
            ));
        }
        let version_dir = manifest_path
            .parent()
            .ok_or_else(|| format!("manifest {} has no parent directory", manifest_path.display()))?
            .to_path_buf();
        Ok(DiscoveredSidecarPlugin {
            manifest,
            version_dir,
            manifest_path: manifest_path.to_path_buf(),
        })
    }

    /// Loads and validates a single Sidecar `plugin.manifest.json` from disk, returning
    /// `Ok(None)` for Track-B non-sidecar transports (`DeclarativeBundle`, `WasmSandbox`).
    pub fn try_load_sidecar_manifest_at(
        manifest_path: &Path,
    ) -> Result<Option<DiscoveredSidecarPlugin>, String> {
        let raw = fs::read_to_string(manifest_path)
            .map_err(|e| format!("failed to read {}: {e}", manifest_path.display()))?;
        let manifest: PluginManifest = serde_json::from_str(&raw)
            .map_err(|e| format!("failed to parse {}: {e}", manifest_path.display()))?;
        if !is_sidecar_transport(manifest.transport) {
            return Ok(None);
        }
        validate_plugin_manifest(&manifest)?;
        let version_dir = manifest_path
            .parent()
            .ok_or_else(|| format!("manifest {} has no parent directory", manifest_path.display()))?
            .to_path_buf();
        Ok(Some(DiscoveredSidecarPlugin {
            manifest,
            version_dir,
            manifest_path: manifest_path.to_path_buf(),
        }))
    }

    /// Scans `<plugins_root>/<id>/versions/<ver>/plugin.manifest.json`, silently skips Track-B
    /// non-sidecar bundles (`DeclarativeBundle`, `WasmSandbox`), and returns valid Sidecar
    /// manifests sorted deterministically by `(plugin_id, version)` plus any per-manifest errors.
    pub fn discover_installed_with_errors(
        host: &PluginHost,
    ) -> Result<(Vec<DiscoveredSidecarPlugin>, Vec<String>), String> {
        let root = host.plugins_dir();
        if !root.is_dir() {
            return Ok((Vec::new(), Vec::new()));
        }
        let mut found = Vec::new();
        let mut errors = Vec::new();
        let plugin_entries = fs::read_dir(root)
            .map_err(|e| format!("failed to read plugins dir {}: {e}", root.display()))?;
        for plugin_entry in plugin_entries {
            let plugin_entry = plugin_entry
                .map_err(|e| format!("failed reading entry in {}: {e}", root.display()))?;
            let name = plugin_entry.file_name();
            if name
                .to_str()
                .is_some_and(ha_operators::runtime_wire_op::is_plugin_discovery_reserved_dir)
            {
                continue;
            }
            let versions_dir = plugin_entry.path().join("versions");
            if !versions_dir.is_dir() {
                continue;
            }
            let version_entries = fs::read_dir(&versions_dir)
                .map_err(|e| format!("failed to read {}: {e}", versions_dir.display()))?;
            for ver_entry in version_entries {
                let ver_entry = ver_entry.map_err(|e| {
                    format!("failed reading entry in {}: {e}", versions_dir.display())
                })?;
                let manifest_path = ver_entry.path().join("plugin.manifest.json");
                if !manifest_path.is_file() {
                    continue;
                }
                match Self::try_load_sidecar_manifest_at(&manifest_path) {
                    Ok(Some(plugin)) => found.push(plugin),
                    Ok(None) => {}
                    Err(err) => errors.push(err),
                }
            }
        }
        found.sort_by(|a, b| {
            a.manifest
                .plugin_id
                .cmp(&b.manifest.plugin_id)
                .then_with(|| a.manifest.version.cmp(&b.manifest.version))
        });
        Ok((found, errors))
    }

    /// Scans `<plugins_root>/<id>/versions/<ver>/plugin.manifest.json` and returns all valid
    /// Sidecar plugin manifests sorted deterministically by `(plugin_id, version)`.
    /// Non-sidecar Track-B transports (`DeclarativeBundle`, `WasmSandbox`) are skipped cleanly.
    pub fn discover_installed(host: &PluginHost) -> Result<Vec<DiscoveredSidecarPlugin>, String> {
        let (found, errors) = Self::discover_installed_with_errors(host)?;
        if let Some(first_err) = errors.into_iter().next() {
            return Err(first_err);
        }
        Ok(found)
    }

    /// Spawns a single discovered Sidecar plugin via `host.sidecar` and returns its verified
    /// `plugin.health` handshake reply.
    pub async fn spawn_discovered(
        host: &PluginHost,
        plugin: &DiscoveredSidecarPlugin,
    ) -> Result<SidecarHealthReply, String> {
        host.sidecar
            .spawn_sidecar(&plugin.manifest, &plugin.version_dir, None)
            .await
    }

    /// Discovers installed Sidecar manifests and starts every plugin whose persisted registry
    /// `active_version` matches a discovered bundle and is not already running.
    pub async fn discover_and_start_active(
        host: &PluginHost,
    ) -> Result<SidecarDiscoveryReport, String> {
        let state = host.registry.load_state()?;
        let (discovered, discovery_errors) = Self::discover_installed_with_errors(host)?;
        let mut report = SidecarDiscoveryReport {
            discovered: discovered.len(),
            errors: discovery_errors,
            ..Default::default()
        };
        let running = host.sidecar.running_slots();

        for plugin in &discovered {
            let pid = &plugin.manifest.plugin_id;
            let ver = &plugin.manifest.version;
            let is_active = state
                .plugins
                .get(pid)
                .and_then(|e| e.active_version.as_deref())
                == Some(ver.as_str());
            if !is_active {
                report.skipped.push((pid.clone(), ver.clone()));
                continue;
            }
            if running.iter().any(|(rp, rv)| rp == pid && rv == ver) {
                if let Err(err) = host.mount_or_upgrade_global_fiber(
                    pid,
                    ver,
                    &plugin.manifest.protocol_version.to_string(),
                ) {
                    eprintln!(
                        "[plugin-host][discovery] global fiber mount warning for {pid}@{ver}: {err}"
                    );
                }
                report.skipped.push((pid.clone(), ver.clone()));
                continue;
            }
            match Self::spawn_discovered(host, plugin).await {
                Ok(_) => {
                    if let Err(err) = host.mount_or_upgrade_global_fiber(
                        pid,
                        ver,
                        &plugin.manifest.protocol_version.to_string(),
                    ) {
                        eprintln!(
                            "[plugin-host][discovery] global fiber mount warning for {pid}@{ver}: {err}"
                        );
                    }
                    report.spawned.push((pid.clone(), ver.clone()));
                }
                Err(err) => report.errors.push(format!("{pid}@{ver}: {err}")),
            }
        }
        Ok(report)
    }
}
