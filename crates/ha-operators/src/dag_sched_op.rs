use ha_types::{TaskSnapshot, TaskStage, TaskStatus};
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
}

/// Static dependency readiness rule shared by the scheduler and manager diagnosis.
/// A submitted result (`ReadyForReview`) does not satisfy an execution dependency; the
/// prerequisite must be formally accepted and closed as `Succeeded` first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DependencyReadiness {
    Waiting,
    Satisfied,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DependencyMilestone {
    Pending,
    Submitted,
    Succeeded,
    Accepted,
    Verified,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DependencyMilestoneFact {
    Pending,
    Submitted,
    Succeeded,
    Accepted,
    Verified,
    Failed,
}

#[derive(Debug, Clone, Copy, Default)]
struct DependencyMilestoneFacts {
    pending: bool,
    submitted: bool,
    succeeded: bool,
    accepted: bool,
    verified: bool,
    failed: bool,
}

impl DependencyMilestoneFacts {
    fn matches(self, fact: DependencyMilestoneFact) -> bool {
        match fact {
            DependencyMilestoneFact::Pending => self.pending,
            DependencyMilestoneFact::Submitted => self.submitted,
            DependencyMilestoneFact::Succeeded => self.succeeded,
            DependencyMilestoneFact::Accepted => self.accepted,
            DependencyMilestoneFact::Verified => self.verified,
            DependencyMilestoneFact::Failed => self.failed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DependencyMilestoneRule {
    pub fact: DependencyMilestoneFact,
    pub op: DependencyMilestone,
}

// @table:decisions object=DependencyMilestone module=dag_sched_op
pub const DEPENDENCY_MILESTONE_TABLE: &[DependencyMilestoneRule] = &[
    DependencyMilestoneRule { fact: DependencyMilestoneFact::Failed, op: DependencyMilestone::Failed },
    DependencyMilestoneRule { fact: DependencyMilestoneFact::Submitted, op: DependencyMilestone::Submitted },
    DependencyMilestoneRule { fact: DependencyMilestoneFact::Verified, op: DependencyMilestone::Verified },
    DependencyMilestoneRule { fact: DependencyMilestoneFact::Accepted, op: DependencyMilestone::Accepted },
    DependencyMilestoneRule { fact: DependencyMilestoneFact::Succeeded, op: DependencyMilestone::Succeeded },
    DependencyMilestoneRule { fact: DependencyMilestoneFact::Pending, op: DependencyMilestone::Pending },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DependencyEdgeRule {
    pub state: ha_types::DependencyRequirement,
    pub fact: DependencyMilestone,
    pub op: DependencyReadiness,
}

// @table:decisions object=TaskDependencyEdge module=dag_sched_op
pub const DEPENDENCY_EDGE_READINESS_TABLE: &[DependencyEdgeRule] = &[
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Submitted, fact: DependencyMilestone::Pending, op: DependencyReadiness::Waiting },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Accepted, fact: DependencyMilestone::Pending, op: DependencyReadiness::Waiting },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Accepted, fact: DependencyMilestone::Submitted, op: DependencyReadiness::Waiting },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Accepted, fact: DependencyMilestone::Succeeded, op: DependencyReadiness::Waiting },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Verified, fact: DependencyMilestone::Pending, op: DependencyReadiness::Waiting },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Verified, fact: DependencyMilestone::Submitted, op: DependencyReadiness::Waiting },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Verified, fact: DependencyMilestone::Succeeded, op: DependencyReadiness::Waiting },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Verified, fact: DependencyMilestone::Accepted, op: DependencyReadiness::Waiting },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::LegacySuccess, fact: DependencyMilestone::Pending, op: DependencyReadiness::Waiting },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::LegacySuccess, fact: DependencyMilestone::Submitted, op: DependencyReadiness::Waiting },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Submitted, fact: DependencyMilestone::Submitted, op: DependencyReadiness::Satisfied },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Submitted, fact: DependencyMilestone::Succeeded, op: DependencyReadiness::Satisfied },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Submitted, fact: DependencyMilestone::Accepted, op: DependencyReadiness::Satisfied },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Submitted, fact: DependencyMilestone::Verified, op: DependencyReadiness::Satisfied },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Accepted, fact: DependencyMilestone::Accepted, op: DependencyReadiness::Satisfied },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Accepted, fact: DependencyMilestone::Verified, op: DependencyReadiness::Satisfied },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Verified, fact: DependencyMilestone::Verified, op: DependencyReadiness::Satisfied },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::LegacySuccess, fact: DependencyMilestone::Succeeded, op: DependencyReadiness::Satisfied },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::LegacySuccess, fact: DependencyMilestone::Accepted, op: DependencyReadiness::Satisfied },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::LegacySuccess, fact: DependencyMilestone::Verified, op: DependencyReadiness::Satisfied },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Submitted, fact: DependencyMilestone::Failed, op: DependencyReadiness::Failed },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Accepted, fact: DependencyMilestone::Failed, op: DependencyReadiness::Failed },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Verified, fact: DependencyMilestone::Failed, op: DependencyReadiness::Failed },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::LegacySuccess, fact: DependencyMilestone::Failed, op: DependencyReadiness::Failed },
];

/// Applies one edge's declared completion requirement to the upstream Journal projection.
pub fn dependency_edge_readiness(
    prerequisite: &TaskSnapshot,
    requirement: ha_types::DependencyRequirement,
) -> DependencyReadiness {
    let succeeded = prerequisite.status == TaskStatus::Succeeded;
    let failed = matches!(prerequisite.status, TaskStatus::Failed | TaskStatus::Stopped);
    let submitted = prerequisite.status == TaskStatus::ReadyForReview;
    let verified = succeeded
        && prerequisite.stage == Some(TaskStage::Closed)
        && prerequisite.delivery_outcome == Some(ha_types::DeliveryOutcome::VerifiedDelivered);
    let accepted = succeeded
        && prerequisite.accepted_delivery_event_id.is_some()
        && prerequisite.accepted_delivery_version.is_some();
    let milestone_facts = DependencyMilestoneFacts {
        pending: !failed && !submitted && !succeeded,
        submitted,
        succeeded,
        accepted,
        verified,
        failed,
    };
    let milestone = routecodex_v3_fsm::ordered(DEPENDENCY_MILESTONE_TABLE, |rule| {
        milestone_facts.matches(rule.fact)
    })
    .map(|rule| rule.op)
    .expect("dependency milestone table must cover every normalized fact set");
    routecodex_v3_fsm::select(DEPENDENCY_EDGE_READINESS_TABLE, |rule| {
        rule.state == requirement && rule.fact == milestone
    })
    .map(|rule| rule.op)
    .expect("dependency readiness table must define every requirement and milestone")
}

/// Unified pre-creation Wait-For Graph admission check (Contract 4 / Direction A Responsibility 7):
/// Unifies THREE execution/acceptance wait edges into one directed Wait-For Graph (`A -> B` means `A` waits on `B`):
/// 1. Explicit execution dependency edges: `T -> dep` for every `dep` in `T.depends_on` (including
///    `deliveryMode="queue"` order dependencies already lowered into `depends_on`) on non-archived,
///    non-closed, non-terminal tasks, plus `new_task_id -> depends_on`.
/// 2. Reverse parent-acceptance wait edges: `Parent -> Child` for every non-archived, non-closed `Parent`
///    and every non-archived, non-closed, non-terminal `Child` (`Parent` cannot settle/close while `Child`
///    is in flight), plus `parent_task_id -> new_task_id`.
/// 3. Self-loop and missing-target guards on `depends_on`.
///
/// Rejects any mutual wait cycle (1-hop `Child dependsOn Parent`, N-hop `Child dependsOn Ancestor`,
/// `queue` `afterTaskId` pointing to `Parent`/`Ancestor`, or general multi-task cycle) BEFORE task creation.
pub fn validate_task_wait_graph_admission(
    new_task_id: &str,
    parent_task_id: Option<&str>,
    depends_on: &[String],
    existing: &HashMap<String, TaskSnapshot>,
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
    if let Some(pid) = parent_task_id.map(str::trim).filter(|s| !s.is_empty()) {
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
    for (id, snap) in existing {
        if snap.archived || snap.stage == Some(TaskStage::Closed) {
            continue;
        }
        if !snap.status.is_terminal() {
            for dep in &snap.depends_on {
                if let Some(dep_snap) = existing.get(dep) {
                    if !dep_snap.archived
                        && dep_snap.stage != Some(TaskStage::Closed)
                        && !dep_snap.status.is_terminal()
                    {
                        adj.entry(id.as_str()).or_default().push(dep.as_str());
                    }
                }
            }
            // Active child holds a reverse acceptance wait edge from its open parent (`Parent -> Child`)
            if let Some(pid) = snap.parent_task_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                if let Some(parent_snap) = existing.get(pid) {
                    if !parent_snap.archived && parent_snap.stage != Some(TaskStage::Closed) {
                        adj.entry(pid).or_default().push(id.as_str());
                    }
                }
            }
        }
    }

    let candidate_id = if tid.is_empty() { "__candidate_new_task__" } else { tid };
    for dep in depends_on {
        adj.entry(candidate_id).or_default().push(dep.as_str());
    }
    if let Some(pid) = parent_task_id.map(str::trim).filter(|s| !s.is_empty()) {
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

/// Validates that all `depends_on` references exist and adding `new_task_id -> depends_on`
/// introduces no cycle in the unified task Wait-For Graph.
pub fn validate_dag_dependencies(
    new_task_id: Option<&str>,
    depends_on: &[String],
    existing: &HashMap<String, TaskSnapshot>,
) -> Result<(), String> {
    if depends_on.is_empty() {
        return Ok(());
    }
    let parent_for_existing = new_task_id
        .and_then(|tid| existing.get(tid))
        .and_then(|s| s.parent_task_id.as_deref());
    validate_task_wait_graph_admission(
        new_task_id.unwrap_or(""),
        parent_for_existing,
        depends_on,
        existing,
    )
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
/// and upstream dependency failures.
pub fn summarize_dag_state(tasks: &HashMap<String, TaskSnapshot>, active_ids: &HashSet<String>) -> DagSummary {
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
                .filter(|d| tasks.get(*d).map(|dep| dependency_edge_readiness(dep,
                    snap.dependency_requirements.get(*d).copied().unwrap_or_default()) == DependencyReadiness::Failed).unwrap_or(true))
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
                    .map(|dep| dependency_edge_readiness(dep,
                        snap.dependency_requirements.get(d).copied().unwrap_or_default()) == DependencyReadiness::Satisfied)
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeStateCounts {
    pub total: usize,
    pub running: usize,
    pub queued: usize,
    pub ready_for_review: usize,
    pub waiting: usize,
    pub blocked: usize,
    pub stopped: usize,
    pub failed: usize,
    pub succeeded: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeTaskAnomaly {
    pub task_id: String,
    pub title: String,
    pub status: TaskStatus,
    pub kind: String,
    pub reason: String,
    pub recommended_action: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrioritizedRunnableTask {
    pub task_id: String,
    pub title: String,
    pub status: TaskStatus,
    pub bottleneck_score: usize,
    pub write_scope: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagerScopeDiagnosis {
    /// Step 1: Current state positioning across all non-archived tasks in scope.
    pub state_counts: ScopeStateCounts,
    pub live_active_ids: Vec<String>,
    pub available_slots: usize,
    /// Step 2: Actionable task state anomalies requiring manager repair.
    pub anomalies: Vec<ScopeTaskAnomaly>,
    /// Step 3: Priority-ordered runnable/resumable tasks (bottleneck-first, FIFO tie-break).
    pub prioritized_runnable: Vec<PrioritizedRunnableTask>,
    /// Step 4: Priority-ordered runnable batch capped by `available_slots`.
    pub concurrent_batch_ids: Vec<String>,
}

/// Deterministic 4-step Manager Startup & Recovery Diagnosis operator:
/// 1. Locate current state across all tasks in scope.
/// 2. Detect actionable state anomalies with explicit repair actions.
/// 3. Rank runnable/resumable tasks by DAG bottleneck score and FIFO order.
/// 4. Select runnable tasks up to `available_slots`; path suggestions do not imply dependencies.
pub fn diagnose_manager_scope(
    tasks: &HashMap<String, TaskSnapshot>,
    active_ids: &HashSet<String>,
    queued_ids: &HashSet<String>,
    available_slots: usize,
) -> ManagerScopeDiagnosis {
    let mut state_counts = ScopeStateCounts::default();
    let mut anomalies = Vec::new();
    let mut runnable_candidates: Vec<(usize, String, TaskSnapshot)> = Vec::new();
    let mut live_active_ids = Vec::new();

    for snap in tasks.values() {
        if snap.archived {
            continue;
        }
        state_counts.total += 1;
        let is_active = active_ids.contains(&snap.task_id);
        let is_queued = queued_ids.contains(&snap.task_id);
        let is_closed = snap.stage == Some(TaskStage::Closed);
        if is_active {
            live_active_ids.push(snap.task_id.clone());
        }
        match snap.status {
            TaskStatus::Running => state_counts.running += 1,
            TaskStatus::Queued | TaskStatus::Created => state_counts.queued += 1,
            TaskStatus::ReadyForReview => state_counts.ready_for_review += 1,
            TaskStatus::Waiting => state_counts.waiting += 1,
            TaskStatus::Blocked => state_counts.blocked += 1,
            TaskStatus::Stopped => state_counts.stopped += 1,
            TaskStatus::Failed => state_counts.failed += 1,
            TaskStatus::Succeeded => state_counts.succeeded += 1,
        }
        if is_closed {
            continue;
        }

        // Step 2: Detect actionable state anomalies
        if matches!(snap.status, TaskStatus::Running | TaskStatus::Queued) && !is_active && !is_queued {
            anomalies.push(ScopeTaskAnomaly {
                task_id: snap.task_id.clone(),
                title: snap.title.clone(),
                status: snap.status,
                kind: "stale_running_not_in_pool".into(),
                reason: "持久化状态为运行/排队中，但当前不在活跃执行池或队列中".into(),
                recommended_action: format!(
                    "核查进度后调用 task.resume(taskId=\"{}\") 恢复执行或 task.close(taskId=\"{}\") 收口",
                    snap.task_id, snap.task_id
                ),
            });
        } else if snap.status == TaskStatus::ReadyForReview {
            if let Some(pid) = snap.parent_task_id.as_deref() {
                let parent_terminal = tasks
                    .get(pid)
                    .map(|p| {
                        p.archived
                            || p.stage == Some(TaskStage::Closed)
                            || p.status.is_terminal()
                    })
                    .unwrap_or(true);
                if parent_terminal {
                    anomalies.push(ScopeTaskAnomaly {
                        task_id: snap.task_id.clone(),
                        title: snap.title.clone(),
                        status: snap.status,
                        kind: "orphan_ready_for_review".into(),
                        reason: format!("父任务 {pid} 已终结或不存在，子任务残留待验收"),
                        recommended_action: format!(
                            "调用 task.close(taskId=\"{}\", outcome=\"succeeded\", summary=\"父任务已终结，清理残留待验收子任务\")",
                            snap.task_id
                        ),
                    });
                }
            } else if !is_active && !is_queued {
                anomalies.push(ScopeTaskAnomaly {
                    task_id: snap.task_id.clone(),
                    title: snap.title.clone(),
                    status: snap.status,
                    kind: "unreviewed_top_level_ready_for_review".into(),
                    reason: "顶层任务处于待验收状态且无活跃收口轮次".into(),
                    recommended_action: format!(
                        "验收回执后调用 task.close(taskId=\"{}\", outcome=\"succeeded\") 或 ask.user(question, options)",
                        snap.task_id
                    ),
                });
            }
        } else if snap.status == TaskStatus::Stopped && !is_active && !is_queued {
            anomalies.push(ScopeTaskAnomaly {
                task_id: snap.task_id.clone(),
                title: snap.title.clone(),
                status: snap.status,
                kind: "stopped_unclosed_task".into(),
                reason: "任务中断停止但尚未关闭，可能因重启或中断遗留".into(),
                recommended_action: format!(
                    "确认是否需要继续：调用 task.resume(taskId=\"{}\") 恢复或 task.close(taskId=\"{}\", outcome=\"stopped\") 关闭",
                    snap.task_id, snap.task_id
                ),
            });
        }

        // Upstream failure block check for queued/created/stopped tasks
        let failed_deps: Vec<String> = snap
            .depends_on
            .iter()
            .filter(|d| {
                tasks
                    .get(*d)
                    .map(|dep| dependency_edge_readiness(
                        dep,
                        snap.dependency_requirements.get(*d).copied().unwrap_or_default(),
                    ) == DependencyReadiness::Failed)
                    .unwrap_or(true)
            })
            .cloned()
            .collect();
        if !failed_deps.is_empty()
            && matches!(snap.status, TaskStatus::Created | TaskStatus::Queued | TaskStatus::Stopped)
        {
            anomalies.push(ScopeTaskAnomaly {
                task_id: snap.task_id.clone(),
                title: snap.title.clone(),
                status: snap.status,
                kind: "blocked_by_failed_upstream".into(),
                reason: format!("前置依赖任务异常/失败：{}", failed_deps.join(", ")),
                recommended_action: format!(
                    "先修复或重试前置任务 {}，或关闭受阻下游 task.close(taskId=\"{}\")",
                    failed_deps.join(", "),
                    snap.task_id
                ),
            });
            continue;
        }

        // Step 3: Collect runnable/resumable tasks with satisfied dependencies
        let is_runnable_status = matches!(
            snap.status,
            TaskStatus::Created | TaskStatus::Queued | TaskStatus::Stopped
        ) || (snap.status == TaskStatus::Running && !is_active && !is_queued);
        if is_runnable_status && !is_active {
            let deps_ok = snap.depends_on.iter().all(|d| {
                tasks
                    .get(d)
                    .map(|dep| dependency_edge_readiness(dep,
                        snap.dependency_requirements.get(d).copied().unwrap_or_default()) == DependencyReadiness::Satisfied)
                    .unwrap_or(false)
            });
            if deps_ok {
                let score = bottleneck_score(&snap.task_id, tasks);
                runnable_candidates.push((score, snap.created_at.clone(), snap.clone()));
            }
        }
    }

    live_active_ids.sort();
    anomalies.sort_by(|a, b| a.kind.cmp(&b.kind).then(a.task_id.cmp(&b.task_id)));
    runnable_candidates.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then(a.1.cmp(&b.1))
            .then(a.2.task_id.cmp(&b.2.task_id))
    });

    let prioritized_runnable: Vec<PrioritizedRunnableTask> = runnable_candidates
        .iter()
        .map(|(score, _, s)| PrioritizedRunnableTask {
            task_id: s.task_id.clone(),
            title: s.title.clone(),
            status: s.status,
            bottleneck_score: *score,
            write_scope: s.write_scope.clone(),
        })
        .collect();

    // Step 4: Priority-ordered runnable tasks up to available capacity. Actual handoff order
    // comes from `depends_on`; writeScope remains a responsibility suggestion.
    let mut concurrent_batch_ids = Vec::new();
    let max_batch = available_slots;
    for (_, _, snap) in &runnable_candidates {
        if concurrent_batch_ids.len() >= max_batch {
            break;
        }
        concurrent_batch_ids.push(snap.task_id.clone());
    }

    ManagerScopeDiagnosis {
        state_counts,
        live_active_ids,
        available_slots,
        anomalies,
        prioritized_runnable,
        concurrent_batch_ids,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_task(id: &str, status: TaskStatus, stage: Option<TaskStage>) -> TaskSnapshot {
        let mut snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": id,
            "title": id,
            "directive": id,
            "ownerEpoch": 1,
            "status": status,
            "stage": stage,
            "turnCount": 1,
            "createdAt": format!("2026-12-04T00:00:{:02}Z", id.len().min(59)),
            "updatedAt": "2026-12-04T00:01:00Z",
        }))
        .expect("valid TaskSnapshot JSON");
        snap.status = status;
        snap.stage = stage;
        snap
    }

    #[test]
    fn dependency_readiness_table_covers_each_requirement_and_milestone_once() {
        let requirements = [
            ha_types::DependencyRequirement::Submitted,
            ha_types::DependencyRequirement::Accepted,
            ha_types::DependencyRequirement::Verified,
            ha_types::DependencyRequirement::LegacySuccess,
        ];
        let milestones = [
            DependencyMilestone::Pending,
            DependencyMilestone::Submitted,
            DependencyMilestone::Succeeded,
            DependencyMilestone::Accepted,
            DependencyMilestone::Verified,
            DependencyMilestone::Failed,
        ];

        assert_eq!(DEPENDENCY_EDGE_READINESS_TABLE.len(), requirements.len() * milestones.len());
        for requirement in requirements {
            for milestone in milestones {
                assert!(
                    routecodex_v3_fsm::select(DEPENDENCY_EDGE_READINESS_TABLE, |rule| {
                        rule.state == requirement && rule.fact == milestone
                    })
                    .is_some(),
                    "missing dependency readiness row for {requirement:?} at {milestone:?}"
                );
            }
        }
    }

    #[test]
    fn unified_wait_graph_rejects_child_reverse_depending_on_parent_or_ancestor() {
        let mut tasks = HashMap::new();
        let root = make_task("t-root", TaskStatus::Running, Some(TaskStage::Executing));
        let mut parent = make_task("t-parent", TaskStatus::Running, Some(TaskStage::Executing));
        parent.parent_task_id = Some("t-root".into());
        let mut sibling = make_task("t-sibling", TaskStatus::Queued, Some(TaskStage::Executing));
        sibling.parent_task_id = Some("t-parent".into());
        tasks.insert(root.task_id.clone(), root);
        tasks.insert(parent.task_id.clone(), parent);
        tasks.insert(sibling.task_id.clone(), sibling);

        // Direct child -> parent cycle rejected
        assert!(validate_task_wait_graph_admission(
            "t-child",
            Some("t-parent"),
            &["t-parent".into()],
            &tasks,
        )
        .is_err());

        // 2-hop child -> root ancestor cycle rejected
        assert!(validate_task_wait_graph_admission(
            "t-child",
            Some("t-parent"),
            &["t-root".into()],
            &tasks,
        )
        .is_err());

        // Valid sibling dependency allowed
        assert!(validate_task_wait_graph_admission(
            "t-child",
            Some("t-parent"),
            &["t-sibling".into()],
            &tasks,
        )
        .is_ok());
    }

    #[test]
    fn diagnose_manager_scope_covers_all_four_steps() {
        let mut tasks = HashMap::new();
        // 1. Terminal parent + orphaned ReadyForReview child
        let parent_done = make_task("t-parent-done", TaskStatus::Succeeded, Some(TaskStage::Closed));
        let mut orphan_child = make_task("t-orphan-rfr", TaskStatus::ReadyForReview, Some(TaskStage::ReadyForReview));
        orphan_child.parent_task_id = Some("t-parent-done".into());
        // 2. Top-level unreviewed ReadyForReview task
        let top_rfr = make_task("t-top-rfr", TaskStatus::ReadyForReview, Some(TaskStage::ReadyForReview));
        // 3. Stale running task missing from live active/queue pool (bottleneck for t-down)
        let mut stale_run = make_task("t-stale-run", TaskStatus::Running, Some(TaskStage::Executing));
        stale_run.write_scope = vec!["src/a.rs".into()];
        let mut downstream = make_task("t-downstream", TaskStatus::Queued, Some(TaskStage::Executing));
        downstream.depends_on = vec!["t-stale-run".into()];
        // 4. Two stopped tasks: one conflicts with t-stale-run on src/a.rs, one is disjoint on src/b.rs
        let mut stopped_conflict = make_task("t-stop-conflict", TaskStatus::Stopped, Some(TaskStage::Executing));
        stopped_conflict.write_scope = vec!["src/a.rs".into()];
        let mut stopped_disjoint = make_task("t-stop-disjoint", TaskStatus::Stopped, Some(TaskStage::Executing));
        stopped_disjoint.write_scope = vec!["src/b.rs".into()];

        for t in [parent_done, orphan_child, top_rfr, stale_run, downstream, stopped_conflict, stopped_disjoint] {
            tasks.insert(t.task_id.clone(), t);
        }

        let diag = diagnose_manager_scope(&tasks, &HashSet::new(), &HashSet::new(), 3);
        // Step 1: state counts
        assert_eq!(diag.state_counts.total, 7);
        assert_eq!(diag.state_counts.ready_for_review, 2);
        assert_eq!(diag.state_counts.stopped, 2);
        // Step 2: anomalies include orphan_ready_for_review, unreviewed_top_level_ready_for_review, stale_running_not_in_pool, stopped_unclosed_task
        assert!(diag.anomalies.iter().any(|a| a.task_id == "t-orphan-rfr" && a.kind == "orphan_ready_for_review"));
        assert!(diag.anomalies.iter().any(|a| a.task_id == "t-top-rfr" && a.kind == "unreviewed_top_level_ready_for_review"));
        assert!(diag.anomalies.iter().any(|a| a.task_id == "t-stale-run" && a.kind == "stale_running_not_in_pool"));
        assert!(diag.anomalies.iter().any(|a| a.task_id == "t-stop-disjoint" && a.kind == "stopped_unclosed_task"));
        // Step 3: t-stale-run is ranked #1 because it has downstream bottleneck_score = 1
        assert_eq!(diag.prioritized_runnable[0].task_id, "t-stale-run");
        assert_eq!(diag.prioritized_runnable[0].bottleneck_score, 1);
        // Step 4: path suggestions do not filter otherwise runnable tasks from the batch.
        assert!(diag.concurrent_batch_ids.contains(&"t-stale-run".to_string()));
        assert!(diag.concurrent_batch_ids.contains(&"t-stop-disjoint".to_string()));
        assert!(diag.concurrent_batch_ids.contains(&"t-stop-conflict".to_string()));
    }

    #[test]
    fn submitted_dependency_waits_for_formal_acceptance() {
        let mut upstream = make_task(
            "t-submitted",
            TaskStatus::ReadyForReview,
            Some(TaskStage::ReadyForReview),
        );
        let mut downstream = make_task(
            "t-dependent",
            TaskStatus::Queued,
            Some(TaskStage::Executing),
        );
        downstream.depends_on = vec![upstream.task_id.clone()];
        let mut tasks = HashMap::new();
        tasks.insert(upstream.task_id.clone(), upstream.clone());
        tasks.insert(downstream.task_id.clone(), downstream.clone());
        let submitted = summarize_dag_state(&tasks, &HashSet::new());
        assert!(!submitted.ready_ids.contains(&downstream.task_id));
        assert!(!submitted.blocked_by_failure.iter().any(|b| b.task_id == downstream.task_id));

        let diagnosis_while_submitted =
            diagnose_manager_scope(&tasks, &HashSet::new(), &HashSet::new(), 2);
        assert!(!diagnosis_while_submitted
            .prioritized_runnable
            .iter()
            .any(|task| task.task_id == downstream.task_id));
        assert!(!diagnosis_while_submitted
            .concurrent_batch_ids
            .contains(&downstream.task_id));

        upstream.status = TaskStatus::Succeeded;
        upstream.stage = Some(TaskStage::Closed);
        tasks.insert(upstream.task_id.clone(), upstream);
        let accepted = summarize_dag_state(&tasks, &HashSet::new());
        assert!(accepted.ready_ids.contains(&downstream.task_id));
        let diagnosis_after_acceptance =
            diagnose_manager_scope(&tasks, &HashSet::new(), &HashSet::new(), 2);
        assert!(diagnosis_after_acceptance
            .prioritized_runnable
            .iter()
            .any(|task| task.task_id == downstream.task_id));
    }

    #[test]
    fn per_edge_submitted_accepted_and_verified_rules_are_distinct() {
        let mut prerequisite = make_task(
            "t-prerequisite",
            TaskStatus::ReadyForReview,
            Some(TaskStage::ReadyForReview),
        );
        assert_eq!(dependency_edge_readiness(&prerequisite, ha_types::DependencyRequirement::Submitted), DependencyReadiness::Satisfied);
        assert_eq!(dependency_edge_readiness(&prerequisite, ha_types::DependencyRequirement::Accepted), DependencyReadiness::Waiting);
        assert_eq!(dependency_edge_readiness(&prerequisite, ha_types::DependencyRequirement::Verified), DependencyReadiness::Waiting);
        let mut downstream = make_task("t-downstream-edge", TaskStatus::Queued, Some(TaskStage::Executing));
        downstream.depends_on = vec![prerequisite.task_id.clone()];
        downstream.dependency_requirements.insert(prerequisite.task_id.clone(), ha_types::DependencyRequirement::Accepted);
        let mut tasks = HashMap::from([
            (prerequisite.task_id.clone(), prerequisite.clone()),
            (downstream.task_id.clone(), downstream.clone()),
        ]);
        assert!(!summarize_dag_state(&tasks, &HashSet::new()).ready_ids.contains(&downstream.task_id));
        downstream.dependency_requirements.insert(prerequisite.task_id.clone(), ha_types::DependencyRequirement::Submitted);
        tasks.insert(downstream.task_id.clone(), downstream.clone());
        assert!(summarize_dag_state(&tasks, &HashSet::new()).ready_ids.contains(&downstream.task_id));

        prerequisite.status = TaskStatus::Succeeded;
        prerequisite.stage = Some(TaskStage::Closed);
        prerequisite.accepted_delivery_event_id = Some("checkpoint-1".into());
        prerequisite.accepted_delivery_version = Some(3);
        prerequisite.delivery_outcome = Some(ha_types::DeliveryOutcome::ExecutedPendingReview);
        assert_eq!(dependency_edge_readiness(&prerequisite, ha_types::DependencyRequirement::Accepted), DependencyReadiness::Satisfied);
        assert_eq!(dependency_edge_readiness(&prerequisite, ha_types::DependencyRequirement::Verified), DependencyReadiness::Waiting);
        downstream.dependency_requirements.insert(prerequisite.task_id.clone(), ha_types::DependencyRequirement::Accepted);
        tasks.insert(prerequisite.task_id.clone(), prerequisite.clone());
        tasks.insert(downstream.task_id.clone(), downstream.clone());
        assert!(summarize_dag_state(&tasks, &HashSet::new()).ready_ids.contains(&downstream.task_id));
        downstream.dependency_requirements.insert(prerequisite.task_id.clone(), ha_types::DependencyRequirement::Verified);
        prerequisite.delivery_outcome = Some(ha_types::DeliveryOutcome::ExecutedPendingReview);
        tasks.insert(prerequisite.task_id.clone(), prerequisite.clone());
        tasks.insert(downstream.task_id.clone(), downstream.clone());
        assert!(!summarize_dag_state(&tasks, &HashSet::new()).ready_ids.contains(&downstream.task_id));

        prerequisite.stage = Some(TaskStage::Executing);
        prerequisite.delivery_outcome = Some(ha_types::DeliveryOutcome::VerifiedDelivered);
        assert_eq!(dependency_edge_readiness(&prerequisite, ha_types::DependencyRequirement::Verified), DependencyReadiness::Waiting,
            "a submitted verified-delivery label is not formal closure evidence");
        prerequisite.stage = Some(TaskStage::Closed);
        assert_eq!(dependency_edge_readiness(&prerequisite, ha_types::DependencyRequirement::Verified), DependencyReadiness::Satisfied);
        tasks.insert(prerequisite.task_id.clone(), prerequisite);
        tasks.insert(downstream.task_id.clone(), downstream.clone());
        assert!(summarize_dag_state(&tasks, &HashSet::new()).ready_ids.contains(&downstream.task_id));
    }
}
