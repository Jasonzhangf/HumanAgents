// @chip:circuit-pure
//! S4 Task Close Settlement & S2 Storage Retention Sweep Circuits (`S4_ARCHIVE_DAG_SETTLEMENT`):
//! pure `#[appsdk_chip_compiler::compile_chips(typed)]` `CompositeChip` pipelines and
//! zero-IO, zero-branch helpers separating task closure authority/delivery/plan-step reconciliation,
//! chronological checklist merging, archived task search filtering, and two-tier storage
//! retention sweep planning from `ha-runtime/src/task_archive.rs`.
//!
//! Compiled `Effect::Pure` circuits (`@chip:circuit-pure`):
//! 1. `S4TaskCloseSettlementPlan`:
//!    `AdjudicateCloseAuthorityAndDescendants -> ResolveCloseDeliveryAndProcessLabel -> ReconcileCloseTerminalPlanSteps`
//! 2. `S2StorageRetentionSweepPlan`:
//!    `SelectTier1AutoArchiveCandidates -> AdjudicateTier2QuotaAndAlertPlan -> RankTier2HeavyBlobCandidates`

use std::sync::Arc;
use crate::fsm::{
    evaluate_plan_step_transition, reconcile_plan_step_on_task_terminal, PlanStepOp,
};
use crate::task_ops::can_actor_close_task;
use appsdk_chip_compiler::compile_chips;
use chrono::{DateTime, Duration, TimeZone, Utc};
use ha_types::{
    DeliveryOutcome, PlanStep, PlanStepStatus, TaskSnapshot, TaskStage, DEFAULT_GLOBAL_PROJECT_ID,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::{cmp, logic, lut, mux, parse_gate};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

// ---------------------------------------------------------------------------
// 1. Declarative Cold Policy Tables
// ---------------------------------------------------------------------------

#[repr(usize)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseOutcomeCode {
    Succeeded = 0,
    Failed = 1,
    Stopped = 2,
}

const CLOSE_OUTCOME_CODE_STRINGS: [&str; 3] = ["succeeded", "failed", "stopped"];

impl CloseOutcomeCode {
    pub const fn as_str(self) -> &'static str {
        CLOSE_OUTCOME_CODE_STRINGS[self as usize]
    }
}

pub fn parse_close_outcome_code(raw: &str) -> Result<CloseOutcomeCode, String> {
    let lower = raw.trim().to_ascii_lowercase();
    lut::lookup_unique(TASK_CLOSE_OUTCOME_POLICY_TABLE, |r| {
        cmp::eq(r.wire, lower.as_str())
    })
    .map(|r| r.code)
    .map_err(|_| format!("无效的 task.close outcome：{lower}（仅支持 succeeded | failed | stopped）"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloseOutcomePolicyRow {
    pub code: CloseOutcomeCode,
    pub wire: &'static str,
    pub is_succeeded: bool,
    pub process_label: &'static str,
}

// @table:decisions object=TaskCloseOutcomePolicy module=s4_archive_dag_settlement
pub const TASK_CLOSE_OUTCOME_POLICY_TABLE: &[CloseOutcomePolicyRow] = &[
    CloseOutcomePolicyRow {
        code: CloseOutcomeCode::Succeeded,
        wire: "succeeded",
        is_succeeded: true,
        process_label: "完成验收并关闭任务",
    },
    CloseOutcomePolicyRow {
        code: CloseOutcomeCode::Failed,
        wire: "failed",
        is_succeeded: false,
        process_label: "关闭非成功终态任务",
    },
    CloseOutcomePolicyRow {
        code: CloseOutcomeCode::Stopped,
        wire: "stopped",
        is_succeeded: false,
        process_label: "关闭非成功终态任务",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageRetentionPolicyTable {
    pub target_watermark_pct: u64,
    pub protect_recent_min_cap_bytes: u64,
    pub protect_recent_hours: i64,
    pub archived_output_max_chars: usize,
    pub ceo_alert_cooldown_secs: i64,
    pub summary_output_clip_chars: usize,
    pub summary_directive_clip_chars: usize,
    pub summary_total_clip_chars: usize,
}

// Policy defaults for StorageRetentionPolicy (single constant struct; not a row table).
pub const DEFAULT_STORAGE_RETENTION_POLICY_TABLE: StorageRetentionPolicyTable =
    StorageRetentionPolicyTable {
        target_watermark_pct: 80,
        protect_recent_min_cap_bytes: 10 * 1024 * 1024,
        protect_recent_hours: 24,
        archived_output_max_chars: 512,
        ceo_alert_cooldown_secs: 6 * 3600,
        summary_output_clip_chars: 360,
        summary_directive_clip_chars: 240,
        summary_total_clip_chars: 480,
    };

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageTier2QuotaMode {
    UnderQuota,
    BackupDirConfiguredReclaim,
    ConstrainedPruneWithWarning,
    PrimaryRefuseWithoutBackup,
}

#[derive(Debug, Clone, Copy)]
struct StorageTier2QuotaRule {
    over_quota: Option<bool>,
    has_backup_dir: Option<bool>,
    is_constrained_mode: Option<bool>,
    mode: StorageTier2QuotaMode,
}

// @table:decisions object=StorageTier2QuotaRule module=s4_archive_dag_settlement
const STORAGE_TIER2_QUOTA_POLICY_TABLE: &[StorageTier2QuotaRule] = &[
    StorageTier2QuotaRule {
        over_quota: Some(false),
        has_backup_dir: None,
        is_constrained_mode: None,
        mode: StorageTier2QuotaMode::UnderQuota,
    },
    StorageTier2QuotaRule {
        over_quota: Some(true),
        has_backup_dir: Some(true),
        is_constrained_mode: None,
        mode: StorageTier2QuotaMode::BackupDirConfiguredReclaim,
    },
    StorageTier2QuotaRule {
        over_quota: Some(true),
        has_backup_dir: Some(false),
        is_constrained_mode: Some(true),
        mode: StorageTier2QuotaMode::ConstrainedPruneWithWarning,
    },
    StorageTier2QuotaRule {
        over_quota: Some(true),
        has_backup_dir: Some(false),
        is_constrained_mode: Some(false),
        mode: StorageTier2QuotaMode::PrimaryRefuseWithoutBackup,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StorageTier2QuotaActionRow {
    mode: StorageTier2QuotaMode,
    backup_required_warning: bool,
    can_reclaim_heavy_blobs: bool,
    broadcast_kind: Option<&'static str>,
    include_constrained_mode_field: bool,
}

// @table:decisions object=StorageTier2QuotaAction module=s4_archive_dag_settlement
const STORAGE_TIER2_QUOTA_ACTION_TABLE: &[StorageTier2QuotaActionRow] = &[
    StorageTier2QuotaActionRow {
        mode: StorageTier2QuotaMode::UnderQuota,
        backup_required_warning: false,
        can_reclaim_heavy_blobs: false,
        broadcast_kind: None,
        include_constrained_mode_field: false,
    },
    StorageTier2QuotaActionRow {
        mode: StorageTier2QuotaMode::BackupDirConfiguredReclaim,
        backup_required_warning: false,
        can_reclaim_heavy_blobs: true,
        broadcast_kind: None,
        include_constrained_mode_field: false,
    },
    StorageTier2QuotaActionRow {
        mode: StorageTier2QuotaMode::ConstrainedPruneWithWarning,
        backup_required_warning: true,
        can_reclaim_heavy_blobs: true,
        broadcast_kind: Some("runtime.storage_heavy_logs_pruning"),
        include_constrained_mode_field: true,
    },
    StorageTier2QuotaActionRow {
        mode: StorageTier2QuotaMode::PrimaryRefuseWithoutBackup,
        backup_required_warning: true,
        can_reclaim_heavy_blobs: false,
        broadcast_kind: Some("runtime.storage_backup_required"),
        include_constrained_mode_field: false,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HeavyBlobPriorityRule {
    is_protected_core: bool,
    is_tool_output: Option<bool>,
    is_trace_or_live_ctx: Option<bool>,
    is_log_ext: Option<bool>,
    priority: Option<u8>,
}

// @table:decisions object=HeavyTaskBlobPriority module=s4_archive_dag_settlement
const HEAVY_TASK_BLOB_PRIORITY_TABLE: &[HeavyBlobPriorityRule] = &[
    HeavyBlobPriorityRule {
        is_protected_core: true,
        is_tool_output: None,
        is_trace_or_live_ctx: None,
        is_log_ext: None,
        priority: None,
    },
    HeavyBlobPriorityRule {
        is_protected_core: false,
        is_tool_output: Some(true),
        is_trace_or_live_ctx: None,
        is_log_ext: None,
        priority: Some(0),
    },
    HeavyBlobPriorityRule {
        is_protected_core: false,
        is_tool_output: Some(false),
        is_trace_or_live_ctx: Some(true),
        is_log_ext: None,
        priority: Some(1),
    },
    HeavyBlobPriorityRule {
        is_protected_core: false,
        is_tool_output: Some(false),
        is_trace_or_live_ctx: Some(false),
        is_log_ext: Some(true),
        priority: Some(2),
    },
    HeavyBlobPriorityRule {
        is_protected_core: false,
        is_tool_output: Some(false),
        is_trace_or_live_ctx: Some(false),
        is_log_ext: Some(false),
        priority: None,
    },
];

// ---------------------------------------------------------------------------
// 2. Pure PlanStep Chronological Merger, Archive Helpers & Blob Classifier
// ---------------------------------------------------------------------------

/// Merges incoming checklist steps against previous steps, preserving `previous_title`,
/// transitioning edited/removed steps through `evaluate_plan_step_transition`, placing
/// superseded historical steps first, and reporting `any_done` for DAG reevaluation.
pub fn merge_task_plan_steps_chronological(
    prev_steps: Vec<PlanStep>,
    incoming: Vec<PlanStep>,
) -> (Vec<PlanStep>, bool) {
    let mut incoming_merged: Vec<PlanStep> = Vec::with_capacity(incoming.len());
    let mut seen_ids = HashSet::new();

    for (idx, mut step) in incoming.into_iter().enumerate() {
        step.id = parse_gate::first_non_empty(&[Some(step.id.as_str())])
            .map_or_else(|| format!("step-{}", idx + 1), str::to_string);
        seen_ids.insert(step.id.clone());
        let reconciled_step = match_prev_plan_step(&prev_steps, step);
        incoming_merged.push(reconciled_step);
    }

    let mut merged: Vec<PlanStep> = Vec::with_capacity(incoming_merged.len() + prev_steps.len());
    for old in prev_steps
        .into_iter()
        .filter(|old| logic::not(seen_ids.contains(&old.id)))
    {
        let removed_status = evaluate_plan_step_transition(&old.status, PlanStepOp::Remove)
            .unwrap_or(PlanStepStatus::Removed);
        merged.push(PlanStep {
            id: old.id,
            title: old.title,
            status: removed_status,
            previous_title: old.previous_title,
        });
    }
    merged.extend(incoming_merged);
    let any_done = merged
        .iter()
        .any(|s| cmp::eq(s.status, PlanStepStatus::Done));
    (merged, any_done)
}

fn match_prev_plan_step(prev_steps: &[PlanStep], step: PlanStep) -> PlanStep {
    let found = prev_steps.iter().find(|p| cmp::eq(&p.id, &step.id));
    mux::mux2_lazy(
        cmp::is_some(&found),
        (found, step),
        |(old_opt, step_in)| {
            let old = old_opt.expect("found is Some");
            let no_prev_title = cmp::is_none(&step_in.previous_title);
            let title_edited = logic::and(cmp::ne(&old.title, &step_in.title), no_prev_title);
            mux::mux2_lazy(
                title_edited,
                (old, step_in),
                |(prev, mut cur)| {
                    cur.previous_title = Some(prev.title.clone());
                    cur.status = evaluate_plan_step_transition(&cur.status, PlanStepOp::Edit)
                        .unwrap_or(cur.status);
                    cur
                },
                |(prev, mut cur)| {
                    cur.previous_title = mux::mux2_lazy(
                        no_prev_title,
                        (prev, cur.previous_title),
                        |(p, _)| p.previous_title.clone(),
                        |(_, existing)| existing,
                    );
                    cur
                },
            )
        },
        |(_, step_in)| step_in,
    )
}

/// Reconciles any open checklist steps when a task reaches a terminal state.
/// Returns `Some(updated_steps)` only when at least one step changed.
pub fn reconcile_terminal_plan_steps(
    current_steps: &[PlanStep],
    outcome_str: &str,
) -> Option<Vec<PlanStep>> {
    let task_succeeded = cmp::eq(outcome_str, "succeeded");
    let mut steps = current_steps.to_vec();
    let mut changed = false;
    for step in &mut steps {
        reconcile_plan_step_on_task_terminal(&step.status, task_succeeded)
            .into_iter()
            .for_each(|next_st| {
                step.status = next_st;
                changed = true;
            });
    }
    changed.then_some(steps)
}

pub fn trim_archived_snapshot_in_memory(
    snap: &mut TaskSnapshot,
    policy: &StorageRetentionPolicyTable,
) {
    snap.images.clear();
    snap.output =
        parse_gate::truncate_chars(&snap.output, policy.archived_output_max_chars, "").0;
}

pub fn matches_archived_task_query(snap: &TaskSnapshot, normalized_lower_query: &str) -> bool {
    let query_valid = logic::and(snap.archived, logic::not(normalized_lower_query.is_empty()));
    mux::mux2_lazy(
        query_valid,
        (snap, normalized_lower_query),
        |(s, q)| {
            logic::any(&[
                s.task_id.to_ascii_lowercase().contains(q),
                s.title.to_ascii_lowercase().contains(q),
                s.directive.to_ascii_lowercase().contains(q),
                s.checkpoint
                    .as_ref()
                    .is_some_and(|c| c.summary.to_ascii_lowercase().contains(q)),
            ])
        },
        |_| false,
    )
}

/// Resolves a task's authoritative terminal completion timestamp so post-completion metadata
/// events (such as Tier-1 `task.archived`) never mask its true completion age or day bucket.
pub fn terminal_activity_timestamp(snap: &TaskSnapshot) -> &str {
    let ck_created = snap.checkpoint.as_ref().map(|c| c.created_at.as_str());
    parse_gate::first_non_empty_or(
        &[snap.closed_at.as_deref(), ck_created],
        snap.updated_at.as_str(),
    )
}

/// Classifies a task directory entry into heavy-blob cleanup priority (`0` = tool outputs,
/// `1` = trace/live-turn-context, `2` = `*.log`).
/// HARD INVARIANT: `journal.jsonl` and `snapshot.json` ALWAYS return `None`.
pub fn classify_heavy_task_blob_priority(file_name: &str) -> Option<u8> {
    let is_protected_core = logic::or(
        cmp::eq(file_name, "journal.jsonl"),
        cmp::eq(file_name, "snapshot.json"),
    );
    let is_tool_output = logic::or3(
        cmp::eq(file_name, "tool-outputs"),
        cmp::eq(file_name, "tool_outputs"),
        logic::and(file_name.starts_with("tool-"), file_name.ends_with(".txt")),
    );
    let is_trace_or_live_ctx = logic::or(
        cmp::eq(file_name, "trace.jsonl"),
        cmp::eq(file_name, "live-turn-context.json"),
    );
    let is_log_ext = file_name.ends_with(".log");

    lut::lookup_unique(HEAVY_TASK_BLOB_PRIORITY_TABLE, |r| {
        logic::and4(
            cmp::eq(r.is_protected_core, is_protected_core),
            lut::cell_eq(r.is_tool_output, is_tool_output),
            lut::cell_eq(r.is_trace_or_live_ctx, is_trace_or_live_ctx),
            lut::cell_eq(r.is_log_ext, is_log_ext),
        )
    })
    .expect("HEAVY_TASK_BLOB_PRIORITY_TABLE is exhaustive and mutually exclusive")
    .priority
}

pub fn distill_task_summary_text(
    snap: &TaskSnapshot,
    policy: &StorageRetentionPolicyTable,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    snap.checkpoint.as_ref().into_iter().for_each(|ck| {
        let title_opt = parse_gate::first_non_empty(&[Some(ck.title.as_str())]);
        title_opt.into_iter().for_each(|t| parts.push(t.to_string()));
        parse_gate::first_non_empty(&[Some(ck.summary.as_str())])
            .filter(|s| cmp::ne(Some(*s), title_opt))
            .into_iter()
            .for_each(|s| parts.push(s.to_string()));
    });

    let use_output = logic::and(
        parts.is_empty(),
        cmp::is_some(&parse_gate::first_non_empty(&[Some(snap.output.as_str())])),
    );
    mux::mux2_lazy(
        use_output,
        (&mut parts, snap.output.trim(), policy.summary_output_clip_chars),
        |(vec_p, out_clean, max_c)| {
            vec_p.push(parse_gate::truncate_chars(out_clean, max_c, "").0);
        },
        |_| {},
    );

    let use_directive = logic::and(
        parts.is_empty(),
        cmp::is_some(&parse_gate::first_non_empty(&[Some(
            snap.directive.as_str(),
        )])),
    );
    mux::mux2_lazy(
        use_directive,
        (
            &mut parts,
            snap.directive.trim(),
            policy.summary_directive_clip_chars,
        ),
        |(vec_p, dir_clean, max_c)| {
            vec_p.push(parse_gate::truncate_chars(dir_clean, max_c, "").0);
        },
        |_| {},
    );

    let joined = parts.join(" — ");
    parse_gate::truncate_chars(&joined, policy.summary_total_clip_chars, "").0
}

pub fn build_evicted_task_summary_record(
    snap: &TaskSnapshot,
    reclaimed_bytes: u64,
    evicted_at_rfc3339: &str,
    backup_path: Option<&str>,
    policy: &StorageRetentionPolicyTable,
) -> Value {
    let summary = distill_task_summary_text(snap, policy);
    let action = mux::mux2(
        cmp::is_some(&backup_path),
        "heavy_logs_moved_to_backup",
        "heavy_logs_pruned_task_preserved",
    );
    let mut rec = json!({
        "taskId": snap.task_id,
        "projectId": snap.project_id,
        "agentKey": snap.agent_key,
        "title": snap.title,
        "status": snap.status,
        "createdAt": snap.created_at,
        "updatedAt": snap.updated_at,
        "evictedAt": evicted_at_rfc3339,
        "reclaimedBytes": reclaimed_bytes,
        "summary": summary,
        "action": action,
    });
    rec.as_object_mut()
        .zip(backup_path)
        .into_iter()
        .for_each(|(obj, bp)| {
            obj.insert("backupPath".into(), Value::String(bp.to_string()));
        });
    rec
}

pub fn should_emit_storage_ceo_alert(
    now_secs: i64,
    prev_alert_secs: i64,
    policy: &StorageRetentionPolicyTable,
) -> bool {
    mux::mux2_lazy(
        cmp::le(prev_alert_secs, 0),
        (now_secs, prev_alert_secs, policy),
        |_| true,
        |(now_s, prev_s, pol)| {
            crate::shared_chips::eval_shared_time_window(
                now_s.max(0) as u64,
                prev_s as u64,
                pol.ceo_alert_cooldown_secs.max(0) as u64,
            )
            .expired
        },
    )
}

// ---------------------------------------------------------------------------
// 3. Circuit A: `S4TaskCloseSettlementPlan` (3-stage Pure CompositeChip)
// ---------------------------------------------------------------------------

pub struct TaskCloseSettlementContext<'a> {
    pub task: &'a TaskSnapshot,
    pub actor: &'a str,
    pub live_descendant_ids: &'a [String],
}

/// Compact hot-port input (`<= 16B <= 64B`) for `S4TaskCloseSettlementPlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskCloseSettlementRequest {
    pub outcome_code: CloseOutcomeCode,
    pub requested_delivery: Option<DeliveryOutcome>,
    pub has_verified_receipt: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskCloseRejection {
    AlreadyClosedOrArchived { task_id: String },
    Forbidden { task_id: String, caller_id: String },
    HasLiveDescendants { task_id: String, live_ids: Vec<String> },
}

#[derive(Debug, Clone, PartialEq)]
pub enum TaskCloseSettlementOutput {
    Rejected(TaskCloseRejection),
    Admitted {
        normalized_outcome: &'static str,
        process_label: &'static str,
        initial_delivery: Option<DeliveryOutcome>,
        effective_delivery: Option<DeliveryOutcome>,
        reconciled_plan_steps: Option<Vec<PlanStep>>,
    },
}

struct CloseStage1Carry(Result<TaskCloseSettlementRequest, TaskCloseRejection>);

struct ResolvedCloseDelivery {
    normalized_outcome: &'static str,
    process_label: &'static str,
    initial_delivery: Option<DeliveryOutcome>,
    effective_delivery: Option<DeliveryOutcome>,
}

struct CloseStage2Carry(Result<ResolvedCloseDelivery, TaskCloseRejection>);

/// Fast pure authority & closed-state precheck so runtime can validate actor access before running
/// delivery-receipt IO checks.
pub fn precheck_task_close_authority(
    snap: &TaskSnapshot,
    actor: &str,
) -> Result<Option<DeliveryOutcome>, TaskCloseRejection> {
    let already_closed = logic::or(snap.archived, cmp::eq(snap.stage, Some(TaskStage::Closed)));
    mux::require(logic::not(already_closed), "ALREADY_CLOSED").map_err(|_| {
        TaskCloseRejection::AlreadyClosedOrArchived {
            task_id: snap.task_id.clone(),
        }
    })?;
    mux::require(can_actor_close_task(snap, actor, &[]), "FORBIDDEN").map_err(|_| {
        TaskCloseRejection::Forbidden {
            task_id: snap.task_id.clone(),
            caller_id: actor.to_string(),
        }
    })?;
    Ok(snap.delivery_outcome)
}

fn adjudicate_close_authority_and_descendants(
    ctx: &TaskCloseSettlementContext<'_>,
    req: TaskCloseSettlementRequest,
) -> Result<CloseStage1Carry, String> {
    let res = precheck_task_close_authority(ctx.task, ctx.actor).and_then(|_| {
        mux::require(ctx.live_descendant_ids.is_empty(), "HAS_LIVE_DESCENDANTS")
            .map(|()| req)
            .map_err(|_| TaskCloseRejection::HasLiveDescendants {
                task_id: ctx.task.task_id.clone(),
                live_ids: ctx.live_descendant_ids.to_vec(),
            })
    });
    Ok(CloseStage1Carry(res))
}

fn resolve_close_delivery_and_process_label(
    ctx: &TaskCloseSettlementContext<'_>,
    carry: CloseStage1Carry,
) -> Result<CloseStage2Carry, String> {
    let resolved = carry.0.map(|req| {
        let policy_row = appsdk_table_engine::find_rule(TASK_CLOSE_OUTCOME_POLICY_TABLE, |r| {
            cmp::eq(r.code, req.outcome_code)
        })
        .expect("TASK_CLOSE_OUTCOME_POLICY_TABLE is mutually exclusive")
        .expect("TASK_CLOSE_OUTCOME_POLICY_TABLE covers all CloseOutcomeCode variants");

        let initial_delivery = mux::mux2(
            policy_row.is_succeeded,
            req.requested_delivery.or(ctx.task.delivery_outcome),
            Some(DeliveryOutcome::Rejected),
        );
        let promote_verified = logic::and3(
            policy_row.is_succeeded,
            req.has_verified_receipt,
            cmp::ne(initial_delivery, Some(DeliveryOutcome::Rejected)),
        );
        let effective_delivery = mux::mux2(
            promote_verified,
            Some(DeliveryOutcome::VerifiedDelivered),
            initial_delivery,
        );
        ResolvedCloseDelivery {
            normalized_outcome: req.outcome_code.as_str(),
            process_label: policy_row.process_label,
            initial_delivery,
            effective_delivery,
        }
    });
    Ok(CloseStage2Carry(resolved))
}

fn reconcile_close_terminal_plan_steps(
    ctx: &TaskCloseSettlementContext<'_>,
    carry: CloseStage2Carry,
) -> Result<TaskCloseSettlementOutput, String> {
    Ok(carry.0.map_or_else(
        TaskCloseSettlementOutput::Rejected,
        |res| {
            let reconciled_plan_steps =
                reconcile_terminal_plan_steps(&ctx.task.plan_steps, res.normalized_outcome);
            TaskCloseSettlementOutput::Admitted {
                normalized_outcome: res.normalized_outcome,
                process_label: res.process_label,
                initial_delivery: res.initial_delivery,
                effective_delivery: res.effective_delivery,
                reconciled_plan_steps,
            }
        },
    ))
}

#[compile_chips(typed)]
pub fn s4_task_close_settlement_plan<'a>(
) -> impl CompositeChip<TaskCloseSettlementContext<'a>, TaskCloseSettlementRequest, TaskCloseSettlementOutput>
{
    StaticChain::bind_chips(
        "S4TaskCloseSettlementPlan",
        "close_settlement_req",
        "close_settlement_plan",
        [
            Chip::new(
                "AdjudicateCloseAuthorityAndDescendants",
                "close_settlement_req",
                "authorized_close",
                Effect::Pure,
                adjudicate_close_authority_and_descendants,
            ),
            Chip::new(
                "ResolveCloseDeliveryAndProcessLabel",
                "authorized_close",
                "resolved_close_delivery",
                Effect::Pure,
                resolve_close_delivery_and_process_label,
            ),
            Chip::new(
                "ReconcileCloseTerminalPlanSteps",
                "resolved_close_delivery",
                "close_settlement_plan",
                Effect::Pure,
                reconcile_close_terminal_plan_steps,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 4. Circuit B: `S2StorageRetentionSweepPlan` (3-stage Pure CompositeChip)
// ---------------------------------------------------------------------------

pub struct StorageRetentionContext<'a> {
    pub tasks: &'a HashMap<String, Arc<TaskSnapshot>>,
    pub max_sessions_mb: u64,
    pub has_backup_dir: bool,
    pub headless: bool,
    pub low_power: bool,
    pub policy: &'a StorageRetentionPolicyTable,
}

/// Compact hot-port input (`32B <= 64B`) for `S2StorageRetentionSweepPlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageRetentionSweepRequest {
    pub now_epoch_secs: i64,
    pub current_managed_bytes: u64,
    pub max_sessions_bytes: u64,
    pub auto_archive_after_days: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tier1AutoArchiveCandidate {
    pub task_id: String,
    pub project_id: String,
    pub title: String,
    pub summary_text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StorageAlertPlan {
    pub broadcast_kind: &'static str,
    pub broadcast_payload: Value,
    pub alert_message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tier2HeavyBlobCandidate {
    pub task_id: String,
    pub day_bucket: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StorageRetentionSweepOutput {
    pub tier1_archive_candidates: Vec<Tier1AutoArchiveCandidate>,
    pub quota_mode: StorageTier2QuotaMode,
    pub backup_required_warning: bool,
    pub alert_plan: Option<StorageAlertPlan>,
    pub can_reclaim_heavy_blobs: bool,
    pub target_bytes: u64,
    pub tier2_blob_candidates: Vec<Tier2HeavyBlobCandidate>,
}

struct RetentionStage1Carry {
    req: StorageRetentionSweepRequest,
    tier1_candidates: Vec<Tier1AutoArchiveCandidate>,
    newly_archived_ids: HashSet<String>,
}

struct RetentionStage2Carry {
    req: StorageRetentionSweepRequest,
    tier1_candidates: Vec<Tier1AutoArchiveCandidate>,
    newly_archived_ids: HashSet<String>,
    quota_mode: StorageTier2QuotaMode,
    backup_required_warning: bool,
    alert_plan: Option<StorageAlertPlan>,
    can_reclaim_heavy_blobs: bool,
    target_bytes: u64,
    protect_recent_cutoff: Option<DateTime<Utc>>,
}

pub fn plan_tier1_auto_archive_candidates(
    tasks: &HashMap<String, Arc<TaskSnapshot>>,
    now_epoch_secs: i64,
    auto_archive_after_days: u64,
    policy: &StorageRetentionPolicyTable,
) -> Vec<Tier1AutoArchiveCandidate> {
    mux::mux2_lazy(
        cmp::eq(auto_archive_after_days, 0),
        (tasks, now_epoch_secs, auto_archive_after_days, policy),
        |_| Vec::new(),
        |(all_tasks, now_secs, after_days, pol)| {
            let now = Utc
                .timestamp_opt(now_secs, 0)
                .single()
                .unwrap_or_else(Utc::now);
            let cutoff = now - Duration::days(after_days as i64);

            let mut out: Vec<Tier1AutoArchiveCandidate> = all_tasks
                .values()
                .filter(|t| {
                    logic::and(
                        logic::not(t.archived),
                        crate::shared_chips::shared_task_lifecycle_flags(t.status).is_terminal,
                    )
                })
                .filter(|t| {
                    DateTime::parse_from_rfc3339(terminal_activity_timestamp(t))
                        .is_ok_and(|dt| cmp::le(dt.with_timezone(&Utc), cutoff))
                })
                .map(|snap| {
                    let pid = parse_gate::first_non_empty_or(
                        &[snap.project_id.as_deref()],
                        DEFAULT_GLOBAL_PROJECT_ID,
                    )
                    .to_string();
                    let distilled = distill_task_summary_text(snap, pol);
                    let summary_text = mux::mux2_owned(
                        distilled.is_empty(),
                        snap.title.clone(),
                        distilled,
                    );
                    Tier1AutoArchiveCandidate {
                        task_id: snap.task_id.clone(),
                        project_id: pid,
                        title: snap.title.clone(),
                        summary_text,
                    }
                })
                .collect();
            out.sort_by(|a, b| a.task_id.cmp(&b.task_id));
            out
        },
    )
}

fn select_tier1_auto_archive_candidates(
    ctx: &StorageRetentionContext<'_>,
    req: StorageRetentionSweepRequest,
) -> Result<RetentionStage1Carry, String> {
    let tier1_candidates = plan_tier1_auto_archive_candidates(
        ctx.tasks,
        req.now_epoch_secs,
        req.auto_archive_after_days,
        ctx.policy,
    );
    let newly_archived_ids: HashSet<String> =
        tier1_candidates.iter().map(|c| c.task_id.clone()).collect();
    Ok(RetentionStage1Carry {
        req,
        tier1_candidates,
        newly_archived_ids,
    })
}

fn build_tier2_storage_alert_plan(
    ctx: &StorageRetentionContext<'_>,
    req: StorageRetentionSweepRequest,
    action_row: &StorageTier2QuotaActionRow,
) -> Option<StorageAlertPlan> {
    action_row.broadcast_kind.map(|broadcast_kind| {
        let mode_name = mux::mux2(ctx.headless, "headless", "low_power");
        let used_mb = req.current_managed_bytes / (1024 * 1024);
        let msg = mux::mux2_lazy(
            action_row.include_constrained_mode_field,
            (mode_name, used_mb, ctx.max_sessions_mb),
            |(m_name, mb, max_mb)| {
                format!(
                    "无头/低功耗节点（模式：{m_name}）本地重型执行日志已达 {mb} MB（上限 {max_mb} MB），且未配置独立备份目录。系统即将优先清理最旧任务的大体积工具输出与 trace 日志（任务记录、用户输入、Checkpoint、修改文件清单与最终报告永久保留）。如需保留全部重型日志，请配置 [storage].sessions_backup_dir。"
                )
            },
            |(_, mb, max_mb)| {
                format!(
                    "主节点本地 sessions 占用已达 {mb} MB（上限 {max_mb} MB），且未配置备份目录，系统已拒绝静默删除。请立即配置 [storage].sessions_backup_dir 以按天无损搬移备份。"
                )
            },
        );
        let broadcast_payload = mux::mux2_lazy(
            action_row.include_constrained_mode_field,
            (&msg, mode_name),
            |(m, m_name)| {
                json!({
                    "totalBytes": req.current_managed_bytes,
                    "limitBytes": req.max_sessions_bytes,
                    "maxSessionsMb": ctx.max_sessions_mb,
                    "mode": m_name,
                    "message": m
                })
            },
            |(m, _)| {
                json!({
                    "totalBytes": req.current_managed_bytes,
                    "limitBytes": req.max_sessions_bytes,
                    "maxSessionsMb": ctx.max_sessions_mb,
                    "message": m
                })
            },
        );
        StorageAlertPlan {
            broadcast_kind,
            broadcast_payload,
            alert_message: msg,
        }
    })
}

fn adjudicate_tier2_quota_and_alert_plan(
    ctx: &StorageRetentionContext<'_>,
    carry: RetentionStage1Carry,
) -> Result<RetentionStage2Carry, String> {
    let req = carry.req;
    let over_quota = logic::and(
        cmp::gt(req.max_sessions_bytes, 0),
        cmp::gt(req.current_managed_bytes, req.max_sessions_bytes),
    );
    let is_constrained_mode = logic::or(ctx.headless, ctx.low_power);

    let rule = appsdk_table_engine::find_rule(STORAGE_TIER2_QUOTA_POLICY_TABLE, |r| {
        logic::and3(
            lut::cell_eq(r.over_quota, over_quota),
            lut::cell_eq(r.has_backup_dir, ctx.has_backup_dir),
            lut::cell_eq(r.is_constrained_mode, is_constrained_mode),
        )
    })
    .expect("STORAGE_TIER2_QUOTA_POLICY_TABLE is mutually exclusive")
    .expect("STORAGE_TIER2_QUOTA_POLICY_TABLE is total");

    let action_row = lut::lookup_unique(STORAGE_TIER2_QUOTA_ACTION_TABLE, |r| {
        cmp::eq(r.mode, rule.mode)
    })
    .expect("STORAGE_TIER2_QUOTA_ACTION_TABLE covers every StorageTier2QuotaMode");

    let alert_plan = build_tier2_storage_alert_plan(ctx, req, action_row);
    let target_bytes =
        req.max_sessions_bytes.saturating_mul(ctx.policy.target_watermark_pct) / 100;
    let now = Utc
        .timestamp_opt(req.now_epoch_secs, 0)
        .single()
        .unwrap_or_else(Utc::now);
    let protect_recent_cutoff = cmp::ge(
        req.max_sessions_bytes,
        ctx.policy.protect_recent_min_cap_bytes,
    )
    .then(|| now - Duration::hours(ctx.policy.protect_recent_hours));

    Ok(RetentionStage2Carry {
        req,
        tier1_candidates: carry.tier1_candidates,
        newly_archived_ids: carry.newly_archived_ids,
        quota_mode: rule.mode,
        backup_required_warning: action_row.backup_required_warning,
        alert_plan,
        can_reclaim_heavy_blobs: action_row.can_reclaim_heavy_blobs,
        target_bytes,
        protect_recent_cutoff,
    })
}

fn rank_tier2_heavy_blob_candidates(
    ctx: &StorageRetentionContext<'_>,
    carry: RetentionStage2Carry,
) -> Result<StorageRetentionSweepOutput, String> {
    let tier2_blob_candidates = mux::mux2_lazy(
        carry.can_reclaim_heavy_blobs,
        (
            ctx,
            carry.req.now_epoch_secs,
            carry.protect_recent_cutoff,
            &carry.newly_archived_ids,
        ),
        |(c, now_secs, cutoff_opt, newly_arch)| {
            let now = Utc
                .timestamp_opt(now_secs, 0)
                .single()
                .unwrap_or_else(Utc::now);
            let fallback_day = now.format("%Y-%m-%d").to_string();

            let mut raw_list: Vec<(bool, String, String, String)> = c
                .tasks
                .values()
                .filter(|t| crate::shared_chips::shared_task_lifecycle_flags(t.status).is_terminal)
                .filter(|t| {
                    cutoff_opt.is_none_or(|cutoff| {
                        DateTime::parse_from_rfc3339(terminal_activity_timestamp(t))
                            .map(|dt| cmp::le(dt.with_timezone(&Utc), cutoff))
                            .unwrap_or(true)
                    })
                })
                .map(|t| {
                    let is_archived = logic::or(t.archived, newly_arch.contains(&t.task_id));
                    let term_ts = terminal_activity_timestamp(t);
                    let day_bucket = term_ts
                        .get(..10)
                        .filter(|d| {
                            logic::and3(
                                cmp::eq(d.len(), 10),
                                cmp::eq(d.as_bytes()[4], b'-'),
                                cmp::eq(d.as_bytes()[7], b'-'),
                            )
                        })
                        .map(ToString::to_string)
                        .unwrap_or_else(|| fallback_day.clone());
                    (
                        logic::not(is_archived),
                        term_ts.to_string(),
                        t.task_id.clone(),
                        day_bucket,
                    )
                })
                .collect();
            raw_list.sort_by(|a, b| {
                a.0.cmp(&b.0)
                    .then_with(|| a.1.cmp(&b.1))
                    .then_with(|| a.2.cmp(&b.2))
            });

            raw_list
                .into_iter()
                .map(|(_, _, task_id, day_bucket)| Tier2HeavyBlobCandidate {
                    task_id,
                    day_bucket,
                })
                .collect()
        },
        |_| Vec::new(),
    );

    Ok(StorageRetentionSweepOutput {
        tier1_archive_candidates: carry.tier1_candidates,
        quota_mode: carry.quota_mode,
        backup_required_warning: carry.backup_required_warning,
        alert_plan: carry.alert_plan,
        can_reclaim_heavy_blobs: carry.can_reclaim_heavy_blobs,
        target_bytes: carry.target_bytes,
        tier2_blob_candidates,
    })
}

#[compile_chips(typed)]
pub fn s2_storage_retention_sweep_plan<'a>(
) -> impl CompositeChip<StorageRetentionContext<'a>, StorageRetentionSweepRequest, StorageRetentionSweepOutput>
{
    StaticChain::bind_chips(
        "S2StorageRetentionSweepPlan",
        "retention_sweep_req",
        "retention_sweep_plan",
        [
            Chip::new(
                "SelectTier1AutoArchiveCandidates",
                "retention_sweep_req",
                "after_tier1_archive",
                Effect::Pure,
                select_tier1_auto_archive_candidates,
            ),
            Chip::new(
                "AdjudicateTier2QuotaAndAlertPlan",
                "after_tier1_archive",
                "after_tier2_quota",
                Effect::Pure,
                adjudicate_tier2_quota_and_alert_plan,
            ),
            Chip::new(
                "RankTier2HeavyBlobCandidates",
                "after_tier2_quota",
                "retention_sweep_plan",
                Effect::Pure,
                rank_tier2_heavy_blob_candidates,
            ),
        ],
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionRetentionClass {
    SubagentOrSystemTransient,
    StandardRootTask,
    SharedMainSession,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionTtlRetentionAction {
    Keep,
    PruneOldTails,
    PurgeTaskArtifacts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionTtlRetentionRow {
    pub class: SessionRetentionClass,
    pub root_and_parent_closed: Option<bool>,
    pub memory_ready: Option<bool>,
    pub ttl_elapsed: Option<bool>,
    pub action: SessionTtlRetentionAction,
}

// @table:decisions object=SessionTtlRetentionPolicy module=s4_archive_dag_settlement
pub const SESSION_TTL_RETENTION_TABLE: &[SessionTtlRetentionRow] = &[
    SessionTtlRetentionRow {
        class: SessionRetentionClass::SharedMainSession,
        root_and_parent_closed: None,
        memory_ready: None,
        ttl_elapsed: None,
        action: SessionTtlRetentionAction::PruneOldTails,
    },
    SessionTtlRetentionRow {
        class: SessionRetentionClass::SubagentOrSystemTransient,
        root_and_parent_closed: Some(false),
        memory_ready: None,
        ttl_elapsed: None,
        action: SessionTtlRetentionAction::Keep,
    },
    SessionTtlRetentionRow {
        class: SessionRetentionClass::SubagentOrSystemTransient,
        root_and_parent_closed: Some(true),
        memory_ready: None,
        ttl_elapsed: Some(false),
        action: SessionTtlRetentionAction::Keep,
    },
    SessionTtlRetentionRow {
        class: SessionRetentionClass::SubagentOrSystemTransient,
        root_and_parent_closed: Some(true),
        memory_ready: None,
        ttl_elapsed: Some(true),
        action: SessionTtlRetentionAction::PurgeTaskArtifacts,
    },
    SessionTtlRetentionRow {
        class: SessionRetentionClass::StandardRootTask,
        root_and_parent_closed: Some(false),
        memory_ready: None,
        ttl_elapsed: None,
        action: SessionTtlRetentionAction::Keep,
    },
    SessionTtlRetentionRow {
        class: SessionRetentionClass::StandardRootTask,
        root_and_parent_closed: Some(true),
        memory_ready: Some(false),
        ttl_elapsed: None,
        action: SessionTtlRetentionAction::Keep,
    },
    SessionTtlRetentionRow {
        class: SessionRetentionClass::StandardRootTask,
        root_and_parent_closed: Some(true),
        memory_ready: Some(true),
        ttl_elapsed: Some(false),
        action: SessionTtlRetentionAction::Keep,
    },
    SessionTtlRetentionRow {
        class: SessionRetentionClass::StandardRootTask,
        root_and_parent_closed: Some(true),
        memory_ready: Some(true),
        ttl_elapsed: Some(true),
        action: SessionTtlRetentionAction::PurgeTaskArtifacts,
    },
];

pub fn evaluate_session_ttl_retention(
    class: SessionRetentionClass,
    root_and_parent_closed: bool,
    memory_ready: bool,
    ttl_elapsed: bool,
) -> Result<SessionTtlRetentionAction, String> {
    let row = appsdk_table_engine::find_rule(SESSION_TTL_RETENTION_TABLE, |r| {
        logic::and4(
            cmp::eq(r.class, class),
            lut::cell_eq(r.root_and_parent_closed, root_and_parent_closed),
            lut::cell_eq(r.memory_ready, memory_ready),
            lut::cell_eq(r.ttl_elapsed, ttl_elapsed),
        )
    })
    .map_err(|code| format!("SESSION_TTL_RETENTION_TABLE conflict: {code}"))?
    .ok_or_else(|| {
        format!(
            "SESSION_TTL_RETENTION_TABLE missing rule for ({class:?}, closed={root_and_parent_closed}, mem={memory_ready}, ttl={ttl_elapsed})"
        )
    })?;
    Ok(row.action)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionTtlSweepPlan {
    /// Bottom-up (leaf-to-parent) ordered task IDs to physically purge.
    pub purge_task_ids: Vec<String>,
    /// Shared main session task IDs eligible for stale archived checkpoint-tail cleanup (> global TTL).
    pub shared_main_tail_prune_task_ids: Vec<String>,
}

fn is_shared_main_session_pure(snap: &TaskSnapshot) -> bool {
    crate::shared_chips::shared_main_session_classifier_chip()
        .run(
            &crate::shared_chips::SharedChipPolicyTable,
            crate::shared_chips::SharedMainSessionClassifierRequest { snapshot: snap },
        )
        .unwrap_or(false)
}

fn classify_session_retention_class(snap: &TaskSnapshot) -> SessionRetentionClass {
    let is_transient = logic::or3(
        cmp::is_some(&snap.subagent_role),
        cmp::is_some(&snap.parent_task_id),
        snap.skips_memory_curation(),
    );
    mux::priority_mux(
        [
            (
                is_shared_main_session_pure(snap),
                SessionRetentionClass::SharedMainSession,
            ),
            (
                is_transient,
                SessionRetentionClass::SubagentOrSystemTransient,
            ),
        ],
        SessionRetentionClass::StandardRootTask,
    )
}

fn ancestors_and_self_closed_with_depth(
    tasks: &HashMap<String, Arc<TaskSnapshot>>,
    snap: &TaskSnapshot,
) -> (bool, usize) {
    crate::shared_chips::task_ancestry_walker_chip()
        .run(
            &crate::shared_chips::SharedChipPolicyTable,
            crate::shared_chips::TaskAncestryWalkerRequest {
                tasks,
                task_id: &snap.task_id,
                snapshot: Some(snap),
                max_hops: 16,
                close_mode: crate::shared_chips::AncestryCloseMode::ClosedOnly,
            },
        )
        .map(|out| (out.all_closed, out.depth))
        .unwrap_or((false, 0))
}

/// Plans hierarchical 1-day (subagent/system transient) and 7-day (memory-scanned global/root)
/// session TTL purges in leaf-to-parent bottom-up order, plus shared-main stale tail pruning.
pub fn plan_session_ttl_purge_candidates(
    tasks: &HashMap<String, Arc<TaskSnapshot>>,
    now_epoch_secs: i64,
    subagent_retention_days: u64,
    global_retention_days: u64,
    memory_audit_disabled: bool,
) -> SessionTtlSweepPlan {
    let now = Utc
        .timestamp_opt(now_epoch_secs, 0)
        .single()
        .unwrap_or_else(Utc::now);

    let mut purge_entries: Vec<(usize, String)> = Vec::new();
    let mut shared_main_tail_prune_task_ids: Vec<String> = Vec::new();

    for snap in tasks.values() {
        let class = classify_session_retention_class(snap);
        let retention_days = mux::mux2(
            cmp::eq(class, SessionRetentionClass::SubagentOrSystemTransient),
            subagent_retention_days,
            global_retention_days,
        );
        let ttl_elapsed = logic::and(
            cmp::gt(retention_days, 0),
            DateTime::parse_from_rfc3339(terminal_activity_timestamp(snap)).is_ok_and(|dt| {
                let cutoff = now - Duration::days(retention_days as i64);
                cmp::le(dt.with_timezone(&Utc), cutoff)
            }),
        );
        let (root_and_parent_closed, depth) = ancestors_and_self_closed_with_depth(tasks, snap);
        let memory_ready = logic::or(
            cmp::is_some(&snap.memory_scanned_at),
            memory_audit_disabled,
        );

        evaluate_session_ttl_retention(class, root_and_parent_closed, memory_ready, ttl_elapsed)
            .ok()
            .into_iter()
            .for_each(|action| {
                let is_prune_tails = logic::and(
                    cmp::eq(action, SessionTtlRetentionAction::PruneOldTails),
                    cmp::gt(global_retention_days, 0),
                );
                mux::mux2_lazy(
                    is_prune_tails,
                    (&mut shared_main_tail_prune_task_ids, &snap.task_id),
                    |(vec_tail, tid)| vec_tail.push(tid.clone()),
                    |_| {},
                );
                let is_purge = cmp::eq(action, SessionTtlRetentionAction::PurgeTaskArtifacts);
                mux::mux2_lazy(
                    is_purge,
                    (&mut purge_entries, depth, &snap.task_id),
                    |(vec_purge, d, tid)| vec_purge.push((d, tid.clone())),
                    |_| {},
                );
            });
    }

    purge_entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    shared_main_tail_prune_task_ids.sort();

    SessionTtlSweepPlan {
        purge_task_ids: purge_entries.into_iter().map(|(_, id)| id).collect(),
        shared_main_tail_prune_task_ids,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::{default_explicit_agent_for_project, TaskStatus};

    fn mk_task(id: &str, agent: &str, status: TaskStatus, ts: &str) -> TaskSnapshot {
        serde_json::from_value(json!({
            "taskId": id,
            "title": format!("Title {id}"),
            "directive": "run directive",
            "projectId": "proj-a",
            "creatorId": agent,
            "agentKey": agent,
            "currentOwner": agent,
            "ownerEpoch": 1,
            "status": status,
            "stage": "executing",
            "createdAt": ts,
            "updatedAt": ts,
            "output": format!("Final output for {id}")
        }))
        .unwrap()
    }

    #[test]
    fn inspect_and_wiring_match_for_close_and_retention_circuits() {
        let insp_close = s4_task_close_settlement_plan().inspect();
        assert_eq!(insp_close.graph.id, "S4TaskCloseSettlementPlan");
        assert_eq!(
            insp_close
                .execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            [
                "AdjudicateCloseAuthorityAndDescendants",
                "ResolveCloseDeliveryAndProcessLabel",
                "ReconcileCloseTerminalPlanSteps",
            ]
        );
        pipeline_runtime::graph_topology(&insp_close.graph).unwrap();

        let insp_ret = s2_storage_retention_sweep_plan().inspect();
        assert_eq!(insp_ret.graph.id, "S2StorageRetentionSweepPlan");
        assert_eq!(
            insp_ret
                .execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            [
                "SelectTier1AutoArchiveCandidates",
                "AdjudicateTier2QuotaAndAlertPlan",
                "RankTier2HeavyBlobCandidates",
            ]
        );
        pipeline_runtime::graph_topology(&insp_ret.graph).unwrap();
    }

    #[test]
    fn s4_task_close_settlement_enforces_live_descendants_upgrades_verified_delivery_and_reconciles_steps() {
        let exp = default_explicit_agent_for_project("proj-a");
        let mut snap = mk_task(
            "t-close-1",
            &exp,
            TaskStatus::ReadyForReview,
            "2026-12-15T18:00:00Z",
        );
        snap.plan_steps = vec![PlanStep {
            id: "step-1".into(),
            title: "Verify gates".into(),
            status: PlanStepStatus::InProgress,
            previous_title: None,
        }];

        let live_kids = vec!["t-child-running".to_string()];
        let blocked_out = s4_task_close_settlement_plan()
            .run(
                &TaskCloseSettlementContext {
                    task: &snap,
                    actor: &exp,
                    live_descendant_ids: &live_kids,
                },
                TaskCloseSettlementRequest {
                    outcome_code: CloseOutcomeCode::Succeeded,
                    requested_delivery: None,
                    has_verified_receipt: true,
                },
            )
            .unwrap();
        assert!(matches!(
            blocked_out,
            TaskCloseSettlementOutput::Rejected(TaskCloseRejection::HasLiveDescendants { .. })
        ));

        let admitted = s4_task_close_settlement_plan()
            .run(
                &TaskCloseSettlementContext {
                    task: &snap,
                    actor: &exp,
                    live_descendant_ids: &[],
                },
                TaskCloseSettlementRequest {
                    outcome_code: CloseOutcomeCode::Succeeded,
                    requested_delivery: None,
                    has_verified_receipt: true,
                },
            )
            .unwrap();
        match admitted {
            TaskCloseSettlementOutput::Admitted {
                normalized_outcome,
                effective_delivery,
                reconciled_plan_steps,
                ..
            } => {
                assert_eq!(normalized_outcome, "succeeded");
                assert_eq!(effective_delivery, Some(DeliveryOutcome::VerifiedDelivered));
                let steps = reconciled_plan_steps.expect("open step should reconcile");
                assert_eq!(steps[0].status, PlanStepStatus::Done);
            }
            other => panic!("expected Admitted, got {other:?}"),
        }
    }

    #[test]
    fn s2_storage_retention_cold_table_replacement_steers_watermark_and_recent_protection_window() {
        let exp = default_explicit_agent_for_project("proj-a");
        let now_dt = DateTime::parse_from_rfc3339("2026-12-15T18:00:00Z").unwrap();
        let old_ts = "2026-12-01T10:00:00Z";
        let twelve_hours_ago = "2026-12-15T06:00:00Z";

        let t_old = mk_task("t-old", &exp, TaskStatus::Succeeded, old_ts);
        let t_12h = mk_task("t-12h", &exp, TaskStatus::Succeeded, twelve_hours_ago);
        let t_live = mk_task("t-live", &exp, TaskStatus::Running, old_ts);
        let tasks: HashMap<String, Arc<TaskSnapshot>> = [t_old, t_12h, t_live]
            .into_iter()
            .map(|t| (t.task_id.clone(), Arc::new(t)))
            .collect();

        let cap = 20 * 1024 * 1024;
        let req = StorageRetentionSweepRequest {
            now_epoch_secs: now_dt.timestamp(),
            current_managed_bytes: 25 * 1024 * 1024,
            max_sessions_bytes: cap,
            auto_archive_after_days: 7,
        };

        let out_default = s2_storage_retention_sweep_plan()
            .run(
                &StorageRetentionContext {
                    tasks: &tasks,
                    max_sessions_mb: 20,
                    has_backup_dir: true,
                    headless: false,
                    low_power: false,
                    policy: &DEFAULT_STORAGE_RETENTION_POLICY_TABLE,
                },
                req,
            )
            .unwrap();
        assert_eq!(out_default.target_bytes, (cap * 80) / 100);
        assert_eq!(out_default.tier1_archive_candidates.len(), 1);
        assert_eq!(out_default.tier2_blob_candidates.len(), 1);
        assert_eq!(out_default.tier2_blob_candidates[0].task_id, "t-old");
        assert_eq!(out_default.tier2_blob_candidates[0].day_bucket, "2026-12-01");

        let custom_policy = StorageRetentionPolicyTable {
            target_watermark_pct: 50,
            protect_recent_hours: 6,
            ..DEFAULT_STORAGE_RETENTION_POLICY_TABLE
        };
        let out_custom = s2_storage_retention_sweep_plan()
            .run(
                &StorageRetentionContext {
                    tasks: &tasks,
                    max_sessions_mb: 20,
                    has_backup_dir: true,
                    headless: false,
                    low_power: false,
                    policy: &custom_policy,
                },
                req,
            )
            .unwrap();
        assert_eq!(out_custom.target_bytes, (cap * 50) / 100);
        assert_eq!(
            out_custom
                .tier2_blob_candidates
                .iter()
                .map(|c| c.task_id.as_str())
                .collect::<Vec<_>>(),
            ["t-old", "t-12h"]
        );

        assert_eq!(classify_heavy_task_blob_priority("journal.jsonl"), None);
        assert_eq!(classify_heavy_task_blob_priority("snapshot.json"), None);
        assert_eq!(classify_heavy_task_blob_priority("tool-outputs"), Some(0));
        assert_eq!(classify_heavy_task_blob_priority("trace.jsonl"), Some(1));
        assert_eq!(classify_heavy_task_blob_priority("worker.log"), Some(2));
    }

    #[test]
    fn session_ttl_retention_enforces_parent_closed_memory_gate_and_bottom_up_order() {
        let now_secs = DateTime::parse_from_rfc3339("2026-12-18T12:00:00Z")
            .unwrap()
            .timestamp();

        let mut shared_main = mk_task(
            "t-main",
            &default_explicit_agent_for_project("proj-a"),
            TaskStatus::Running,
            "2026-12-01T00:00:00Z",
        );
        shared_main.stage = Some(TaskStage::Executing);
        shared_main.closed_at = None;

        let mut open_parent = mk_task(
            "t-open-parent",
            "proj-a:implicit",
            TaskStatus::Blocked,
            "2026-12-10T00:00:00Z",
        );
        open_parent.stage = Some(TaskStage::BlockedEscalated);
        open_parent.closed_at = None;

        let mut child_under_open_parent = mk_task(
            "t-child-blocked-parent",
            "proj-a:implicit",
            TaskStatus::Succeeded,
            "2026-12-10T00:00:00Z",
        );
        child_under_open_parent.parent_task_id = Some("t-open-parent".into());
        child_under_open_parent.subagent_role = Some(ha_types::SubagentRole::Worker);
        child_under_open_parent.stage = Some(TaskStage::Closed);
        child_under_open_parent.closed_at = Some("2026-12-10T00:00:00Z".into());

        let mut closed_root_scanned = mk_task(
            "t-root-scanned",
            "proj-a:implicit",
            TaskStatus::Succeeded,
            "2026-12-10T00:00:00Z",
        );
        closed_root_scanned.stage = Some(TaskStage::Closed);
        closed_root_scanned.closed_at = Some("2026-12-10T00:00:00Z".into());
        closed_root_scanned.memory_scanned_at = Some("2026-12-11T00:00:00Z".into());

        let mut closed_root_unscanned = mk_task(
            "t-root-unscanned",
            "proj-a:implicit",
            TaskStatus::Succeeded,
            "2026-12-01T00:00:00Z",
        );
        closed_root_unscanned.stage = Some(TaskStage::Closed);
        closed_root_unscanned.closed_at = Some("2026-12-01T00:00:00Z".into());

        let mut child_under_closed_root = mk_task(
            "t-child-ready",
            "proj-a:implicit",
            TaskStatus::Succeeded,
            "2026-12-16T00:00:00Z",
        );
        child_under_closed_root.parent_task_id = Some("t-root-scanned".into());
        child_under_closed_root.subagent_role = Some(ha_types::SubagentRole::Worker);
        child_under_closed_root.stage = Some(TaskStage::Closed);
        child_under_closed_root.closed_at = Some("2026-12-16T00:00:00Z".into());

        let mut grandchild_under_closed_root = mk_task(
            "t-grandchild-ready",
            "proj-a:implicit",
            TaskStatus::Succeeded,
            "2026-12-16T00:00:00Z",
        );
        grandchild_under_closed_root.parent_task_id = Some("t-child-ready".into());
        grandchild_under_closed_root.subagent_role = Some(ha_types::SubagentRole::Worker);
        grandchild_under_closed_root.stage = Some(TaskStage::Closed);
        grandchild_under_closed_root.closed_at = Some("2026-12-16T00:00:00Z".into());

        let mut system_transient = mk_task(
            "t-sys-audit",
            "proj-a:memory",
            TaskStatus::Succeeded,
            "2026-12-16T00:00:00Z",
        );
        system_transient.task_category = ha_types::TaskCategory::MemoryAudit;
        system_transient.stage = Some(TaskStage::Closed);
        system_transient.closed_at = Some("2026-12-16T00:00:00Z".into());

        let tasks = HashMap::from([
            ("t-main".into(), Arc::new(shared_main)),
            ("t-open-parent".into(), Arc::new(open_parent)),
            ("t-child-blocked-parent".into(), Arc::new(child_under_open_parent)),
            ("t-root-scanned".into(), Arc::new(closed_root_scanned)),
            ("t-root-unscanned".into(), Arc::new(closed_root_unscanned)),
            ("t-child-ready".into(), Arc::new(child_under_closed_root)),
            ("t-grandchild-ready".into(), Arc::new(grandchild_under_closed_root)),
            ("t-sys-audit".into(), Arc::new(system_transient)),
        ]);

        let plan = plan_session_ttl_purge_candidates(&tasks, now_secs, 1, 7, false);
        assert_eq!(plan.shared_main_tail_prune_task_ids, vec!["t-main"]);
        assert_eq!(
            plan.purge_task_ids,
            vec![
                "t-grandchild-ready",
                "t-child-ready",
                "t-root-scanned",
                "t-sys-audit",
            ]
        );

        let plan_audit_off = plan_session_ttl_purge_candidates(&tasks, now_secs, 1, 7, true);
        assert!(plan_audit_off
            .purge_task_ids
            .contains(&"t-root-unscanned".to_string()));
    }
}
