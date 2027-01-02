//! Unified dynamic PluginHost combining:
//! - Cordis-style fiber tree (`cordis.rs`)
//! - Dual-version Sidecar supervisor (`sidecar.rs`)
//! - Fuel-metered zero-import `wasmi` sandbox (`wasm_host.rs`)
//! - Gate 1/2 Upgrade & Staged Drain OTA manager (`upgrade.rs`)

pub mod cordis;
pub mod sidecar;
pub mod upgrade;
pub mod wasm_host;

pub use cordis::{CascadeMode, CordisFiber, CordisRegistry, FiberDisposeReport, FiberEffect};
pub use sidecar::{negotiate_handshake, SidecarInstance};
pub use upgrade::{OtaReleaseStatus, SubmitUpgradeRequest, UiSwapReceipt, UpgradeManager};
pub use wasm_host::{
    find_wasm_file, WasmAbiKind, WasmEvalResult, WasmHost, WasmSlotStatus,
    DEFAULT_WASM_FUEL_LIMIT, DEFAULT_WASM_MAX_IO_BYTES,
};

use crate::util::{atomic_write_bytes, log_warn, now_ms, read_ptr, atomic_write_ptr};
use mini_config::{
    CordisScopeKind, PluginEntryState, PluginEvent, PluginKind, PluginLifecycleStatus,
    PluginManifest, PluginRegistryState, PluginRiskTier, PluginTransport,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::RwLock;
use tokio::time::Duration;

/// Active + draining sidecar instances for one `plugin_id`.
#[derive(Default)]
struct PluginSlotHandles {
    active: Option<Arc<SidecarInstance>>,
    draining: Option<Arc<SidecarInstance>>,
    lkg: Option<Arc<SidecarInstance>>,
}

/// Composition root for all dynamic plugin planes.
pub struct PluginHost {
    data_root: PathBuf,
    plugins_dir: PathBuf,
    state_path: PathBuf,
    runtime_sock_dir: PathBuf,
    sidecars: RwLock<BTreeMap<String, PluginSlotHandles>>,
    registry_state: Mutex<PluginRegistryState>,
    cordis: Mutex<CordisRegistry>,
    pub wasm: Arc<WasmHost>,
    pub upgrade: Arc<UpgradeManager>,
    gateway_port: AtomicU16,
}

impl PluginHost {
    pub fn set_gateway_port(&self, port: u16) {
        self.gateway_port.store(port, Ordering::Relaxed);
    }

    pub fn gateway_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.gateway_port.load(Ordering::Relaxed))
    }

    pub fn new(data_root: PathBuf) -> Result<Arc<Self>, String> {
        let plugins_dir = data_root.join("plugins");
        let state_path = plugins_dir.join("state.json");
        let runtime_sock_dir = data_root.join("run").join("sidecars");
        fs::create_dir_all(&plugins_dir)
            .map_err(|e| format!("create plugins dir {} failed: {e}", plugins_dir.display()))?;
        fs::create_dir_all(&runtime_sock_dir).map_err(|e| {
            format!(
                "create sidecar sock dir {} failed: {e}",
                runtime_sock_dir.display()
            )
        })?;

        let registry_state = match fs::read_to_string(&state_path) {
            Ok(raw) => serde_json::from_str::<PluginRegistryState>(&raw).unwrap_or_else(|e| {
                log_warn("plugins/state.json parse fallback", e);
                PluginRegistryState::default()
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => PluginRegistryState::default(),
            Err(e) => {
                return Err(format!("read {} failed: {e}", state_path.display()));
            }
        };

        Ok(Arc::new(Self {
            plugins_dir: plugins_dir.clone(),
            state_path,
            runtime_sock_dir,
            sidecars: RwLock::new(BTreeMap::new()),
            registry_state: Mutex::new(registry_state),
            cordis: Mutex::new(CordisRegistry::new_with_root()),
            wasm: Arc::new(WasmHost::new(
                plugins_dir,
                DEFAULT_WASM_FUEL_LIMIT,
                DEFAULT_WASM_MAX_IO_BYTES,
            )),
            upgrade: Arc::new(UpgradeManager::new(data_root.clone(), 3)),
            gateway_port: AtomicU16::new(10086),
            data_root,
        }))
    }

    fn persist_state(&self) -> Result<(), String> {
        let snapshot = self
            .registry_state
            .lock()
            .map_err(|_| "plugin registry lock poisoned".to_string())?
            .clone();
        let bytes = serde_json::to_vec_pretty(&snapshot)
            .map_err(|e| format!("serialize plugins/state.json: {e}"))?;
        atomic_write_bytes(&self.state_path, &bytes)
    }

    pub fn list_plugins_json(&self) -> Value {
        let state = self
            .registry_state
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let fibers = self
            .cordis
            .lock()
            .map(|g| g.snapshots())
            .unwrap_or_default();
        let active_sidecars: Vec<Value> = self
            .sidecars
            .try_read()
            .map(|map| {
                map.iter()
                    .map(|(id, slot)| {
                        json!({
                            "pluginId": id,
                            "activeVersion": slot.active.as_ref().map(|s| s.version.clone()),
                            "drainingVersion": slot.draining.as_ref().map(|s| s.version.clone()),
                            "lkgVersion": slot.lkg.as_ref().map(|s| s.version.clone()),
                            "inFlight": slot.active.as_ref().map(|s| s.in_flight()).unwrap_or(0),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        json!({
            "ok": true,
            "plugins": state.plugins,
            "sidecars": active_sidecars,
            "fibers": fibers,
            "rehearsalRoutes": state.rehearsal_routes,
        })
    }

    pub async fn has_active_sidecar(&self, plugin_id: &str) -> bool {
        let guard = self.sidecars.read().await;
        guard.get(plugin_id).and_then(|s| s.active.as_ref()).is_some()
    }

    pub async fn active_backend_plugin(&self, preferred: &[String]) -> Option<String> {
        let guard = self.sidecars.read().await;
        for id in preferred {
            if guard.get(id).and_then(|s| s.active.as_ref()).is_some() {
                return Some(id.clone());
            }
        }
        None
    }

    /// Stage, spawn, SemVer-handshake, and activate a Sidecar plugin (gracefully draining old version if present).
    pub async fn stage_and_activate_sidecar(
        &self,
        manifest: PluginManifest,
        binary_path: &Path,
        extra_env: &BTreeMap<String, String>,
        required_caps: &[String],
    ) -> Result<Value, String> {
        let plugin_id = manifest.plugin_id.clone();
        let version = manifest.version.clone();
        let drain_ms = manifest.drain_timeout_ms.max(200);

        let mut merged_env = extra_env.clone();
        merged_env
            .entry("HA_GATEWAY_URL".to_string())
            .or_insert_with(|| self.gateway_url());
        let new_inst = SidecarInstance::spawn_and_handshake(
            manifest.clone(),
            binary_path,
            &self.runtime_sock_dir,
            &merged_env,
            required_caps,
        )
        .await?;

        // Track Cordis fiber for this plugin slot.
        if let Ok(mut cordis) = self.cordis.lock() {
            let fid = format!("plugin:{plugin_id}@{version}");
            cordis.spawn(
                fid,
                Some("kernel:root"),
                CordisScopeKind::PluginSlot,
                &plugin_id,
                &plugin_id,
            );
        }

        // Swap slot atomically and drain old instance if any.
        let old_to_drain = {
            let mut map = self.sidecars.write().await;
            let slot = map.entry(plugin_id.clone()).or_default();
            let old = slot.active.replace(Arc::clone(&new_inst));
            if let Some(prev) = &old {
                slot.lkg = Some(Arc::clone(prev));
                slot.draining = Some(Arc::clone(prev));
            }
            old
        };

        // Record persistent pointer files under plugins/<id>/
        let slot_dir = self.plugins_dir.join(&plugin_id);
        let prev_ver = read_ptr(&slot_dir.join("active.ptr")).ok().flatten();
        if let Some(p) = &prev_ver {
            if p != &version {
                atomic_write_ptr(&slot_dir.join("lkg.ptr"), p)?;
            }
        }
        atomic_write_ptr(&slot_dir.join("active.ptr"), &version)?;
        atomic_write_ptr(&slot_dir.join("crash_count"), "0")?;

        if let Ok(mut state) = self.registry_state.lock() {
            let entry = state
                .plugins
                .entry(plugin_id.clone())
                .or_insert_with(|| PluginEntryState {
                    plugin_id: plugin_id.clone(),
                    kind: manifest.kind,
                    risk_tier: manifest.risk_tier,
                    active_version: None,
                    lkg_version: None,
                    staged_versions: Vec::new(),
                    status: PluginLifecycleStatus::Staged,
                    observation_started_ms: None,
                    consecutive_failures: 0,
                    last_receipt: None,
                    draining_version: None,
                    updated_at_ms: now_ms(),
                    extra: BTreeMap::new(),
                });
            if let Some(p) = &entry.active_version {
                if p != &version {
                    entry.lkg_version = Some(p.clone());
                }
            }
            entry.active_version = Some(version.clone());
            if !entry.staged_versions.contains(&version) {
                entry.staged_versions.push(version.clone());
            }
            mini_operators::try_apply_plugin_event(&mut entry.status, PluginEvent::SwapToObserving)?;
            entry.observation_started_ms = Some(now_ms());
            entry.draining_version = old_to_drain.as_ref().map(|o| o.version.clone());
            entry.updated_at_ms = now_ms();
            state.updated_at_ms = now_ms();
        }
        self.persist_state()?;

        if let Some(old) = old_to_drain {
            let pid = plugin_id.clone();
            let old_ver = old.version.clone();
            let old_ver_bg = old_ver.clone();
            let old_clone = Arc::clone(&old);
            // Drain gracefully in background so new traffic immediately hits v2.
            tokio::spawn(async move {
                if let Err(err) = old_clone
                    .drain_and_stop(Duration::from_millis(drain_ms))
                    .await
                {
                    log_warn(&format!("drain old sidecar {pid}@{old_ver_bg}"), err);
                }
            });
            if let Ok(mut cordis) = self.cordis.lock() {
                if let Err(err) = cordis.dispose_with_mode(
                    &format!("plugin:{plugin_id}@{old_ver}"),
                    CascadeMode::ShadowDrainInPlace,
                ) {
                    log_warn("cordis dispose old sidecar fiber", err);
                }
            }
        }

        Ok(json!({
            "ok": true,
            "pluginId": plugin_id,
            "version": version,
            "transport": manifest.transport,
            "compat": new_inst.compat_result,
            "drainingVersion": prev_ver,
        }))
    }

    /// Forward an RPC call to the active Sidecar instance for `plugin_id`.
    /// Returns explicit `Err("PLUGIN_UNAVAILABLE: ...")` if plugin is disabled or removed.
    pub async fn call_rpc(
        &self,
        plugin_id: &str,
        method: &str,
        params: Value,
        rpc_timeout: Duration,
    ) -> Result<Value, String> {
        self.call_rpc_stream(plugin_id, method, params, rpc_timeout, |_| {})
            .await
    }

    /// Forward a streaming RPC call to the active Sidecar instance for `plugin_id`,
    /// invoking `on_notify` immediately for each interleaved `stream.delta` notification.
    pub async fn call_rpc_stream<F>(
        &self,
        plugin_id: &str,
        method: &str,
        params: Value,
        timeout: Duration,
        on_notify: F,
    ) -> Result<Value, String>
    where
        F: FnMut(Value) + Send,
    {
        let inst = {
            let guard = self.sidecars.read().await;
            guard
                .get(plugin_id)
                .and_then(|slot| slot.active.clone())
        };
        let Some(inst) = inst else {
            return Err(format!("PLUGIN_UNAVAILABLE:{plugin_id}"));
        };
        inst.call_stream(method, params, timeout, on_notify).await
    }

    /// Unload/disable a plugin slot immediately (gracefully draining active Sidecar if running).
    pub async fn unload_plugin(&self, plugin_id: &str) -> Result<Value, String> {
        let removed = {
            let mut map = self.sidecars.write().await;
            map.remove(plugin_id)
        };
        if let Some(slot) = removed {
            if let Some(active) = slot.active {
                active.drain_and_stop(Duration::from_secs(2)).await?;
            }
            if let Some(draining) = slot.draining {
                draining.drain_and_stop(Duration::from_secs(2)).await?;
            }
        }
        if let Ok(mut state) = self.registry_state.lock() {
            state.plugins.remove(plugin_id);
            state.updated_at_ms = now_ms();
        }
        self.persist_state()?;
        Ok(json!({ "ok": true, "pluginId": plugin_id, "unloaded": true }))
    }

    /// Roll back a plugin slot (Sidecar or WASM) unconditionally back to its LKG version.
    pub async fn rollback_plugin(&self, plugin_id: &str) -> Result<Value, String> {
        let slot_dir = self.plugins_dir.join(plugin_id);
        let lkg_ver = read_ptr(&slot_dir.join("lkg.ptr"))?;
        if let Some(lkg) = lkg_ver.clone() {
            atomic_write_ptr(&slot_dir.join("active.ptr"), &lkg)?;
            atomic_write_ptr(&slot_dir.join("crash_count"), "0")?;
        }
        let swapped_sidecar = {
            let mut map = self.sidecars.write().await;
            if let Some(slot) = map.get_mut(plugin_id) {
                if let Some(lkg_inst) = slot.lkg.take() {
                    let old_active = slot.active.replace(Arc::clone(&lkg_inst));
                    let ver = lkg_inst.version.clone();
                    slot.draining = old_active;
                    Some(ver)
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Ok(mut state) = self.registry_state.lock() {
            if let Some(entry) = state.plugins.get_mut(plugin_id) {
                if let Some(ref target) = lkg_ver.clone().or_else(|| swapped_sidecar.clone()) {
                    entry.active_version = Some(target.clone());
                }
                mini_operators::try_apply_plugin_event(&mut entry.status, PluginEvent::Rollback)?;
                entry.updated_at_ms = now_ms();
            }
            state.updated_at_ms = now_ms();
        }
        self.persist_state()?;
        Ok(json!({
            "ok": true,
            "pluginId": plugin_id,
            "rolledBackTo": lkg_ver.or(swapped_sidecar),
        }))
    }

    fn discover_sidecar_candidates(
        plugins_search_dir: &Path,
        bin_dir: &Path,
    ) -> Vec<(PluginManifest, PathBuf)> {
        let mut candidates = Vec::new();
        let Ok(rd) = fs::read_dir(plugins_search_dir) else {
            return candidates;
        };
        for entry in rd.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            // Skip legacy `ha-plugin-*` sidecars that lack `plugin.handshake` when replaced by `plugin-*`.
            if let Some(name) = dir.file_name().and_then(|n| n.to_str()) {
                if let Some(stripped) = name.strip_prefix("ha-plugin-") {
                    if plugins_search_dir.join(format!("plugin-{stripped}")).is_dir() {
                        continue;
                    }
                }
            }
            let manifest_path = resolve_plugin_manifest_path(&dir);
            let Some(manifest_path) = manifest_path else {
                continue;
            };
            let manifest_dir = manifest_path.parent().unwrap_or(&dir);
            let Ok(raw) = fs::read_to_string(&manifest_path) else {
                continue;
            };
            let Ok(manifest) = serde_json::from_str::<PluginManifest>(&raw) else {
                log_warn("auto-load manifest parse failed", manifest_path.display());
                continue;
            };
            if !matches!(
                manifest.transport,
                PluginTransport::SidecarUds | PluginTransport::SidecarStdio
            ) {
                continue;
            }
            let bin_candidate = [
                manifest_dir.join(&manifest.entrypoint),
                manifest_dir.join(&manifest.plugin_id),
                bin_dir.join(&manifest.entrypoint),
                bin_dir.join(&manifest.plugin_id),
            ]
            .into_iter()
            .find(|p| p.is_file());
            if let Some(bin) = bin_candidate {
                candidates.push((manifest, bin));
            }
        }
        candidates
    }

    /// Ensure one critical sidecar plugin (e.g. `plugin-http-llm`) is active, retrying once
    /// after a short backoff if cold AMFI startup briefly delays readiness.
    pub async fn ensure_plugin_loaded(
        self: &Arc<Self>,
        plugins_search_dir: &Path,
        bin_dir: &Path,
        target_id: &str,
    ) -> bool {
        if self.has_active_sidecar(target_id).await {
            return true;
        }
        let Some((manifest, bin_candidate)) =
            Self::discover_sidecar_candidates(plugins_search_dir, bin_dir)
                .into_iter()
                .find(|(m, _)| m.plugin_id == target_id)
        else {
            return false;
        };
        for attempt in 0..2 {
            match self
                .stage_and_activate_sidecar(manifest.clone(), &bin_candidate, &BTreeMap::new(), &[])
                .await
            {
                Ok(_) => return true,
                Err(err) => {
                    log_warn(
                        &format!("ensure_plugin_loaded {target_id} attempt {}", attempt + 1),
                        err,
                    );
                    if attempt == 0 {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                }
            }
        }
        self.has_active_sidecar(target_id).await
    }

    /// Discover and load plugin manifests under `plugins_dir`.
    /// Supports both flat `<dir>/<id>/plugin.manifest.json` and versioned
    /// `<dir>/<id>/versions/<active_ver>/plugin.manifest.json` layouts.
    pub async fn auto_discover_and_load(
        self: &Arc<Self>,
        plugins_search_dir: &Path,
        bin_dir: &Path,
    ) -> Vec<String> {
        let candidates = Self::discover_sidecar_candidates(plugins_search_dir, bin_dir);

        // Spawn and handshake all discovered non-active sidecars concurrently.
        let mut join_set = tokio::task::JoinSet::new();
        for (manifest, bin_candidate) in candidates {
            if self.has_active_sidecar(&manifest.plugin_id).await {
                continue;
            }
            let host = Arc::clone(self);
            join_set.spawn(async move {
                match host
                    .stage_and_activate_sidecar(manifest.clone(), &bin_candidate, &BTreeMap::new(), &[])
                    .await
                {
                    Ok(_) => Some(format!("{}@{}", manifest.plugin_id, manifest.version)),
                    Err(err) => {
                        log_warn(&format!("auto-load plugin {}", manifest.plugin_id), err);
                        None
                    }
                }
            });
        }
        let mut loaded = Vec::new();
        while let Some(res) = join_set.join_next().await {
            if let Ok(Some(label)) = res {
                loaded.push(label);
            }
        }
        loaded.sort();
        loaded
    }

    /// Register a plugin entry with minimal metadata (used by `/api/plugins/{id}/stage` for declarative/wasm).
    pub fn record_staged_entry(
        &self,
        plugin_id: &str,
        version: &str,
        kind: PluginKind,
        risk_tier: PluginRiskTier,
    ) -> Result<(), String> {
        let mut state = self
            .registry_state
            .lock()
            .map_err(|_| "plugin registry lock poisoned".to_string())?;
        let entry = state
            .plugins
            .entry(plugin_id.to_string())
            .or_insert_with(|| PluginEntryState {
                plugin_id: plugin_id.to_string(),
                kind,
                risk_tier,
                active_version: None,
                lkg_version: None,
                staged_versions: Vec::new(),
                status: PluginLifecycleStatus::Staged,
                observation_started_ms: None,
                consecutive_failures: 0,
                last_receipt: None,
                draining_version: None,
                updated_at_ms: now_ms(),
                extra: BTreeMap::new(),
            });
        if !entry.staged_versions.contains(&version.to_string()) {
            entry.staged_versions.push(version.to_string());
        }
        mini_operators::try_apply_plugin_event(&mut entry.status, PluginEvent::Stage)?;
        entry.updated_at_ms = now_ms();
        state.updated_at_ms = now_ms();
        drop(state);
        self.persist_state()
    }

    pub fn data_root(&self) -> &Path {
        &self.data_root
    }

    /// Gracefully drain and stop all active Sidecar plugins on daemon shutdown.
    pub async fn shutdown_all(&self) {
        let all: Vec<(String, PluginSlotHandles)> = {
            let mut map = self.sidecars.write().await;
            std::mem::take(&mut *map).into_iter().collect()
        };
        for (id, slot) in all {
            if let Some(active) = slot.active {
                if let Err(err) = active.drain_and_stop(Duration::from_secs(3)).await {
                    log_warn(&format!("shutdown sidecar {id}"), err);
                }
            }
            if let Some(draining) = slot.draining {
                if let Err(err) = draining.drain_and_stop(Duration::from_secs(2)).await {
                    log_warn(&format!("shutdown draining sidecar {id}"), err);
                }
            }
        }
    }
}

fn resolve_plugin_manifest_path(dir: &Path) -> Option<PathBuf> {
    let flat = dir.join("plugin.manifest.json");
    if flat.is_file() {
        return Some(flat);
    }
    let versions_dir = dir.join("versions");
    if !versions_dir.is_dir() {
        return None;
    }
    if let Ok(active_ver) = fs::read_to_string(dir.join("active.ptr")) {
        let trimmed = active_ver.trim();
        if !trimmed.is_empty() && !trimmed.contains("..") && !trimmed.contains('/') {
            let p = versions_dir.join(trimmed).join("plugin.manifest.json");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    let mut dirs: Vec<PathBuf> = fs::read_dir(&versions_dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.join("plugin.manifest.json").is_file())
        .collect();
    dirs.sort();
    dirs.pop().map(|d| d.join("plugin.manifest.json"))
}
