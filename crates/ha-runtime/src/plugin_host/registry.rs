// @evolution:slow-bedrock
//! Sole authoritative filesystem owner for `~/.humanagent/plugins/`:
//! - `state.json`
//! - `<plugin_id>/versions/<version>/plugin.manifest.json`
//! - `rehearsals/<receipt_id>.json`
//!
//! All writes use `ha_types::atomic_fs` under an internal writer mutex.

use chrono::Utc;
use ha_operators::fsm::{
    evaluate_plugin_lifecycle_transition, evaluate_plugin_observation_verdict,
    evaluate_plugin_promotion_authority_with_gate1, is_rehearsal_receipt_valid,
    plan_lkg_retention_pruning, validate_plugin_manifest, PluginLifecycleOp,
    PluginObservationVerdict, PluginPromotionDecision, DEFAULT_PLUGIN_HEALTHY_RETENTION,
};
use ha_types::atomic_fs::atomic_write_str;
use ha_types::{
    PluginEntryState, PluginLifecycleStatus, PluginManifest, PluginRegistryState,
    RehearsalProjectRoute, RehearsalReceipt,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Result of attempting to promote a candidate plugin version via `PLUGIN_PROMOTION_AUTHORITY_TABLE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromotePluginOutcome {
    PromotedToDraining {
        entry: PluginEntryState,
        previous_active: Option<String>,
    },
    RequiresHumanApproval {
        entry: PluginEntryState,
        reason: String,
    },
    RejectedMissingRehearsal {
        reason: String,
    },
}

/// Authoritative persistent registry for dynamic plugins under `<data_root>/plugins/`.
pub struct PluginRegistry {
    root: PathBuf,
    write_lock: Mutex<()>,
}

impl PluginRegistry {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            write_lock: Mutex::new(()),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn state_path(&self) -> PathBuf {
        self.root.join("state.json")
    }

    pub fn version_dir(&self, plugin_id: &str, version: &str) -> PathBuf {
        self.root.join(plugin_id).join("versions").join(version)
    }

    pub fn manifest_path(&self, plugin_id: &str, version: &str) -> PathBuf {
        self.version_dir(plugin_id, version)
            .join("plugin.manifest.json")
    }

    pub fn receipt_path(&self, receipt_id: &str) -> PathBuf {
        self.root
            .join("rehearsals")
            .join(format!("{receipt_id}.json"))
    }

    fn now_ms() -> u64 {
        Utc::now().timestamp_millis().max(0) as u64
    }

    pub fn load_state(&self) -> Result<PluginRegistryState, String> {
        let path = self.state_path();
        if !path.exists() {
            return Ok(PluginRegistryState::default());
        }
        let raw = fs::read_to_string(&path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        serde_json::from_str::<PluginRegistryState>(&raw)
            .map_err(|e| format!("failed to parse {}: {e}", path.display()))
    }

    fn save_state_locked(&self, state: &mut PluginRegistryState) -> Result<(), String> {
        state.updated_at_ms = Self::now_ms();
        let json = serde_json::to_string_pretty(state)
            .map_err(|e| format!("failed to serialize plugin registry state: {e}"))?;
        atomic_write_str(&self.state_path(), &json)
            .map_err(|e| format!("failed to write {}: {e}", self.state_path().display()))
    }

    pub fn get_entry(&self, plugin_id: &str) -> Result<Option<PluginEntryState>, String> {
        let state = self.load_state()?;
        Ok(state.plugins.get(plugin_id).cloned())
    }

    pub fn load_manifest(
        &self,
        plugin_id: &str,
        version: &str,
    ) -> Result<PluginManifest, String> {
        let path = self.manifest_path(plugin_id, version);
        let raw = fs::read_to_string(&path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        serde_json::from_str::<PluginManifest>(&raw)
            .map_err(|e| format!("failed to parse {}: {e}", path.display()))
    }

    /// Validates and persists a versioned plugin manifest (and optional bundle files) atomically.
    ///
    /// Version directories are immutable: attempting to overwrite a version directory that already
    /// contains `plugin.manifest.json` fails closed with an error.
    pub fn stage_plugin_bundle(
        &self,
        manifest: &PluginManifest,
        bundle_files: Option<&[(&str, &[u8])]>,
    ) -> Result<PluginEntryState, String> {
        validate_plugin_manifest(manifest)?;
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let version_dir = self.version_dir(&manifest.plugin_id, &manifest.version);
        let manifest_path = self.manifest_path(&manifest.plugin_id, &manifest.version);
        if manifest_path.exists() {
            return Err(format!(
                "immutable version directory already exists for {}@{} ({}): refusing to overwrite",
                manifest.plugin_id,
                manifest.version,
                version_dir.display()
            ));
        }
        ha_store::ensure_dir_exists(&version_dir)
            .map_err(|e| format!("failed to create {}: {e}", version_dir.display()))?;

        if let Some(files) = bundle_files {
            for (rel_path, content) in files {
                if rel_path.is_empty() || rel_path.contains("..") || rel_path.starts_with('/') {
                    return Err(format!("invalid bundle relative path: '{rel_path}'"));
                }
                let target = version_dir.join(rel_path);
                ha_types::atomic_fs::atomic_write_bytes(&target, content)
                    .map_err(|e| format!("failed to write bundle file {}: {e}", target.display()))?;
            }
        }

        let manifest_json = serde_json::to_string_pretty(manifest)
            .map_err(|e| format!("failed to serialize plugin manifest: {e}"))?;
        atomic_write_str(&manifest_path, &manifest_json)
            .map_err(|e| format!("failed to write {}: {e}", manifest_path.display()))?;

        let mut state = self.load_state()?;
        let now_ms = Self::now_ms();
        let entry = state
            .plugins
            .entry(manifest.plugin_id.clone())
            .or_insert_with(|| PluginEntryState {
                plugin_id: manifest.plugin_id.clone(),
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
                updated_at_ms: now_ms,
            });
        entry.kind = manifest.kind;
        entry.risk_tier = manifest.risk_tier;
        if !entry.staged_versions.contains(&manifest.version) {
            entry.staged_versions.push(manifest.version.clone());
        }
        entry.updated_at_ms = now_ms;
        let out = entry.clone();
        self.save_state_locked(&mut state)?;
        Ok(out)
    }

    /// Inserts or updates a pre-built entry (used by the idempotent legacy compatibility importer).
    pub(crate) fn upsert_entry_if_absent(
        &self,
        entry: PluginEntryState,
    ) -> Result<bool, String> {
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.load_state()?;
        if state.plugins.contains_key(&entry.plugin_id) {
            return Ok(false);
        }
        state.plugins.insert(entry.plugin_id.clone(), entry);
        self.save_state_locked(&mut state)?;
        Ok(true)
    }

    /// Transitions a staged/LKG/rolled-back/quarantined plugin into `Rehearsing`.
    pub fn begin_rehearsal(
        &self,
        plugin_id: &str,
        version: &str,
    ) -> Result<PluginEntryState, String> {
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.load_state()?;
        let entry = state
            .plugins
            .get_mut(plugin_id)
            .ok_or_else(|| format!("plugin '{plugin_id}' is not registered"))?;
        if !entry.staged_versions.iter().any(|v| v == version)
            && entry.active_version.as_deref() != Some(version)
        {
            return Err(format!(
                "version '{version}' is not staged for plugin '{plugin_id}'"
            ));
        }
        let next =
            evaluate_plugin_lifecycle_transition(entry.status, PluginLifecycleOp::BeginRehearsal)?;
        entry.status = next;
        entry.updated_at_ms = Self::now_ms();
        let out = entry.clone();
        self.save_state_locked(&mut state)?;
        Ok(out)
    }

    /// Persists a version-bound `RehearsalReceipt` and drives `RehearsalPassed` or `RehearsalFailed`.
    pub fn record_rehearsal_receipt(
        &self,
        receipt: &RehearsalReceipt,
    ) -> Result<PluginEntryState, String> {
        if receipt.receipt_id.trim().is_empty() || receipt.receipt_id.contains("..") {
            return Err(format!("invalid receipt_id: '{}'", receipt.receipt_id));
        }
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.load_state()?;
        let entry = state
            .plugins
            .get_mut(&receipt.plugin_id)
            .ok_or_else(|| format!("plugin '{}' is not registered", receipt.plugin_id))?;

        let passed = is_rehearsal_receipt_valid(receipt, &receipt.plugin_id, &receipt.version);
        let op = if passed {
            PluginLifecycleOp::RehearsalPassed
        } else {
            PluginLifecycleOp::RehearsalFailed
        };
        let next = evaluate_plugin_lifecycle_transition(entry.status, op)?;

        let receipt_json = serde_json::to_string_pretty(receipt)
            .map_err(|e| format!("failed to serialize rehearsal receipt: {e}"))?;
        let receipt_path = self.receipt_path(&receipt.receipt_id);
        atomic_write_str(&receipt_path, &receipt_json)
            .map_err(|e| format!("failed to write {}: {e}", receipt_path.display()))?;

        entry.status = next;
        entry.last_receipt = Some(receipt.clone());
        entry.updated_at_ms = Self::now_ms();
        let out = entry.clone();
        self.save_state_locked(&mut state)?;
        Ok(out)
    }

    /// Enforces `PLUGIN_PROMOTION_AUTHORITY_TABLE` (defaulting `gate1_auto_promote_opted_in = false`)
    /// and `PLUGIN_LIFECYCLE_TRANSITIONS` before advancing a candidate version into `Draining`.
    pub fn evaluate_and_promote_plugin(
        &self,
        plugin_id: &str,
        version: &str,
        human_confirmed: bool,
    ) -> Result<PromotePluginOutcome, String> {
        self.evaluate_and_promote_plugin_with_gate1(plugin_id, version, human_confirmed, false)
    }

    /// Enforces Gate 2 promotion authority with explicit Gate 1 `autoPromoteLowRisk` opt-in.
    pub fn evaluate_and_promote_plugin_with_gate1(
        &self,
        plugin_id: &str,
        version: &str,
        human_confirmed: bool,
        gate1_auto_promote_opted_in: bool,
    ) -> Result<PromotePluginOutcome, String> {
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.load_state()?;
        let entry = state
            .plugins
            .get_mut(plugin_id)
            .ok_or_else(|| format!("plugin '{plugin_id}' is not registered"))?;

        let receipt_valid = entry
            .last_receipt
            .as_ref()
            .is_some_and(|r| is_rehearsal_receipt_valid(r, plugin_id, version));

        match evaluate_plugin_promotion_authority_with_gate1(
            entry.risk_tier,
            receipt_valid,
            human_confirmed,
            gate1_auto_promote_opted_in,
        ) {
            PluginPromotionDecision::RejectMissingRehearsal => {
                Ok(PromotePluginOutcome::RejectedMissingRehearsal {
                    reason: format!(
                        "promotion rejected fail-closed: missing valid rehearsal receipt for {plugin_id}@{version}"
                    ),
                })
            }
            PluginPromotionDecision::RequiresHumanApproval => {
                Ok(PromotePluginOutcome::RequiresHumanApproval {
                    entry: entry.clone(),
                    reason: format!(
                        "plugin {plugin_id}@{version} (riskTier={:?}) requires explicit human confirmation",
                        entry.risk_tier
                    ),
                })
            }
            PluginPromotionDecision::AutoPromote => {
                let next = evaluate_plugin_lifecycle_transition(
                    entry.status,
                    PluginLifecycleOp::Promote,
                )?;
                let previous_active = entry.active_version.clone();
                if previous_active.as_deref() != Some(version) {
                    entry.draining_version = previous_active.clone();
                }
                entry.active_version = Some(version.to_string());
                entry.status = next;
                entry.observation_started_ms = Some(Self::now_ms());
                entry.consecutive_failures = 0;
                entry.updated_at_ms = Self::now_ms();
                let out = entry.clone();
                self.save_state_locked(&mut state)?;
                Ok(PromotePluginOutcome::PromotedToDraining {
                    entry: out,
                    previous_active,
                })
            }
        }
    }

    /// Marks graceful drain complete and enters `Observing` window.
    pub fn complete_plugin_drain(&self, plugin_id: &str) -> Result<PluginEntryState, String> {
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.load_state()?;
        let entry = state
            .plugins
            .get_mut(plugin_id)
            .ok_or_else(|| format!("plugin '{plugin_id}' is not registered"))?;
        let next = evaluate_plugin_lifecycle_transition(
            entry.status,
            PluginLifecycleOp::DrainCompleted,
        )?;
        entry.status = next;
        entry.draining_version = None;
        entry.observation_started_ms = Some(Self::now_ms());
        entry.updated_at_ms = Self::now_ms();
        let out = entry.clone();
        self.save_state_locked(&mut state)?;
        Ok(out)
    }

    /// Records a runtime observation sample during `Observing`, evaluating
    /// `PLUGIN_OBSERVATION_VERDICT_TABLE` for circuit-break auto-rollback or LKG promotion.
    pub fn record_observation_outcome(
        &self,
        plugin_id: &str,
        ok: bool,
        now_ms: u64,
        observation_window_ms: u64,
        failure_threshold: u32,
    ) -> Result<(PluginEntryState, PluginObservationVerdict), String> {
        self.record_observation_outcome_with_retention(
            plugin_id,
            ok,
            now_ms,
            observation_window_ms,
            failure_threshold,
            DEFAULT_PLUGIN_HEALTHY_RETENTION,
        )
    }

    /// Records a runtime observation sample during `Observing` using caller-supplied
    /// `keep_healthy` retention when promoting to `Lkg`.
    pub fn record_observation_outcome_with_retention(
        &self,
        plugin_id: &str,
        ok: bool,
        now_ms: u64,
        observation_window_ms: u64,
        failure_threshold: u32,
        keep_healthy: usize,
    ) -> Result<(PluginEntryState, PluginObservationVerdict), String> {
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.load_state()?;
        let entry = state
            .plugins
            .get_mut(plugin_id)
            .ok_or_else(|| format!("plugin '{plugin_id}' is not registered"))?;

        if ok {
            entry.consecutive_failures = 0;
        } else {
            entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
        }
        let circuit_tripped = entry.consecutive_failures >= failure_threshold.max(1);
        let started_ms = entry.observation_started_ms.unwrap_or(now_ms);
        let window_elapsed = now_ms.saturating_sub(started_ms) >= observation_window_ms;
        let has_errors = !ok || entry.consecutive_failures > 0;

        let verdict =
            evaluate_plugin_observation_verdict(circuit_tripped, window_elapsed, has_errors);
        match verdict {
            PluginObservationVerdict::AutoRollbackToLkg => {
                let next = evaluate_plugin_lifecycle_transition(
                    entry.status,
                    PluginLifecycleOp::TripCircuit,
                )?;
                entry.status = next;
                entry.active_version = entry.lkg_version.clone();
                entry.draining_version = None;
                entry.observation_started_ms = None;
            }
            PluginObservationVerdict::PromoteToLkg => {
                let next = evaluate_plugin_lifecycle_transition(
                    entry.status,
                    PluginLifecycleOp::ConfirmLkg,
                )?;
                entry.status = next;
                entry.lkg_version = entry.active_version.clone();
                entry.observation_started_ms = None;
                entry.consecutive_failures = 0;
            }
            PluginObservationVerdict::ContinueObserving => {}
        }
        entry.updated_at_ms = now_ms;
        let out = entry.clone();
        if verdict == PluginObservationVerdict::PromoteToLkg {
            self.prune_old_versions_locked(&mut state, plugin_id, keep_healthy.max(1))?;
        }
        self.save_state_locked(&mut state)?;
        Ok((out, verdict))
    }

    fn prune_old_versions_locked(
        &self,
        state: &mut PluginRegistryState,
        plugin_id: &str,
        keep_healthy: usize,
    ) -> Result<Vec<String>, String> {
        let versions_root = self.root.join(plugin_id).join("versions");
        let (active, lkg, mut ordered_versions) = match state.plugins.get(plugin_id) {
            Some(entry) => (
                entry.active_version.clone(),
                entry.lkg_version.clone(),
                entry.staged_versions.clone(),
            ),
            None => (None, None, Vec::new()),
        };

        if versions_root.is_dir() {
            let mut extra_disk: Vec<(std::time::SystemTime, String)> = Vec::new();
            let read_dir = fs::read_dir(&versions_root).map_err(|e| {
                format!(
                    "failed to read plugin versions dir {}: {e}",
                    versions_root.display()
                )
            })?;
            for item in read_dir {
                let dir_entry =
                    item.map_err(|e| format!("failed to read version dir entry: {e}"))?;
                let path = dir_entry.path();
                if !path.is_dir() {
                    continue;
                }
                let Some(name) = dir_entry.file_name().to_str().map(ToString::to_string) else {
                    continue;
                };
                if ordered_versions.iter().any(|v| v == &name) {
                    continue;
                }
                let mtime = dir_entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                extra_disk.push((mtime, name));
            }
            extra_disk.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            for (_, name) in extra_disk {
                ordered_versions.push(name);
            }
        }

        let refs: Vec<&str> = ordered_versions.iter().map(String::as_str).collect();
        let pruned = plan_lkg_retention_pruning(
            &refs,
            active.as_deref(),
            lkg.as_deref(),
            keep_healthy,
        );
        if pruned.is_empty() {
            return Ok(pruned);
        }

        for ver in &pruned {
            if ver.is_empty() || ver.contains("..") || ver.contains('/') || ver.contains('\\') {
                return Err(format!("refusing to prune unsafe version name: '{ver}'"));
            }
            let dir = versions_root.join(ver);
            ha_store::remove_dir_all_if_exists(&dir).map_err(|e| {
                format!("failed to prune old plugin version {}: {e}", dir.display())
            })?;
        }

        if let Some(entry) = state.plugins.get_mut(plugin_id) {
            entry
                .staged_versions
                .retain(|v| !pruned.iter().any(|p| p == v));
            entry.updated_at_ms = Self::now_ms();
        }
        Ok(pruned)
    }

    /// Prunes older immutable plugin version directories while keeping `active`, `lkg`, and up to
    /// `keep_healthy` newest versions.
    pub fn prune_old_versions(
        &self,
        plugin_id: &str,
        keep_healthy: usize,
    ) -> Result<Vec<String>, String> {
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.load_state()?;
        let pruned = self.prune_old_versions_locked(&mut state, plugin_id, keep_healthy)?;
        if !pruned.is_empty() && state.plugins.contains_key(plugin_id) {
            self.save_state_locked(&mut state)?;
        }
        Ok(pruned)
    }

    /// Explicitly rolls back `plugin_id` to its recorded `lkg_version`.
    pub fn rollback_plugin(
        &self,
        plugin_id: &str,
        _reason: &str,
    ) -> Result<PluginEntryState, String> {
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.load_state()?;
        let entry = state
            .plugins
            .get_mut(plugin_id)
            .ok_or_else(|| format!("plugin '{plugin_id}' is not registered"))?;
        let next =
            evaluate_plugin_lifecycle_transition(entry.status, PluginLifecycleOp::Rollback)?;
        entry.status = next;
        entry.active_version = entry.lkg_version.clone();
        entry.draining_version = None;
        entry.observation_started_ms = None;
        entry.updated_at_ms = Self::now_ms();
        let out = entry.clone();
        self.save_state_locked(&mut state)?;
        Ok(out)
    }

    /// Seeds a known-good baseline version directly into `Lkg` when bootstrapping an existing
    /// production plugin slot (e.g., initial `v1` before rehearsing `v2`).
    pub fn bootstrap_lkg_version(
        &self,
        manifest: &PluginManifest,
    ) -> Result<PluginEntryState, String> {
        self.stage_plugin_bundle(manifest, None)?;
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.load_state()?;
        let entry = state
            .plugins
            .get_mut(&manifest.plugin_id)
            .ok_or_else(|| format!("plugin '{}' missing after stage", manifest.plugin_id))?;
        entry.active_version = Some(manifest.version.clone());
        entry.lkg_version = Some(manifest.version.clone());
        ha_operators::fsm::plugin_lifecycle_fsm_op::seed_trusted_lkg_status(&mut entry.status);
        entry.consecutive_failures = 0;
        entry.draining_version = None;
        entry.observation_started_ms = None;
        entry.updated_at_ms = Self::now_ms();
        let out = entry.clone();
        self.save_state_locked(&mut state)?;
        Ok(out)
    }

    pub(crate) fn route_key(project_id: &str, plugin_id: &str) -> String {
        format!("{project_id}::{plugin_id}")
    }

    pub fn bind_rehearsal_route(
        &self,
        project_id: &str,
        plugin_id: &str,
        candidate_version: &str,
    ) -> Result<RehearsalProjectRoute, String> {
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.load_state()?;
        let route = RehearsalProjectRoute {
            project_id: project_id.to_string(),
            plugin_id: plugin_id.to_string(),
            candidate_version: candidate_version.to_string(),
            created_at_ms: Self::now_ms(),
        };
        state
            .rehearsal_routes
            .insert(Self::route_key(project_id, plugin_id), route.clone());
        self.save_state_locked(&mut state)?;
        Ok(route)
    }

    pub fn unbind_rehearsal_route(
        &self,
        project_id: &str,
        plugin_id: &str,
    ) -> Result<Option<RehearsalProjectRoute>, String> {
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.load_state()?;
        let removed = state
            .rehearsal_routes
            .remove(&Self::route_key(project_id, plugin_id));
        if removed.is_some() {
            self.save_state_locked(&mut state)?;
        }
        Ok(removed)
    }
}
