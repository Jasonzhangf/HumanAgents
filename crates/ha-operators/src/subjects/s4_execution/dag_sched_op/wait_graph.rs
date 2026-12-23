use std::sync::Arc;
use super::*;
use pipeline_runtime::operators::parse_gate;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitGraphEdgeKind {
    ExplicitDependency(DependencyWaitReason),
    ParentAwaitsChild,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActiveWaitGraphEdge<'a> {
    pub waiter: &'a str,
    pub target: &'a str,
    pub kind: WaitGraphEdgeKind,
}

/// Collects active Wait-For Graph edges using `DEPENDENCY_WAIT_EDGE_TABLE` so wait-graph edge
/// retention and queue scheduling share the exact same satisfaction/waiting semantics.
/// In particular, `Succeeded` without `Accepted`/`Verified` is NEVER dropped prematurely by
/// `status.is_terminal()`.
pub fn collect_active_wait_graph_edges<'a>(
    existing: &'a HashMap<String, Arc<TaskSnapshot>>,
) -> Result<Vec<ActiveWaitGraphEdge<'a>>, String> {
    let mut edges = Vec::new();
    for (id, snap) in existing {
        if snap.archived || snap.stage == Some(TaskStage::Closed) {
            continue;
        }
        if !snap.status.is_terminal() {
            for dep in &snap.depends_on {
                if let Some(dep_snap) = existing.get(dep) {
                    let req = snap
                        .dependency_requirements
                        .get(dep)
                        .copied()
                        .unwrap_or_default();
                    let plan = evaluate_dependency_wait_edge_in_scope(Some(dep_snap), req, existing)?;
                    if plan.retain_wait_graph_edge {
                        edges.push(ActiveWaitGraphEdge {
                            waiter: id.as_str(),
                            target: dep.as_str(),
                            kind: WaitGraphEdgeKind::ExplicitDependency(plan.wait_reason),
                        });
                    }
                }
            }
        }
        // An unclosed child that is still executing/submitted OR accepted-but-unverified
        // holds a reverse acceptance wait edge from its open parent (`Parent -> Child`).
        let child_holds_parent_wait = !snap.status.is_terminal()
            || (snap.status == TaskStatus::Succeeded
                && snap.delivery_outcome != Some(ha_types::DeliveryOutcome::VerifiedDelivered));
        if child_holds_parent_wait {
            if let Some(pid) = snap
                .parent_task_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Some(parent_snap) = existing.get(pid) {
                    if !parent_snap.archived && parent_snap.stage != Some(TaskStage::Closed) {
                        edges.push(ActiveWaitGraphEdge {
                            waiter: pid,
                            target: id.as_str(),
                            kind: WaitGraphEdgeKind::ParentAwaitsChild,
                        });
                    }
                }
            }
        }
    }
    Ok(edges)
}

/// Unified pre-creation Wait-For Graph admission check (Contract 4 / Direction A Responsibility 7):
/// Uses `collect_active_wait_graph_edges` (`DEPENDENCY_WAIT_EDGE_TABLE`) so wait-graph edge
/// retention matches scheduler dependency readiness identically.
pub fn validate_task_wait_graph_admission(
    new_task_id: &str,
    parent_task_id: Option<&str>,
    depends_on: &[String],
    existing: &HashMap<String, Arc<TaskSnapshot>>,
) -> Result<(), String> {
    let tid = new_task_id.trim();
    for dep in depends_on {
        if !tid.is_empty() && dep == tid {
            return Err(format!(
                "等待图死锁拒绝：任务 {tid} 不能依赖自身（self-dependency cycle）"
            ));
        }
        if !existing.contains_key(dep) {
            return Err(format!("DAG 依赖目标不存在：{dep}"));
        }
    }
    if let Some(pid) = parse_gate::first_non_empty(&[parent_task_id.as_deref()]) {
        if !tid.is_empty() && pid == tid {
            return Err(format!(
                "等待图死锁拒绝：任务 {tid} 的 parentTaskId 不能指向自身"
            ));
        }
    }
    if depends_on.is_empty() && parent_task_id.is_none() {
        return Ok(());
    }

    let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
    for edge in collect_active_wait_graph_edges(existing)? {
        adj.entry(edge.waiter).or_default().push(edge.target);
    }

    let candidate_id = if tid.is_empty() { "__candidate_new_task__" } else { tid };
    for dep in depends_on {
        adj.entry(candidate_id).or_default().push(dep.as_str());
    }
    if let Some(pid) = parse_gate::first_non_empty(&[parent_task_id.as_deref()]) {
        if existing
            .get(pid)
            .map(|p| !p.archived && p.stage != Some(TaskStage::Closed))
            .unwrap_or(true)
        {
            adj.entry(pid).or_default().push(candidate_id);
        }
    }

    // Verify `candidate_id` does not participate in any directed Wait-For cycle.
    let outgoing = adj.get(candidate_id).cloned().unwrap_or_default();
    for start in outgoing {
        if start == candidate_id {
            return Err(format!(
                "等待图环路拒绝：新建任务 {candidate_id} 与 {start} 形成直接相互等待"
            ));
        }
        let mut stack: Vec<(&str, Vec<&str>)> =
            vec![(start, vec![candidate_id, start])];
        let mut visited: HashSet<&str> = HashSet::new();
        while let Some((cur, path)) = stack.pop() {
            if !visited.insert(cur) {
                continue;
            }
            if let Some(nexts) = adj.get(cur) {
                for &nxt in nexts {
                    if nxt == candidate_id {
                        let mut cycle = path;
                        cycle.push(candidate_id);
                        return Err(format!(
                            "等待图环路拒绝：检测到父子验收/依赖/排队顺序相互等待死锁环（{}）",
                            cycle.join(" -> ")
                        ));
                    }
                    if !visited.contains(nxt) {
                        let mut next_path = path.clone();
                        next_path.push(nxt);
                        stack.push((nxt, next_path));
                    }
                }
            }
        }
    }

    Ok(())
}

/// Dispatch dependency admission check: both satisfied (`Satisfied`) and live/queued
/// (`Waiting`) upstreams are allowed so agents can stage downstream follow-ups/verifications
/// mid-flight (the scheduler keeps them `Queued` until `drain_queue()` confirms readiness).
/// Dead, missing, archived, failed, or stopped (`Failed`) upstreams remain rejected fail-closed.
pub fn validate_dependency_edges_for_dispatch(
    depends_on: &[String],
    dependency_requirements: &std::collections::BTreeMap<String, ha_types::DependencyRequirement>,
    existing: &HashMap<String, Arc<TaskSnapshot>>,
) -> Result<(), String> {
    for dep_id in depends_on {
        let req = dependency_requirements
            .get(dep_id)
            .copied()
            .unwrap_or_default();
        let dep_opt = existing.get(dep_id);
        let plan = evaluate_dependency_wait_edge_in_scope(dep_opt.map(|v| v.as_ref()), req, existing)?;
        let status_desc = dep_opt
            .map(|d| format!("{:?} / stage={:?} / archived={}", d.status, d.stage, d.archived))
            .unwrap_or_else(|| "missing".to_string());
        match evaluate_dispatch_dependency_admission(plan.readiness)? {
            DispatchDependencyAdmissionAction::Allow => {}
            DispatchDependencyAdmissionAction::RejectDead => {
                return Err(format!(
                    "死上游依赖拒绝：前置任务 `{dep_id}` 已处于不可恢复/已终止状态（{status_desc}），拒绝创建注定卡死的下游任务；请先恢复或重派前置任务后再挂接依赖。"
                ));
            }
        }
    }
    Ok(())
}

/// Pure helper computing the updated deduplicated `dependsOn` list and `dependencyRequirements`
/// map for `swarm.rewire`, validating Wait-For acyclicity and rejecting dead upstreams.
#[allow(clippy::too_many_arguments)]
pub fn plan_swarm_rewire_depends_on(
    current_deps: &[String],
    current_reqs: &std::collections::BTreeMap<String, ha_types::DependencyRequirement>,
    replace_deps: Option<&[String]>,
    add_deps: &[String],
    remove_deps: &[String],
    req_updates: Option<&std::collections::BTreeMap<String, ha_types::DependencyRequirement>>,
    target_task_id: &str,
    tasks: &HashMap<String, Arc<TaskSnapshot>>,
) -> Result<(Vec<String>, std::collections::BTreeMap<String, ha_types::DependencyRequirement>), String> {
    let mut next_deps: Vec<String> = Vec::new();
    let seed = replace_deps.unwrap_or(current_deps);
    for raw in seed {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !next_deps.iter().any(|x| x == trimmed) {
            next_deps.push(trimmed.to_string());
        }
    }
    for raw in add_deps {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !next_deps.iter().any(|x| x == trimmed) {
            next_deps.push(trimmed.to_string());
        }
    }
    if !remove_deps.is_empty() {
        let rm_set: HashSet<&str> = remove_deps.iter().map(|s| s.trim()).collect();
        next_deps.retain(|d| !rm_set.contains(d.as_str()));
    }

    let mut next_reqs = current_reqs.clone();
    if let Some(updates) = req_updates {
        for (dep_id, req) in updates {
            let trimmed = dep_id.trim();
            if trimmed.is_empty() {
                continue;
            }
            if !next_deps.iter().any(|x| x == trimmed) {
                next_deps.push(trimmed.to_string());
            }
            next_reqs.insert(trimmed.to_string(), *req);
        }
    }
    next_reqs.retain(|k, _| next_deps.iter().any(|d| d == k));

    let parent_id = tasks
        .get(target_task_id)
        .and_then(|t| t.parent_task_id.as_deref());
    validate_task_wait_graph_admission(target_task_id, parent_id, &next_deps, tasks)?;
    validate_dependency_edges_for_dispatch(&next_deps, &next_reqs, tasks)?;
    Ok((next_deps, next_reqs))
}
