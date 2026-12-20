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

pub mod types;
pub mod policy;
pub mod orphan_alerts;
pub mod child_waves;
pub mod review_wakes;
pub mod ticket_holders;
pub mod board_monitor_gate;

pub use types::*;
pub use policy::*;
pub(crate) use orphan_alerts::*;
pub(crate) use child_waves::*;
pub(crate) use review_wakes::*;
pub(crate) use ticket_holders::*;
pub use board_monitor_gate::*;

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

#[cfg(test)]
mod tests;