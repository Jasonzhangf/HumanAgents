//! Pure deterministic before/after `AxTreeResult` diffing for post-action verification.

use crate::types::{AxNode, AxTreeResult};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AxStateDelta {
    pub value_changed: bool,
    pub focus_changed: bool,
    pub added_count: usize,
    pub removed_count: usize,
    pub progressed: bool,
    pub no_effect: bool,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct NodeSig {
    role: String,
    identifier: String,
    title: String,
    description: String,
    placeholder: String,
    depth: usize,
}

impl NodeSig {
    fn from_node(n: &AxNode) -> Self {
        Self {
            role: n.role.clone(),
            identifier: n.identifier.clone().unwrap_or_default(),
            title: n.title.clone().unwrap_or_default(),
            description: n.description.clone().unwrap_or_default(),
            placeholder: n.placeholder.clone().unwrap_or_default(),
            depth: n.depth,
        }
    }
}

pub fn diff_ax_trees(before: &AxTreeResult, after: &AxTreeResult) -> AxStateDelta {
    let mut before_counts: BTreeMap<NodeSig, usize> = BTreeMap::new();
    let mut after_counts: BTreeMap<NodeSig, usize> = BTreeMap::new();
    let mut before_values: BTreeMap<NodeSig, Vec<Option<&str>>> = BTreeMap::new();
    let mut after_values: BTreeMap<NodeSig, Vec<Option<&str>>> = BTreeMap::new();
    let mut before_focused: BTreeSet<NodeSig> = BTreeSet::new();
    let mut after_focused: BTreeSet<NodeSig> = BTreeSet::new();

    for n in &before.nodes {
        let sig = NodeSig::from_node(n);
        *before_counts.entry(sig.clone()).or_insert(0) += 1;
        before_values
            .entry(sig.clone())
            .or_default()
            .push(n.value.as_deref());
        if n.focused == Some(true) {
            before_focused.insert(sig);
        }
    }
    for n in &after.nodes {
        let sig = NodeSig::from_node(n);
        *after_counts.entry(sig.clone()).or_insert(0) += 1;
        after_values
            .entry(sig.clone())
            .or_default()
            .push(n.value.as_deref());
        if n.focused == Some(true) {
            after_focused.insert(sig);
        }
    }

    let mut added_count = 0usize;
    let mut removed_count = 0usize;
    for (sig, &bc) in &before_counts {
        let ac = after_counts.get(sig).copied().unwrap_or(0);
        if bc > ac {
            removed_count += bc - ac;
        }
    }
    for (sig, &ac) in &after_counts {
        let bc = before_counts.get(sig).copied().unwrap_or(0);
        if ac > bc {
            added_count += ac - bc;
        }
    }

    let mut value_changed = false;
    for (sig, bvals) in &mut before_values {
        if let Some(avals) = after_values.get_mut(sig) {
            bvals.sort_unstable();
            avals.sort_unstable();
            if bvals != avals {
                value_changed = true;
                break;
            }
        }
    }

    let focus_changed = before_focused != after_focused;
    let progressed = value_changed || focus_changed || added_count > 0 || removed_count > 0;
    let no_effect = !progressed;

    let summary = if no_effect {
        "no_effect".to_string()
    } else {
        let mut parts = Vec::new();
        if value_changed {
            parts.push("value_changed".to_string());
        }
        if focus_changed {
            parts.push("focus_changed".to_string());
        }
        if added_count > 0 {
            parts.push(format!("+{added_count}"));
        }
        if removed_count > 0 {
            parts.push(format!("-{removed_count}"));
        }
        parts.join(",")
    };

    AxStateDelta {
        value_changed,
        focus_changed,
        added_count,
        removed_count,
        progressed,
        no_effect,
        summary,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ObservationQuality;

    fn node(id: &str, role: &str, title: &str, value: Option<&str>, focused: bool) -> AxNode {
        AxNode {
            element_id: id.to_string(),
            parent_id: None,
            depth: 1,
            role: role.to_string(),
            subrole: None,
            title: Some(title.to_string()),
            value: value.map(str::to_string),
            description: None,
            placeholder: None,
            identifier: None,
            enabled: Some(true),
            focused: Some(focused),
            selected: None,
            editable: Some(true),
            bounds: None,
            actions: Vec::new(),
        }
    }

    fn tree(snap: &str, nodes: Vec<AxNode>) -> AxTreeResult {
        AxTreeResult {
            snapshot_id: snap.to_string(),
            window_id: Some(1),
            nodes,
            truncated: false,
            has_unreadable_elements: false,
            quality: ObservationQuality::default(),
        }
    }

    #[test]
    fn identical_trees_report_no_effect() {
        let before = tree("s1", vec![node("s1:e1", "AXTextField", "Account", Some(""), false)]);
        let after = tree("s2", vec![node("s2:e1", "AXTextField", "Account", Some(""), false)]);
        let d = diff_ax_trees(&before, &after);
        assert!(!d.progressed);
        assert!(d.no_effect);
        assert!(!d.value_changed);
        assert!(!d.focus_changed);
        assert_eq!(d.added_count, 0);
        assert_eq!(d.removed_count, 0);
        assert_eq!(d.summary, "no_effect");
    }

    #[test]
    fn detects_value_focus_added_and_removed() {
        let before = tree(
            "s1",
            vec![
                node("s1:e1", "AXTextField", "Account", Some(""), true),
                node("s1:e2", "AXButton", "Old", None, false),
            ],
        );
        let after = tree(
            "s2",
            vec![
                node("s2:e1", "AXTextField", "Account", Some("alice"), false),
                node("s2:e2", "AXButton", "Dialog OK", None, true),
                node("s2:e3", "AXStaticText", "Saved", None, false),
            ],
        );
        let d = diff_ax_trees(&before, &after);
        assert!(d.progressed);
        assert!(!d.no_effect);
        assert!(d.value_changed);
        assert!(d.focus_changed);
        assert_eq!(d.added_count, 2);
        assert_eq!(d.removed_count, 1);
        assert_eq!(d.summary, "value_changed,focus_changed,+2,-1");
    }
}
