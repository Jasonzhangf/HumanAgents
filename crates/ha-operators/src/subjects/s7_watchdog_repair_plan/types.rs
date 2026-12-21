use super::*;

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
    ReviewAcceptanceTimeout,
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
    pub is_ceo_escalation: bool,
    pub next_attempt: u32,
    pub delivery_event_id: String,
    pub recorded_at_epoch_secs: i64,
    pub review_directive: String,
    pub route_action: ReviewWakeupRouteAction,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadyForReviewTimeoutPlan {
    pub task_id: String,
    pub project_id: Option<String>,
    pub title: String,
    pub turn_count: u64,
    pub signature: String,
    pub raw_owner: String,
    pub notify_owner: String,
    pub owner_epoch: u64,
    pub summary: String,
    pub notice: String,
    pub delivery_event_id: String,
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
    pub ready_for_review_timeouts: Vec<ReadyForReviewTimeoutPlan>,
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

