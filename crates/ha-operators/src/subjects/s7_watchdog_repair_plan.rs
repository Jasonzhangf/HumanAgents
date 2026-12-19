//! S7 Watchdog Anomaly & Settlement Repair Planner (`S7_WATCHDOG_ANOMALY_REPAIR_PLAN`):
//! pure, single-pass 4-stage `#[appsdk_chip_compiler::compile_chips(typed)]` `CompositeChip`
//! circuit folding all runtime watchdog repair phases (including `DEAD_NODE_DISPOSITION_TABLE`
//! and `ORPHAN_TERMINAL_CLEANUP_TABLE` with causal in-memory closure simulation) over an
//! immutable state snapshot.
//!
//! Pipeline stages:
//!   `FoldOrphanAndAbnormalChildAlerts`
//!     -> `FoldSettledChildWavePlans`
//!     -> `FoldReadyForReviewWakePlans`
//!     -> `FoldTicketHolderWatchdogPlans`

use crate::shared_chips::{eval_shared_time_window, shared_task_lifecycle_flags};
use crate::dag_sched_op::{
    dependency_edge_readiness, evaluate_dead_node_disposition, evaluate_orphan_terminal_cleanup,
    DeadNodeDispositionAction, DeadNodeDispositionFacts, DependencyReadiness,
    OrphanTerminalCleanupAction, OrphanTerminalCleanupFacts, ORPHAN_ROOT_TERMINAL_GRACE_SECS,
};
use crate::fsm::{
    effective_execution_holder, evaluate_abnormal_child_alert,
    evaluate_child_wave_continuation_item, evaluate_child_wave_settlement,
    evaluate_orphan_live_pool_anomaly, evaluate_review_wakeup_candidate,
    evaluate_review_wakeup_retry_policy, evaluate_review_wakeup_route,
    evaluate_task_outcome_notification_table, evaluate_ticket_holder_watchdog,
    evaluate_watchdog_orphan_child_prune, format_holder_wake_marker,
    is_child_status_settled_for_wave, is_parent_eligible_for_child_wave_wakeup, is_provider_error,
    is_ticket_terminal, parse_holder_wake_marker, parse_review_wakeup_marker,
    AbnormalChildAlertAction, AbnormalChildAlertFacts, ChildWaveContinuationItemAction,
    ChildWaveContinuationItemFacts, ChildWaveSettlementAction, ChildWaveSettlementFacts,
    OrphanLivePoolAction, OrphanLivePoolFacts, ReviewWakeupCandidateAction,
    ReviewWakeupCandidateFacts, ReviewWakeupRetryAction, ReviewWakeupRetryFacts,
    ReviewWakeupRouteAction, TaskOutcomeNotifyAction, TaskOutcomeNotifyFacts,
    TaskOutcomeStatusBucket, TicketHolderWatchdogFacts, TicketHolderWatchdogOp,
    WatchdogOrphanChildPruneAction, WatchdogOrphanChildPruneFacts, ANOMALY_WAVE_FRESHNESS_SECS,
    HOLDER_WATCHDOG_GRACE_SECS, REVIEW_WAKEUP_RETRY_COOLDOWN_SECS,
};
use crate::fsm::task_fsm_op::task_waits_for_approval;
use crate::project_center_op::{
    evaluate_task_upstream_deps_shared, has_terminated_ancestor,
    is_upstream_dependency_failure_error_code,
};
use crate::status_projection_op::classify_task_status;
use appsdk_chip_compiler::compile_chips;
use chrono::{DateTime, TimeZone, Utc};
use ha_types::{
    agent_key_for_project, canonical_project_id, default_explicit_agent_for_project,
    is_global_project, ConsoleAgentRole, SubagentRole, TaskSnapshot, TaskStage, TaskStatus,
    TicketRecord, DEFAULT_CEO_AGENT_KEY,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Read-only snapshot context passed as `&WatchdogRepairContext` to `S7WatchdogAnomalyRepairPlan`.
pub struct WatchdogRepairContext<'a> {
    pub tasks: &'a HashMap<String, TaskSnapshot>,
    pub active: &'a HashSet<String>,
    pub queue: &'a [String],
    pub patrol_woken_parents: &'a HashMap<String, String>,
    pub registered_agents: &'a HashSet<String>,
    pub auto_dispatch_enabled_projects: &'a HashSet<String>,
    pub startup_gate_paused: bool,
    pub paused_agents: &'a HashSet<String>,
    pub paused_projects: &'a HashSet<String>,
    pub default_provider_id: Option<&'a str>,
    pub default_provider_circuit_open: bool,
    pub all_tickets: &'a [TicketRecord],
    pub is_shared_main_session: &'a dyn Fn(&TaskSnapshot) -> bool,
    pub resolve_fallback_explicit_hub: &'a dyn Fn(&TaskSnapshot) -> String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TicketHolderCandidateEligibilityRow {
    pub is_terminal: Option<bool>,
    pub has_active_parent_ticket: Option<bool>,
    pub is_bug_bound: Option<bool>,
    pub has_live_linked_task: Option<bool>,
    pub eligible: bool,
}

// @table:decisions object=TicketHolderCandidateEligibility module=s7_watchdog_repair_plan
pub const TICKET_HOLDER_CANDIDATE_ELIGIBILITY_TABLE: &[TicketHolderCandidateEligibilityRow] = &[
    TicketHolderCandidateEligibilityRow {
        is_terminal: Some(true),
        has_active_parent_ticket: None,
        is_bug_bound: None,
        has_live_linked_task: None,
        eligible: false,
    },
    TicketHolderCandidateEligibilityRow {
        is_terminal: Some(false),
        has_active_parent_ticket: Some(true),
        is_bug_bound: None,
        has_live_linked_task: None,
        eligible: false,
    },
    TicketHolderCandidateEligibilityRow {
        is_terminal: Some(false),
        has_active_parent_ticket: Some(false),
        is_bug_bound: Some(true),
        has_live_linked_task: None,
        eligible: false,
    },
    TicketHolderCandidateEligibilityRow {
        is_terminal: Some(false),
        has_active_parent_ticket: Some(false),
        is_bug_bound: Some(false),
        has_live_linked_task: Some(true),
        eligible: false,
    },
    TicketHolderCandidateEligibilityRow {
        is_terminal: Some(false),
        has_active_parent_ticket: Some(false),
        is_bug_bound: Some(false),
        has_live_linked_task: Some(false),
        eligible: true,
    },
];

/// Compact hot-port input (`16B`) for `S7WatchdogAnomalyRepairPlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchdogRepairPlanRequest {
    pub now_epoch_secs: i64,
    pub include_ticket_holders: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrphanLivePoolPlan {
    pub task_id: String,
    pub signature: String,
    pub holder: String,
    pub creator_to_notify: Option<String>,
    pub notice: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbnormalChildAlertPlan {
    pub child_task_id: String,
    pub parent_task_id: String,
    pub signature: String,
    pub target_agent: String,
    pub status: TaskStatus,
    pub notice: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeadNodeRebuildNotifyPlan {
    pub child_task_id: String,
    pub parent_task_id: String,
    pub target_agent: String,
    pub status: TaskStatus,
    pub dead_dep_ids: Vec<String>,
    pub signature: String,
    pub notice: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchdogAutoCloseReason {
    ForcedDeadNodeKill,
    OrphanTerminalAutoClose,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchdogForceCloseTaskPlan {
    pub task_id: String,
    pub title: String,
    pub turn_count: u64,
    pub needs_stopped_checkpoint: bool,
    pub close_outcome: &'static str,
    pub summary: &'static str,
    pub process_label: &'static str,
    pub reason: WatchdogAutoCloseReason,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveRequeueWavePlan {
    pub parent_task_id: String,
    pub signature: String,
    pub event_id: String,
    pub continuation_directive: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FullParentWaveWakePlan {
    pub parent_task_id: String,
    pub parent_project_id: Option<String>,
    pub signature: String,
    pub target_agent: String,
    pub child_count: usize,
    pub succeeded_count: usize,
    pub failed_count: usize,
    pub continuation_directive: String,
    pub progress_note: String,
    pub event_card: Value,
    pub human_summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadyForReviewWakePlan {
    pub task_id: String,
    pub project_id: Option<String>,
    pub signature: String,
    pub raw_owner: String,
    pub target_owner: String,
    pub owner_epoch: u64,
    pub is_orphan_fallback: bool,
    pub next_attempt: u32,
    pub delivery_event_id: String,
    pub recorded_at_epoch_secs: i64,
    pub review_directive: String,
    pub route_action: ReviewWakeupRouteAction,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HolderWakeTicketItem {
    pub ticket_id: String,
    pub new_wake_marker: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HolderWakeBatchPlan {
    pub holder: String,
    pub project_id: String,
    pub inbox_target: String,
    pub inbox_title: String,
    pub dedupe_key: String,
    pub first_ticket_id: Option<String>,
    pub recovery_directive: String,
    pub tickets: Vec<HolderWakeTicketItem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderErrorEscalationPlan {
    pub ticket_id: String,
    pub project_id: String,
    pub err_signature: String,
    pub holder: String,
    pub hit_task_id: String,
    pub task_title: String,
    pub provider_id: String,
    pub model: String,
    pub code: String,
    pub message: String,
}

/// Complete single-pass watchdog repair & settlement plan emitted by `S7WatchdogAnomalyRepairPlan`.
#[derive(Debug, Clone, Default)]
pub struct AdmittedWatchdogRepairBody {
    pub now_epoch_secs: i64,
    pub include_ticket_holders: bool,
    pub orphan_anomalies: Vec<OrphanLivePoolPlan>,
    pub abnormal_child_alerts: Vec<AbnormalChildAlertPlan>,
    pub dead_node_rebuild_alerts: Vec<DeadNodeRebuildNotifyPlan>,
    pub prune_orphan_child_ids: Vec<String>,
    pub auto_close_tasks: Vec<WatchdogForceCloseTaskPlan>,
    pub planned_closed_outcomes: HashMap<String, TaskStatus>,
    pub active_requeue_waves: Vec<ActiveRequeueWavePlan>,
    pub full_parent_wave_wakes: Vec<FullParentWaveWakePlan>,
    pub ready_for_review_wakes: Vec<ReadyForReviewWakePlan>,
    pub holder_wake_batches: Vec<HolderWakeBatchPlan>,
    pub provider_error_escalations: Vec<ProviderErrorEscalationPlan>,
    pub unknown_watchdog_anomalies: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct WatchdogStage1Port(pub Box<AdmittedWatchdogRepairBody>);
#[derive(Debug, Clone)]
pub struct WatchdogStage2Port(pub Box<AdmittedWatchdogRepairBody>);
#[derive(Debug, Clone)]
pub struct WatchdogStage3Port(pub Box<AdmittedWatchdogRepairBody>);
#[derive(Debug, Clone)]
pub struct AdmittedWatchdogRepairPlan(pub Box<AdmittedWatchdogRepairBody>);

/// Pure formatting of the child-wave continuation directive delivered to a woken parent task.
pub fn format_child_wave_continuation_directive(
    parent: &TaskSnapshot,
    kids: &[TaskSnapshot],
) -> (usize, usize, String) {
    let ok_cnt = kids
        .iter()
        .filter(|k| classify_task_status(k.status).is_child_wave_success)
        .count();
    let fail_cnt = kids.len() - ok_cnt;
    let child_lines: Vec<String> = kids
        .iter()
        .map(|k| {
            let sum: String = k
                .checkpoint
                .as_ref()
                .map(|c| c.summary.as_str())
                .unwrap_or("")
                .chars()
                .take(260)
                .collect();
            format!("- {} ({:?}): {} — {}", k.task_id, k.status, k.title, sum)
        })
        .collect();
    let continuation_directive = format!(
        "[子任务回执回收 · 自动唤醒继续推进]\n父任务「{}」（{}）本轮新结束 {} 个子任务（成功 {} / 异常 {}）：\n{}\n\n请立即：\n1. 按需调用 checkpoint.read 核对关键子任务细节；\n2. 调用 plan.update 勾选已完成步骤并更新后续计划；\n3. 若仍有未完成缺口或下一波并发任务请继续派发，若目标已全部收口则调用 turn.end 输出最终交付结论。",
        parent.title,
        parent.task_id,
        kids.len(),
        ok_cnt,
        fail_cnt,
        child_lines.join("\n")
    );
    (ok_cnt, fail_cnt, continuation_directive)
}

/// Step 1 (`s7_watchdog_anomaly_repair_plan`): folds Phase 1 (`ORPHAN_LIVE_POOL_ANOMALY_TABLE`),
/// Phase 1.5 (`ABNORMAL_CHILD_ALERT_TABLE`), tiered dead-node disposition (`DEAD_NODE_DISPOSITION_TABLE`),
/// and orphan terminal cleanup (`ORPHAN_TERMINAL_CLEANUP_TABLE`) with causal simulated closure map.
fn fold_orphan_and_abnormal_child_alerts(
    ctx: &WatchdogRepairContext<'_>,
    req: WatchdogRepairPlanRequest,
) -> Result<WatchdogStage1Port, String> {
    let queue_set: HashSet<&str> = ctx.queue.iter().map(String::as_str).collect();
    let now_utc = Utc
        .timestamp_opt(req.now_epoch_secs, 0)
        .single()
        .unwrap_or_else(Utc::now);
    let now_ms = now_utc.timestamp_millis().max(0) as u64;
    let orphan_grace_ms = (ORPHAN_ROOT_TERMINAL_GRACE_SECS.max(0) as u64).saturating_mul(1000);
    let is_past_grace = |ts_str: &str| {
        DateTime::parse_from_rfc3339(ts_str)
            .ok()
            .is_some_and(|ts| {
                let anchor_ms = ts.with_timezone(&Utc).timestamp_millis().max(0) as u64;
                eval_shared_time_window(now_ms, anchor_ms, orphan_grace_ms).expired
            })
    };

    let mut orphan_anomalies = Vec::new();
    let mut abnormal_child_alerts = Vec::new();
    let mut dead_node_rebuild_alerts = Vec::new();
    let mut prune_orphan_child_ids = Vec::new();
    let mut pruned_set: HashSet<String> = HashSet::new();
    let mut auto_close_tasks = Vec::new();
    let mut planned_closed_outcomes: HashMap<String, TaskStatus> = HashMap::new();

    let non_archived_ids: HashSet<&str> = ctx
        .tasks
        .values()
        .filter(|t| !t.archived)
        .map(|t| t.task_id.as_str())
        .collect();

    for t in ctx.tasks.values() {
        if t.archived {
            continue;
        }
        let parent_id = t
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let parent_opt = parent_id.and_then(|pid| ctx.tasks.get(pid));
        let parent_missing_or_archived = parent_id.is_some_and(|pid| !non_archived_ids.contains(pid));
        let parent_is_terminal_or_closed = parent_opt.is_some_and(|p| {
            p.archived
                || p.stage == Some(TaskStage::Closed)
                || shared_task_lifecycle_flags(p.status).is_failed_or_cancelled
                || has_terminated_ancestor(p, ctx.tasks)
        });
        let child_is_unsettled_execution = t.stage != Some(TaskStage::Closed)
            && matches!(
                t.status,
                TaskStatus::Created
                    | TaskStatus::Queued
                    | TaskStatus::Running
                    | TaskStatus::Waiting
                    | TaskStatus::Blocked
            );
        let child_is_zero_turn_prespawned_dead = t.turn_count == 0
            && !t.depends_on.is_empty()
            && shared_task_lifecycle_flags(t.status).is_failed_or_cancelled;
        match evaluate_watchdog_orphan_child_prune(WatchdogOrphanChildPruneFacts {
            is_child_task: parent_id.is_some(),
            parent_missing_or_archived,
            parent_is_terminal_or_closed,
            child_is_unsettled_execution,
            child_is_zero_turn_prespawned_dead,
            is_stale_past_grace: is_past_grace(&t.updated_at),
        }) {
            WatchdogOrphanChildPruneAction::PruneOrphanChild => {
                pruned_set.insert(t.task_id.clone());
                prune_orphan_child_ids.push(t.task_id.clone());
                continue;
            }
            WatchdogOrphanChildPruneAction::SuppressOrphanAlerts => {
                continue;
            }
            WatchdogOrphanChildPruneAction::Keep => {}
        }

        let in_active_or_queue =
            ctx.active.contains(&t.task_id) || queue_set.contains(t.task_id.as_str());
        let holder = t
            .current_owner
            .clone()
            .filter(|o| o != "user")
            .or_else(|| t.agent_key.clone())
            .unwrap_or_else(|| DEFAULT_CEO_AGENT_KEY.to_string());
        let orphan_sig = format!("anomaly:{}", t.task_id);
        let orphan_action = evaluate_orphan_live_pool_anomaly(OrphanLivePoolFacts {
            archived: t.archived,
            is_stage_closed: t.stage == Some(TaskStage::Closed),
            is_orphan_live_candidate: classify_task_status(t.status).is_orphan_live_candidate,
            in_active_or_queue,
            already_notified: ctx.patrol_woken_parents.contains_key(&orphan_sig),
            has_distinct_creator: t.creator_id.as_deref().is_some_and(|c| c != holder),
        });
        if matches!(
            orphan_action,
            OrphanLivePoolAction::NotifyHolderOnly | OrphanLivePoolAction::NotifyHolderAndCreator
        ) {
            let notice = format!(
                "[任务状态异常通知] 任务「{}」（{}）持久化状态为运行/排队中，但当前不在活跃执行池。请由派发者检查后决定调用 task.resume 恢复或重新派发。",
                t.title, t.task_id
            );
            let creator_to_notify = if orphan_action == OrphanLivePoolAction::NotifyHolderAndCreator
            {
                t.creator_id.clone()
            } else {
                None
            };
            orphan_anomalies.push(OrphanLivePoolPlan {
                task_id: t.task_id.clone(),
                signature: orphan_sig,
                holder,
                creator_to_notify,
                notice,
            });
        }

        let parent_pair = t
            .parent_task_id
            .as_ref()
            .and_then(|pid| ctx.tasks.get(pid).map(|p| (pid, p)));
        let has_open_parent =
            parent_pair.is_some_and(|(_, p)| !p.archived && p.stage != Some(TaskStage::Closed));
        let child_sig = format!("child-abnormal:{}:{:?}", t.task_id, t.status);
        let child_action = evaluate_abnormal_child_alert(AbnormalChildAlertFacts {
            child_archived: t.archived,
            is_abnormal_child_status: classify_task_status(t.status).is_abnormal_child_alert,
            has_open_parent,
            already_notified: ctx.patrol_woken_parents.contains_key(&child_sig),
        });
        if child_action == AbnormalChildAlertAction::AlertParentImmediate {
            if let Some((pid, parent)) = parent_pair {
                let target_agent = parent
                    .current_owner
                    .clone()
                    .or_else(|| parent.agent_key.clone())
                    .filter(|a| a != "user")
                    .unwrap_or_else(|| DEFAULT_CEO_AGENT_KEY.to_string());
                let st_label = classify_task_status(t.status)
                    .abnormal_child_label_zh
                    .unwrap_or("已失败");
                let notice = format!(
                    "[子任务异常通知 · 无需巡航] 子任务「{}」（{}）已变为「{st_label}」。请父任务（{pid}）立即检查并决定调用 task.resume 恢复、重派替代子任务，或将其收口。",
                    t.title, t.task_id
                );
                abnormal_child_alerts.push(AbnormalChildAlertPlan {
                    child_task_id: t.task_id.clone(),
                    parent_task_id: pid.clone(),
                    signature: child_sig,
                    target_agent,
                    status: t.status,
                    notice,
                });
            }
        }
    }

    // 1b. Tiered dead-node management (`DEAD_NODE_DISPOSITION_TABLE`)
    for t in ctx.tasks.values() {
        if t.archived || t.stage == Some(TaskStage::Closed) || pruned_set.contains(&t.task_id) {
            continue;
        }
        let live_parent = t
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|pid| ctx.tasks.get(pid))
            .filter(|p| {
                !p.archived
                    && p.stage != Some(TaskStage::Closed)
                    && !shared_task_lifecycle_flags(p.status).is_failed_or_cancelled
                    && !has_terminated_ancestor(p, ctx.tasks)
            });
        let has_live_parent = live_parent.is_some();
        let eval = evaluate_task_upstream_deps_shared(t, ctx.tasks, false, false);
        let is_upstream_dep_failure = t.status == TaskStatus::Failed
            && t.error
                .as_ref()
                .is_some_and(|e| is_upstream_dependency_failure_error_code(&e.code));
        let is_dead_node = eval.dead_producer || (!has_live_parent && is_upstream_dep_failure);
        let sig = format!("dead-node-rebuild:{}", t.task_id);
        let dispatcher_already_notified = ctx.patrol_woken_parents.contains_key(&sig);
        let Ok(action) = evaluate_dead_node_disposition(DeadNodeDispositionFacts {
            is_dead_node,
            has_live_parent,
            dispatcher_already_notified,
        }) else {
            continue;
        };
        match action {
            DeadNodeDispositionAction::Ignore => {}
            DeadNodeDispositionAction::NotifyDispatcherForRebuild => {
                if let Some(parent) = live_parent {
                    let target_agent = parent
                        .current_owner
                        .clone()
                        .or_else(|| parent.agent_key.clone())
                        .filter(|a| a != "user")
                        .unwrap_or_else(|| DEFAULT_CEO_AGENT_KEY.to_string());
                    let deps_desc = if eval.dead_dep_ids.is_empty() {
                        "前置依赖已失效".to_string()
                    } else {
                        eval.dead_dep_ids.join(", ")
                    };
                    let notice = format!(
                        "[死节点重建通知] 框架侦测到死节点「{}」（{}），失效前置依赖：[{deps_desc}]。请派发者任务（{}）立即检查并按当前最新事实实时重建（rebuild）替代任务。",
                        t.title, t.task_id, parent.task_id
                    );
                    dead_node_rebuild_alerts.push(DeadNodeRebuildNotifyPlan {
                        child_task_id: t.task_id.clone(),
                        parent_task_id: parent.task_id.clone(),
                        target_agent,
                        status: t.status,
                        dead_dep_ids: eval.dead_dep_ids,
                        signature: sig,
                        notice,
                    });
                }
            }
            DeadNodeDispositionAction::ForceKillOrphanDeadNode => {
                let (close_outcome, closed_status) = match t.status {
                    TaskStatus::Failed => ("failed", TaskStatus::Failed),
                    TaskStatus::Succeeded => ("succeeded", TaskStatus::Succeeded),
                    _ => ("stopped", TaskStatus::Stopped),
                };
                planned_closed_outcomes.insert(t.task_id.clone(), closed_status);
                auto_close_tasks.push(WatchdogForceCloseTaskPlan {
                    task_id: t.task_id.clone(),
                    title: t.title.clone(),
                    turn_count: t.turn_count,
                    needs_stopped_checkpoint: !shared_task_lifecycle_flags(t.status).is_terminal,
                    close_outcome,
                    summary: "死节点父任务不存在或已终结，框架强制终止并收口",
                    process_label: "死节点父任务不存在，强制收口",
                    reason: WatchdogAutoCloseReason::ForcedDeadNodeKill,
                });
            }
        }
    }

    // 1c. Orphan terminal node cleanup (`ORPHAN_TERMINAL_CLEANUP_TABLE`) over post-1b simulated tasks
    let simulated_tasks: Option<HashMap<String, TaskSnapshot>>;
    let effective_tasks: &HashMap<String, TaskSnapshot> = if planned_closed_outcomes.is_empty() {
        ctx.tasks
    } else {
        let mut cloned = ctx.tasks.clone();
        for (tid, st_out) in &planned_closed_outcomes {
            if let Some(entry) = cloned.get_mut(tid) {
                entry.status = *st_out;
                entry.stage = Some(TaskStage::Closed);
            }
        }
        simulated_tasks = Some(cloned);
        simulated_tasks.as_ref().unwrap()
    };

    let mut live_parents_with_live_children: HashSet<String> = HashSet::new();
    let mut live_downstream_targets: HashSet<String> = HashSet::new();
    for t in effective_tasks.values() {
        if t.archived || t.stage == Some(TaskStage::Closed) || pruned_set.contains(&t.task_id) {
            continue;
        }
        if matches!(
            t.status,
            TaskStatus::Created
                | TaskStatus::Queued
                | TaskStatus::Running
                | TaskStatus::Waiting
                | TaskStatus::Blocked
        ) {
            if let Some(pid) = t
                .parent_task_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                live_parents_with_live_children.insert(pid.to_string());
            }
        }
        if !shared_task_lifecycle_flags(t.status).is_failed_or_cancelled
            && !has_terminated_ancestor(t, effective_tasks)
        {
            for dep_id in &t.depends_on {
                live_downstream_targets.insert(dep_id.clone());
            }
        }
    }

    for t in effective_tasks.values() {
        if t.archived || t.stage == Some(TaskStage::Closed) || pruned_set.contains(&t.task_id) {
            continue;
        }
        let parent_id = t
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let has_parent_id = parent_id.is_some();
        let has_live_parent = parent_id
            .and_then(|pid| effective_tasks.get(pid))
            .is_some_and(|p| {
                !p.archived
                    && p.stage != Some(TaskStage::Closed)
                    && !shared_task_lifecycle_flags(p.status).is_failed_or_cancelled
                    && !has_terminated_ancestor(p, effective_tasks)
                    && (p.status != TaskStatus::Succeeded
                        || live_parents_with_live_children.contains(&p.task_id)
                        || !is_past_grace(&p.updated_at))
            });
        let facts = OrphanTerminalCleanupFacts {
            is_unclosed_failed_or_stopped: shared_task_lifecycle_flags(t.status)
                .is_failed_or_cancelled,
            is_unclosed_ready_for_review_child: has_parent_id
                && matches!(t.status, TaskStatus::ReadyForReview | TaskStatus::Succeeded),
            has_parent_id,
            has_live_parent,
            has_live_downstream_dependent: live_downstream_targets.contains(&t.task_id),
            has_live_children: live_parents_with_live_children.contains(&t.task_id),
            is_stale_past_grace: is_past_grace(&t.updated_at),
            has_pending_human_gate: t.pending_ask.is_some()
                || t.pending_approval.as_ref().is_some_and(|ap| ap.requires_human),
            is_shared_main_session: (ctx.is_shared_main_session)(t),
        };
        if evaluate_orphan_terminal_cleanup(facts)
            .is_ok_and(|act| act == OrphanTerminalCleanupAction::AutoCloseOrphan)
        {
            let (close_outcome, closed_status) = match t.status {
                TaskStatus::Failed => ("failed", TaskStatus::Failed),
                _ => ("stopped", TaskStatus::Stopped),
            };
            planned_closed_outcomes.insert(t.task_id.clone(), closed_status);
            auto_close_tasks.push(WatchdogForceCloseTaskPlan {
                task_id: t.task_id.clone(),
                title: t.title.clone(),
                turn_count: t.turn_count,
                needs_stopped_checkpoint: !shared_task_lifecycle_flags(t.status).is_terminal,
                close_outcome,
                summary: "无存活父任务且无下游依赖的孤儿终态任务，看门狗自动收口",
                process_label: "孤儿终态任务自动收口",
                reason: WatchdogAutoCloseReason::OrphanTerminalAutoClose,
            });
        }
    }

    prune_orphan_child_ids.sort();
    Ok(WatchdogStage1Port(Box::new(AdmittedWatchdogRepairBody {
        now_epoch_secs: req.now_epoch_secs,
        include_ticket_holders: req.include_ticket_holders,
        orphan_anomalies,
        abnormal_child_alerts,
        dead_node_rebuild_alerts,
        prune_orphan_child_ids,
        auto_close_tasks,
        planned_closed_outcomes,
        ..Default::default()
    })))
}

fn build_effective_tasks<'a>(
    raw_tasks: &'a HashMap<String, TaskSnapshot>,
    planned_closed: &HashMap<String, TaskStatus>,
    scratch: &'a mut Option<HashMap<String, TaskSnapshot>>,
) -> &'a HashMap<String, TaskSnapshot> {
    if planned_closed.is_empty() {
        raw_tasks
    } else {
        let mut cloned = raw_tasks.clone();
        for (tid, st_out) in planned_closed {
            if let Some(entry) = cloned.get_mut(tid) {
                entry.status = *st_out;
                entry.stage = Some(TaskStage::Closed);
            }
        }
        *scratch = Some(cloned);
        scratch.as_ref().unwrap()
    }
}

/// Step 2 (`s7_watchdog_anomaly_repair_plan`): folds Phase 2 (`CHILD_WAVE_SETTLEMENT_TABLE`)
/// including DAG sibling automatic-successor consumption and continuation cards.
fn fold_settled_child_wave_plans(
    ctx: &WatchdogRepairContext<'_>,
    stage1: WatchdogStage1Port,
) -> Result<WatchdogStage2Port, String> {
    let mut body = *stage1.0;
    let mut scratch = None;
    let tasks = build_effective_tasks(ctx.tasks, &body.planned_closed_outcomes, &mut scratch);
    let queue_set: HashSet<&str> = ctx
        .queue
        .iter()
        .map(String::as_str)
        .filter(|id| !body.planned_closed_outcomes.contains_key(*id))
        .collect();
    let now_utc = Utc
        .timestamp_opt(body.now_epoch_secs, 0)
        .single()
        .unwrap_or_else(Utc::now);

    let pruned_set: HashSet<&str> = body
        .prune_orphan_child_ids
        .iter()
        .map(String::as_str)
        .collect();
    let mut by_parent: HashMap<&str, Vec<TaskSnapshot>> = HashMap::new();
    for t in tasks.values() {
        if !t.archived && !pruned_set.contains(t.task_id.as_str()) {
            if let Some(pid) = t.parent_task_id.as_deref() {
                by_parent.entry(pid).or_default().push(t.clone());
            }
        }
    }

    for (pid, mut kids) in by_parent {
        let Some(parent) = tasks.get(pid) else {
            continue;
        };
        let parent_eligible = is_parent_eligible_for_child_wave_wakeup(
            parent.archived,
            parent.stage,
            parent.status,
        );
        let all_children_settled =
            !kids.is_empty() && kids.iter().all(|k| is_child_status_settled_for_wave(k.status));
        let newest_child_ts = kids
            .iter()
            .map(|k| k.updated_at.as_str())
            .max()
            .unwrap_or("");
        let now_ms = now_utc.timestamp_millis().max(0) as u64;
        let freshness_window_ms = ((ANOMALY_WAVE_FRESHNESS_SECS.max(0) as u64) + 1).saturating_mul(1000);
        let within_freshness_window = DateTime::parse_from_rfc3339(newest_child_ts)
            .map(|parsed_ts| {
                let anchor_ms = parsed_ts.with_timezone(&Utc).timestamp_millis().max(0) as u64;
                !eval_shared_time_window(now_ms, anchor_ms, freshness_window_ms).expired
            })
            .unwrap_or(true);
        kids.sort_by(|a, b| a.task_id.cmp(&b.task_id));
        let sig = kids
            .iter()
            .map(|k| format!("{}:{:?}:{}", k.task_id, k.status, k.owner_epoch))
            .collect::<Vec<_>>()
            .join("|");

        let child_delivery_consumed = |k: &TaskSnapshot| {
            k.checkpoint.as_ref().is_some_and(|c| {
                !c.checkpoint_id.is_empty()
                    && parent
                        .consumed_delivery_ids
                        .iter()
                        .any(|id| id == &c.checkpoint_id)
            })
        };
        let child_consumed_by_automatic_successor = |k: &TaskSnapshot| {
            let bucket =
                TaskOutcomeStatusBucket::classify(k.status, k.stage == Some(TaskStage::Closed));
            let has_automatic_successor = bucket == TaskOutcomeStatusBucket::SucceededOrClosed
                && kids.iter().any(|candidate| {
                    !candidate.archived
                        && candidate.task_id != k.task_id
                        && candidate.depends_on.iter().any(|dep| dep == &k.task_id)
                        && dependency_edge_readiness(
                            k,
                            candidate
                                .dependency_requirements
                                .get(&k.task_id)
                                .copied()
                                .unwrap_or_default(),
                        ) == DependencyReadiness::Satisfied
                });
            evaluate_task_outcome_notification_table(TaskOutcomeNotifyFacts {
                is_user_facing_role: false,
                is_delegated_child: true,
                is_background_internal: false,
                status_bucket: bucket,
                requires_manager_acceptance: k.requires_manager_acceptance,
                is_reviewer: k.subagent_role == Some(SubagentRole::Reviewer),
                has_automatic_successor,
            }) == TaskOutcomeNotifyAction::None
        };
        let leaf_kids: Vec<&TaskSnapshot> = kids
            .iter()
            .filter(|k| !child_consumed_by_automatic_successor(k))
            .collect();
        let all_deliveries_already_consumed =
            !leaf_kids.is_empty() && leaf_kids.iter().all(|k| child_delivery_consumed(k));
        let prev_tokens: HashSet<&str> = ctx
            .patrol_woken_parents
            .get(pid)
            .map(|s| s.split('|').collect())
            .unwrap_or_default();
        let delta_kids: Vec<TaskSnapshot> = kids
            .iter()
            .filter(|k| {
                let token = format!("{}:{:?}:{}", k.task_id, k.status, k.owner_epoch);
                evaluate_child_wave_continuation_item(ChildWaveContinuationItemFacts {
                    is_zero_turn_dead: k.turn_count == 0
                        && shared_task_lifecycle_flags(k.status).is_failed_or_cancelled,
                    already_reported_in_prev_wave: prev_tokens.contains(token.as_str()),
                    delivery_consumed_by_parent: child_delivery_consumed(k),
                }) == ChildWaveContinuationItemAction::Include
            })
            .cloned()
            .collect();

        let parent_in_active =
            ctx.active.contains(pid) && !body.planned_closed_outcomes.contains_key(pid);
        let action = evaluate_child_wave_settlement(ChildWaveSettlementFacts {
            parent_eligible,
            all_children_settled,
            within_freshness_window,
            has_newly_settled_children: !delta_kids.is_empty(),
            wave_already_woken: ctx.patrol_woken_parents.get(pid).map(String::as_str)
                == Some(sig.as_str())
                || all_deliveries_already_consumed,
            parent_in_active,
            parent_in_queue: queue_set.contains(pid),
        });

        match action {
            ChildWaveSettlementAction::Skip => {}
            ChildWaveSettlementAction::ScheduleActivePendingRequeue => {
                let (_, _, continuation_directive) =
                    format_child_wave_continuation_directive(parent, &delta_kids);
                let event_id = format!("child-wave:{pid}:{sig}");
                body.active_requeue_waves.push(ActiveRequeueWavePlan {
                    parent_task_id: pid.to_string(),
                    signature: sig,
                    event_id,
                    continuation_directive,
                });
            }
            ChildWaveSettlementAction::WakeAndEnqueueParent => {
                let (ok_cnt, fail_cnt, continuation_directive) =
                    format_child_wave_continuation_directive(parent, &delta_kids);
                let target_agent = parent
                    .current_owner
                    .clone()
                    .or_else(|| parent.agent_key.clone())
                    .unwrap_or_else(|| DEFAULT_CEO_AGENT_KEY.to_string());
                let human_items: Vec<Value> = delta_kids
                    .iter()
                    .map(|k| {
                        let sum: String = k
                            .checkpoint
                            .as_ref()
                            .map(|c| c.summary.as_str())
                            .unwrap_or("")
                            .chars()
                            .take(220)
                            .collect();
                        let status_str = classify_task_status(k.status).child_wave_outcome_str;
                        json!({
                            "taskId": k.task_id,
                            "title": k.title,
                            "status": status_str,
                            "summary": sum,
                            "agentKey": k.current_owner.as_deref().or(k.agent_key.as_deref()).unwrap_or(""),
                        })
                    })
                    .collect();
                let card_status = if fail_cnt > 0 { "failed" } else { "succeeded" };
                let human_summary = delta_kids
                    .iter()
                    .map(|k| {
                        let sum: String = k
                            .checkpoint
                            .as_ref()
                            .map(|c| c.summary.as_str())
                            .unwrap_or("")
                            .chars()
                            .take(220)
                            .collect();
                        format!("- {}：{}", k.title, sum)
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let source_agent = delta_kids
                    .first()
                    .and_then(|k| k.current_owner.as_deref().or(k.agent_key.as_deref()))
                    .unwrap_or("implicit");
                let event_card = json!({
                    "kind": "subtask_receipt",
                    "status": card_status,
                    "sourceAgent": source_agent,
                    "taskId": parent.task_id,
                    "taskTitle": parent.title,
                    "projectId": parent.project_id,
                    "projectDone": false,
                    "succeededCount": ok_cnt,
                    "failedCount": fail_cnt,
                    "items": human_items,
                    "summary": human_summary,
                });
                let progress_note = format!(
                    "已回收 {}/{} 个新结束子任务回执，正在唤醒继续推进",
                    ok_cnt,
                    delta_kids.len()
                );
                body.full_parent_wave_wakes.push(FullParentWaveWakePlan {
                    parent_task_id: parent.task_id.clone(),
                    parent_project_id: parent.project_id.clone(),
                    signature: sig,
                    target_agent,
                    child_count: delta_kids.len(),
                    succeeded_count: ok_cnt,
                    failed_count: fail_cnt,
                    continuation_directive,
                    progress_note,
                    event_card,
                    human_summary,
                });
            }
        }
    }

    Ok(WatchdogStage2Port(Box::new(body)))
}

/// Step 3 (`s7_watchdog_anomaly_repair_plan`): folds Phase 3 (`REVIEW_WAKEUP_CANDIDATE_TABLE`
/// + `REVIEW_WAKEUP_ROUTING_TABLE`) over post-Stage-1 tasks.
fn fold_ready_for_review_wake_plans(
    ctx: &WatchdogRepairContext<'_>,
    stage2: WatchdogStage2Port,
) -> Result<WatchdogStage3Port, String> {
    let mut body = *stage2.0;
    let mut scratch = None;
    let tasks = build_effective_tasks(ctx.tasks, &body.planned_closed_outcomes, &mut scratch);
    let queue_set: HashSet<&str> = ctx
        .queue
        .iter()
        .map(String::as_str)
        .filter(|id| !body.planned_closed_outcomes.contains_key(*id))
        .collect();
    let now_utc = Utc
        .timestamp_opt(body.now_epoch_secs, 0)
        .single()
        .unwrap_or_else(Utc::now);
    let pruned_set: HashSet<&str> = body
        .prune_orphan_child_ids
        .iter()
        .map(String::as_str)
        .collect();

    for t in tasks.values() {
        if pruned_set.contains(t.task_id.as_str()) {
            continue;
        }
        let parent_cannot_wake = match t.parent_task_id.as_deref() {
            None => true,
            Some(pid) => tasks
                .get(pid)
                .map(|p| {
                    p.archived
                        || p.stage == Some(TaskStage::Closed)
                        || classify_task_status(p.status).is_parent_terminal_for_review
                })
                .unwrap_or(true),
        };
        let raw_owner = t.current_owner.as_deref().unwrap_or("");
        let owner_is_user_facing = matches!(
            ConsoleAgentRole::from_agent_key(raw_owner),
            ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit
        );
        let fallback_target = (ctx.resolve_fallback_explicit_hub)(t);
        let prospective_target_owner = if owner_is_user_facing {
            raw_owner
        } else {
            fallback_target.as_str()
        };
        let delivery_already_consumed_by_closed_owner = t
            .checkpoint
            .as_ref()
            .map(|c| c.checkpoint_id.as_str())
            .is_some_and(|ckpt_id| {
                tasks.values().any(|owner_task| {
                    !owner_task.archived
                        && owner_task.stage == Some(TaskStage::Closed)
                        && owner_task.agent_key.as_deref() == Some(prospective_target_owner)
                        && owner_task
                            .consumed_delivery_ids
                            .iter()
                            .any(|cid| cid == ckpt_id)
                })
            });
        let eligible_orphan_review_status = !t.archived
            && t.stage != Some(TaskStage::Closed)
            && !delivery_already_consumed_by_closed_owner
            && classify_task_status(t.status).is_orphan_review_candidate;
        let in_active_or_queue = (ctx.active.contains(&t.task_id)
            && !body.planned_closed_outcomes.contains_key(&t.task_id))
            || queue_set.contains(t.task_id.as_str());
        let now_ms = now_utc.timestamp_millis().max(0) as u64;
        let freshness_window_ms = ((ANOMALY_WAVE_FRESHNESS_SECS.max(0) as u64) + 1).saturating_mul(1000);
        let within_freshness_window = DateTime::parse_from_rfc3339(&t.updated_at)
            .map(|parsed_ts| {
                let anchor_ms = parsed_ts.with_timezone(&Utc).timestamp_millis().max(0) as u64;
                !eval_shared_time_window(now_ms, anchor_ms, freshness_window_ms).expired
            })
            .unwrap_or(true);
        let sig = format!("review:{}:{}", t.task_id, t.owner_epoch);
        let target_owner_is_busy = ctx
            .active
            .iter()
            .map(String::as_str)
            .chain(queue_set.iter().copied())
            .any(|id| {
                tasks
                    .get(id)
                    .is_some_and(|live| effective_execution_holder(live) == prospective_target_owner)
            });
        let target_owner_waits_for_human = tasks.values().any(|live| {
            !live.archived
                && live.stage != Some(TaskStage::Closed)
                && (live.agent_key.as_deref() == Some(prospective_target_owner)
                    || live.current_owner.as_deref() == Some(prospective_target_owner))
                && task_waits_for_approval(live)
                && live
                    .pending_approval
                    .as_ref()
                    .is_some_and(|p| p.requires_human)
        });
        let (attempt_count, last_ts) =
            parse_review_wakeup_marker(ctx.patrol_woken_parents.get(&sig).map(String::as_str));
        let cooldown_elapsed = attempt_count == 0
            || eval_shared_time_window(
                (body.now_epoch_secs.max(0) as u64).saturating_mul(1000),
                (last_ts.max(0) as u64).saturating_mul(1000),
                (REVIEW_WAKEUP_RETRY_COOLDOWN_SECS.max(0) as u64).saturating_mul(1000),
            )
            .expired;
        let retry_action = evaluate_review_wakeup_retry_policy(ReviewWakeupRetryFacts {
            target_owner_is_busy,
            target_owner_waits_for_human,
            attempt_count,
            cooldown_elapsed,
        });
        let action = evaluate_review_wakeup_candidate(ReviewWakeupCandidateFacts {
            eligible_orphan_review_status,
            parent_cannot_wake,
            in_active_or_queue,
            owner_is_user_facing,
            is_top_level_empty_owner: t.parent_task_id.is_none() && raw_owner.is_empty(),
            within_freshness_window,
            already_woken_for_epoch: matches!(retry_action, ReviewWakeupRetryAction::Skip),
        });
        let is_orphan_fallback = match action {
            ReviewWakeupCandidateAction::Skip => continue,
            ReviewWakeupCandidateAction::WakeDirectExplicitOwner => false,
            ReviewWakeupCandidateAction::HandoffAndWakeFallbackExplicitHub => true,
        };
        let target_owner = if is_orphan_fallback {
            fallback_target
        } else {
            raw_owner.to_string()
        };
        let last_summary = t
            .checkpoint
            .as_ref()
            .map(|c| c.summary.as_str())
            .unwrap_or("子执行已交回结果");
        let review_directive = if is_orphan_fallback {
            format!(
                "[孤儿任务兜底 · 回流显式 Agent]\n子任务「{}」（{}）的父任务已关闭或不存在，原接收方（{}）未承接，框架已自动兜底回流给你（{}）。\n最新交回摘要：{}\n\n请立即核查并处理：\n1. 若该孤儿任务仍有未完成工作，请立即重新派发给本项目隐式 Agent（ticket.create / task.create）继续执行；\n2. 若目标已全部达成或已作废，直接调用 task.close(taskId=\"{}\", outcome=\"succeeded\", summary=\"...\") 正式关闭；\n3. 若确实需要用户拍板，调用 ask.user(question=\"...\", options=[...])。",
                t.title, t.task_id, raw_owner, target_owner, last_summary, t.task_id
            )
        } else {
            format!(
                "[待验收回执 · 自动唤醒发起人汇报与收口]\n任务「{}」（{}）执行已完成并将责任交回给你（{}），当前处于待验收状态。\n最新交回摘要：{}\n\n请立即完成收口：\n1. 向用户清晰汇报已完成的结果、关键产物与状态变化；\n2. 若目标已完全达成且无需用户额外确认，直接调用 task.close(taskId=\"{}\", outcome=\"succeeded\", summary=\"...\") 正式关闭；\n3. 若需要用户验收、确认或选择下一步，必须调用 ask.user(question=\"...\", options=[\"确认验收并关闭\", \"需要补充修改\", ...]) 向用户呈现清晰可点击的选项，严禁静默停在待验收状态。",
                t.title, t.task_id, target_owner, last_summary, t.task_id
            )
        };
        let runtime_holder = effective_execution_holder(t);
        let route_action = evaluate_review_wakeup_route(runtime_holder, &target_owner);
        let next_attempt = attempt_count.saturating_add(1);
        let delivery_event_id = format!("{sig}:{next_attempt}");

        body.ready_for_review_wakes.push(ReadyForReviewWakePlan {
            task_id: t.task_id.clone(),
            project_id: t.project_id.clone(),
            signature: sig,
            raw_owner: raw_owner.to_string(),
            target_owner,
            owner_epoch: t.owner_epoch,
            is_orphan_fallback,
            next_attempt,
            delivery_event_id,
            recorded_at_epoch_secs: body.now_epoch_secs,
            review_directive,
            route_action,
        });
    }

    Ok(WatchdogStage3Port(Box::new(body)))
}

/// Step 4 (`s7_watchdog_anomaly_repair_plan`): single-pass Phase 4 (`TicketHolderWatchdog`)
/// folding unattended ticket holders, busy/paused/provider-error/circuit-open checks,
/// consolidated holder wake batches, and Active CEO provider-error reports.
fn fold_ticket_holder_watchdog_plans(
    ctx: &WatchdogRepairContext<'_>,
    stage3: WatchdogStage3Port,
) -> Result<AdmittedWatchdogRepairPlan, String> {
    let mut body = *stage3.0;
    if !body.include_ticket_holders {
        return Ok(AdmittedWatchdogRepairPlan(Box::new(body)));
    }
    let mut scratch = None;
    let tasks = build_effective_tasks(ctx.tasks, &body.planned_closed_outcomes, &mut scratch);
    let now_secs = body.now_epoch_secs;
    let now_utc = Utc
        .timestamp_opt(now_secs, 0)
        .single()
        .unwrap_or_else(Utc::now);

    let active_parent_ticket_ids: HashSet<&str> = ctx
        .all_tickets
        .iter()
        .filter(|c| !is_ticket_terminal(c.status))
        .filter_map(|c| c.parent_ticket_id.as_deref())
        .collect();

    let mut busy_agents: HashSet<&str> = HashSet::new();
    for tid in ctx.active.iter().chain(ctx.queue.iter()) {
        if body.planned_closed_outcomes.contains_key(tid) {
            continue;
        }
        if let Some(t) = tasks.get(tid) {
            if let Some(ak) = t.agent_key.as_deref() {
                busy_agents.insert(ak);
            }
            if let Some(co) = t.current_owner.as_deref() {
                busy_agents.insert(co);
            }
        }
    }
    let mut main_waiting_agents: HashSet<&str> = HashSet::new();
    let mut provider_err_candidates: Vec<&TaskSnapshot> = Vec::new();
    for t in tasks.values() {
        if t.archived {
            continue;
        }
        if t.stage != Some(TaskStage::Closed)
            && shared_task_lifecycle_flags(t.status).is_waiting_or_paused
            && (ctx.is_shared_main_session)(t)
        {
            if let Some(ak) = t.agent_key.as_deref() {
                main_waiting_agents.insert(ak);
            }
        }
        if classify_task_status(t.status).is_provider_error_candidate {
            provider_err_candidates.push(t);
        }
    }

    let mut wake_grouped: BTreeMap<String, (String, Vec<(&TicketRecord, u8)>)> = BTreeMap::new();

    for tkt in ctx.all_tickets {
        let is_terminal = is_ticket_terminal(tkt.status);
        let has_active_parent_ticket = active_parent_ticket_ids.contains(tkt.ticket_id.as_str());
        let is_bug_bound = !tkt.bug_ids.is_empty();
        let has_live_linked_task = tkt.linked_task_id.as_deref().is_some_and(|ltid| {
            tasks.get(ltid).is_some_and(|snap| {
                !snap.archived
                    && snap.stage != Some(TaskStage::Closed)
                    && !(ctx.is_shared_main_session)(snap)
                    && shared_task_lifecycle_flags(snap.status).is_live
            })
        });
        let eligibility = appsdk_table_engine::find_rule(
            TICKET_HOLDER_CANDIDATE_ELIGIBILITY_TABLE,
            |r| {
                r.is_terminal.is_none_or(|v| v == is_terminal)
                    && r.has_active_parent_ticket
                        .is_none_or(|v| v == has_active_parent_ticket)
                    && r.is_bug_bound.is_none_or(|v| v == is_bug_bound)
                    && r.has_live_linked_task
                        .is_none_or(|v| v == has_live_linked_task)
            },
        )
        .map_err(|code| format!("TICKET_HOLDER_CANDIDATE_ELIGIBILITY_TABLE conflict: {code}"))?
        .ok_or_else(|| "TICKET_HOLDER_CANDIDATE_ELIGIBILITY_TABLE missing rule".to_string())?;
        if !eligibility.eligible {
            continue;
        }

        let raw_assignee = tkt.assignee_agent_key.trim();
        let holder = if !raw_assignee.is_empty()
            && (ctx.registered_agents.is_empty() || ctx.registered_agents.contains(raw_assignee))
        {
            raw_assignee.to_string()
        } else {
            let target_exp = default_explicit_agent_for_project(&tkt.project_id);
            if ctx.registered_agents.is_empty() || ctx.registered_agents.contains(&target_exp) {
                target_exp
            } else {
                DEFAULT_CEO_AGENT_KEY.to_string()
            }
        };

        let ref_ts_str = if !tkt.updated_at.trim().is_empty() {
            tkt.updated_at.as_str()
        } else {
            tkt.created_at.as_str()
        };
        let now_ms = now_utc.timestamp_millis().max(0) as u64;
        let age_secs = DateTime::parse_from_rfc3339(ref_ts_str)
            .map(|dt| {
                let anchor_ms = dt.with_timezone(&Utc).timestamp_millis().max(0) as u64;
                (eval_shared_time_window(now_ms, anchor_ms, 0).elapsed_ms / 1000) as i64
            })
            .unwrap_or(HOLDER_WATCHDOG_GRACE_SECS);

        let effective_wake_holder = if ConsoleAgentRole::from_agent_key(&holder)
            == ConsoleAgentRole::Implicit
        {
            if !tkt.project_id.is_empty() && !is_global_project(&tkt.project_id) {
                agent_key_for_project(&tkt.project_id, ConsoleAgentRole::Explicit)
            } else {
                DEFAULT_CEO_AGENT_KEY.to_string()
            }
        } else {
            holder.clone()
        };

        let holder_is_busy = busy_agents.contains(holder.as_str())
            || busy_agents.contains(effective_wake_holder.as_str())
            || main_waiting_agents.contains(effective_wake_holder.as_str());
        let holder_is_paused = ctx.startup_gate_paused
            || ctx.paused_agents.contains(&holder)
            || ctx.paused_projects.contains(&tkt.project_id)
            || ctx
                .paused_projects
                .contains(canonical_project_id(&tkt.project_id));

        let failed_task_hit = provider_err_candidates
            .iter()
            .copied()
            .filter(|t| {
                t.ticket_id.as_deref() == Some(tkt.ticket_id.as_str())
                    || (t.agent_key.as_deref() == Some(holder.as_str())
                        && t.updated_at >= tkt.created_at)
            })
            .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
            .and_then(|t| {
                let err = t.error.as_ref()?;
                if is_provider_error(&err.code, &err.message) {
                    Some((
                        t.task_id.clone(),
                        err.code.clone(),
                        err.message.clone(),
                        t.provider_id
                            .clone()
                            .or_else(|| ctx.default_provider_id.map(ToString::to_string))
                            .unwrap_or_else(|| "default".into()),
                        t.model_override.clone().unwrap_or_default(),
                    ))
                } else {
                    None
                }
            });

        let provider_err_hit = failed_task_hit.or_else(|| {
            let pid = ctx.default_provider_id?;
            if ctx.default_provider_circuit_open {
                Some((
                    tkt.linked_task_id
                        .clone()
                        .unwrap_or_else(|| tkt.ticket_id.clone()),
                    "provider.circuit_open".into(),
                    format!(
                        "持票 Agent `{holder}` 对应默认 Provider `{pid}` 熔断打开，工单 `{}` 无法推进",
                        tkt.ticket_id
                    ),
                    pid.to_string(),
                    String::new(),
                ))
            } else {
                None
            }
        });

        let wake_key = format!("orphan_ticket:{}", tkt.ticket_id);
        let wake_marker_raw = ctx.patrol_woken_parents.get(&wake_key).map(String::as_str);
        let err_sig = provider_err_hit.as_ref().map(|(hit_tid, code, _, _, _)| {
            format!("orphan_ticket_err:{}:{hit_tid}:{code}", tkt.ticket_id)
        });
        let err_reported = err_sig
            .as_ref()
            .is_some_and(|sig| ctx.patrol_woken_parents.contains_key(sig));
        let (wake_count, last_wake_ts) = parse_holder_wake_marker(wake_marker_raw);

        let facts = TicketHolderWatchdogFacts {
            age_secs,
            holder_is_busy,
            holder_is_paused,
            has_provider_error: provider_err_hit.is_some(),
            provider_error_already_reported: err_reported,
            wake_count,
            secs_since_last_wake: last_wake_ts.map(|ts| now_secs.saturating_sub(ts)),
        };

        match evaluate_ticket_holder_watchdog(&facts) {
            Some(TicketHolderWatchdogOp::WakeHolder) => {
                wake_grouped
                    .entry(holder)
                    .or_insert_with(|| (tkt.project_id.clone(), Vec::new()))
                    .1
                    .push((tkt, wake_count));
            }
            Some(TicketHolderWatchdogOp::ReportProviderErrorToCeo) => {
                let (hit_task_id, code, message, provider_id, model) =
                    provider_err_hit.expect("guaranteed by watchdog facts");
                let err_signature = err_sig.expect("err_sig present");
                body.provider_error_escalations
                    .push(ProviderErrorEscalationPlan {
                        ticket_id: tkt.ticket_id.clone(),
                        project_id: tkt.project_id.clone(),
                        err_signature,
                        holder,
                        hit_task_id,
                        task_title: format!("持票阻塞 [{}] {}", tkt.ticket_id, tkt.title),
                        provider_id,
                        model,
                        code,
                        message,
                    });
            }
            Some(TicketHolderWatchdogOp::ReportUnknownState) => {
                body.unknown_watchdog_anomalies
                    .push(format!("unknown_watchdog_state:{}", tkt.ticket_id));
            }
            None => {}
        }
    }

    for (holder, (proj_id, tkts)) in wake_grouped {
        let list_block = tkts
            .iter()
            .map(|(t, _)| {
                format!(
                    "- {} [{:?}]：{}（指派：{}）",
                    t.ticket_id, t.status, t.title, t.assignee_agent_key
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let recovery_directive = format!(
            "[持票未转交自动唤醒 · 共 {} 单]\n你名下以下未结案工单当前无存活执行任务且无 Provider 异常：\n{}\n\n请立即处理避免静默卡滞：\n1. 仍需推进的工单请立即派发/转交执行（项目内用 task.create 派给隐式 Agent，跨项目用 ticket.create 转交目标显式 Agent）；\n2. 已完成、重复或过时的工单请调用 ticket.resolve / ticket.reject 正式结案。",
            tkts.len(),
            list_block
        );
        let inbox_target = if ConsoleAgentRole::from_agent_key(&holder) == ConsoleAgentRole::Implicit
        {
            if !proj_id.is_empty() && !is_global_project(&proj_id) {
                agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit)
            } else {
                DEFAULT_CEO_AGENT_KEY.to_string()
            }
        } else {
            holder.clone()
        };
        let first_ticket_id = tkts.first().map(|(t, _)| t.ticket_id.clone());
        let inbox_title = format!("持票未转交自动唤醒（{} 单）", tkts.len());
        let dedupe_key = format!("orphan_tickets:{holder}");
        let tickets = tkts
            .into_iter()
            .map(|(t, prev_count)| HolderWakeTicketItem {
                ticket_id: t.ticket_id.clone(),
                new_wake_marker: format_holder_wake_marker(prev_count.saturating_add(1), now_secs),
            })
            .collect();
        body.holder_wake_batches.push(HolderWakeBatchPlan {
            holder,
            project_id: proj_id,
            inbox_target,
            inbox_title,
            dedupe_key,
            first_ticket_id,
            recovery_directive,
            tickets,
        });
    }

    Ok(AdmittedWatchdogRepairPlan(Box::new(body)))
}

/// Compile-time wired 4-stage S7 Watchdog Anomaly Repair planner (`S7WatchdogAnomalyRepairPlan`).
#[compile_chips(typed)]
pub fn s7_watchdog_anomaly_repair_plan<'a>(
) -> impl CompositeChip<WatchdogRepairContext<'a>, WatchdogRepairPlanRequest, AdmittedWatchdogRepairPlan, > + 'a {
    StaticChain::bind_chips(
        "S7WatchdogAnomalyRepairPlan",
        "watchdog_repair_plan_request",
        "admitted_watchdog_repair_plan",
        [
            Chip::new(
                "FoldOrphanAndAbnormalChildAlerts",
                "watchdog_repair_plan_request",
                "watchdog_stage1_alerts",
                Effect::Pure,
                fold_orphan_and_abnormal_child_alerts,
            ),
            Chip::new(
                "FoldSettledChildWavePlans",
                "watchdog_stage1_alerts",
                "watchdog_stage2_waves",
                Effect::Pure,
                fold_settled_child_wave_plans,
            ),
            Chip::new(
                "FoldReadyForReviewWakePlans",
                "watchdog_stage2_waves",
                "watchdog_stage3_reviews",
                Effect::Pure,
                fold_ready_for_review_wake_plans,
            ),
            Chip::new(
                "FoldTicketHolderWatchdogPlans",
                "watchdog_stage3_reviews",
                "admitted_watchdog_repair_plan",
                Effect::Pure,
                fold_ticket_holder_watchdog_plans,
            ),
        ],
    )
}

/// Live-state facts checked immediately before emitting a `board-monitor:` catch-up wakeup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoardMonitorWakeGateFacts {
    pub live_snapshot_present: bool,
    pub active_or_queued: bool,
    pub archived_or_closed: bool,
    pub status_eligible: bool,
    pub board_file_exists: bool,
    pub has_unseen_matching: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardMonitorWakeGateDecision {
    WakeMonitor,
    Skip,
}

#[derive(Debug, Clone, Copy)]
struct BoardMonitorWakeGateRule {
    live_snapshot_present: Option<bool>,
    active_or_queued: Option<bool>,
    archived_or_closed: Option<bool>,
    status_eligible: Option<bool>,
    board_file_exists: Option<bool>,
    has_unseen_matching: Option<bool>,
    decision: BoardMonitorWakeGateDecision,
}

// @table:decisions object=BoardMonitorWakeGate module=s7_watchdog_repair_plan
// Mutually-exclusive total partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
const BOARD_MONITOR_WAKE_GATE_TABLE: &[BoardMonitorWakeGateRule] = &[
    BoardMonitorWakeGateRule {
        live_snapshot_present: Some(false),
        active_or_queued: None,
        archived_or_closed: None,
        status_eligible: None,
        board_file_exists: None,
        has_unseen_matching: None,
        decision: BoardMonitorWakeGateDecision::Skip,
    },
    BoardMonitorWakeGateRule {
        live_snapshot_present: Some(true),
        active_or_queued: Some(true),
        archived_or_closed: None,
        status_eligible: None,
        board_file_exists: None,
        has_unseen_matching: None,
        decision: BoardMonitorWakeGateDecision::Skip,
    },
    BoardMonitorWakeGateRule {
        live_snapshot_present: Some(true),
        active_or_queued: Some(false),
        archived_or_closed: Some(true),
        status_eligible: None,
        board_file_exists: None,
        has_unseen_matching: None,
        decision: BoardMonitorWakeGateDecision::Skip,
    },
    BoardMonitorWakeGateRule {
        live_snapshot_present: Some(true),
        active_or_queued: Some(false),
        archived_or_closed: Some(false),
        status_eligible: Some(false),
        board_file_exists: None,
        has_unseen_matching: None,
        decision: BoardMonitorWakeGateDecision::Skip,
    },
    BoardMonitorWakeGateRule {
        live_snapshot_present: Some(true),
        active_or_queued: Some(false),
        archived_or_closed: Some(false),
        status_eligible: Some(true),
        board_file_exists: Some(false),
        has_unseen_matching: None,
        decision: BoardMonitorWakeGateDecision::Skip,
    },
    BoardMonitorWakeGateRule {
        live_snapshot_present: Some(true),
        active_or_queued: Some(false),
        archived_or_closed: Some(false),
        status_eligible: Some(true),
        board_file_exists: Some(true),
        has_unseen_matching: Some(false),
        decision: BoardMonitorWakeGateDecision::Skip,
    },
    BoardMonitorWakeGateRule {
        live_snapshot_present: Some(true),
        active_or_queued: Some(false),
        archived_or_closed: Some(false),
        status_eligible: Some(true),
        board_file_exists: Some(true),
        has_unseen_matching: Some(true),
        decision: BoardMonitorWakeGateDecision::WakeMonitor,
    },
];

/// Evaluates whether the watchdog may emit a `board-monitor:` wake from live re-read state.
pub fn evaluate_board_monitor_wake_gate(
    facts: BoardMonitorWakeGateFacts,
) -> BoardMonitorWakeGateDecision {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let rule = appsdk_table_engine::find_rule(BOARD_MONITOR_WAKE_GATE_TABLE, |r| {
        m(r.live_snapshot_present, facts.live_snapshot_present)
            && m(r.active_or_queued, facts.active_or_queued)
            && m(r.archived_or_closed, facts.archived_or_closed)
            && m(r.status_eligible, facts.status_eligible)
            && m(r.board_file_exists, facts.board_file_exists)
            && m(r.has_unseen_matching, facts.has_unseen_matching)
    })
    .expect("BOARD_MONITOR_WAKE_GATE_TABLE is mutually exclusive")
    .expect("BOARD_MONITOR_WAKE_GATE_TABLE is total");
    rule.decision
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::{default_implicit_agent_for_project, TicketStatus};

    fn mk_task(id: &str, proj: &str, agent: &str, status: TaskStatus) -> TaskSnapshot {
        let stage = if status == TaskStatus::ReadyForReview {
            TaskStage::ReadyForReview
        } else {
            TaskStage::Executing
        };
        serde_json::from_value(json!({
            "taskId": id,
            "title": format!("Task {id}"),
            "directive": "run",
            "projectId": proj,
            "creatorId": "user",
            "agentKey": agent,
            "currentOwner": agent,
            "ownerEpoch": 1,
            "status": status,
            "stage": stage,
            "createdAt": "2026-12-15T18:00:00Z",
            "updatedAt": "2026-12-15T18:00:00Z"
        }))
        .unwrap()
    }

    #[test]
    fn inspect_and_wiring_match_for_s7_watchdog_anomaly_repair_plan() {
        let insp = s7_watchdog_anomaly_repair_plan().inspect();
        assert_eq!(insp.graph.id, "S7WatchdogAnomalyRepairPlan");
        assert_eq!(
            insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
            [
                "FoldOrphanAndAbnormalChildAlerts",
                "FoldSettledChildWavePlans",
                "FoldReadyForReviewWakePlans",
                "FoldTicketHolderWatchdogPlans",
            ]
        );
        pipeline_runtime::graph_topology(&insp.graph).unwrap();
    }

    #[test]
    fn single_pass_watchdog_repair_folds_orphans_waves_reviews_and_ticket_holders() {
        let exp = default_explicit_agent_for_project("proj-a");
        let imp = default_implicit_agent_for_project("proj-a");
        let now_ts = DateTime::parse_from_rfc3339("2026-12-15T18:05:00Z")
            .unwrap()
            .timestamp();

        let orphan = mk_task("t-orphan", "proj-a", &imp, TaskStatus::Running);
        let parent = mk_task("t-parent", "proj-a", &exp, TaskStatus::Created);
        let mut child_ok = mk_task("t-child-ok", "proj-a", &imp, TaskStatus::Succeeded);
        child_ok.parent_task_id = Some("t-parent".into());
        let rev_task = mk_task("t-rev", "proj-a", &exp, TaskStatus::ReadyForReview);

        let tasks: HashMap<String, TaskSnapshot> = [orphan, parent, child_ok, rev_task]
            .into_iter()
            .map(|t| (t.task_id.clone(), t))
            .collect();
        let active = HashSet::new();
        let queue = Vec::new();
        let woken = HashMap::new();
        let reg: HashSet<String> = [exp.clone(), imp.clone(), DEFAULT_CEO_AGENT_KEY.into()]
            .into_iter()
            .collect();
        let empty_set = HashSet::new();

        let tkt: TicketRecord = serde_json::from_value(json!({
            "ticketId": "tkt-1",
            "projectId": "proj-a",
            "kind": "work",
            "title": "Unattended work",
            "description": "desc",
            "status": TicketStatus::Open,
            "assigneeAgentKey": exp,
            "fromAgentKey": DEFAULT_CEO_AGENT_KEY,
            "createdAt": "2026-12-15T17:00:00Z",
            "updatedAt": "2026-12-15T17:00:00Z"
        }))
        .unwrap();
        let tickets = vec![tkt];

        let is_shared = |_: &TaskSnapshot| false;
        let fallback_hub = |_: &TaskSnapshot| exp.clone();
        let ctx = WatchdogRepairContext {
            tasks: &tasks,
            active: &active,
            queue: &queue,
            patrol_woken_parents: &woken,
            registered_agents: &reg,
            auto_dispatch_enabled_projects: &empty_set,
            startup_gate_paused: false,
            paused_agents: &empty_set,
            paused_projects: &empty_set,
            default_provider_id: None,
            default_provider_circuit_open: false,
            all_tickets: &tickets,
            is_shared_main_session: &is_shared,
            resolve_fallback_explicit_hub: &fallback_hub,
        };

        let out = s7_watchdog_anomaly_repair_plan()
            .run(
                &ctx,
                WatchdogRepairPlanRequest {
                    now_epoch_secs: now_ts,
                    include_ticket_holders: true,
                },
            )
            .expect("watchdog plan ok")
            .0;

        assert_eq!(out.orphan_anomalies.len(), 1);
        assert_eq!(out.orphan_anomalies[0].task_id, "t-orphan");
        assert_eq!(out.full_parent_wave_wakes.len(), 1);
        assert_eq!(out.full_parent_wave_wakes[0].parent_task_id, "t-parent");
        assert_eq!(out.ready_for_review_wakes.len(), 1);
        assert_eq!(out.ready_for_review_wakes[0].task_id, "t-rev");
        assert_eq!(out.ready_for_review_wakes[0].next_attempt, 1);
        assert_eq!(out.ready_for_review_wakes[0].delivery_event_id, "review:t-rev:1:1");
        assert_eq!(out.holder_wake_batches.len(), 1);
        assert_eq!(out.holder_wake_batches[0].holder, exp);
    }

    #[test]
    fn ready_for_review_retry_policy_respects_busy_cooldown_and_max_attempts() {
        use crate::fsm::{format_review_wakeup_marker, MAX_REVIEW_WAKEUP_ATTEMPTS};

        let exp = "proj-a:explicit".to_string();
        let imp = default_implicit_agent_for_project("proj-a");
        let mut t_rev = mk_task("t-rev", "proj-a", &imp, TaskStatus::ReadyForReview);
        t_rev.current_owner = Some(exp.clone());
        let mut t_exp = mk_task("t-exp-main", "proj-a", &exp, TaskStatus::Succeeded);
        t_exp.stage = Some(TaskStage::Closed);
        let mut tasks = HashMap::new();
        tasks.insert(t_rev.task_id.clone(), t_rev);
        tasks.insert(t_exp.task_id.clone(), t_exp);

        let now_ts = DateTime::parse_from_rfc3339("2026-12-15T18:10:00Z")
            .unwrap()
            .timestamp();
        let reg: HashSet<String> = [exp.clone(), imp, DEFAULT_CEO_AGENT_KEY.into()]
            .into_iter()
            .collect();
        let empty_set = HashSet::new();
        let is_shared = |_: &TaskSnapshot| false;
        let fallback_hub = |_: &TaskSnapshot| exp.clone();

        let run_with = |active: &HashSet<String>, woken: &HashMap<String, String>, ts: i64| {
            let queue = Vec::new();
            let tickets = Vec::new();
            let ctx = WatchdogRepairContext {
                tasks: &tasks,
                active,
                queue: &queue,
                patrol_woken_parents: woken,
                registered_agents: &reg,
                auto_dispatch_enabled_projects: &empty_set,
                startup_gate_paused: false,
                paused_agents: &empty_set,
                paused_projects: &empty_set,
                default_provider_id: None,
                default_provider_circuit_open: false,
                all_tickets: &tickets,
                is_shared_main_session: &is_shared,
                resolve_fallback_explicit_hub: &fallback_hub,
            };
            let wakes = s7_watchdog_anomaly_repair_plan()
                .run(
                    &ctx,
                    WatchdogRepairPlanRequest {
                        now_epoch_secs: ts,
                        include_ticket_holders: false,
                    },
                )
                .unwrap()
                .0
                .ready_for_review_wakes;
            wakes
        };

        // 1. When target owner is busy, skip without consuming an attempt.
        let busy_active = HashSet::from(["t-exp-main".to_string()]);
        assert!(run_with(&busy_active, &HashMap::new(), now_ts).is_empty());

        // 2. When target owner is idle and never woken, attempt 1 fires.
        let w1 = run_with(&empty_set, &HashMap::new(), now_ts);
        assert_eq!(w1.len(), 1);
        assert_eq!(w1[0].next_attempt, 1);
        assert_eq!(w1[0].delivery_event_id, "review:t-rev:1:1");

        // 3. Within cooldown (< 180s), skip (idempotent).
        let mut woken = HashMap::from([(
            "review:t-rev:1".to_string(),
            format_review_wakeup_marker(1, now_ts),
        )]);
        assert!(run_with(&empty_set, &woken, now_ts + 60).is_empty());

        // 4. After cooldown (>= 180s), attempt 2 fires.
        let w2 = run_with(&empty_set, &woken, now_ts + 200);
        assert_eq!(w2.len(), 1);
        assert_eq!(w2[0].next_attempt, 2);
        assert_eq!(w2[0].delivery_event_id, "review:t-rev:1:2");

        // 5. At max attempts (3), bounded stop.
        woken.insert(
            "review:t-rev:1".to_string(),
            format_review_wakeup_marker(MAX_REVIEW_WAKEUP_ATTEMPTS, now_ts),
        );
        assert!(run_with(&empty_set, &woken, now_ts + 1000).is_empty());
    }

    #[test]
    fn child_wave_reports_delta_only_and_watchdog_prunes_orphan_children_without_alerts() {
        let exp = default_explicit_agent_for_project("proj-a");
        let imp = default_implicit_agent_for_project("proj-a");
        let now_ts = DateTime::parse_from_rfc3339("2026-12-15T18:05:00Z")
            .unwrap()
            .timestamp();

        let parent = mk_task("t-parent", "proj-a", &imp, TaskStatus::Created);
        let mut child_w1 = mk_task("c-w1", "proj-a", &imp, TaskStatus::Succeeded);
        child_w1.parent_task_id = Some("t-parent".into());
        child_w1.turn_count = 1;

        let mut child_w2 = mk_task("c-w2", "proj-a", &imp, TaskStatus::Succeeded);
        child_w2.parent_task_id = Some("t-parent".into());
        child_w2.turn_count = 1;

        let mut zero_turn_corpse = mk_task("c-corpse", "proj-a", &imp, TaskStatus::Failed);
        zero_turn_corpse.parent_task_id = Some("t-parent".into());
        zero_turn_corpse.depends_on = vec!["up-1".into()];

        let mut missing_parent_child = mk_task("c-gone", "proj-a", &imp, TaskStatus::Succeeded);
        missing_parent_child.parent_task_id = Some("missing-parent".into());
        missing_parent_child.stage = Some(TaskStage::Closed);

        let mut closed_parent = mk_task("t-closed", "proj-a", &imp, TaskStatus::Stopped);
        closed_parent.stage = Some(TaskStage::Closed);
        let mut unsettled_under_closed = mk_task("c-unsettled", "proj-a", &imp, TaskStatus::Running);
        unsettled_under_closed.parent_task_id = Some("t-closed".into());
        unsettled_under_closed.updated_at = "2026-12-15T15:00:00Z".into();

        let tasks: HashMap<String, TaskSnapshot> = [
            parent,
            child_w1,
            child_w2,
            zero_turn_corpse,
            missing_parent_child,
            closed_parent,
            unsettled_under_closed,
        ]
        .into_iter()
        .map(|t| (t.task_id.clone(), t))
        .collect();
        let active = HashSet::new();
        let queue = Vec::new();
        let woken = HashMap::from([("t-parent".to_string(), "c-w1:Succeeded:1".to_string())]);
        let reg: HashSet<String> = [exp.clone(), imp, DEFAULT_CEO_AGENT_KEY.into()]
            .into_iter()
            .collect();
        let empty_set = HashSet::new();
        let tickets = Vec::new();
        let is_shared = |_: &TaskSnapshot| false;
        let fallback_hub = |_: &TaskSnapshot| exp.clone();

        let ctx = WatchdogRepairContext {
            tasks: &tasks,
            active: &active,
            queue: &queue,
            patrol_woken_parents: &woken,
            registered_agents: &reg,
            auto_dispatch_enabled_projects: &empty_set,
            startup_gate_paused: false,
            paused_agents: &empty_set,
            paused_projects: &empty_set,
            default_provider_id: None,
            default_provider_circuit_open: false,
            all_tickets: &tickets,
            is_shared_main_session: &is_shared,
            resolve_fallback_explicit_hub: &fallback_hub,
        };
        let out = s7_watchdog_anomaly_repair_plan()
            .run(
                &ctx,
                WatchdogRepairPlanRequest {
                    now_epoch_secs: now_ts,
                    include_ticket_holders: false,
                },
            )
            .expect("watchdog plan ok")
            .0;

        assert_eq!(
            out.prune_orphan_child_ids,
            vec!["c-corpse", "c-gone", "c-unsettled"]
        );
        assert!(
            out.orphan_anomalies.is_empty(),
            "orphan children must be pruned, not alerted: {:?}",
            out.orphan_anomalies
        );
        assert!(
            out.abnormal_child_alerts.is_empty(),
            "pruned children must not emit abnormal child alerts: {:?}",
            out.abnormal_child_alerts
        );
        assert_eq!(out.full_parent_wave_wakes.len(), 1);
        let wake = &out.full_parent_wave_wakes[0];
        assert_eq!(wake.child_count, 1);
        assert!(wake.continuation_directive.contains("c-w2"));
        assert!(!wake.continuation_directive.contains("c-w1"));
        assert!(!wake.continuation_directive.contains("c-corpse"));
    }

    #[test]
    fn board_monitor_wake_gate_table_is_total_and_blocks_raced_or_ineligible_snapshots() {
        for live in [false, true] {
            for a_or_q in [false, true] {
                for arch_closed in [false, true] {
                    for st_ok in [false, true] {
                        for board_exists in [false, true] {
                            for unseen in [false, true] {
                                let d = evaluate_board_monitor_wake_gate(BoardMonitorWakeGateFacts {
                                    live_snapshot_present: live,
                                    active_or_queued: a_or_q,
                                    archived_or_closed: arch_closed,
                                    status_eligible: st_ok,
                                    board_file_exists: board_exists,
                                    has_unseen_matching: unseen,
                                });
                                let expected = if live
                                    && !a_or_q
                                    && !arch_closed
                                    && st_ok
                                    && board_exists
                                    && unseen
                                {
                                    BoardMonitorWakeGateDecision::WakeMonitor
                                } else {
                                    BoardMonitorWakeGateDecision::Skip
                                };
                                assert_eq!(
                                    d, expected,
                                    "mismatch for ({live},{a_or_q},{arch_closed},{st_ok},{board_exists},{unseen})"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}
