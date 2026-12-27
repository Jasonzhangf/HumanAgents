// @evolution:slow-bedrock
//! Native Cordis-inspired composition bus attached to `PluginHost`.
//!
//! Provides:
//! - Structural spatial isolation via `CordisScope` (`Global`, `Rehearsal`, `Canary`).
//! - Declarative fiber lifecycle driven strictly by `CORDIS_FIBER_TRANSITIONS`.
//! - Reactive service dependency upgrades (`ShadowDrainInPlace` vs. `CascadeSuspendDependents`)
//!   driven by `CORDIS_UPGRADE_CASCADE_TABLE`.
//! - Reversible LIFO effect teardown stack executed outside the internal state lock.

use ha_operators::fsm::{
    evaluate_cordis_fiber_transition, evaluate_cordis_upgrade_strategy, CordisFiberOp,
    CordisFiberStatus, CordisUpgradeStrategy, DEFAULT_PLUGIN_HEALTHY_RETENTION,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// Structural isolation boundary for Cordis plugin fibers and service bindings.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum CordisScope {
    Global,
    #[serde(rename_all = "camelCase")]
    Rehearsal {
        plugin_id: String,
        version: String,
    },
    #[serde(rename_all = "camelCase")]
    Canary {
        project_id: String,
    },
}

/// Service contract declared in a fiber's `provides` or `injects` list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceSpec {
    pub name: String,
    pub contract_version: String,
}

/// Declarative registration specification for a plugin fiber.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FiberSpec {
    pub fiber_id: String,
    pub plugin_id: String,
    pub version: String,
    pub scope: CordisScope,
    #[serde(default)]
    pub provides: Vec<ServiceSpec>,
    #[serde(default)]
    pub injects: Vec<ServiceSpec>,
}

/// Result returned after mounting a fiber onto `CordisBus`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CordisMountOutcome {
    pub fiber_id: String,
    pub status: CordisFiberStatus,
    pub registered_services: Vec<String>,
    pub scope: CordisScope,
}

/// Result returned after upgrading a service provider fiber via `CORDIS_UPGRADE_CASCADE_TABLE`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CordisUpgradeOutcome {
    pub strategy: CordisUpgradeStrategy,
    pub new_fiber_id: String,
    pub draining_fibers: Vec<String>,
    pub suspended_and_rebound_dependents: Vec<String>,
    pub service_changes: Vec<String>,
}

/// Read-only projection of a single fiber inside `CordisGraphSnapshot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CordisFiberSnapshot {
    pub fiber_id: String,
    pub plugin_id: String,
    pub version: String,
    pub scope: CordisScope,
    pub status: CordisFiberStatus,
    pub provides: Vec<ServiceSpec>,
    pub injects: Vec<ServiceSpec>,
    pub effect_labels: Vec<String>,
}

/// Read-only projection of an active service binding inside `CordisGraphSnapshot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CordisServiceBinding {
    pub service_name: String,
    pub contract_version: String,
    pub provider_fiber_id: String,
    pub scope: CordisScope,
}

/// Wire snapshot served by `plugin.cordis_graph` matching UI contract:
/// `{ fibers, services, scopes, lkgRetention }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CordisGraphSnapshot {
    pub fibers: Vec<CordisFiberSnapshot>,
    pub services: Vec<CordisServiceBinding>,
    pub scopes: Vec<CordisScope>,
    pub lkg_retention: usize,
}

struct EffectEntry {
    label: String,
    teardown: Box<dyn FnOnce() + Send + 'static>,
}

struct FiberRecord {
    spec: FiberSpec,
    status: CordisFiberStatus,
    effects: Vec<EffectEntry>,
}

struct BusState {
    scopes: BTreeSet<CordisScope>,
    fibers: BTreeMap<String, FiberRecord>,
    services: BTreeMap<(CordisScope, String), CordisServiceBinding>,
}

impl Default for BusState {
    fn default() -> Self {
        let mut scopes = BTreeSet::new();
        scopes.insert(CordisScope::Global);
        Self {
            scopes,
            fibers: BTreeMap::new(),
            services: BTreeMap::new(),
        }
    }
}

/// Lightweight in-kernel Cordis-inspired composition bus.
pub struct CordisBus {
    state: Mutex<BusState>,
    lkg_retention: AtomicUsize,
}

impl Default for CordisBus {
    fn default() -> Self {
        Self::new()
    }
}

impl CordisBus {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(BusState::default()),
            lkg_retention: AtomicUsize::new(DEFAULT_PLUGIN_HEALTHY_RETENTION),
        }
    }

    pub fn set_lkg_retention(&self, retention: usize) {
        self.lkg_retention.store(retention.max(1), Ordering::Release);
    }

    /// Forks (registers) an isolated scope and returns it.
    pub fn fork_scope(&self, scope: CordisScope) -> CordisScope {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.scopes.insert(scope.clone());
        scope
    }

    fn activate_new_record(
        state: &mut BusState,
        spec: FiberSpec,
    ) -> Result<Vec<String>, String> {
        let mut status = CordisFiberStatus::Pending;
        status = evaluate_cordis_fiber_transition(status, CordisFiberOp::StartLoad)?;
        status = evaluate_cordis_fiber_transition(status, CordisFiberOp::Activate)?;

        let mut registered = Vec::with_capacity(spec.provides.len());
        for svc in &spec.provides {
            let key = (spec.scope.clone(), svc.name.clone());
            state.services.insert(
                key,
                CordisServiceBinding {
                    service_name: svc.name.clone(),
                    contract_version: svc.contract_version.clone(),
                    provider_fiber_id: spec.fiber_id.clone(),
                    scope: spec.scope.clone(),
                },
            );
            registered.push(svc.name.clone());
        }
        state.scopes.insert(spec.scope.clone());
        let fiber_id = spec.fiber_id.clone();
        state.fibers.insert(
            fiber_id,
            FiberRecord {
                spec,
                status,
                effects: Vec::new(),
            },
        );
        Ok(registered)
    }

    /// Mounts a new plugin fiber, driving `Pending -> Loading -> Active` via FSM and publishing
    /// its provided services into `spec.scope`.
    pub fn mount_fiber(&self, spec: FiberSpec) -> Result<CordisMountOutcome, String> {
        if spec.fiber_id.trim().is_empty() {
            return Err("fiber_id must not be empty".to_string());
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = state.fibers.get(&spec.fiber_id) {
            if existing.status != CordisFiberStatus::Disposed {
                return Err(format!(
                    "fiber '{}' is already mounted with status {:?}",
                    spec.fiber_id, existing.status
                ));
            }
        }
        for svc in &spec.provides {
            let key = (spec.scope.clone(), svc.name.clone());
            if let Some(bound) = state.services.get(&key) {
                if bound.provider_fiber_id != spec.fiber_id {
                    return Err(format!(
                        "service '{}' is already provided in scope {:?} by fiber '{}'",
                        svc.name, spec.scope, bound.provider_fiber_id
                    ));
                }
            }
        }
        let fiber_id = spec.fiber_id.clone();
        let scope = spec.scope.clone();
        let registered_services = Self::activate_new_record(&mut state, spec)?;
        Ok(CordisMountOutcome {
            fiber_id,
            status: CordisFiberStatus::Active,
            registered_services,
            scope,
        })
    }

    /// Upgrades a service provider fiber in `new_spec.scope`, selecting either
    /// `ShadowDrainInPlace` or `CascadeSuspendDependents` via `CORDIS_UPGRADE_CASCADE_TABLE`.
    pub fn upgrade_provider(&self, new_spec: FiberSpec) -> Result<CordisUpgradeOutcome, String> {
        if new_spec.fiber_id.trim().is_empty() {
            return Err("new provider fiber_id must not be empty".to_string());
        }
        if new_spec.provides.is_empty() {
            return Err(format!(
                "provider fiber '{}' must declare at least one provided service",
                new_spec.fiber_id
            ));
        }

        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = state.fibers.get(&new_spec.fiber_id) {
            if existing.status != CordisFiberStatus::Disposed {
                return Err(format!(
                    "upgrade target fiber '{}' already exists with status {:?}",
                    new_spec.fiber_id, existing.status
                ));
            }
        }

        let new_contracts: BTreeMap<String, String> = new_spec
            .provides
            .iter()
            .map(|s| (s.name.clone(), s.contract_version.clone()))
            .collect();

        let mut old_provider_ids = BTreeSet::new();
        let mut same_contract_version = true;
        let mut service_changes = Vec::new();
        for (svc_name, new_ver) in &new_contracts {
            let key = (new_spec.scope.clone(), svc_name.clone());
            if let Some(existing_binding) = state.services.get(&key) {
                if existing_binding.provider_fiber_id != new_spec.fiber_id {
                    old_provider_ids.insert(existing_binding.provider_fiber_id.clone());
                }
                if existing_binding.contract_version != *new_ver {
                    same_contract_version = false;
                    service_changes.push(format!(
                        "{svc_name}:{}->{new_ver}",
                        existing_binding.contract_version
                    ));
                }
            }
        }

        let scope_is_global = new_spec.scope == CordisScope::Global;
        let mut dependent_ids = Vec::new();
        for (fid, record) in &state.fibers {
            if fid == &new_spec.fiber_id || old_provider_ids.contains(fid) {
                continue;
            }
            if !matches!(
                record.status,
                CordisFiberStatus::Active | CordisFiberStatus::Draining
            ) {
                continue;
            }
            let in_affected_scope = scope_is_global || record.spec.scope == new_spec.scope;
            if in_affected_scope
                && record
                    .spec
                    .injects
                    .iter()
                    .any(|inj| new_contracts.contains_key(&inj.name))
            {
                dependent_ids.push(fid.clone());
            }
        }

        let has_dependents = !dependent_ids.is_empty();
        let strategy = evaluate_cordis_upgrade_strategy(same_contract_version, has_dependents);

        let mut suspended_and_rebound_dependents = Vec::new();
        if strategy == CordisUpgradeStrategy::CascadeSuspendDependents {
            for dep_id in &dependent_ids {
                if let Some(dep) = state.fibers.get_mut(dep_id) {
                    dep.status =
                        evaluate_cordis_fiber_transition(dep.status, CordisFiberOp::ResetPending)?;
                }
            }
        }

        let mut draining_fibers = Vec::new();
        for old_id in &old_provider_ids {
            if let Some(old_rec) = state.fibers.get_mut(old_id) {
                if old_rec.status == CordisFiberStatus::Active {
                    old_rec.status =
                        evaluate_cordis_fiber_transition(old_rec.status, CordisFiberOp::BeginDrain)?;
                    draining_fibers.push(old_id.clone());
                } else if old_rec.status == CordisFiberStatus::Draining {
                    draining_fibers.push(old_id.clone());
                }
            }
        }

        let new_fiber_id = new_spec.fiber_id.clone();
        Self::activate_new_record(&mut state, new_spec)?;

        if strategy == CordisUpgradeStrategy::CascadeSuspendDependents {
            for dep_id in dependent_ids {
                if let Some(dep) = state.fibers.get_mut(&dep_id) {
                    for inj in &mut dep.spec.injects {
                        if let Some(new_ver) = new_contracts.get(&inj.name) {
                            inj.contract_version = new_ver.clone();
                        }
                    }
                    let loading =
                        evaluate_cordis_fiber_transition(dep.status, CordisFiberOp::StartLoad)?;
                    dep.status =
                        evaluate_cordis_fiber_transition(loading, CordisFiberOp::Activate)?;
                    suspended_and_rebound_dependents.push(dep_id);
                }
            }
        }

        Ok(CordisUpgradeOutcome {
            strategy,
            new_fiber_id,
            draining_fibers,
            suspended_and_rebound_dependents,
            service_changes,
        })
    }

    /// Registers a reversible teardown effect bound to `fiber_id`.
    /// Effects execute in strict LIFO order during `dispose_fiber`.
    pub fn register_effect(
        &self,
        fiber_id: &str,
        label: impl Into<String>,
        teardown: Box<dyn FnOnce() + Send + 'static>,
    ) -> Result<(), String> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let record = state
            .fibers
            .get_mut(fiber_id)
            .ok_or_else(|| format!("fiber '{fiber_id}' not found"))?;
        if record.status == CordisFiberStatus::Disposed {
            return Err(format!("cannot register effect on disposed fiber '{fiber_id}'"));
        }
        record.effects.push(EffectEntry {
            label: label.into(),
            teardown,
        });
        Ok(())
    }

    /// Unloads and disposes `fiber_id` via `CORDIS_FIBER_TRANSITIONS`, unbinds services it owns,
    /// and invokes its teardown closures in strict LIFO order outside the state mutex.
    pub fn dispose_fiber(&self, fiber_id: &str) -> Result<Vec<String>, String> {
        let lifo_effects = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let (scope, provided_names, next_status, mut effects) = {
                let record = state
                    .fibers
                    .get_mut(fiber_id)
                    .ok_or_else(|| format!("fiber '{fiber_id}' not found"))?;
                let status = match record.status {
                    CordisFiberStatus::Disposed => {
                        return Ok(Vec::new());
                    }
                    CordisFiberStatus::Active => {
                        let draining = evaluate_cordis_fiber_transition(
                            record.status,
                            CordisFiberOp::BeginDrain,
                        )?;
                        let unloading = evaluate_cordis_fiber_transition(
                            draining,
                            CordisFiberOp::BeginUnload,
                        )?;
                        evaluate_cordis_fiber_transition(unloading, CordisFiberOp::Dispose)?
                    }
                    CordisFiberStatus::Draining
                    | CordisFiberStatus::Pending
                    | CordisFiberStatus::Loading
                    | CordisFiberStatus::Failed => {
                        let unloading = evaluate_cordis_fiber_transition(
                            record.status,
                            CordisFiberOp::BeginUnload,
                        )?;
                        evaluate_cordis_fiber_transition(unloading, CordisFiberOp::Dispose)?
                    }
                    CordisFiberStatus::Unloading => {
                        evaluate_cordis_fiber_transition(record.status, CordisFiberOp::Dispose)?
                    }
                };
                let drained = std::mem::take(&mut record.effects);
                let provided: Vec<String> =
                    record.spec.provides.iter().map(|s| s.name.clone()).collect();
                (record.spec.scope.clone(), provided, status, drained)
            };

            if let Some(record) = state.fibers.get_mut(fiber_id) {
                record.status = next_status;
            }
            for svc_name in provided_names {
                let key = (scope.clone(), svc_name);
                let owned_by_fiber = state
                    .services
                    .get(&key)
                    .is_some_and(|b| b.provider_fiber_id == fiber_id);
                if owned_by_fiber {
                    state.services.remove(&key);
                }
            }

            effects.reverse();
            effects
        };

        let mut disposed_labels = Vec::with_capacity(lifo_effects.len());
        for entry in lifo_effects {
            disposed_labels.push(entry.label);
            (entry.teardown)();
        }
        Ok(disposed_labels)
    }

    /// Returns a serializable snapshot of all scopes, fibers, service bindings, and LKG policy.
    pub fn snapshot(&self) -> CordisGraphSnapshot {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let fibers = state
            .fibers
            .values()
            .map(|r| CordisFiberSnapshot {
                fiber_id: r.spec.fiber_id.clone(),
                plugin_id: r.spec.plugin_id.clone(),
                version: r.spec.version.clone(),
                scope: r.spec.scope.clone(),
                status: r.status,
                provides: r.spec.provides.clone(),
                injects: r.spec.injects.clone(),
                effect_labels: r.effects.iter().map(|e| e.label.clone()).collect(),
            })
            .collect();
        let services = state.services.values().cloned().collect();
        let scopes = state.scopes.iter().cloned().collect();
        CordisGraphSnapshot {
            fibers,
            services,
            scopes,
            lkg_retention: self.lkg_retention.load(Ordering::Acquire),
        }
    }
}
