//! Cross-subject shared classifier / walker primitives (pure, zero IO).
//! Consolidated from duplicated Subject-local loops (SharedMainSessionClassifierChip,
//! TaskAncestryWalkerChip, ActorProjectAttributionChip).

use ha_types::TaskSnapshot;
use std::collections::{HashMap, HashSet};

/// SharedMainSessionClassifierChip: root control-plane task (no parent, control-plane runtime slot).
pub fn shared_main_session_classifier(snap: &TaskSnapshot) -> bool {
    snap.parent_task_id.is_none()
        && crate::fsm::lookup_role_policy_for_key(
            crate::fsm::effective_runtime_slot(snap),
            snap.subagent_role,
            snap.is_design_member(),
        )
        .is_control_plane_slot
}

/// TaskAncestryWalkerChip: walk `parent_task_id` chain up to `max_hops` (cycle-safe).
pub fn task_ancestry_root(
    tasks: &HashMap<String, TaskSnapshot>,
    task_id: &str,
    max_hops: usize,
) -> String {
    let mut cur = task_id.to_string();
    for _ in 0..max_hops {
        let Some(parent) = tasks
            .get(&cur)
            .and_then(|t| t.parent_task_id.as_deref())
            .filter(|p| !p.trim().is_empty() && *p != cur.as_str())
        else {
            break;
        };
        cur = parent.to_string();
    }
    cur
}

/// TaskAncestryWalkerChip: whether snapshot and all ancestors are Closed, with depth walked.
pub fn task_ancestry_all_closed_with_depth(
    tasks: &HashMap<String, TaskSnapshot>,
    snap: &TaskSnapshot,
    closed: impl Fn(&TaskSnapshot) -> bool,
) -> (bool, usize) {
    if !closed(snap) {
        return (false, 0);
    }
    let mut depth = 0usize;
    let mut cursor = snap.parent_task_id.as_deref();
    let mut seen = HashSet::new();
    seen.insert(snap.task_id.as_str());
    while let Some(pid) = cursor {
        if !seen.insert(pid) {
            return (false, depth);
        }
        depth += 1;
        match tasks.get(pid) {
            Some(parent) if closed(parent) => cursor = parent.parent_task_id.as_deref(),
            Some(_) => return (false, depth),
            None => return (true, depth),
        }
    }
    (true, depth)
}

/// ActorProjectAttributionChip: first non-global project id from an actor key list.
pub fn actor_project_attribution<'a>(
    keys: impl IntoIterator<Item = Option<&'a str>>,
    is_global: impl Fn(&str) -> bool,
) -> Option<&'a str> {
    keys.into_iter().flatten().find_map(|key| {
        let trimmed = key.trim();
        let (proj, _) = trimmed.split_once(':')?;
        (!proj.is_empty() && !is_global(proj)).then_some(proj)
    })
}
