//! Tier-0 Operator `O07 fold_selection_op`: Unified Fold State & Multi-Select Batch Triage Operator.
//!
//! Eliminates 7 separate ad-hoc `Set` / `Map` selection & fold implementations across
//! `fold-state.js`, `approval-inbox.js` (grouped Ticket batch approval), `inspector-panels.js`
//! (`P0..P3` Top-5 un-dispatched Bug selection), `memory-approvals.js`, and inline tool-trace folds.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Deterministic fold/expand state registry keyed by logical domain IDs (e.g. `"tool-trace:turn-18"`).
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoldSet {
    expanded: BTreeSet<String>,
}

impl FoldSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_open(&self, key: &str) -> bool {
        self.expanded.contains(key)
    }

    pub fn set_open(&mut self, key: impl Into<String>, open: bool) {
        let k = key.into();
        if open {
            self.expanded.insert(k);
        } else {
            self.expanded.remove(&k);
        }
    }

    /// Toggles `key` and returns the new open state (`true` = expanded).
    pub fn toggle(&mut self, key: &str) -> bool {
        if self.expanded.remove(key) {
            false
        } else {
            self.expanded.insert(key.to_string());
            true
        }
    }

    /// Closes all keys matching `prefix` (e.g. collapsing all inline drawers on project switch).
    pub fn close_prefix(&mut self, prefix: &str) {
        self.expanded.retain(|k| !k.starts_with(prefix));
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrioritizedCandidate {
    pub id: String,
    /// Lower numeric rank = higher priority (`0` for `P0`, `1` for `P1`, `2` for `P2`, `3` for `P3`).
    pub priority_rank: u8,
    pub eligible: bool,
}

/// Shared multi-checkbox batch selection operator supporting grouped toggle and priority Top-N selection.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

    pub fn is_empty(&self) -> bool {
        self.selected.is_empty()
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

    pub fn toggle(&mut self, id: &str) -> bool {
        if self.selected.remove(id) {
            false
        } else {
            self.selected.insert(id.to_string());
            true
        }
    }

    /// Toggles an entire group (e.g. all pending approvals under one `Ticket`):
    /// if all members are already selected, unselects them; otherwise selects all members.
    pub fn toggle_group(&mut self, member_ids: &[String]) -> bool {
        if member_ids.is_empty() {
            return false;
        }
        let all_selected = member_ids.iter().all(|id| self.selected.contains(id));
        if all_selected {
            for id in member_ids {
                self.selected.remove(id);
            }
            false
        } else {
            for id in member_ids {
                self.selected.insert(id.clone());
            }
            true
        }
    }

    /// Replaces current selection with up to `limit` eligible candidates ordered by `(priority_rank, original_order)`.
    /// Directly powers the Bugs ledger's "选中前 5 项待派发" (`P0 -> P3`) one-tap batch action.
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
    fn fold_set_and_batch_selection_handle_group_toggle_and_p0_to_p3_top5() {
        let mut folds = FoldSet::new();
        assert!(folds.toggle("trace:18"));
        assert!(folds.is_open("trace:18"));
        folds.close_prefix("trace:");
        assert!(!folds.is_open("trace:18"));

        let mut batch = BatchSelection::new();
        let grp = vec!["ap-1".to_string(), "ap-2".to_string()];
        assert!(batch.toggle_group(&grp));
        assert_eq!(batch.len(), 2);
        assert!(!batch.toggle_group(&grp));
        assert!(batch.is_empty());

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
