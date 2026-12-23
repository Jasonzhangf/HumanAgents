// @chip:circuit-pure
//! S7 Stall, Zombie Lifecycle & Swarm Deadlock Planner (`S7_STALL_AND_DEADLOCK_PLAN`):
//! pure `#[appsdk_chip_compiler::compile_chips(typed)]` `CompositeChip` circuits and
//! zero-IO, zero-branch helpers separating stall progress folding, active running-task stall
//! adjudication, callchain stall inspection report synthesis, explicit-hub lifecycle wake
//! coalescing, and zombie/swarm-leader deadlock recovery planning from `watchdog/stall_detect.rs`.
//!
//! Compiled `Effect::Pure` circuits (`@chip:circuit-pure`):
//! 1. `S7ActiveStallSweepPlan`:
//!    `L0ThresholdFold -> AdjudicateStallRestartCandidates`
//! 2. `S7ZombieAndSwarmDeadlockPlan`:
//!    `FoldBlockedZombieCoordPlans -> FoldNonBlockedZombieRecoveryPlans -> FoldSwarmRootDeadlockPlans`

use std::sync::Arc;
use crate::escalation_op::normalize_manager_approver;
use crate::fsm::task_fsm_op::task_waits_for_approval;
use crate::fsm::{
    effective_runtime_slot, evaluate_stall_candidate_eligibility, evaluate_stall_watchdog_step,
    evaluate_zombie_coord_step, evaluate_zombie_non_blocked_recovery, is_stall_progress_event,
    StallCandidateDisposition, StallCandidateFacts, StallWatchdogOp, ZombieCoordFacts,
    ZombieCoordOp, ZombieNonBlockedAction, ZombieNonBlockedFacts,
};
use crate::shared_chips::{eval_shared_time_window, shared_task_lifecycle_flags};
use crate::status_projection_op::classify_task_status;
use appsdk_chip_compiler::compile_chips;
use chrono::{DateTime, TimeZone, Utc};
use ha_types::{
    default_explicit_agent_for_project, JournalEntry, TaskSnapshot, TaskStage, TaskStatus,
    DEFAULT_CEO_AGENT_KEY, DEFAULT_GLOBAL_PROJECT_ID,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::{cmp, logic, lut, mux, parse_gate};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Cold tunable policy parameters for `S7ZombieAndSwarmDeadlockPlan` (replaceable in tests).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZombieDeadlockPolicyTable {
    pub min_retry_cooldown_secs: u64,
    pub hub_summary_max_chars: usize,
    pub trace_tail_take: usize,
    pub trace_detail_max_chars: usize,
    pub subject_title_max_chars: usize,
}

// Policy defaults for ZombieDeadlockPolicy (single constant struct; not a row table).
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

// ---------------------------------------------------------------------------
// 3. Explicit Hub Lifecycle Wake Planner (Zero-Queue Coalescing Law)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplicitHubIdleMainWake {
    pub task_id: String,
    pub needs_reopen: bool,
    pub input_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplicitHubLifecycleWakePlan {
    pub canonical_hub: String,
    pub inbox_summary: String,
    pub inbox_dedupe_key: String,
    pub hub_busy: bool,
    pub idle_main_wake: Option<ExplicitHubIdleMainWake>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExplicitHubLifecycleWakeDisposition {
    InboxOnly,
    WakeLiveIdleMain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExplicitHubLifecycleWakeRule {
    pub hub_busy: bool,
    pub hub_paused: bool,
    pub has_live_non_terminal_main: bool,
    pub disposition: ExplicitHubLifecycleWakeDisposition,
}

// @table:decisions object=ExplicitHubLifecycleWake module=s7_stall_deadlock_plan
pub const EXPLICIT_HUB_LIFECYCLE_WAKE_TABLE: &[ExplicitHubLifecycleWakeRule] = &[
    ExplicitHubLifecycleWakeRule {
        hub_busy: false,
        hub_paused: false,
        has_live_non_terminal_main: true,
        disposition: ExplicitHubLifecycleWakeDisposition::WakeLiveIdleMain,
    },
    ExplicitHubLifecycleWakeRule {
        hub_busy: false,
        hub_paused: false,
        has_live_non_terminal_main: false,
        disposition: ExplicitHubLifecycleWakeDisposition::InboxOnly,
    },
    ExplicitHubLifecycleWakeRule {
        hub_busy: false,
        hub_paused: true,
        has_live_non_terminal_main: true,
        disposition: ExplicitHubLifecycleWakeDisposition::InboxOnly,
    },
    ExplicitHubLifecycleWakeRule {
        hub_busy: false,
        hub_paused: true,
        has_live_non_terminal_main: false,
        disposition: ExplicitHubLifecycleWakeDisposition::InboxOnly,
    },
    ExplicitHubLifecycleWakeRule {
        hub_busy: true,
        hub_paused: false,
        has_live_non_terminal_main: true,
        disposition: ExplicitHubLifecycleWakeDisposition::InboxOnly,
    },
    ExplicitHubLifecycleWakeRule {
        hub_busy: true,
        hub_paused: false,
        has_live_non_terminal_main: false,
        disposition: ExplicitHubLifecycleWakeDisposition::InboxOnly,
    },
    ExplicitHubLifecycleWakeRule {
        hub_busy: true,
        hub_paused: true,
        has_live_non_terminal_main: true,
        disposition: ExplicitHubLifecycleWakeDisposition::InboxOnly,
    },
    ExplicitHubLifecycleWakeRule {
        hub_busy: true,
        hub_paused: true,
        has_live_non_terminal_main: false,
        disposition: ExplicitHubLifecycleWakeDisposition::InboxOnly,
    },
];

pub fn plan_explicit_hub_lifecycle_wake(
    hub_agent: &str,
    project_id: Option<&str>,
    notice: &str,
    tasks: &HashMap<String, Arc<TaskSnapshot>>,
    active: &HashSet<String>,
    queue: &[String],
    hub_paused: bool,
    is_shared_main_session: &dyn Fn(&TaskSnapshot) -> bool,
    policy: &ZombieDeadlockPolicyTable,
) -> ExplicitHubLifecycleWakePlan {
    let canonical_hub = mux::mux2_lazy(
        hub_agent.starts_with("remote:"),
        (hub_agent, project_id),
        |(_, pid_opt)| {
            parse_gate::first_non_empty(&[pid_opt])
                .filter(|p| cmp::ne(*p, DEFAULT_GLOBAL_PROJECT_ID))
                .map(default_explicit_agent_for_project)
                .unwrap_or_else(|| DEFAULT_CEO_AGENT_KEY.to_string())
        },
        |(hub, _)| hub.to_string(),
    );
    let inbox_summary = parse_gate::truncate_chars(notice, policy.hub_summary_max_chars, "").0;
    let inbox_dedupe_key = format!("lifecycle:{canonical_hub}");

    let hub_busy = active.iter().chain(queue.iter()).any(|aid| {
        tasks
            .get(aid)
            .is_some_and(|t| cmp::eq(effective_runtime_slot(t), canonical_hub.as_str()))
    });

    let live_idle_candidate = tasks
        .values()
        .filter(|t| {
            let flags = shared_task_lifecycle_flags(t.status);
            logic::all(&[
                logic::not(t.archived),
                cmp::eq(t.agent_key.as_deref(), Some(canonical_hub.as_str())),
                is_shared_main_session(t),
                cmp::ne(t.stage, Some(TaskStage::Closed)),
                logic::not(flags.is_terminal),
                logic::not(flags.is_waiting_or_paused),
            ])
        })
        .max_by(|a, b| a.updated_at.cmp(&b.updated_at));

    let rule = appsdk_table_engine::find_rule(EXPLICIT_HUB_LIFECYCLE_WAKE_TABLE, |r| {
        logic::and3(
            cmp::eq(r.hub_busy, hub_busy),
            cmp::eq(r.hub_paused, hub_paused),
            cmp::eq(
                r.has_live_non_terminal_main,
                cmp::is_some(&live_idle_candidate),
            ),
        )
    })
    .expect("EXPLICIT_HUB_LIFECYCLE_WAKE_TABLE rules must be disjoint")
    .expect("EXPLICIT_HUB_LIFECYCLE_WAKE_TABLE must be exhaustive");

    let should_wake_main = cmp::eq(
        rule.disposition,
        ExplicitHubLifecycleWakeDisposition::WakeLiveIdleMain,
    );
    let idle_main_wake = should_wake_main
        .then_some(live_idle_candidate)
        .flatten()
        .map(|t| ExplicitHubIdleMainWake {
            task_id: t.task_id.clone(),
            needs_reopen: false,
            input_text: format!("[生命周期守护唤醒]\n{notice}"),
        });

    ExplicitHubLifecycleWakePlan {
        canonical_hub,
        inbox_summary,
        inbox_dedupe_key,
        hub_busy,
        idle_main_wake,
    }
}

pub fn format_coalesced_hub_notices(notices: Vec<String>) -> Option<String> {
    let count = notices.len();
    mux::mux2_lazy(
        cmp::eq(count, 0),
        (count, notices),
        |_| None,
        |(n, list)| {
            mux::mux2_lazy(
                cmp::eq(n, 1),
                (n, list),
                |(_, mut single)| single.pop(),
                |(total, multi)| {
                    Some(format!(
                        "本轮守护巡检共合并 {} 项待收口/裁决事项：\n{}",
                        total,
                        multi.join("\n")
                    ))
                },
            )
        },
    )
}

// ---------------------------------------------------------------------------
// 4. Circuit B: `S7ZombieAndSwarmDeadlockPlan` (3-stage Pure CompositeChip)
// ---------------------------------------------------------------------------

pub struct ZombieDeadlockContext<'a> {
    pub tasks: &'a HashMap<String, Arc<TaskSnapshot>>,
    pub active: &'a HashSet<String>,
    pub queue: &'a [String],
    pub patrol_woken_parents: &'a HashMap<String, String>,
    pub startup_gate_paused: bool,
    pub paused_projects: &'a HashSet<String>,
    pub paused_agents: &'a HashSet<String>,
    pub paused_task_ids: &'a HashSet<String>,
    pub resolve_explicit_hub: &'a dyn Fn(&TaskSnapshot) -> String,
    pub policy: &'a ZombieDeadlockPolicyTable,
}

fn is_task_or_parent_paused(snap: &TaskSnapshot, ctx: &ZombieDeadlockContext<'_>) -> bool {
    let self_paused = ctx.paused_task_ids.contains(&snap.task_id);
    let parent_paused = snap
        .parent_task_id
        .as_deref()
        .is_some_and(|pid| ctx.paused_task_ids.contains(pid));
    let proj_paused = snap.project_id.as_deref().is_some_and(|pid| {
        let canon = ha_types::canonical_project_id(pid);
        logic::or(
            ctx.paused_projects.contains(pid),
            ctx.paused_projects.contains(canon),
        )
    });
    let agent_paused = snap.agent_key.as_deref().is_some_and(|ak| {
        let canon = ha_types::project_id_from_agent_key(ak);
        logic::or(
            ctx.paused_agents.contains(ak),
            logic::and(
                logic::not(canon.is_empty()),
                ctx.paused_projects.contains(canon),
            ),
        )
    });
    let owner_paused = snap
        .current_owner
        .as_deref()
        .is_some_and(|owner| ctx.paused_agents.contains(owner));

    logic::any(&[
        self_paused,
        parent_paused,
        proj_paused,
        agent_paused,
        owner_paused,
    ])
}

/// Compact hot-port input (`40B <= 64B`) for `S7ZombieAndSwarmDeadlockPlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZombieDeadlockPlanRequest {
    pub now_epoch_secs: i64,
    pub zombie_threshold_secs: u64,
    pub swarm_leader_min_idle_secs: u64,
    pub human_wait_ceo_timeout_secs: u64,
    pub human_wait_ceo_second_timeout_secs: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HumanTimeoutEscalationStage {
    PrincipleCheckOrNotifyUser,
    SecondTimeoutAutonomousDecision,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HumanTimeoutCeoEscalationPlan {
    pub task_id: String,
    pub project_id: String,
    pub explicit_agent: String,
    pub approval_id: String,
    pub retry_key: String,
    pub stage: HumanTimeoutEscalationStage,
    pub has_blocked_capability: bool,
    pub idle_secs: i64,
    pub question: String,
    pub options: Vec<String>,
    pub notice: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZombieConvergeFailedPlan {
    pub task_id: String,
    pub retry_key: String,
    pub base_owner: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZombieBlockedWakePlan {
    pub task_id: String,
    pub retry_key: String,
    pub retry_value: String,
    pub wake_target: String,
    pub notice: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZombieAliveParentReviewWakePlan {
    pub child_task_id: String,
    pub parent_task_id: String,
    pub dedup_key: String,
    pub fallback_hub: String,
    pub project_id: Option<String>,
    pub notice: String,
    pub progress: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZombieHubNoticePlan {
    pub task_id: String,
    pub dedup_key: String,
    pub hub_agent: String,
    pub project_id: Option<String>,
    pub comm_subject: &'static str,
    pub notice: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwarmRootLeaderDeadlockPlan {
    pub root_task_id: String,
    pub dedup_key: String,
    pub child_count: usize,
    pub board_note: String,
    pub fallback_input: &'static str,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ZombieDeadlockPlanOutput {
    pub converge_failed: Vec<ZombieConvergeFailedPlan>,
    pub blocked_wakes: Vec<ZombieBlockedWakePlan>,
    pub human_timeout_ceo_escalations: Vec<HumanTimeoutCeoEscalationPlan>,
    pub alive_parent_review_wakes: Vec<ZombieAliveParentReviewWakePlan>,
    pub hub_notices: Vec<ZombieHubNoticePlan>,
    pub re_enqueue_task_ids: Vec<String>,
    pub swarm_root_leader_wakes: Vec<SwarmRootLeaderDeadlockPlan>,
}

struct ZombieDeadlockCarry {
    req: ZombieDeadlockPlanRequest,
    out: ZombieDeadlockPlanOutput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ZombieCoordRoute {
    Skip,
    ConvergeFailed,
    WakeBaseOwner,
    EscalateHumanTimeoutToCeo,
    EscalateHumanSecondTimeoutToCeo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ZombieCoordRouteRow {
    op: ZombieCoordOp,
    route: ZombieCoordRoute,
}

// @table:decisions object=ZombieCoordOpRoute module=s7_stall_deadlock_plan
const ZOMBIE_COORD_OP_ROUTE_TABLE: &[ZombieCoordRouteRow] = &[
    ZombieCoordRouteRow {
        op: ZombieCoordOp::Noop,
        route: ZombieCoordRoute::Skip,
    },
    ZombieCoordRouteRow {
        op: ZombieCoordOp::ConvergeFailed,
        route: ZombieCoordRoute::ConvergeFailed,
    },
    ZombieCoordRouteRow {
        op: ZombieCoordOp::WakeOwner,
        route: ZombieCoordRoute::WakeBaseOwner,
    },
    ZombieCoordRouteRow {
        op: ZombieCoordOp::EscalateHumanTimeoutToCeo,
        route: ZombieCoordRoute::EscalateHumanTimeoutToCeo,
    },
    ZombieCoordRouteRow {
        op: ZombieCoordOp::EscalateHumanSecondTimeoutToCeo,
        route: ZombieCoordRoute::EscalateHumanSecondTimeoutToCeo,
    },
];

fn task_idle_window_at(
    snap: &TaskSnapshot,
    now: DateTime<Utc>,
    threshold_secs: u64,
) -> Option<(i64, bool)> {
    let dt = DateTime::parse_from_rfc3339(&snap.updated_at).ok()?;
    let now_ms = now.timestamp_millis().max(0) as u64;
    let anchor_ms = dt.with_timezone(&Utc).timestamp_millis().max(0) as u64;
    let outcome = eval_shared_time_window(now_ms, anchor_ms, threshold_secs.saturating_mul(1000));
    Some(((outcome.elapsed_ms / 1000) as i64, outcome.expired))
}

fn is_adjudication_task_status(status: TaskStatus) -> bool {
    logic::or3(
        cmp::eq(status, TaskStatus::Created),
        cmp::eq(status, TaskStatus::Queued),
        cmp::eq(status, TaskStatus::Running),
    )
}

fn human_wait_idle_window_at(
    snap: &TaskSnapshot,
    now: DateTime<Utc>,
    threshold_secs: u64,
) -> Option<(i64, bool)> {
    let anchor_str = snap
        .pending_approval
        .as_ref()
        .map(|a| a.created_at.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(snap.updated_at.as_str());
    let dt = DateTime::parse_from_rfc3339(anchor_str).ok()?;
    let now_ms = now.timestamp_millis().max(0) as u64;
    let anchor_ms = dt.with_timezone(&Utc).timestamp_millis().max(0) as u64;
    let outcome = eval_shared_time_window(now_ms, anchor_ms, threshold_secs.saturating_mul(1000));
    Some(((outcome.elapsed_ms / 1000) as i64, outcome.expired))
}

fn record_blocked_zombie_candidate(
    ctx: &ZombieDeadlockContext<'_>,
    snap: &TaskSnapshot,
    idle_secs: i64,
    now_unix: i64,
    retry_cooldown_secs: u64,
    human_wait_ceo_timeout_expired: bool,
    human_wait_ceo_second_timeout_secs: u64,
    out: &mut ZombieDeadlockPlanOutput,
) {
    let tid = &snap.task_id;
    let approval_opt = snap.pending_approval.as_ref();
    let requires_human = approval_opt.is_some_and(|a| a.requires_human);
    let proj_opt = snap
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty() && !ha_types::is_global_project(p));
    let requester_key = approval_opt
        .map(|a| a.requested_by.as_str())
        .or(snap.agent_key.as_deref())
        .unwrap_or("");
    let requester_is_non_global_explicit = cmp::eq(
        ha_types::ConsoleAgentRole::from_agent_key(requester_key),
        ha_types::ConsoleAgentRole::Explicit,
    );
    let current_approver_is_human =
        approval_opt.is_some_and(|a| cmp::eq(a.current_approver.as_str(), "human"));
    let current_approver_is_human_or_ceo = logic::or(
        current_approver_is_human,
        approval_opt.is_some_and(|a| cmp::eq(a.current_approver.as_str(), DEFAULT_CEO_AGENT_KEY)),
    );
    let approval_id = approval_opt
        .map(|a| a.approval_id.as_str())
        .unwrap_or("");
    let stage1_key = format!("human-wait-ceo:{tid}:{approval_id}");
    let stage2_key = format!("human-wait-ceo-second:{tid}:{approval_id}");
    let stage1_escalated = ctx.patrol_woken_parents.contains_key(&stage1_key);
    let stage2_escalated = ctx.patrol_woken_parents.contains_key(&stage2_key);
    let stage1_ts_opt = ctx
        .patrol_woken_parents
        .get(&stage1_key)
        .and_then(|v| v.strip_prefix("escalated:"))
        .and_then(|s| s.parse::<i64>().ok());
    let second_timeout_expired = stage1_ts_opt.is_some_and(|t1| {
        eval_shared_time_window(
            (now_unix.max(0) as u64).saturating_mul(1000),
            (t1.max(0) as u64).saturating_mul(1000),
            human_wait_ceo_second_timeout_secs.saturating_mul(1000),
        )
        .expired
    });
    let human_wait_ceo_timeout_eligible = logic::all(&[
        requires_human,
        proj_opt.is_some(),
        requester_is_non_global_explicit,
        current_approver_is_human,
        human_wait_ceo_timeout_expired,
        logic::not(stage1_escalated),
    ]);
    let human_wait_ceo_second_timeout_eligible = logic::all(&[
        requires_human,
        proj_opt.is_some(),
        requester_is_non_global_explicit,
        current_approver_is_human_or_ceo,
        stage1_escalated,
        logic::not(stage2_escalated),
        second_timeout_expired,
    ]);

    let target_tag = format!("[{tid}]");
    let has_live_adjudication = ctx.tasks.values().any(|t| {
        logic::all(&[
            logic::not(t.archived),
            cmp::ne(&t.task_id, tid),
            cmp::ne(t.stage, Some(TaskStage::Closed)),
            is_adjudication_task_status(t.status),
            t.title.contains(&target_tag),
        ])
    });
    let retry_key = format!("zombie-blocked-v2:{tid}:{}", snap.updated_at);
    let (prev_attempts, last_wake_unix) = ctx
        .patrol_woken_parents
        .get(&retry_key)
        .and_then(|v| {
            let (a, ts) = v.split_once(':')?;
            Some((a.parse::<u32>().ok()?, ts.parse::<i64>().ok()?))
        })
        .unwrap_or((0, 0));
    let (_, coord_op, _) = evaluate_zombie_coord_step(&ZombieCoordFacts {
        requires_human,
        human_wait_ceo_timeout_eligible,
        human_wait_ceo_second_timeout_eligible,
        has_live_adjudication,
        prev_attempts,
        cooldown_elapsed: eval_shared_time_window(
            (now_unix.max(0) as u64).saturating_mul(1000),
            (last_wake_unix.max(0) as u64).saturating_mul(1000),
            retry_cooldown_secs.saturating_mul(1000),
        )
        .expired,
    });
    let base_owner = normalize_manager_approver(
        approval_opt
            .map(|a| a.current_approver.as_str())
            .or(snap.current_owner.as_deref())
            .unwrap_or(""),
        snap.project_id.as_deref(),
    );
    let route = lut::lookup_unique(ZOMBIE_COORD_OP_ROUTE_TABLE, |r| cmp::eq(r.op, coord_op))
        .expect("ZOMBIE_COORD_OP_ROUTE_TABLE covers every ZombieCoordOp")
        .route;

    let is_converge = cmp::eq(route, ZombieCoordRoute::ConvergeFailed);
    mux::mux2_lazy(
        is_converge,
        (&mut out.converge_failed, &retry_key, &base_owner),
        |(vec_conv, rk, bo)| {
            let reason = format!(
                "[协调超时熔断] 内部协调任务「{}」（{tid}）已滞留 {idle_secs} 秒且 2 轮裁决唤醒后仍未收口，框架已自动将其收敛为终态 Failed，请按需在原业务 Ticket/Bug 入口重派。",
                snap.title
            );
            vec_conv.push(ZombieConvergeFailedPlan {
                task_id: tid.clone(),
                retry_key: rk.clone(),
                base_owner: bo.clone(),
                reason,
            });
        },
        |_| {},
    );

    let is_wake = cmp::eq(route, ZombieCoordRoute::WakeBaseOwner);
    mux::mux2_lazy(
        is_wake,
        (&mut out.blocked_wakes, retry_key, base_owner),
        |(vec_wakes, rk, bo)| {
            let next_attempt = prev_attempts + 1;
            let orig_reason = parse_gate::first_non_empty_or(
                &[approval_opt.map(|a| a.reason.as_str())],
                "内部协调超时待裁决",
            );
            let notice = format!(
                "[生命周期守护 · 第 {next_attempt} 轮待裁决唤醒] 任务「{}」（{tid}）已在 Blocked 状态滞留 {idle_secs} 秒等待裁决。原请示：{orig_reason}",
                snap.title
            );
            vec_wakes.push(ZombieBlockedWakePlan {
                task_id: tid.clone(),
                retry_key: rk,
                retry_value: format!("{next_attempt}:{now_unix}"),
                wake_target: bo,
                notice,
            });
        },
        |_| {},
    );

    let is_human_timeout_stage1 = cmp::eq(route, ZombieCoordRoute::EscalateHumanTimeoutToCeo);
    let is_human_timeout_stage2 =
        cmp::eq(route, ZombieCoordRoute::EscalateHumanSecondTimeoutToCeo);
    let is_any_human_timeout_ceo = logic::or(is_human_timeout_stage1, is_human_timeout_stage2);
    mux::mux2_lazy(
        is_any_human_timeout_ceo,
        (
            &mut out.human_timeout_ceo_escalations,
            is_human_timeout_stage2,
            stage1_key,
            stage2_key,
        ),
        |(vec_esc, is_stage2, sk1, sk2)| {
            let proj_id = proj_opt.unwrap_or(DEFAULT_GLOBAL_PROJECT_ID).to_string();
            let explicit_agent = default_explicit_agent_for_project(&proj_id);
            let has_blocked_capability =
                approval_opt.is_some_and(|a| a.blocked_capability.is_some());
            let question = parse_gate::first_non_empty_or(
                &[
                    approval_opt.map(|a| a.reason.as_str()),
                    snap.waiting_question.as_deref(),
                ],
                "项目交互等待人类回复已超时",
            )
            .to_string();
            let options: Vec<String> = snap
                .pending_ask
                .as_ref()
                .map(|pa| pa.options.iter().map(|o| o.label.clone()).collect())
                .unwrap_or_default();
            let opts_line = mux::mux2_owned(
                options.is_empty(),
                "无预设选项".to_string(),
                options.join(" / "),
            );
            let cap_note = mux::mux2(
                has_blocked_capability,
                "是（涉及高危/受限能力，CEO 不得直接代批，请通过 qqbot.send 联系用户确认）",
                "否（非高危/可逆事项）",
            );
            let stage = mux::mux2(
                is_stage2,
                HumanTimeoutEscalationStage::SecondTimeoutAutonomousDecision,
                HumanTimeoutEscalationStage::PrincipleCheckOrNotifyUser,
            );
            let retry_key = mux::mux2_owned(is_stage2, sk2, sk1);
            let stage1_notice = format!(
                "[交互超时提交 CEO 判别（第 1 阶段：核对用户习惯原则）]\n- 所属项目：{proj_id}\n- 发起显式 Agent：{explicit_agent}\n- 任务：「{}」（`{tid}`）\n- 等待用户耗时：{idle_secs} 秒\n- 是否含受限高危能力：{cap_note}\n- 原问题：{question}\n- 原选项：{opts_line}\n\n请 CEO 按顺序执行：\n1. 先调用 `user.habits_read` 检查本地 `~/.humanagent/memory/USER.md` 及用户已交代的原则（含该项目专属审批授权规则）；\n2. 若属于用户已交代过的原则且不含受限高危能力：直接按用户交代调用 `approval.approve(taskId=\"{tid}\", note=\"按用户规则...\")` 或 `approval.reject(taskId=\"{tid}\", note=\"按用户规则...\")`，并在 note 中引用对应规则；\n3. 若用户没有交代过（或含受限高危能力）：严禁自行代批，立即通过 `qqbot.send`（首行 `[CEO]`）联系用户审批，说明项目、问题、选项与推荐方案，然后 `turn.end` 等待回复。",
                snap.title
            );
            let stage2_body = mux::mux2(
                has_blocked_capability,
                "本项涉及受限高危能力，严禁自行代批；请再次通过 `qqbot.send`（首行 `[CEO]`）提醒用户确认，并保持等待。",
                "用户二次超时仍未回复且本项非高危行为：CEO 可基于已核实事实与项目上下文自行抉择，调用 `approval.approve` 或 `approval.reject` 解除阻塞，并必须立即通过 `qqbot.send`（首行 `[CEO]`）与 `user.reply` 向用户汇报所做的选择及理由。",
            );
            let stage2_notice = format!(
                "[交互二次超时提交 CEO 判别（第 2 阶段：自行抉择并汇报）]\n- 所属项目：{proj_id}\n- 发起显式 Agent：{explicit_agent}\n- 任务：「{}」（`{tid}`）\n- 等待用户总耗时：{idle_secs} 秒\n- 是否含受限高危能力：{cap_note}\n- 原问题：{question}\n- 原选项：{opts_line}\n\n请 CEO 处置：{stage2_body}",
                snap.title
            );
            let notice = mux::mux2_owned(is_stage2, stage2_notice, stage1_notice);
            vec_esc.push(HumanTimeoutCeoEscalationPlan {
                task_id: tid.clone(),
                project_id: proj_id,
                explicit_agent,
                approval_id: approval_id.to_string(),
                retry_key,
                stage,
                has_blocked_capability,
                idle_secs,
                question,
                options,
                notice,
            });
        },
        |_| {},
    );
}

fn fold_blocked_zombie_coord_plans(
    ctx: &ZombieDeadlockContext<'_>,
    req: ZombieDeadlockPlanRequest,
) -> Result<ZombieDeadlockCarry, String> {
    let out = mux::mux2_lazy(
        ctx.startup_gate_paused,
        (ctx, req),
        |_| ZombieDeadlockPlanOutput::default(),
        |(c, r)| {
            let mut acc = ZombieDeadlockPlanOutput::default();
            let now = Utc
                .timestamp_opt(r.now_epoch_secs, 0)
                .single()
                .unwrap_or_else(Utc::now);
            let retry_cooldown_secs = r
                .zombie_threshold_secs
                .max(c.policy.min_retry_cooldown_secs);

            let mut blocked_candidates: Vec<&TaskSnapshot> = c
                .tasks
                .values()
                .filter(|t| {
                    let is_blocked_or_human_wait = logic::or(
                        cmp::eq(t.status, TaskStatus::Blocked),
                        logic::and(
                            cmp::eq(t.status, TaskStatus::Waiting),
                            t.pending_approval.as_ref().is_some_and(|a| a.requires_human),
                        ),
                    );
                    logic::all(&[
                        logic::not(t.archived),
                        cmp::ne(t.stage, Some(TaskStage::Closed)),
                        is_blocked_or_human_wait,
                        logic::not(c.active.contains(&t.task_id)),
                        logic::not(is_task_or_parent_paused(t, c)),
                    ])
                })
                .map(|t| t.as_ref())
                .collect();
            blocked_candidates.sort_by(|a, b| a.task_id.cmp(&b.task_id));

            for snap in blocked_candidates {
                let requires_human = snap
                    .pending_approval
                    .as_ref()
                    .is_some_and(|a| a.requires_human);
                let window_opt = mux::mux2_lazy(
                    requires_human,
                    (snap, now, r.human_wait_ceo_timeout_secs, r.zombie_threshold_secs),
                    |(s, n, ht, _)| human_wait_idle_window_at(s, n, ht),
                    |(s, n, _, zt)| task_idle_window_at(s, n, zt),
                );
                window_opt
                    .filter(|(_, expired)| *expired)
                    .into_iter()
                    .for_each(|(idle_secs, expired)| {
                        record_blocked_zombie_candidate(
                            c,
                            snap,
                            idle_secs,
                            r.now_epoch_secs,
                            retry_cooldown_secs,
                            logic::and(requires_human, expired),
                            r.human_wait_ceo_second_timeout_secs,
                            &mut acc,
                        );
                    });
            }
            acc
        },
    );
    Ok(ZombieDeadlockCarry { req, out })
}

struct NonBlockedCandidateContext<'a> {
    ctx: &'a ZombieDeadlockContext<'a>,
    snap: &'a TaskSnapshot,
    idle_secs: i64,
    dedup_key: String,
    parent_alive: Option<String>,
    failed_deps: Vec<String>,
}

struct NonBlockedActionHandlerRow {
    action: ZombieNonBlockedAction,
    apply: fn(NonBlockedCandidateContext<'_>, &mut ZombieDeadlockPlanOutput),
}

fn apply_non_blocked_skip(_c: NonBlockedCandidateContext<'_>, _out: &mut ZombieDeadlockPlanOutput) {
}

fn apply_wake_alive_parent(
    c: NonBlockedCandidateContext<'_>,
    out: &mut ZombieDeadlockPlanOutput,
) {
    let tid = &c.snap.task_id;
    let pid = c
        .parent_alive
        .expect("guaranteed by ZOMBIE_NON_BLOCKED_RECOVERY_TABLE");
    let notice = format!(
        "[生命周期守护 · 待验收未收口] 子任务「{}」（{tid}）已处于 ReadyForReview 达 {} 秒尚未收口。请立即验收结果并调用 task.close 收口。",
        c.snap.title, c.idle_secs
    );
    let progress = format!("子任务 {tid} 待验收未收口，框架已唤醒父任务验收");
    out.alive_parent_review_wakes
        .push(ZombieAliveParentReviewWakePlan {
            child_task_id: tid.clone(),
            parent_task_id: pid,
            dedup_key: c.dedup_key,
            fallback_hub: (c.ctx.resolve_explicit_hub)(c.snap),
            project_id: c.snap.project_id.clone(),
            notice,
            progress,
        });
}

fn apply_coalesce_hub_review_notice(
    c: NonBlockedCandidateContext<'_>,
    out: &mut ZombieDeadlockPlanOutput,
) {
    let tid = &c.snap.task_id;
    let notice = format!(
        "[生命周期守护 · 待验收未收口] 子任务「{}」（{tid}）已处于 ReadyForReview 达 {} 秒尚未收口。请立即验收结果并调用 task.close 收口。",
        c.snap.title, c.idle_secs
    );
    out.hub_notices.push(ZombieHubNoticePlan {
        task_id: tid.clone(),
        dedup_key: c.dedup_key,
        hub_agent: (c.ctx.resolve_explicit_hub)(c.snap),
        project_id: c.snap.project_id.clone(),
        comm_subject: "孤儿待验收子任务收口提醒",
        notice,
    });
}

fn apply_coalesce_hub_failed_dep_notice(
    mut c: NonBlockedCandidateContext<'_>,
    out: &mut ZombieDeadlockPlanOutput,
) {
    c.failed_deps.sort();
    let tid = &c.snap.task_id;
    let notice = format!(
        "[生命周期守护 · 依赖失败阻塞] 排队任务「{}」（{tid}）前置依赖 {:?} 已失败/取消，滞留 {} 秒。请裁决重试上游、改派或关闭。",
        c.snap.title, c.failed_deps, c.idle_secs
    );
    out.hub_notices.push(ZombieHubNoticePlan {
        task_id: tid.clone(),
        dedup_key: c.dedup_key,
        hub_agent: (c.ctx.resolve_explicit_hub)(c.snap),
        project_id: c.snap.project_id.clone(),
        comm_subject: "排队任务依赖失败提醒",
        notice,
    });
}

fn apply_re_enqueue_dropped_queued(
    c: NonBlockedCandidateContext<'_>,
    out: &mut ZombieDeadlockPlanOutput,
) {
    out.re_enqueue_task_ids.push(c.snap.task_id.clone());
}

// @table:decisions object=ZombieNonBlockedActionHandler module=s7_stall_deadlock_plan
static ZOMBIE_NON_BLOCKED_ACTION_HANDLER_TABLE: &[NonBlockedActionHandlerRow] = &[
    NonBlockedActionHandlerRow {
        action: ZombieNonBlockedAction::Skip,
        apply: apply_non_blocked_skip,
    },
    NonBlockedActionHandlerRow {
        action: ZombieNonBlockedAction::WakeAliveParentForReview,
        apply: apply_wake_alive_parent,
    },
    NonBlockedActionHandlerRow {
        action: ZombieNonBlockedAction::CoalesceExplicitHubReviewNotice,
        apply: apply_coalesce_hub_review_notice,
    },
    NonBlockedActionHandlerRow {
        action: ZombieNonBlockedAction::CoalesceExplicitHubFailedDepNotice,
        apply: apply_coalesce_hub_failed_dep_notice,
    },
    NonBlockedActionHandlerRow {
        action: ZombieNonBlockedAction::ReEnqueueDroppedQueuedTask,
        apply: apply_re_enqueue_dropped_queued,
    },
];

fn fold_non_blocked_zombie_recovery_plans(
    ctx: &ZombieDeadlockContext<'_>,
    mut carry: ZombieDeadlockCarry,
) -> Result<ZombieDeadlockCarry, String> {
    let req = carry.req;
    mux::mux2_lazy(
        ctx.startup_gate_paused,
        (ctx, req, &mut carry.out),
        |_| {},
        |(c, r, out)| {
            let now = Utc
                .timestamp_opt(r.now_epoch_secs, 0)
                .single()
                .unwrap_or_else(Utc::now);
            let queue_set: HashSet<&str> = c.queue.iter().map(String::as_str).collect();

            let mut candidates: Vec<&TaskSnapshot> = c
                .tasks
                .values()
                .filter(|t| {
                    let status_match = logic::or(
                        cmp::eq(t.status, TaskStatus::ReadyForReview),
                        cmp::eq(t.status, TaskStatus::Queued),
                    );
                    logic::all(&[
                        logic::not(t.archived),
                        cmp::ne(t.stage, Some(TaskStage::Closed)),
                        status_match,
                        logic::not(c.active.contains(&t.task_id)),
                        logic::not(is_task_or_parent_paused(t, c)),
                    ])
                })
                .map(|t| t.as_ref())
                .collect();
            candidates.sort_by(|a, b| a.task_id.cmp(&b.task_id));

            for snap in candidates {
                task_idle_window_at(snap, now, r.zombie_threshold_secs)
                    .filter(|(_, expired)| *expired)
                    .into_iter()
                    .for_each(|(idle_secs, _)| {
                        let tid = &snap.task_id;
                        let is_rfr = cmp::eq(snap.status, TaskStatus::ReadyForReview);
                        let prefix = mux::mux2(is_rfr, "zombie-rfr", "zombie-queued-dep");
                        let dedup_key = format!("{prefix}:{tid}:{}", snap.updated_at);
                        let has_live_children = logic::and(
                            is_rfr,
                            c.tasks.values().any(|child| {
                                logic::all(&[
                                    cmp::eq(child.parent_task_id.as_deref(), Some(tid.as_str())),
                                    logic::not(child.archived),
                                    cmp::ne(child.stage, Some(TaskStage::Closed)),
                                    shared_task_lifecycle_flags(child.status).is_live,
                                ])
                            }),
                        );
                        let parent_alive = is_rfr
                            .then(|| {
                                snap.parent_task_id.as_deref().and_then(|pid| {
                                    c.tasks.get(pid).and_then(|p| {
                                        let alive = logic::and3(
                                            logic::not(p.archived),
                                            cmp::ne(p.stage, Some(TaskStage::Closed)),
                                            logic::not(
                                                shared_task_lifecycle_flags(p.status)
                                                    .is_waiting_or_paused,
                                            ),
                                        );
                                        alive.then(|| pid.to_string())
                                    })
                                })
                            })
                            .flatten();
                        let failed_deps: Vec<String> = mux::mux2_lazy(
                            logic::not(is_rfr),
                            (c, &snap.depends_on),
                            |(ctx_inner, deps)| {
                                deps.iter()
                                    .filter(|dep| {
                                        ctx_inner.tasks.get(*dep).is_some_and(|d| {
                                            shared_task_lifecycle_flags(d.status)
                                                .is_failed_or_cancelled
                                        })
                                    })
                                    .cloned()
                                    .collect()
                            },
                            |_| Vec::new(),
                        );
                        let already_deduped = c.patrol_woken_parents.contains_key(&dedup_key);
                        let in_queue = queue_set.contains(tid.as_str());

                        let action = evaluate_zombie_non_blocked_recovery(ZombieNonBlockedFacts {
                            is_ready_for_review: is_rfr,
                            is_queued: logic::not(is_rfr),
                            has_live_children,
                            already_deduped,
                            has_alive_parent: cmp::is_some(&parent_alive),
                            has_failed_deps: logic::not(failed_deps.is_empty()),
                            in_queue,
                        });
                        let handler =
                            lut::lookup_unique(ZOMBIE_NON_BLOCKED_ACTION_HANDLER_TABLE, |row| {
                                cmp::eq(row.action, action)
                            })
                            .expect(
                                "ZOMBIE_NON_BLOCKED_ACTION_HANDLER_TABLE covers every ZombieNonBlockedAction",
                            );
                        (handler.apply)(
                            NonBlockedCandidateContext {
                                ctx: c,
                                snap,
                                idle_secs,
                                dedup_key,
                                parent_alive,
                                failed_deps,
                            },
                            out,
                        );
                    });
            }
        },
    );

    Ok(carry)
}

/// Evaluates whether a single `Waiting` Swarm root leader has all children stopped/terminal
/// and needs a board monitor wake (shared between `S7ZombieAndSwarmDeadlockPlan` and
/// standalone `check_and_unstick_swarm_board_deadlocks_with_threshold`).
pub fn evaluate_swarm_root_leader_deadlock<'a, I>(
    snap: &TaskSnapshot,
    root_id: &str,
    open_candidates: I,
    active: &HashSet<String>,
    queue_set: &HashSet<&str>,
    patrol_woken_parents: &HashMap<String, String>,
    min_idle_secs: u64,
) -> Option<SwarmRootLeaderDeadlockPlan>
where
    I: IntoIterator<Item = &'a TaskSnapshot>,
{
    let is_waiting_root = logic::and3(
        cmp::eq(snap.task_id.as_str(), root_id),
        cmp::is_none(&snap.parent_task_id),
        cmp::eq(snap.status, TaskStatus::Waiting),
    );
    is_waiting_root
        .then(|| {
            let children: Vec<&TaskSnapshot> = open_candidates
                .into_iter()
                .filter(|c| {
                    logic::and(
                        cmp::ne(c.task_id.as_str(), root_id),
                        cmp::eq(c.parent_task_id.as_deref(), Some(root_id)),
                    )
                })
                .collect();
            let any_live_child = children.iter().any(|c| {
                logic::or3(
                    active.contains(&c.task_id),
                    queue_set.contains(c.task_id.as_str()),
                    classify_task_status(c.status).is_non_terminal_live_child,
                )
            });
            let settled_non_empty =
                logic::and(logic::not(children.is_empty()), logic::not(any_live_child));
            settled_non_empty
                .then(|| {
                    let latest_child_ts = children
                        .iter()
                        .map(|c| c.updated_at.as_str())
                        .max()
                        .unwrap_or("");
                    let dedup_key = format!("swarm-monitor-root:{root_id}:{latest_child_ts}");
                    let not_deduped = logic::not(patrol_woken_parents.contains_key(&dedup_key));
                    not_deduped.then(|| {
                        let child_count = children.len();
                        let board_note = format!(
                            "[Swarm Monitor] @leader 下属 {child_count} 个成员任务均已停止/终态且超过 {min_idle_secs}s 无推进，请验收交付或调用 task.close 收口。"
                        );
                        SwarmRootLeaderDeadlockPlan {
                            root_task_id: root_id.to_string(),
                            dedup_key,
                            child_count,
                            board_note,
                            fallback_input: "[Swarm Monitor] 下属成员均已结束且根任务滞留 Waiting，请验收结果并收口。",
                        }
                    })
                })
                .flatten()
        })
        .flatten()
}

fn fold_swarm_root_deadlock_plans(
    ctx: &ZombieDeadlockContext<'_>,
    mut carry: ZombieDeadlockCarry,
) -> Result<ZombieDeadlockPlanOutput, String> {
    let skip = logic::or(
        ctx.startup_gate_paused,
        cmp::eq(carry.req.swarm_leader_min_idle_secs, 0),
    );
    let req = carry.req;
    mux::mux2_lazy(
        skip,
        (ctx, req, &mut carry.out),
        |_| {},
        |(c, r, out)| {
            let now = Utc
                .timestamp_opt(r.now_epoch_secs, 0)
                .single()
                .unwrap_or_else(Utc::now);
            let queue_set: HashSet<&str> = c.queue.iter().map(String::as_str).collect();
            let open_tasks: Vec<&TaskSnapshot> = c
                .tasks
                .values()
                .filter(|t| logic::and(logic::not(t.archived), cmp::ne(t.stage, Some(TaskStage::Closed))))
                .map(|t| t.as_ref())
                .collect();

            let mut root_leaders: Vec<&TaskSnapshot> = open_tasks
                .iter()
                .copied()
                .filter(|t| {
                    logic::all(&[
                        cmp::is_none(&t.parent_task_id),
                        cmp::eq(t.status, TaskStatus::Waiting),
                        logic::not(c.active.contains(&t.task_id)),
                        logic::not(queue_set.contains(t.task_id.as_str())),
                        logic::not(is_task_or_parent_paused(t, c)),
                    ])
                })
                .collect();
            root_leaders.sort_by(|a, b| a.task_id.cmp(&b.task_id));

            for snap in root_leaders {
                task_idle_window_at(snap, now, r.swarm_leader_min_idle_secs)
                    .filter(|(_, expired)| *expired)
                    .and_then(|_| {
                        evaluate_swarm_root_leader_deadlock(
                            snap,
                            &snap.task_id,
                            open_tasks.iter().copied(),
                            c.active,
                            &queue_set,
                            c.patrol_woken_parents,
                            r.swarm_leader_min_idle_secs,
                        )
                    })
                    .into_iter()
                    .for_each(|plan| out.swarm_root_leader_wakes.push(plan));
            }
        },
    );

    Ok(carry.out)
}

#[compile_chips(typed)]
pub fn s7_zombie_and_swarm_deadlock_plan<'a>(
) -> impl CompositeChip<ZombieDeadlockContext<'a>, ZombieDeadlockPlanRequest, ZombieDeadlockPlanOutput>
{
    StaticChain::bind_chips(
        "S7ZombieAndSwarmDeadlockPlan",
        "zombie_deadlock_req",
        "zombie_deadlock_plan",
        [
            Chip::new(
                "FoldBlockedZombieCoordPlans",
                "zombie_deadlock_req",
                "after_blocked_coord",
                Effect::Pure,
                fold_blocked_zombie_coord_plans,
            ),
            Chip::new(
                "FoldNonBlockedZombieRecoveryPlans",
                "after_blocked_coord",
                "after_non_blocked_recovery",
                Effect::Pure,
                fold_non_blocked_zombie_recovery_plans,
            ),
            Chip::new(
                "FoldSwarmRootDeadlockPlans",
                "after_non_blocked_recovery",
                "zombie_deadlock_plan",
                Effect::Pure,
                fold_swarm_root_deadlock_plans,
            ),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_task(
        id: &str,
        proj: &str,
        agent: &str,
        status: TaskStatus,
        updated_at: &str,
    ) -> TaskSnapshot {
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
            "stage": "executing",
            "createdAt": "2026-12-15T18:00:00Z",
            "updatedAt": updated_at
        }))
        .unwrap()
    }

    #[test]
    fn inspect_and_wiring_match_for_s7_stall_and_deadlock_circuits() {
        let insp_a = s7_active_stall_sweep_plan().inspect();
        assert_eq!(insp_a.graph.id, "S7ActiveStallSweepPlan");
        assert_eq!(
            insp_a
                .execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            ["L0ThresholdFold", "AdjudicateStallRestartCandidates"]
        );
        pipeline_runtime::graph_topology(&insp_a.graph).unwrap();

        let insp_b = s7_zombie_and_swarm_deadlock_plan().inspect();
        assert_eq!(insp_b.graph.id, "S7ZombieAndSwarmDeadlockPlan");
        assert_eq!(
            insp_b
                .execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            [
                "FoldBlockedZombieCoordPlans",
                "FoldNonBlockedZombieRecoveryPlans",
                "FoldSwarmRootDeadlockPlans",
            ]
        );
        pipeline_runtime::graph_topology(&insp_b.graph).unwrap();
    }

    #[test]
    fn s7_active_stall_sweep_skips_delegated_standby_and_restarts_stalled_once() {
        let now = DateTime::parse_from_rfc3339("2026-12-15T18:10:00Z").unwrap();
        let old_ts = DateTime::parse_from_rfc3339("2026-12-15T18:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let samples = vec![
            StallProbeSample {
                task_id: "t-standby-parent".into(),
                in_active: false,
                has_inflight_delegations: true,
                callchain_stalled_leaf_is_self: false,
                progress: Some(RealProgressEvidence {
                    timestamp: old_ts,
                    evidence_key: "1:old".into(),
                    restart_already_recorded: false,
                    retry_backoff_pending: false,
                }),
            },
            StallProbeSample {
                task_id: "t-stalled-leaf".into(),
                in_active: true,
                has_inflight_delegations: false,
                callchain_stalled_leaf_is_self: true,
                progress: Some(RealProgressEvidence {
                    timestamp: old_ts,
                    evidence_key: "2:old".into(),
                    restart_already_recorded: false,
                    retry_backoff_pending: false,
                }),
            },
        ];
        let ctx = ActiveStallSweepContext { samples: &samples };
        let plans = s7_active_stall_sweep_plan()
            .run(
                &ctx,
                ActiveStallSweepRequest {
                    now_epoch_secs: now.timestamp(),
                    stall_threshold_secs: 300,
                },
            )
            .unwrap();
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].task_id, "t-stalled-leaf");
        assert_eq!(plans[0].idle_secs, 600);
    }

    #[test]
    fn cold_policy_table_replacement_controls_blocked_zombie_cooldown_and_swarm_root_wake() {
        let exp = default_explicit_agent_for_project("proj-a");
        let now_dt = DateTime::parse_from_rfc3339("2026-12-15T18:10:00Z").unwrap();
        let now_ts = now_dt.timestamp();

        let mut blocked = mk_task(
            "t-blocked",
            "proj-a",
            &exp,
            TaskStatus::Blocked,
            "2026-12-15T18:00:00Z",
        );
        blocked.pending_approval = Some(
            serde_json::from_value(json!({
                "approvalId": "ap-1",
                "kind": "feedback",
                "reason": "Need architecture call",
                "requestedBy": "worker",
                "originInitiator": "worker",
                "currentApprover": exp,
                "requiresHuman": false,
                "createdAt": "2026-12-15T18:00:00Z"
            }))
            .unwrap(),
        );

        let root_waiting = mk_task(
            "t-swarm-root",
            "proj-a",
            &exp,
            TaskStatus::Waiting,
            "2026-12-15T18:05:00Z",
        );
        let mut child_done = mk_task(
            "t-swarm-child",
            "proj-a",
            &exp,
            TaskStatus::Succeeded,
            "2026-12-15T18:06:00Z",
        );
        child_done.parent_task_id = Some("t-swarm-root".into());

        let tasks: HashMap<String, Arc<TaskSnapshot>> = [blocked, root_waiting, child_done]
            .into_iter()
            .map(|t| (t.task_id.clone(), Arc::new(t)))
            .collect();
        let active = HashSet::new();
        let queue = Vec::new();
        let mut woken = HashMap::new();
        woken.insert(
            "zombie-blocked-v2:t-blocked:2026-12-15T18:00:00Z".into(),
            format!("1:{}", now_ts - 200),
        );

        let resolve_hub = |_: &TaskSnapshot| exp.clone();

        let empty_set = HashSet::new();
        let ctx_default = ZombieDeadlockContext {
            tasks: &tasks,
            active: &active,
            queue: &queue,
            patrol_woken_parents: &woken,
            startup_gate_paused: false,
            paused_projects: &empty_set,
            paused_agents: &empty_set,
            paused_task_ids: &empty_set,
            resolve_explicit_hub: &resolve_hub,
            policy: &DEFAULT_ZOMBIE_DEADLOCK_POLICY_TABLE,
        };
        let out_default = s7_zombie_and_swarm_deadlock_plan()
            .run(
                &ctx_default,
                ZombieDeadlockPlanRequest {
                    now_epoch_secs: now_ts,
                    zombie_threshold_secs: 60,
                    swarm_leader_min_idle_secs: 60,
                    human_wait_ceo_timeout_secs: 300,
                    human_wait_ceo_second_timeout_secs: 300,
                },
            )
            .unwrap();
        assert!(out_default.blocked_wakes.is_empty());
        assert_eq!(out_default.swarm_root_leader_wakes.len(), 1);
        assert_eq!(
            out_default.swarm_root_leader_wakes[0].root_task_id,
            "t-swarm-root"
        );

        let custom_policy = ZombieDeadlockPolicyTable {
            min_retry_cooldown_secs: 120,
            ..DEFAULT_ZOMBIE_DEADLOCK_POLICY_TABLE
        };
        let ctx_custom = ZombieDeadlockContext {
            policy: &custom_policy,
            ..ctx_default
        };
        let out_custom = s7_zombie_and_swarm_deadlock_plan()
            .run(
                &ctx_custom,
                ZombieDeadlockPlanRequest {
                    now_epoch_secs: now_ts,
                    zombie_threshold_secs: 60,
                    swarm_leader_min_idle_secs: 60,
                    human_wait_ceo_timeout_secs: 300,
                    human_wait_ceo_second_timeout_secs: 300,
                },
            )
            .unwrap();
        assert_eq!(out_custom.blocked_wakes.len(), 1);
        assert_eq!(out_custom.blocked_wakes[0].wake_target, exp);
    }

    #[test]
    fn bug_2026_1220_swarm_root_deadlock_treats_waiting_and_blocked_children_as_live() {
        let exp = default_explicit_agent_for_project("proj-a");
        let now_dt = DateTime::parse_from_rfc3339("2026-12-15T18:10:00Z").unwrap();
        let now_ts = now_dt.timestamp();
        let resolve_hub = |_: &TaskSnapshot| exp.clone();

        for live_status in [TaskStatus::Waiting, TaskStatus::Blocked] {
            let root_waiting = mk_task(
                "t-swarm-root",
                "proj-a",
                &exp,
                TaskStatus::Waiting,
                "2026-12-15T18:05:00Z",
            );
            let mut child_live = mk_task(
                "t-swarm-child",
                "proj-a",
                &exp,
                live_status,
                "2026-12-15T18:06:00Z",
            );
            child_live.parent_task_id = Some("t-swarm-root".into());

            let active = HashSet::new();
            let queue_set: HashSet<&str> = HashSet::new();
            let woken = HashMap::new();
            assert!(
                evaluate_swarm_root_leader_deadlock(
                    &root_waiting,
                    "t-swarm-root",
                    [&root_waiting, &child_live],
                    &active,
                    &queue_set,
                    &woken,
                    60,
                )
                .is_none(),
                "child in {live_status:?} must be treated as live and must not wake root leader"
            );

            let tasks: HashMap<String, Arc<TaskSnapshot>> = [root_waiting, child_live]
                .into_iter()
                .map(|t| (t.task_id.clone(), Arc::new(t)))
                .collect();
            let queue = Vec::new();
            let empty_set = HashSet::new();
            let ctx = ZombieDeadlockContext {
                tasks: &tasks,
                active: &active,
                queue: &queue,
                patrol_woken_parents: &woken,
                startup_gate_paused: false,
                paused_projects: &empty_set,
                paused_agents: &empty_set,
                paused_task_ids: &empty_set,
                resolve_explicit_hub: &resolve_hub,
                policy: &DEFAULT_ZOMBIE_DEADLOCK_POLICY_TABLE,
            };
            let out = s7_zombie_and_swarm_deadlock_plan()
                .run(
                    &ctx,
                    ZombieDeadlockPlanRequest {
                        now_epoch_secs: now_ts,
                        zombie_threshold_secs: 60,
                        swarm_leader_min_idle_secs: 60,
                        human_wait_ceo_timeout_secs: 300,
                        human_wait_ceo_second_timeout_secs: 300,
                    },
                )
                .unwrap();
            assert!(
                out.swarm_root_leader_wakes.is_empty(),
                "child in {live_status:?} must produce zero root leader wakes"
            );
        }

        for settled_status in [
            TaskStatus::ReadyForReview,
            TaskStatus::Succeeded,
            TaskStatus::Stopped,
            TaskStatus::Failed,
        ] {
            let root_waiting = mk_task(
                "t-swarm-root",
                "proj-a",
                &exp,
                TaskStatus::Waiting,
                "2026-12-15T18:05:00Z",
            );
            let mut child_settled = mk_task(
                "t-swarm-child",
                "proj-a",
                &exp,
                settled_status,
                "2026-12-15T18:06:00Z",
            );
            child_settled.parent_task_id = Some("t-swarm-root".into());
            let active = HashSet::new();
            let queue_set: HashSet<&str> = HashSet::new();
            let woken = HashMap::new();
            let plan = evaluate_swarm_root_leader_deadlock(
                &root_waiting,
                "t-swarm-root",
                [&root_waiting, &child_settled],
                &active,
                &queue_set,
                &woken,
                60,
            );
            assert!(
                plan.is_some(),
                "child in {settled_status:?} is settled and must wake waiting root leader"
            );
            assert_eq!(plan.unwrap().root_task_id, "t-swarm-root");
        }
    }

    #[test]
    fn explicit_hub_lifecycle_wake_never_reopens_closed_stopped_or_paused_hub() {
        let exp = default_explicit_agent_for_project("proj-x");
        let is_main = |t: &TaskSnapshot| t.parent_task_id.is_none() && t.subagent_role.is_none();
        let active = HashSet::new();
        let queue = Vec::new();

        for (label, status, stage, hub_paused, expect_wake) in [
            (
                "closed_succeeded",
                TaskStatus::Succeeded,
                Some(TaskStage::Closed),
                false,
                false,
            ),
            (
                "closed_stopped",
                TaskStatus::Stopped,
                Some(TaskStage::Closed),
                false,
                false,
            ),
            (
                "stopped_open",
                TaskStatus::Stopped,
                Some(TaskStage::Executing),
                false,
                false,
            ),
            (
                "paused_hub",
                TaskStatus::Running,
                Some(TaskStage::Executing),
                true,
                false,
            ),
            (
                "live_idle_unpaused",
                TaskStatus::Running,
                Some(TaskStage::Executing),
                false,
                true,
            ),
        ] {
            let mut main = mk_task("t-main", "proj-x", &exp, status, "2026-12-20T09:00:00Z");
            main.stage = stage;
            let tasks = HashMap::from([(main.task_id.clone(), Arc::new(main))]);
            let plan = plan_explicit_hub_lifecycle_wake(
                &exp,
                Some("proj-x"),
                "notice",
                &tasks,
                &active,
                &queue,
                hub_paused,
                &is_main,
                &DEFAULT_ZOMBIE_DEADLOCK_POLICY_TABLE,
            );
            assert_eq!(
                plan.idle_main_wake.is_some(),
                expect_wake,
                "case={label} produced unexpected idle_main_wake: {:?}",
                plan.idle_main_wake
            );
            if let Some(wake) = plan.idle_main_wake {
                assert!(
                    !wake.needs_reopen,
                    "case={label} must never set needs_reopen=true"
                );
            }
        }
    }

    #[test]
    fn zombie_deadlock_plan_skips_paused_project_agent_and_parent_task() {
        let exp = default_explicit_agent_for_project("proj-p");
        let now_ts = DateTime::parse_from_rfc3339("2026-12-20T12:00:00Z")
            .unwrap()
            .timestamp();
        let resolve_hub = |_: &TaskSnapshot| exp.clone();

        let mut child = mk_task(
            "t-child-rfr",
            "proj-p",
            "global:ceo",
            TaskStatus::ReadyForReview,
            "2026-12-20T09:00:00Z",
        );
        child.parent_task_id = Some("t-paused-parent".into());
        let tasks = HashMap::from([(child.task_id.clone(), Arc::new(child))]);
        let active = HashSet::new();
        let queue = Vec::new();
        let woken = HashMap::new();
        let empty = HashSet::new();

        for (label, pp, pa, pt) in [
            (
                "paused_project",
                HashSet::from(["proj-p".to_string()]),
                empty.clone(),
                empty.clone(),
            ),
            (
                "paused_agent",
                empty.clone(),
                HashSet::from(["global:ceo".to_string()]),
                empty.clone(),
            ),
            (
                "paused_parent",
                empty.clone(),
                empty.clone(),
                HashSet::from(["t-paused-parent".to_string()]),
            ),
        ] {
            let ctx = ZombieDeadlockContext {
                tasks: &tasks,
                active: &active,
                queue: &queue,
                patrol_woken_parents: &woken,
                startup_gate_paused: false,
                paused_projects: &pp,
                paused_agents: &pa,
                paused_task_ids: &pt,
                resolve_explicit_hub: &resolve_hub,
                policy: &DEFAULT_ZOMBIE_DEADLOCK_POLICY_TABLE,
            };
            let out = s7_zombie_and_swarm_deadlock_plan()
                .run(
                    &ctx,
                    ZombieDeadlockPlanRequest {
                        now_epoch_secs: now_ts,
                        zombie_threshold_secs: 60,
                        swarm_leader_min_idle_secs: 60,
                        human_wait_ceo_timeout_secs: 300,
                        human_wait_ceo_second_timeout_secs: 300,
                    },
                )
                .unwrap();
            assert!(
                out.hub_notices.is_empty() && out.alive_parent_review_wakes.is_empty(),
                "case={label} must skip paused task"
            );
        }
    }
}
