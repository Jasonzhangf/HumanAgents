use std::sync::Arc;
use super::*;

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
    tasks: &HashMap<String, Arc<TaskSnapshot>>,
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

        // Upstream failure / dead-producer block check for queued/created/stopped tasks
        let failed_dep_plans: Vec<(String, DependencyWaitReason, String)> = snap
            .depends_on
            .iter()
            .filter_map(|d| {
                let req = snap.dependency_requirements.get(d).copied().unwrap_or_default();
                let dep_opt = tasks.get(d);
                let plan = evaluate_dependency_wait_edge_in_scope(dep_opt.map(|v| v.as_ref()), req, tasks).ok()?;
                if plan.readiness == DependencyReadiness::Failed {
                    let owner = resolve_dependency_recovery_owner(dep_opt.map(|v| v.as_ref()), snap)
                        .map(|(_, k)| k)
                        .unwrap_or_else(|_| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
                    Some((d.clone(), plan.wait_reason, owner))
                } else {
                    None
                }
            })
            .collect();
        if !failed_dep_plans.is_empty()
            && matches!(snap.status, TaskStatus::Created | TaskStatus::Queued | TaskStatus::Stopped)
        {
            let failed_deps: Vec<String> = failed_dep_plans.iter().map(|(id, _, _)| id.clone()).collect();
            let has_dead_producer = failed_dep_plans
                .iter()
                .any(|(_, reason, _)| *reason == DependencyWaitReason::UpstreamTerminalWithoutProducer);
            let recovery_owners: Vec<String> = failed_dep_plans
                .iter()
                .map(|(_, _, owner)| owner.clone())
                .collect();
            anomalies.push(ScopeTaskAnomaly {
                task_id: snap.task_id.clone(),
                title: snap.title.clone(),
                status: snap.status,
                kind: if has_dead_producer {
                    "blocked_by_unrecoverable_upstream".into()
                } else {
                    "blocked_by_failed_upstream".into()
                },
                reason: if has_dead_producer {
                    format!(
                        "前置依赖已终结且无后续事实生产者（{}），恢复责任人：{}",
                        failed_deps.join(", "),
                        recovery_owners.join(", ")
                    )
                } else {
                    format!("前置依赖任务异常/失败：{}", failed_deps.join(", "))
                },
                recommended_action: format!(
                    "由责任人（{}）重开/补齐前置任务 {}，或关闭受阻下游 task.close(taskId=\"{}\")",
                    recovery_owners.join(", "),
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
                let req = snap.dependency_requirements.get(d).copied().unwrap_or_default();
                evaluate_dependency_wait_edge_in_scope(tasks.get(d).map(|v| v.as_ref()), req, tasks)
                    .map(|plan| plan.readiness == DependencyReadiness::Satisfied)
                    .unwrap_or(false)
            });
            if deps_ok {
                let score = bottleneck_score(&snap.task_id, tasks);
                runnable_candidates.push((score, snap.created_at.clone(), snap.as_ref().clone()));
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
