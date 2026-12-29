//! Tier-0 Operator `O07 fold_selection_op`: Unified Fold State & Multi-Select Batch Triage Operator.

use std::collections::BTreeSet;

/// Deterministic fold/expand state registry keyed by logical domain IDs (e.g. `"tool-trace:turn-18"`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FoldSet {
    expanded: BTreeSet<String>,
    collapsed: BTreeSet<String>,
}

impl FoldSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_open(&self, key: &str) -> bool {
        self.is_open_or(key, false)
    }

    pub fn is_open_or(&self, key: &str, default_open: bool) -> bool {
        if self.expanded.contains(key) {
            true
        } else if self.collapsed.contains(key) {
            false
        } else {
            default_open
        }
    }

    pub fn open(&mut self, key: impl Into<String>) {
        let k = key.into();
        self.collapsed.remove(&k);
        self.expanded.insert(k);
    }

    /// Closes `key`, keeping `expanded` and `collapsed` disjoint.
    pub fn close(&mut self, key: &str) {
        self.expanded.remove(key);
        self.collapsed.insert(key.to_string());
    }

    /// Removes any manual collapse override for `key` so a dynamic default-open state can reveal it.
    pub fn clear_collapsed(&mut self, key: &str) {
        self.collapsed.remove(key);
    }

    /// Closes all currently expanded keys matching `prefix`.
    pub fn close_with_prefix(&mut self, prefix: &str) {
        self.expanded.retain(|k| !k.starts_with(prefix));
    }

    pub fn expanded_keys(&self) -> Vec<String> {
        self.expanded.iter().cloned().collect()
    }

    pub fn collapsed_keys(&self) -> Vec<String> {
        self.collapsed.iter().cloned().collect()
    }

    /// Replaces fold sets while enforcing disjointness (expanded wins over collapsed).
    pub fn restore_keys(&mut self, expanded: Vec<String>, collapsed: Vec<String>) {
        self.expanded = expanded.into_iter().collect();
        self.collapsed = collapsed
            .into_iter()
            .filter(|k| !self.expanded.contains(k))
            .collect();
    }

    #[cfg(test)]
    pub fn set_open(&mut self, key: impl Into<String>, open: bool) {
        let k = key.into();
        if open {
            self.collapsed.remove(&k);
            self.expanded.insert(k);
        } else {
            self.expanded.remove(&k);
            self.collapsed.insert(k);
        }
    }

    /// Toggles `key` and returns the new open state (`true` = expanded).
    pub fn toggle(&mut self, key: &str) -> bool {
        self.toggle_or(key, false)
    }

    /// Toggles `key` relative to `default_open`, keeping `expanded` and `collapsed` disjoint.
    pub fn toggle_or(&mut self, key: &str, default_open: bool) -> bool {
        let next = !self.is_open_or(key, default_open);
        if next {
            self.collapsed.remove(key);
            self.expanded.insert(key.to_string());
        } else {
            self.expanded.remove(key);
            self.collapsed.insert(key.to_string());
        }
        next
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrioritizedCandidate {
    pub id: String,
    pub priority_rank: u8,
    pub eligible: bool,
}

/// Shared multi-checkbox batch selection operator supporting priority Top-N selection.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct BatchSelection {
    selected: BTreeSet<String>,
}

impl BatchSelection {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.selected.len()
    }

    pub fn contains(&self, id: &str) -> bool {
        self.selected.contains(id)
    }

    pub fn selected_ids(&self) -> Vec<String> {
        self.selected.iter().cloned().collect()
    }

    pub fn clear(&mut self) {
        self.selected.clear();
    }

    pub fn remove(&mut self, id: &str) -> bool {
        self.selected.remove(id)
    }

    pub fn toggle(&mut self, id: &str) -> bool {
        if self.selected.remove(id) {
            false
        } else {
            self.selected.insert(id.to_string());
            true
        }
    }

    /// Replaces current selection with up to `limit` eligible candidates ordered by `(priority_rank, original_order)`.
    pub fn select_top_n(&mut self, candidates: &[PrioritizedCandidate], limit: usize) -> Vec<String> {
        self.selected.clear();
        if limit == 0 {
            return Vec::new();
        }
        let mut eligible: Vec<(usize, &PrioritizedCandidate)> = candidates
            .iter()
            .enumerate()
            .filter(|(_, c)| c.eligible)
            .collect();
        eligible.sort_by_key(|(idx, c)| (c.priority_rank, *idx));
        for (_, item) in eligible.into_iter().take(limit) {
            self.selected.insert(item.id.clone());
        }
        self.selected_ids()
    }
}

/// Parses severity label (`"P0"`..`"P3"`, `"critical"`, `"high"`, etc.) to numeric priority rank `0..=4`.
pub fn severity_priority_rank(raw: &str) -> u8 {
    match raw.trim().to_ascii_lowercase().as_str() {
        "p0" | "critical" | "blocker" => 0,
        "p1" | "high" => 1,
        "p2" | "medium" | "normal" => 2,
        "p3" | "low" => 3,
        _ => 4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fold_set_and_batch_selection_handle_toggle_and_p0_to_p3_top_n() {
        let mut folds = FoldSet::new();
        assert!(folds.toggle("trace:18"));
        assert!(folds.is_open("trace:18"));
        assert!(!folds.toggle("trace:18"));
        folds.open("space_proj:proj-43ed7fd5");
        assert!(folds.is_open("space_proj:proj-43ed7fd5"));
        folds.open("space_proj:proj-43ed7fd5");
        assert!(folds.is_open("space_proj:proj-43ed7fd5"));

        // Default-open override toggles cleanly: true -> false -> true.
        assert!(folds.is_open_or("space_proj:live", true));
        assert!(!folds.toggle_or("space_proj:live", true));
        assert!(!folds.is_open_or("space_proj:live", true));
        assert!(!folds.is_open_or("space_proj:live", false));
        assert!(folds.toggle_or("space_proj:live", true));
        assert!(folds.is_open_or("space_proj:live", true));
        assert!(folds.is_open_or("space_proj:live", false));

        // Explicit open clears collapsed state.
        assert!(!folds.toggle_or("space_proj:live", true));
        assert!(!folds.is_open_or("space_proj:live", true));
        folds.open("space_proj:live");
        assert!(folds.is_open_or("space_proj:live", true));

        let mut batch = BatchSelection::new();
        let bugs = vec![
            PrioritizedCandidate { id: "B-P2".into(), priority_rank: severity_priority_rank("P2"), eligible: true },
            PrioritizedCandidate { id: "B-P0".into(), priority_rank: severity_priority_rank("P0"), eligible: true },
            PrioritizedCandidate { id: "B-BUSY".into(), priority_rank: severity_priority_rank("P0"), eligible: false },
            PrioritizedCandidate { id: "B-P1".into(), priority_rank: severity_priority_rank("P1"), eligible: true },
        ];
        let picked = batch.select_top_n(&bugs, 2);
        assert_eq!(picked, vec!["B-P0".to_string(), "B-P1".to_string()]);
    }
}
