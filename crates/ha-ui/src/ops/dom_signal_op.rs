//! Tier-0 Operator `O01 dom_signal_op`: Fine-Grained Reactive Signals & Minimal DOM Patch Engine.
//!
//! Eliminates full-container `innerHTML` string wipes (which lose mobile IME input focus and jump
//! scrollbars on SSE ticks) by tracking typed `SignalId` revisions and producing minimal `DomPatch`
//! instructions consumed by the WebAssembly DOM host or native unit tests.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Strongly typed handle for a reactive UI state cell inside a `SignalArena`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SignalId(pub u32);

#[derive(Debug, Clone)]
struct SignalSlot {
    value_json: String,
    revision: u64,
    subscribers: BTreeSet<String>,
}

/// Deterministic, zero-panic reactive signal store with subscriber dirty-tracking.
#[derive(Debug, Default, Clone)]
pub struct SignalArena {
    next_id: u32,
    slots: BTreeMap<SignalId, SignalSlot>,
    dirty_targets: BTreeSet<String>,
}

impl SignalArena {
    pub fn new() -> Self {
        Self::default()
    }

    /// Allocates a new typed signal initialized with `initial`.
    pub fn create_signal<T: Serialize>(&mut self, initial: &T) -> Result<SignalId, String> {
        let encoded = serde_json::to_string(initial).map_err(|e| e.to_string())?;
        let id = SignalId(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        self.slots.insert(
            id,
            SignalSlot {
                value_json: encoded,
                revision: 1,
                subscribers: BTreeSet::new(),
            },
        );
        Ok(id)
    }

    /// Subscribes a named DOM mount target (e.g. `"#ceo-orb-dot"`) to `id`.
    pub fn subscribe(&mut self, id: SignalId, target_selector: impl Into<String>) -> bool {
        let Some(slot) = self.slots.get_mut(&id) else {
            return false;
        };
        slot.subscribers.insert(target_selector.into());
        true
    }

    /// Reads and deserializes the current signal value.
    pub fn get<T: for<'de> Deserialize<'de>>(&self, id: SignalId) -> Result<T, String> {
        let slot = self
            .slots
            .get(&id)
            .ok_or_else(|| format!("unknown SignalId({})", id.0))?;
        serde_json::from_str(&slot.value_json).map_err(|e| e.to_string())
    }

    /// Updates `id` only if the serialized value actually changed, marking subscribed targets dirty.
    /// Returns `Ok(true)` when mutated, `Ok(false)` when equal (idempotent no-op).
    pub fn set<T: Serialize>(&mut self, id: SignalId, next: &T) -> Result<bool, String> {
        let encoded = serde_json::to_string(next).map_err(|e| e.to_string())?;
        let slot = self
            .slots
            .get_mut(&id)
            .ok_or_else(|| format!("unknown SignalId({})", id.0))?;
        if slot.value_json == encoded {
            return Ok(false);
        }
        slot.value_json = encoded;
        slot.revision = slot.revision.saturating_add(1);
        for sub in &slot.subscribers {
            self.dirty_targets.insert(sub.clone());
        }
        Ok(true)
    }

    pub fn revision(&self, id: SignalId) -> Option<u64> {
        self.slots.get(&id).map(|s| s.revision)
    }

    /// Drains all dirty DOM target selectors accumulated since the last flush frame.
    pub fn drain_dirty_targets(&mut self) -> Vec<String> {
        let drained: Vec<String> = self.dirty_targets.iter().cloned().collect();
        self.dirty_targets.clear();
        drained
    }
}

/// Atomic DOM mutation instruction emitted by `crates/ha-ui` to the thin host executor.
/// Never touches active `<input>` selection unless `SetInputValue` is explicitly emitted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DomPatch {
    SetText {
        selector: String,
        text: String,
    },
    SetAttr {
        selector: String,
        name: String,
        value: String,
    },
    RemoveAttr {
        selector: String,
        name: String,
    },
    ToggleClass {
        selector: String,
        class_name: String,
        enabled: bool,
    },
    SetInputValue {
        selector: String,
        value: String,
    },
    ReplaceInnerHtml {
        selector: String,
        html: String,
    },
}

/// Computes minimal `DomPatch` differences between two key-value attribute snapshots on `selector`.
pub fn diff_element_attrs(
    selector: &str,
    prev: &BTreeMap<String, String>,
    next: &BTreeMap<String, String>,
) -> Vec<DomPatch> {
    let mut patches = Vec::new();
    for (k, next_v) in next {
        if prev.get(k) != Some(next_v) {
            patches.push(DomPatch::SetAttr {
                selector: selector.to_string(),
                name: k.clone(),
                value: next_v.clone(),
            });
        }
    }
    for k in prev.keys() {
        if !next.contains_key(k) {
            patches.push(DomPatch::RemoveAttr {
                selector: selector.to_string(),
                name: k.clone(),
            });
        }
    }
    patches
}

/// Escapes untrusted text for safe HTML text-node / attribute interpolation.
pub fn escape_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signal_arena_skips_unchanged_values_and_drains_dirty_subscribers() {
        let mut arena = SignalArena::new();
        let sig = arena.create_signal(&2u32).unwrap();
        assert!(arena.subscribe(sig, "#ceo-orb-badge"));
        assert!(arena.subscribe(sig, "#ceo-orb-dot"));

        // Identical write produces 0 dirty targets
        assert!(!arena.set(sig, &2u32).unwrap());
        assert!(arena.drain_dirty_targets().is_empty());
        assert_eq!(arena.revision(sig), Some(1));

        // Changed write marks subscribers dirty once
        assert!(arena.set(sig, &0u32).unwrap());
        assert_eq!(arena.get::<u32>(sig).unwrap(), 0);
        assert_eq!(arena.revision(sig), Some(2));
        assert_eq!(
            arena.drain_dirty_targets(),
            vec!["#ceo-orb-badge".to_string(), "#ceo-orb-dot".to_string()]
        );
        assert!(arena.drain_dirty_targets().is_empty());
    }

    #[test]
    fn diff_element_attrs_and_escape_html_are_minimal_and_safe() {
        let mut prev = BTreeMap::new();
        prev.insert("data-ceo".into(), "problem".into());
        prev.insert("aria-busy".into(), "true".into());

        let mut next = BTreeMap::new();
        next.insert("data-ceo".into(), "running".into());
        next.insert("title".into(), "正常".into());

        let patches = diff_element_attrs("#btn-tr-ceo", &prev, &next);
        assert_eq!(
            patches,
            vec![
                DomPatch::SetAttr {
                    selector: "#btn-tr-ceo".into(),
                    name: "data-ceo".into(),
                    value: "running".into()
                },
                DomPatch::SetAttr {
                    selector: "#btn-tr-ceo".into(),
                    name: "title".into(),
                    value: "正常".into()
                },
                DomPatch::RemoveAttr {
                    selector: "#btn-tr-ceo".into(),
                    name: "aria-busy".into()
                }
            ]
        );
        assert_eq!(
            escape_html("<script>alert(\"x\" & 'y')</script>"),
            "&lt;script&gt;alert(&quot;x&quot; &amp; &#39;y&#39;)&lt;/script&gt;"
        );
    }
}
