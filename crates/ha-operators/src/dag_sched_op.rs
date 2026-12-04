use ha_types::{TaskSnapshot, TaskStatus};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DagBottleneck {
    pub task_id: String,
    pub title: String,
    pub status: TaskStatus,
    pub downstream_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DagFailureBlock {
    pub task_id: String,
    pub title: String,
    pub failed_deps: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DagSummary {
    pub ready_ids: Vec<String>,
    pub active_ids: Vec<String>,
    pub bottlenecks: Vec<DagBottleneck>,
    pub blocked_by_failure: Vec<DagFailureBlock>,
    pub write_conflict_deferred_ids: Vec<String>,
}

fn normalize_scope_path(cwd: Option<&str>, raw: &str) -> String {
    use std::path::{Component, Path, PathBuf};
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let p = Path::new(trimmed);
    let combined = if p.is_absolute() {
        p.to_path_buf()
    } else if let Some(base) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
        Path::new(base).join(p)
    } else {
        p.to_path_buf()
    };
    let mut out = PathBuf::new();
    for comp in combined.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out.to_string_lossy().trim_end_matches('/').to_string()
}

/// Workspace-aware writeScope conflict detection (normalizes relative/absolute paths & `..`).
pub fn write_scopes_conflict_in_workspaces(
    cwd_a: Option<&str>,
    a: &[String],
    cwd_b: Option<&str>,
    b: &[String],
) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    for pa in a {
        let na = normalize_scope_path(cwd_a, pa);
        if na.is_empty() {
            continue;
        }
        for pb in b {
            let nb = normalize_scope_path(cwd_b, pb);
            if nb.is_empty() {
                continue;
            }
            if na == nb
                || na.starts_with(&format!("{nb}/"))
                || nb.starts_with(&format!("{na}/"))
            {
                return true;
            }
        }
    }
    false
}

/// Returns true if two `writeScope` lists overlap (exact match or parent/child directory prefix).
/// Empty `writeScope` means read-only and never conflicts.
pub fn write_scopes_conflict(a: &[String], b: &[String]) -> bool {
    write_scopes_conflict_in_workspaces(None, a, None, b)
}

/// Validates that all `depends_on` references exist and adding `new_task_id -> depends_on`
/// introduces no cycle in the task DAG.
pub fn validate_dag_dependencies(
    new_task_id: Option<&str>,
    depends_on: &[String],
    existing: &HashMap<String, TaskSnapshot>,
) -> Result<(), String> {
    if depends_on.is_empty() {
        return Ok(());
    }
    for dep in depends_on {
        if let Some(tid) = new_task_id {
            if dep == tid {
                return Err(format!("DAG cycle detected: task {tid} cannot depend on itself"));
            }
        }
        if !existing.contains_key(dep) {
            return Err(format!("DAG dependency not found: {dep}"));
        }
    }
    // Check if any dependency can transitively reach `new_task_id`
    if let Some(tid) = new_task_id {
        let mut visited = HashSet::new();
        let mut q: VecDeque<String> = depends_on.iter().cloned().collect();
        while let Some(cur) = q.pop_front() {
            if cur == tid {
                return Err(format!("DAG cycle detected involving task {tid}"));
            }
            if !visited.insert(cur.clone()) {
                continue;
            }
            if let Some(snap) = existing.get(&cur) {
                for next in &snap.depends_on {
                    q.push_back(next.clone());
                }
            }
        }
    }
    Ok(())
}

/// Computes direct + transitive downstream dependent count for `task_id` (bottleneck priority weight).
pub fn bottleneck_score(task_id: &str, tasks: &HashMap<String, TaskSnapshot>) -> usize {
    let mut rev: HashMap<&str, Vec<&str>> = HashMap::new();
    for (id, snap) in tasks {
        if matches!(snap.status, TaskStatus::Succeeded) {
            continue;
        }
        for dep in &snap.depends_on {
            rev.entry(dep.as_str()).or_default().push(id.as_str());
        }
    }
    let mut visited = HashSet::new();
    let mut q = VecDeque::new();
    if let Some(kids) = rev.get(task_id) {
        for k in kids {
            q.push_back(*k);
        }
    }
    while let Some(cur) = q.pop_front() {
        if !visited.insert(cur) {
            continue;
        }
        if let Some(kids) = rev.get(cur) {
            for k in kids {
                q.push_back(*k);
            }
        }
    }
    visited.len()
}

/// Computes a lightweight DAG summary: ready tasks, active tasks, bottleneck rankings,
/// upstream failure blocks, and writeScope-deferred tasks.
pub fn summarize_dag_state(tasks: &HashMap<String, TaskSnapshot>, active_ids: &HashSet<String>) -> DagSummary {
    let active_scopes: Vec<(Option<&str>, &[String])> = active_ids
        .iter()
        .filter_map(|id| {
            tasks
                .get(id)
                .map(|t| (t.workspace_cwd.as_deref(), t.write_scope.as_slice()))
        })
        .collect();

    let mut ready_ids = Vec::new();
    let mut bottlenecks = Vec::new();
    let mut blocked_by_failure = Vec::new();
    let mut write_conflict_deferred_ids = Vec::new();

    for (tid, snap) in tasks {
        if matches!(snap.status, TaskStatus::Succeeded) {
            continue;
        }
        let down = bottleneck_score(tid, tasks);
        if down > 0 {
            bottlenecks.push(DagBottleneck {
                task_id: tid.clone(),
                title: snap.title.clone(),
                status: snap.status,
                downstream_count: down,
            });
        }
        if matches!(snap.status, TaskStatus::Queued | TaskStatus::Created) {
            let failed_deps: Vec<String> = snap
                .depends_on
                .iter()
                .filter(|d| {
                    tasks
                        .get(*d)
                        .map(|t| matches!(t.status, TaskStatus::Failed | TaskStatus::Blocked | TaskStatus::Stopped))
                        .unwrap_or(false)
                })
                .cloned()
                .collect();
            if !failed_deps.is_empty() {
                blocked_by_failure.push(DagFailureBlock {
                    task_id: tid.clone(),
                    title: snap.title.clone(),
                    failed_deps,
                });
                continue;
            }
            let deps_ok = snap.depends_on.iter().all(|d| {
                tasks
                    .get(d)
                    .map(|t| t.status == TaskStatus::Succeeded)
                    .unwrap_or(false)
            });
            if deps_ok {
                let conflict = active_scopes.iter().any(|(acwd, s)| {
                    write_scopes_conflict_in_workspaces(
                        snap.workspace_cwd.as_deref(),
                        &snap.write_scope,
                        *acwd,
                        s,
                    )
                });
                if conflict {
                    write_conflict_deferred_ids.push(tid.clone());
                } else {
                    ready_ids.push(tid.clone());
                }
            }
        }
    }

    bottlenecks.sort_by(|a, b| {
        let a_active = matches!(a.status, TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created);
        let b_active = matches!(b.status, TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created);
        b.downstream_count
            .cmp(&a.downstream_count)
            .then(b_active.cmp(&a_active))
            .then(a.task_id.cmp(&b.task_id))
    });
    ready_ids.sort_by(|a, b| bottleneck_score(b, tasks).cmp(&bottleneck_score(a, tasks)).then(a.cmp(b)));

    DagSummary {
        ready_ids,
        active_ids: active_ids.iter().cloned().collect(),
        bottlenecks,
        blocked_by_failure,
        write_conflict_deferred_ids,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_scope_overlap_checks_exact_and_prefix_and_allows_readonly() {
        assert!(!write_scopes_conflict(&[], &["crates/ha-runtime/src/lib.rs".into()]));
        assert!(write_scopes_conflict(
            &["crates/ha-runtime/src/lib.rs".into()],
            &["crates/ha-runtime/src/lib.rs".into()]
        ));
        assert!(write_scopes_conflict(
            &["crates/ha-runtime".into()],
            &["crates/ha-runtime/src/lib.rs".into()]
        ));
        assert!(!write_scopes_conflict(
            &["crates/ha-runtime".into()],
            &["crates/ha-server".into()]
        ));
    }
}
