use std::sync::Arc;
use super::*;

/// Computes direct + transitive downstream dependent count for `task_id` (bottleneck priority weight).
pub fn bottleneck_score(task_id: &str, tasks: &HashMap<String, Arc<TaskSnapshot>>) -> usize {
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
/// and upstream dependency failures.
pub fn summarize_dag_state(tasks: &HashMap<String, Arc<TaskSnapshot>>, active_ids: &HashSet<String>) -> DagSummary {
    let mut ready_ids = Vec::new();
    let mut bottlenecks = Vec::new();
    let mut blocked_by_failure = Vec::new();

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
                    let req = snap.dependency_requirements.get(*d).copied().unwrap_or_default();
                    evaluate_dependency_wait_edge_in_scope(tasks.get(*d).map(|v| v.as_ref()), req, tasks)
                        .map(|plan| plan.readiness == DependencyReadiness::Failed)
                        .unwrap_or(true)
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
                let req = snap.dependency_requirements.get(d).copied().unwrap_or_default();
                evaluate_dependency_wait_edge_in_scope(tasks.get(d).map(|v| v.as_ref()), req, tasks)
                    .map(|plan| plan.readiness == DependencyReadiness::Satisfied)
                    .unwrap_or(false)
            });
            if deps_ok {
                ready_ids.push(tid.clone());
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
    }
}
