// @chip:circuit-pure
//! S7 Active Stall Sweep & Inspection Planner:
//! pure `#[appsdk_chip_compiler::compile_chips(typed)]` `CompositeChip` circuits and
//! zero-IO, zero-branch helpers separating stall progress folding, active running-task stall
//! adjudication and callchain stall inspection report synthesis from `watchdog/stall_detect.rs`.
//!
//! Compiled `Effect::Pure` circuits (`@chip:circuit-pure`):
//! 1. `S7ActiveStallSweepPlan`:
//!    `L0ThresholdFold -> AdjudicateStallRestartCandidates`

use std::sync::Arc;
use crate::fsm::task_fsm_op::task_waits_for_approval;
use crate::fsm::{
    evaluate_stall_candidate_eligibility, evaluate_stall_watchdog_step, is_stall_progress_event,
    StallCandidateDisposition, StallCandidateFacts, StallWatchdogOp,
};
use crate::shared_chips::eval_shared_time_window;
use appsdk_chip_compiler::compile_chips;
use chrono::{DateTime, TimeZone, Utc};
use ha_types::{JournalEntry, TaskSnapshot, TaskStage, TaskStatus};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::{cmp, logic, mux, parse_gate};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Cold tunable policy parameters for stall inspection report synthesis (replaceable in tests).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZombieDeadlockPolicyTable {
    pub min_retry_cooldown_secs: u64,
    pub hub_summary_max_chars: usize,
    pub trace_tail_take: usize,
    pub trace_detail_max_chars: usize,
    pub subject_title_max_chars: usize,
}

// Policy defaults for stall inspection synthesis (single constant struct; not a row table).
pub const DEFAULT_ZOMBIE_DEADLOCK_POLICY_TABLE: ZombieDeadlockPolicyTable =
    ZombieDeadlockPolicyTable {
        min_retry_cooldown_secs: 600,
        hub_summary_max_chars: 600,
        trace_tail_take: 4,
        trace_detail_max_chars: 120,
        subject_title_max_chars: 36,
    };

// ---------------------------------------------------------------------------
// 1. Streaming Journal Real-Progress Fold + Callchain Inspection Report Plan
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Clone)]
pub struct StallJournalProgressFold {
    pub retry_backoff_pending: bool,
    pub progress: Option<(DateTime<Utc>, String)>,
    pub restarted_evidence_keys: HashSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RealProgressEvidence {
    pub timestamp: DateTime<Utc>,
    pub evidence_key: String,
    pub restart_already_recorded: bool,
    pub retry_backoff_pending: bool,
}

pub fn fold_stall_progress_entry(
    st: &mut StallJournalProgressFold,
    entry: &JournalEntry,
    now: DateTime<Utc>,
) {
    let now_ms = now.timestamp_millis().max(0) as u64;
    st.retry_backoff_pending = logic::and(
        cmp::eq(entry.kind.as_str(), "task.retry"),
        entry
            .data
            .get("delayMs")
            .and_then(Value::as_u64)
            .is_some_and(|delay_ms| {
                DateTime::parse_from_rfc3339(&entry.ts)
                    .ok()
                    .is_some_and(|at| {
                        let anchor_ms = at.with_timezone(&Utc).timestamp_millis().max(0) as u64;
                        logic::not(eval_shared_time_window(now_ms, anchor_ms, delay_ms).expired)
                    })
            }),
    );

    let is_progress =
        is_stall_progress_event(&entry.kind, entry.data.get("ok").and_then(Value::as_bool));
    mux::mux2_lazy(
        is_progress,
        (&mut st.progress, entry),
        |(prog, e)| {
            *prog = DateTime::parse_from_rfc3339(&e.ts)
                .ok()
                .map(|dt| (dt.with_timezone(&Utc), format!("{}:{}", e.seq, e.ts)));
        },
        |_| {},
    );

    let is_restarted_stall = logic::and(
        cmp::eq(entry.kind.as_str(), "task.stalled"),
        cmp::eq(
            entry.data.get("restartRequested").and_then(Value::as_bool),
            Some(true),
        ),
    );
    is_restarted_stall
        .then(|| entry.data.get("progressEvidence").and_then(Value::as_str))
        .flatten()
        .into_iter()
        .for_each(|key| {
            st.restarted_evidence_keys.insert(key.to_string());
        });
}

pub fn finalize_stall_progress_fold(
    folded: StallJournalProgressFold,
    fallback_created_at: &str,
) -> Option<RealProgressEvidence> {
    let (timestamp, evidence_key) = folded.progress.or_else(|| {
        DateTime::parse_from_rfc3339(fallback_created_at)
            .ok()
            .map(|dt| {
                (
                    dt.with_timezone(&Utc),
                    format!("created:{fallback_created_at}"),
                )
            })
    })?;
    let restart_already_recorded = folded.restarted_evidence_keys.contains(&evidence_key);
    Some(RealProgressEvidence {
        timestamp,
        evidence_key,
        restart_already_recorded,
        retry_backoff_pending: folded.retry_backoff_pending,
    })
}

pub struct StallInspectionReportInput<'a> {
    pub task_id: &'a str,
    pub task_title: &'a str,
    pub target_mode: &'a str,
    pub stalled_task_id: &'a str,
    pub stalled_title: &'a str,
    pub stalled_agent_key: &'a str,
    pub stalled_status: &'a str,
    pub stalled_since: &'a str,
    pub stalled_idle_secs: u64,
    pub stuck_step: &'a str,
    pub call_chain_path: &'a [String],
    pub explicit_target: &'a str,
    pub superior_target: &'a str,
    pub tail_entries: &'a [JournalEntry],
}

#[derive(Debug, Clone, PartialEq)]
pub struct StallInspectionReportPlan {
    pub mode: &'static str,
    pub target_agent: String,
    pub subject: String,
    pub body: String,
    pub journal_event_data: BTreeMap<String, Value>,
}

pub fn plan_stall_inspection_report(
    input: &StallInspectionReportInput<'_>,
    policy: &ZombieDeadlockPolicyTable,
) -> StallInspectionReportPlan {
    let is_explicit = input.target_mode.eq_ignore_ascii_case("explicit");
    let mode = mux::mux2(is_explicit, "explicit", "superior");
    let target_agent =
        mux::mux2(is_explicit, input.explicit_target, input.superior_target).to_string();

    let recent_trace: Vec<String> = input
        .tail_entries
        .iter()
        .rev()
        .take(policy.trace_tail_take)
        .map(|e| {
            let detail = e
                .data
                .get("name")
                .or_else(|| e.data.get("title"))
                .or_else(|| e.data.get("summary"))
                .or_else(|| e.data.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let clipped = parse_gate::truncate_chars(detail, policy.trace_detail_max_chars, "").0;
            mux::mux2_lazy(
                clipped.is_empty(),
                (e, clipped),
                |(entry, _)| format!("- [{}] {}", entry.ts, entry.kind),
                |(entry, clip)| format!("- [{}] {} · {}", entry.ts, entry.kind, clip),
            )
        })
        .collect();
    let trace_block = mux::mux2_lazy(
        recent_trace.is_empty(),
        &recent_trace,
        |_| "（无近期日志记录）".to_string(),
        |lines| lines.join("\n"),
    );
    let idle_mins = input.stalled_idle_secs / 60;
    let idle_rem_secs = input.stalled_idle_secs % 60;
    let idle_human = mux::mux2_lazy(
        cmp::gt(idle_mins, 0),
        (idle_mins, idle_rem_secs),
        |(m, s)| format!("{m}m{s:02}s"),
        |(_, s)| format!("{s}s"),
    );
    let chain_str = input.call_chain_path.join(" -> ");
    let clipped_title =
        parse_gate::truncate_chars(input.stalled_title, policy.subject_title_max_chars, "").0;
    let subject = format!("[疑似卡滞检查] {clipped_title}（静默 {idle_human}）");
    let body = format!(
        "[调用链疑似卡滞检查派发 · 目标：{mode}]\n\
         - 触发检查任务：{}（{}）\n\
         - 疑似停止推理节点：{}（{}，角色：{}，状态：{}）\n\
         - 调用链路径：{}\n\
         - 最近有效执行时间：{}（已静默 {}）\n\
         - 疑似卡在步骤：{}\n\
         - 近期执行轨迹：\n{}\n\n\
         请立即调用 `swarm.read({{ taskId: \"{}\" }})` 核查真实进度，并自主决定处置动作：\n\
         1. 若确认仍在等待长命令/构建：记录观察结论即可，不要误杀；\n\
         2. 若确认已停止推理或陷入死循环：立即通过 `swarm.send` 发送纠偏指令、调用 `task.resume` 唤醒，或调用 `task.close` 关闭后重派最小替代任务。",
        input.task_title,
        input.task_id,
        input.stalled_title,
        input.stalled_task_id,
        input.stalled_agent_key,
        input.stalled_status,
        chain_str,
        input.stalled_since,
        idle_human,
        input.stuck_step,
        trace_block,
        input.stalled_task_id,
    );

    let mut ev = BTreeMap::new();
    ev.insert("targetMode".into(), Value::String(mode.to_string()));
    ev.insert("targetAgentKey".into(), Value::String(target_agent.clone()));
    ev.insert(
        "stalledTaskId".into(),
        Value::String(input.stalled_task_id.to_string()),
    );
    ev.insert(
        "stuckStep".into(),
        Value::String(input.stuck_step.to_string()),
    );
    ev.insert("idleSecs".into(), json!(input.stalled_idle_secs));

    StallInspectionReportPlan {
        mode,
        target_agent,
        subject,
        body,
        journal_event_data: ev,
    }
}

// ---------------------------------------------------------------------------
// 2. Circuit A: `S7ActiveStallSweepPlan` (2-stage Pure CompositeChip)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningStallPreCandidate {
    pub task_id: String,
    pub in_active: bool,
    pub created_at: String,
}

/// Pure pre-filter over `tasks` + `active` + timer task IDs before replaying per-task journals.
pub fn select_running_stall_pre_candidates<'a>(
    tasks: &'a HashMap<String, Arc<TaskSnapshot>>,
    active: &HashSet<String>,
    timer_task_ids: &HashSet<&'a str>,
) -> Vec<RunningStallPreCandidate> {
    tasks
        .values()
        .filter_map(|t| {
            let in_active = active.contains(&t.task_id);
            let waiting_on_timer = logic::and(
                logic::not(in_active),
                timer_task_ids.contains(t.task_id.as_str()),
            );
            let eligible = logic::all(&[
                logic::not(t.archived),
                cmp::ne(t.stage, Some(TaskStage::Closed)),
                cmp::eq(t.status, TaskStatus::Running),
                logic::not(task_waits_for_approval(t)),
                logic::not(waiting_on_timer),
            ]);
            eligible.then(|| RunningStallPreCandidate {
                task_id: t.task_id.clone(),
                in_active,
                created_at: t.created_at.clone(),
            })
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StallProbeSample {
    pub task_id: String,
    pub in_active: bool,
    pub has_inflight_delegations: bool,
    pub callchain_stalled_leaf_is_self: bool,
    pub progress: Option<RealProgressEvidence>,
}

pub struct ActiveStallSweepContext<'a> {
    pub samples: &'a [StallProbeSample],
}

/// Compact hot-port input (`16B <= 64B`) for `S7ActiveStallSweepPlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActiveStallSweepRequest {
    pub now_epoch_secs: i64,
    pub stall_threshold_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StallRestartCandidatePlan {
    pub task_id: String,
    pub idle_secs: i64,
    pub evidence_key: String,
    pub inflight_key: String,
}

pub struct ActiveStallEligibleCarry {
    req: ActiveStallSweepRequest,
    eligible_indices: Vec<usize>,
}

fn fold_stall_sweep_eligible_candidates(
    ctx: &ActiveStallSweepContext<'_>,
    req: ActiveStallSweepRequest,
) -> Result<ActiveStallEligibleCarry, String> {
        let eligible_indices: Vec<usize> = ctx
            .samples
            .iter()
            .enumerate()
            .filter_map(|(idx, sample)| {
                let disposition = evaluate_stall_candidate_eligibility(StallCandidateFacts {
                    has_inflight_delegations: sample.has_inflight_delegations,
                    is_active_turn_in_memory: sample.in_active,
                    callchain_stalled_leaf_is_self: sample.callchain_stalled_leaf_is_self,
                });
                cmp::ne(disposition, StallCandidateDisposition::SkipDelegatedStandby)
                    .then_some(idx)
            })
            .collect();
        Ok(ActiveStallEligibleCarry {
            req,
            eligible_indices,
        })
}

fn adjudicate_stall_restart_candidates(
    ctx: &ActiveStallSweepContext<'_>,
    carry: ActiveStallEligibleCarry,
) -> Result<Vec<StallRestartCandidatePlan>, String> {
    let now = Utc
        .timestamp_opt(carry.req.now_epoch_secs, 0)
        .single()
        .unwrap_or_else(Utc::now);
    let out: Vec<StallRestartCandidatePlan> = carry
        .eligible_indices
        .into_iter()
        .filter_map(|idx| {
            let sample = &ctx.samples[idx];
            sample.progress.as_ref().and_then(|ev| {
                let idle_secs = now.signed_duration_since(ev.timestamp).num_seconds();
                let (_, stall_op, _) = evaluate_stall_watchdog_step(
                    idle_secs,
                    carry.req.stall_threshold_secs,
                    ev.retry_backoff_pending,
                    ev.restart_already_recorded,
                );
                cmp::eq(stall_op, StallWatchdogOp::RestartOnce).then(|| StallRestartCandidatePlan {
                    task_id: sample.task_id.clone(),
                    idle_secs,
                    evidence_key: ev.evidence_key.clone(),
                    inflight_key: format!(
                        "stall-restart-inflight:{}:{}",
                        sample.task_id, ev.evidence_key
                    ),
                })
            })
        })
        .collect();
    Ok(out)
}

#[compile_chips(typed)]
pub fn s7_active_stall_sweep_plan<'a>(
) -> impl CompositeChip<ActiveStallSweepContext<'a>, ActiveStallSweepRequest, Vec<StallRestartCandidatePlan>>
{
    StaticChain::bind_chips(
        "S7ActiveStallSweepPlan",
        "stall_sweep_req",
        "stall_restart_plans",
        [
            Chip::new(
                "L0ThresholdFold",
                "stall_sweep_req",
                "eligible_samples",
                Effect::Pure,
                fold_stall_sweep_eligible_candidates,
            ),
            Chip::new(
                "AdjudicateStallRestartCandidates",
                "eligible_samples",
                "stall_restart_plans",
                Effect::Pure,
                adjudicate_stall_restart_candidates,
            ),
        ],
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HumanTimeoutEscalationStage {
    PrincipleCheckOrNotifyUser,
    SecondTimeoutAutonomousDecision,
}
