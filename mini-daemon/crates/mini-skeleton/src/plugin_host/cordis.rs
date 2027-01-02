//! Cordis-style structured concurrency fiber tree with strict LIFO `Effect` teardown
//! and table-driven `ShadowDrainInPlace` vs `CascadeSuspendDependents` propagation.

use crate::util::{log_warn, now_ms};
use mini_config::{CordisFiberSnapshot, CordisFiberStatus, CordisScopeKind};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};

/// Upgrade / teardown propagation mode for dependent Cordis fibers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CascadeMode {
    ShadowDrainInPlace,
    CascadeSuspendDependents,
}

/// Registered teardown effect executed strictly in LIFO order when a fiber disposes.
pub struct FiberEffect {
    pub label: String,
    cleanup: Box<dyn FnOnce() -> Result<(), String> + Send>,
}

impl FiberEffect {
    pub fn new(
        label: impl Into<String>,
        cleanup: impl FnOnce() -> Result<(), String> + Send + 'static,
    ) -> Self {
        Self {
            label: label.into(),
            cleanup: Box::new(cleanup),
        }
    }
}

/// One active or draining Cordis fiber holding child links and LIFO cleanup effects.
pub struct CordisFiber {
    pub snapshot: CordisFiberSnapshot,
    pub scope_kind: CordisScopeKind,
    pub scope_label: String,
    pub children: Vec<String>,
    effects: Vec<FiberEffect>,
}

impl CordisFiber {
    pub fn push_effect(&mut self, effect: FiberEffect) {
        self.effects.push(effect);
    }

    /// Execute all registered effects in strict LIFO order, recording executed labels.
    pub fn run_effects_lifo(&mut self) -> Vec<String> {
        let mut ran = Vec::with_capacity(self.effects.len());
        while let Some(effect) = self.effects.pop() {
            ran.push(effect.label.clone());
            if let Err(err) = (effect.cleanup)() {
                log_warn(&format!("cordis effect `{}` cleanup", effect.label), err);
            }
        }
        ran
    }
}

/// Registry tracking the kernel's Cordis fiber tree.
#[derive(Default)]
pub struct CordisRegistry {
    fibers: BTreeMap<String, CordisFiber>,
}

/// Result summary emitted by fiber drain/disposal.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FiberDisposeReport {
    pub root_fiber_id: String,
    pub mode: CascadeMode,
    pub affected_fibers: Vec<String>,
    pub lifo_effects_executed: Vec<String>,
}

impl CordisRegistry {
    pub fn new_with_root() -> Self {
        let mut reg = Self::default();
        let ts = now_ms();
        reg.fibers.insert(
            "kernel:root".to_string(),
            CordisFiber {
                snapshot: CordisFiberSnapshot {
                    fiber_id: "kernel:root".to_string(),
                    parent_fiber_id: None,
                    scope_kind: CordisScopeKind::KernelRoot,
                    owner_id: "mini-daemon".to_string(),
                    status: CordisFiberStatus::Active,
                    created_at_ms: ts,
                    updated_at_ms: ts,
                    extra: BTreeMap::new(),
                },
                scope_kind: CordisScopeKind::KernelRoot,
                scope_label: "global".to_string(),
                children: Vec::new(),
                effects: Vec::new(),
            },
        );
        reg
    }

    pub fn spawn(
        &mut self,
        fiber_id: impl Into<String>,
        parent_id: Option<&str>,
        scope_kind: CordisScopeKind,
        scope_label: impl Into<String>,
        owner_id: impl Into<String>,
    ) -> CordisFiberSnapshot {
        let id = fiber_id.into();
        let parent = parent_id.unwrap_or("kernel:root").to_string();
        let ts = now_ms();
        let snap = CordisFiberSnapshot {
            fiber_id: id.clone(),
            parent_fiber_id: Some(parent.clone()),
            scope_kind,
            owner_id: owner_id.into(),
            status: CordisFiberStatus::Active,
            created_at_ms: ts,
            updated_at_ms: ts,
            extra: BTreeMap::new(),
        };
        if let Some(p) = self.fibers.get_mut(&parent) {
            if !p.children.contains(&id) {
                p.children.push(id.clone());
            }
        }
        self.fibers.insert(
            id,
            CordisFiber {
                snapshot: snap.clone(),
                scope_kind,
                scope_label: scope_label.into(),
                children: Vec::new(),
                effects: Vec::new(),
            },
        );
        snap
    }

    pub fn attach_effect(&mut self, fiber_id: &str, effect: FiberEffect) -> Result<(), String> {
        let fiber = self
            .fibers
            .get_mut(fiber_id)
            .ok_or_else(|| format!("cordis fiber not found: {fiber_id}"))?;
        fiber.push_effect(effect);
        Ok(())
    }

    pub fn set_status(&mut self, fiber_id: &str, status: CordisFiberStatus) -> Result<(), String> {
        let fiber = self
            .fibers
            .get_mut(fiber_id)
            .ok_or_else(|| format!("cordis fiber not found: {fiber_id}"))?;
        fiber.snapshot.status = status;
        fiber.snapshot.updated_at_ms = now_ms();
        Ok(())
    }

    /// Dispose or shadow-drain a fiber according to `CascadeMode`.
    /// - `ShadowDrainInPlace`: keeps child fibers attached/active while draining old slot effects LIFO.
    /// - `CascadeSuspendDependents`: suspends/disposes descendants in reverse breadth-first order (children before parent).
    pub fn dispose_with_mode(
        &mut self,
        root_fiber_id: &str,
        mode: CascadeMode,
    ) -> Result<FiberDisposeReport, String> {
        if !self.fibers.contains_key(root_fiber_id) {
            return Err(format!("cordis fiber not found: {root_fiber_id}"));
        }
        let mut affected = Vec::new();
        let mut lifo_effects = Vec::new();

        match mode {
            CascadeMode::ShadowDrainInPlace => {
                if let Some(fiber) = self.fibers.get_mut(root_fiber_id) {
                    mini_operators::try_apply_cordis_fiber_event(
                        &mut fiber.snapshot.status,
                        mini_operators::CordisFiberEvent::BeginDrain,
                    )?;
                    fiber.snapshot.updated_at_ms = now_ms();
                    lifo_effects.extend(fiber.run_effects_lifo());
                    mini_operators::try_apply_cordis_fiber_event(
                        &mut fiber.snapshot.status,
                        mini_operators::CordisFiberEvent::Activate,
                    )?;
                    fiber.snapshot.updated_at_ms = now_ms();
                }
                affected.push(root_fiber_id.to_string());
            }
            CascadeMode::CascadeSuspendDependents => {
                let mut order = Vec::new();
                let mut queue = VecDeque::new();
                queue.push_back(root_fiber_id.to_string());
                while let Some(cur) = queue.pop_front() {
                    order.push(cur.clone());
                    if let Some(f) = self.fibers.get(&cur) {
                        for child in &f.children {
                            queue.push_back(child.clone());
                        }
                    }
                }
                // Reverse order guarantees dependent children unwind before their parent.
                for fid in order.into_iter().rev() {
                    if let Some(fiber) = self.fibers.get_mut(&fid) {
                        mini_operators::try_apply_cordis_fiber_event(
                            &mut fiber.snapshot.status,
                            mini_operators::CordisFiberEvent::BeginDrain,
                        )?;
                        fiber.snapshot.updated_at_ms = now_ms();
                        lifo_effects.extend(fiber.run_effects_lifo());
                        mini_operators::try_apply_cordis_fiber_event(
                            &mut fiber.snapshot.status,
                            mini_operators::CordisFiberEvent::Dispose,
                        )?;
                        fiber.snapshot.updated_at_ms = now_ms();
                        affected.push(fid);
                    }
                }
            }
        }

        Ok(FiberDisposeReport {
            root_fiber_id: root_fiber_id.to_string(),
            mode,
            affected_fibers: affected,
            lifo_effects_executed: lifo_effects,
        })
    }

    pub fn snapshots(&self) -> Vec<CordisFiberSnapshot> {
        self.fibers.values().map(|f| f.snapshot.clone()).collect()
    }
}
