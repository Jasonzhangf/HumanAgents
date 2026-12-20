//! S11 Runtime CallChain Stall, Scope Read-Model, Chat Fold & Session Rollback Planner
//! (`S11_RUNTIME_PROJECTION_PLAN`):
//! pure `#[appsdk_chip_compiler::compile_chips(typed)]` `CompositeChip` circuits and cold
//! policy tables separating callchain stall diagnosis, task live-stats endpoint resolution,
//! scope/board/session read-model JSON synthesis, chat journal boundary/rollback folding,
//! conclusion deduplication, and session rollback/rerun planning from `ha-runtime/src/projection.rs`.
//!
//! Compiled `Effect::Pure` circuits:
//! 1. `S11CallChainStallAndLiveStatsPlan`:
//!    `ResolveTaskLiveStatsAndOwnActivity -> DiagnoseSubtreeCallChainStall`
//! 2. `S11ChatJournalFoldAndDedupePlan`:
//!    `ScanChatBoundariesAndRollbacks -> FoldEffectiveWindowAndFingerprint`
//! 3. `S11SessionRollbackAndRerunPlan`:
//!    `ValidateRollbackTargetAndInheritance -> ClassifyRollbackArchiveAndRewindTargets`

use crate::dag_sched_op::{dependency_edge_readiness, DependencyReadiness};
use crate::fsm::board_fsm_op::{classify_board_lane, BoardLane};
use crate::fsm::{
    evaluate_task_conclusion_chat_dedupe, TaskConclusionChatDedupeAction,
    TaskConclusionChatDedupeFacts,
};
use crate::provider_routing_op::{
    resolve_model_for_provider_entry, resolve_role_default_config, role_routing_key_for_task,
};
use crate::status_projection_op::{
    resolve_effective_task_status, resolve_task_semantic_stage, resolve_waiting_semantic_stage,
    WaitingSemanticFacts,
};
use appsdk_chip_compiler::compile_chips;
use chrono::{DateTime, TimeZone, Utc};
use ha_config::{canonical_provider_id, ProviderPoolEntry, SubagentDefaultConfig};
use ha_types::{
    agent_key_for_project, default_explicit_agent_for_project, is_global_project,
    project_id_from_agent_key, AdmittedBoardProjection, AgentRuntimeStatus, ApprovalKind,
    CallChainStallDiagnosis, ConsoleAgentRole, DeliveryOutcome, FoldedChatSnapshot,
    ImageAttachment, JournalEntry, PlanStepStatus, ProjectedBoardLaneKind, ProjectedTaskBoardFacts,
    ProviderProtocol, TaskConclusionMeta, TaskLiveStats, TaskSnapshot, TaskStage, TaskStatus,
    WorkspaceNode, DEFAULT_CEO_AGENT_KEY, DEFAULT_GLOBAL_PROJECT_ID,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use serde_json::{json, Map, Value};
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};

/// Cold tunable policy parameters for callchain stall diagnosis and scope/board/session slicing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallChainProjectionPolicyTable {
    pub default_stall_suspect_secs: u64,
    pub step_label_max_chars: usize,
    pub scope_compact_tasks_limit: usize,
    pub scope_brief_max_chars: usize,
    pub scope_downstream_runtimes_limit: usize,
    pub board_completed_recent_limit: usize,
    pub agent_sessions_summary_limit: usize,
}

// Policy defaults for CallChainProjectionPolicy (single constant struct; not a row table).
pub const DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE: CallChainProjectionPolicyTable =
    CallChainProjectionPolicyTable {
        default_stall_suspect_secs: 300,
        step_label_max_chars: 120,
        scope_compact_tasks_limit: 30,
        scope_brief_max_chars: 120,
        scope_downstream_runtimes_limit: 16,
        board_completed_recent_limit: 12,
        agent_sessions_summary_limit: 20,
    };

/// Cold tunable policy parameters for chat journal folding and session rerun rollback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatFoldAndRollbackPolicyTable {
    pub folded_tail_window: usize,
    pub chat_cache_capacity: usize,
    pub mirrored_input_window_ms: i64,
}

// Policy defaults for ChatFoldAndRollbackPolicy (single constant struct; not a row table).
pub const DEFAULT_CHAT_FOLD_AND_ROLLBACK_POLICY_TABLE: ChatFoldAndRollbackPolicyTable =
    ChatFoldAndRollbackPolicyTable {
        folded_tail_window: 200,
        chat_cache_capacity: 128,
        mirrored_input_window_ms: 5_000,
    };

// ---------------------------------------------------------------------------
// 1. CallChain Stall Diagnosis, Task LiveStats & Scope Read-Model Circuit
// ---------------------------------------------------------------------------

pub struct CallChainStallPlanContext<'a> {
    pub tasks: &'a HashMap<String, TaskSnapshot>,
    pub active: &'a HashSet<String>,
    pub queue: &'a VecDeque<String>,
    pub stats_map: &'a HashMap<String, TaskLiveStats>,
    pub timer_task_ids: &'a HashSet<&'a str>,
    pub children_by_parent: &'a HashMap<&'a str, Vec<&'a TaskSnapshot>>,
    pub snap: &'a TaskSnapshot,
    pub subagent_defaults: &'a BTreeMap<String, SubagentDefaultConfig>,
    pub provider_pool: &'a BTreeMap<String, ProviderPoolEntry>,
    pub default_provider_id: Option<&'a str>,
    pub default_model_id: Option<&'a str>,
    pub fallback_endpoint_model: &'a str,
}

/// Compact hot request (`24` bytes `<= 64` bytes) for `s11_callchain_stall_and_live_stats_plan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallChainStallPlanRequest {
    pub waiting_on_timer: bool,
    pub threshold_secs: u64,
    pub now_unix_ms: i64,
}

#[derive(Debug, Clone)]
struct ResolvedOwnActivityAndStats {
    live_stats: TaskLiveStats,
    own_dt: DateTime<Utc>,
    own_ts: String,
    own_exec_dt: DateTime<Utc>,
    own_exec_ts: String,
    now: DateTime<Utc>,
    waiting_on_timer: bool,
    threshold_secs: u64,
}

#[derive(Debug, Clone)]
pub struct CallChainStallAndStatsOutput {
    pub live_stats: TaskLiveStats,
    pub last_activity_at: String,
    pub last_execution_at: String,
    pub stall_diagnosis: Option<CallChainStallDiagnosis>,
}

fn parse_utc_rfc3339(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw.trim())
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

fn effective_status_in_ctx(
    active: &HashSet<String>,
    queue: &VecDeque<String>,
    t: &TaskSnapshot,
) -> TaskStatus {
    resolve_effective_task_status(
        t.status,
        active.contains(&t.task_id),
        queue.iter().any(|id| id == &t.task_id),
    )
}

fn node_last_activity_in_map(
    stats_map: &HashMap<String, TaskLiveStats>,
    t: &TaskSnapshot,
    fallback_now: DateTime<Utc>,
) -> (DateTime<Utc>, String) {
    let mut best_dt = parse_utc_rfc3339(&t.updated_at)
        .or_else(|| parse_utc_rfc3339(&t.created_at))
        .unwrap_or(fallback_now);
    let mut best_str = if !t.updated_at.trim().is_empty() {
        t.updated_at.clone()
    } else {
        t.created_at.clone()
    };
    if let Some(c) = t.checkpoint.as_ref() {
        if let Some(dt) = parse_utc_rfc3339(&c.created_at) {
            if dt > best_dt {
                best_dt = dt;
                best_str = c.created_at.clone();
            }
        }
    }
    if let Some(ls) = stats_map.get(&t.task_id) {
        if let Some(ref ts) = ls.last_activity_at {
            if let Some(dt) = parse_utc_rfc3339(ts) {
                if dt > best_dt {
                    best_dt = dt;
                    best_str = ts.clone();
                }
            }
        }
    }
    (best_dt, best_str)
}

fn node_last_execution_in_map(
    stats_map: &HashMap<String, TaskLiveStats>,
    t: &TaskSnapshot,
    fallback_now: DateTime<Utc>,
) -> (DateTime<Utc>, String) {
    let (mut best_dt, mut best_str) = node_last_activity_in_map(stats_map, t, fallback_now);
    if let Some(ls) = stats_map.get(&t.task_id) {
        if let Some(ref ts) = ls.last_execution_at {
            if let Some(dt) = parse_utc_rfc3339(ts) {
                if dt > best_dt {
                    best_dt = dt;
                    best_str = ts.clone();
                }
            }
        }
    }
    (best_dt, best_str)
}

fn infer_node_stuck_step(
    stats_map: &HashMap<String, TaskLiveStats>,
    t: &TaskSnapshot,
    eff_status: TaskStatus,
) -> String {
    if eff_status == TaskStatus::Queued {
        return "排队等待执行槽位".to_string();
    }
    if let Some(active_step) = t
        .plan_steps
        .iter()
        .find(|s| s.status == PlanStepStatus::InProgress)
    {
        if !active_step.title.trim().is_empty() {
            return format!("计划步骤：{}", active_step.title.trim());
        }
    }
    if let Some(ls) = stats_map.get(&t.task_id) {
        if let Some(ref lbl) = ls.last_step_label {
            if !lbl.trim().is_empty() {
                return lbl.trim().to_string();
            }
        }
    }
    if let Some(ref ckpt) = t.checkpoint {
        if !ckpt.title.trim().is_empty() {
            return format!("最近阶段：{}", ckpt.title.trim());
        }
    }
    resolve_task_semantic_stage(eff_status, t.stage).to_string()
}

pub fn resolve_task_live_stats_pure(
    stats_map: &HashMap<String, TaskLiveStats>,
    snap: &TaskSnapshot,
    subagent_defaults: &BTreeMap<String, SubagentDefaultConfig>,
    provider_pool: &BTreeMap<String, ProviderPoolEntry>,
    default_provider_id: Option<&str>,
    default_model_id: Option<&str>,
    fallback_endpoint_model: &str,
) -> TaskLiveStats {
    let mut stats = stats_map.get(&snap.task_id).cloned().unwrap_or_default();
    if stats.provider_id.is_none() || stats.model.is_none() {
        let role_key = role_routing_key_for_task(snap);
        let role_cfg = resolve_role_default_config(role_key, subagent_defaults);
        let role_provider = role_cfg
            .and_then(|c| c.provider.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let role_model = role_cfg
            .and_then(|c| c.model.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let snap_provider = snap
            .provider_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let effective_pid = (if snap.subagent_role.is_some() {
            role_provider.or(snap_provider)
        } else {
            snap_provider.or(role_provider)
        })
        .or_else(|| default_provider_id.map(str::trim).filter(|s| !s.is_empty()));
        let found = effective_pid.and_then(|pid| {
            provider_pool
                .get(pid)
                .or_else(|| provider_pool.get(canonical_provider_id(pid)))
        });
        if stats.provider_id.is_none() {
            stats.provider_id = effective_pid
                .map(|p| canonical_provider_id(p).to_string())
                .or_else(|| Some("default".to_string()));
        }
        if stats.model.is_none() {
            stats.model = found
                .and_then(|entry| {
                    resolve_model_for_provider_entry(
                        entry,
                        snap.model_override.as_deref(),
                        role_model,
                        role_provider,
                        default_provider_id,
                        default_model_id,
                        snap_provider,
                    )
                })
                .or_else(|| {
                    snap.model_override
                        .as_deref()
                        .or(role_model)
                        .or(default_model_id)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                })
                .or_else(|| Some(fallback_endpoint_model.to_string()));
        }
    }
    stats
}

fn resolve_task_live_stats_and_own_activity(
    ctx: &CallChainStallPlanContext<'_>,
    req: CallChainStallPlanRequest,
) -> Result<ResolvedOwnActivityAndStats, String> {
    let now = Utc
        .timestamp_millis_opt(req.now_unix_ms)
        .single()
        .unwrap_or_else(Utc::now);
    let live_stats = resolve_task_live_stats_pure(
        ctx.stats_map,
        ctx.snap,
        ctx.subagent_defaults,
        ctx.provider_pool,
        ctx.default_provider_id,
        ctx.default_model_id,
        ctx.fallback_endpoint_model,
    );
    let (own_dt, own_ts) = node_last_activity_in_map(ctx.stats_map, ctx.snap, now);
    let (own_exec_dt, own_exec_ts) = node_last_execution_in_map(ctx.stats_map, ctx.snap, now);
    Ok(ResolvedOwnActivityAndStats {
        live_stats,
        own_dt,
        own_ts,
        own_exec_dt,
        own_exec_ts,
        now,
        waiting_on_timer: req.waiting_on_timer,
        threshold_secs: req.threshold_secs,
    })
}

fn diagnose_subtree_call_chain_stall(
    ctx: &CallChainStallPlanContext<'_>,
    mid: ResolvedOwnActivityAndStats,
) -> Result<CallChainStallAndStatsOutput, String> {
    let is_live_task = matches!(
        ctx.snap.status,
        TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created
    );
    if !is_live_task || mid.waiting_on_timer {
        return Ok(CallChainStallAndStatsOutput {
            live_stats: mid.live_stats,
            last_activity_at: mid.own_ts,
            last_execution_at: mid.own_exec_ts,
            stall_diagnosis: None,
        });
    }

    let has_active_upstream_dep = |t: &TaskSnapshot| -> bool {
        matches!(t.status, TaskStatus::Queued | TaskStatus::Created)
            && t.depends_on.iter().any(|dep_id| {
                ctx.tasks.get(dep_id).is_some_and(|dep| {
                    !dep.archived
                        && dep.stage != Some(TaskStage::Closed)
                        && dependency_edge_readiness(
                            dep,
                            t.dependency_requirements
                                .get(dep_id)
                                .copied()
                                .unwrap_or_default(),
                        ) == DependencyReadiness::Waiting
                        && matches!(
                            effective_status_in_ctx(ctx.active, ctx.queue, dep),
                            TaskStatus::Created
                                | TaskStatus::Queued
                                | TaskStatus::Running
                                | TaskStatus::Waiting
                                | TaskStatus::Blocked
                                | TaskStatus::ReadyForReview
                        )
                })
            })
    };
    if has_active_upstream_dep(ctx.snap) {
        return Ok(CallChainStallAndStatsOutput {
            live_stats: mid.live_stats,
            last_activity_at: mid.own_ts,
            last_execution_at: mid.own_exec_ts,
            stall_diagnosis: None,
        });
    }

    let mut queue: VecDeque<(String, Vec<String>)> = VecDeque::new();
    let mut visited: HashSet<String> = HashSet::new();
    visited.insert(ctx.snap.task_id.clone());
    queue.push_back((ctx.snap.task_id.clone(), vec![ctx.snap.task_id.clone()]));

    let mut chain_best_dt = mid.own_dt;
    let mut chain_best_ts = mid.own_ts.clone();
    let mut chain_best_exec_dt = mid.own_exec_dt;
    let mut chain_best_exec_ts = mid.own_exec_ts.clone();
    let mut live_descendant_count: usize = 0;
    let mut stalled_leaf: Option<(TaskSnapshot, TaskStatus, String, u64, Vec<String>)> = None;

    while let Some((cur_id, path)) = queue.pop_front() {
        let children = ctx
            .children_by_parent
            .get(cur_id.as_str())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut has_live_child = false;
        for &child in children {
            if child.archived {
                continue;
            }
            let child_eff = effective_status_in_ctx(ctx.active, ctx.queue, child);
            let child_live = matches!(
                child_eff,
                TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created
            );
            if !child_live {
                continue;
            }
            let child_timer_wait = !ctx.active.contains(&child.task_id)
                && ctx.timer_task_ids.contains(child.task_id.as_str());
            if child_timer_wait {
                continue;
            }
            has_live_child = true;
            live_descendant_count += 1;
            if visited.insert(child.task_id.clone()) {
                let mut next_path = path.clone();
                next_path.push(child.task_id.clone());
                let (cdt, cts) = node_last_activity_in_map(ctx.stats_map, child, mid.now);
                if cdt > chain_best_dt {
                    chain_best_dt = cdt;
                    chain_best_ts = cts;
                }
                let (cedt, cets) = node_last_execution_in_map(ctx.stats_map, child, mid.now);
                if cedt > chain_best_exec_dt {
                    chain_best_exec_dt = cedt;
                    chain_best_exec_ts = cets;
                }
                queue.push_back((child.task_id.clone(), next_path));
            }
        }
        if cur_id != ctx.snap.task_id && !has_live_child {
            if let Some(leaf) = ctx.tasks.get(&cur_id) {
                if has_active_upstream_dep(leaf) {
                    continue;
                }
                let leaf_eff = effective_status_in_ctx(ctx.active, ctx.queue, leaf);
                let (ldt, lts) = node_last_activity_in_map(ctx.stats_map, leaf, mid.now);
                let lidle = mid.now.signed_duration_since(ldt).num_seconds().max(0) as u64;
                if lidle >= mid.threshold_secs {
                    let replace = stalled_leaf
                        .as_ref()
                        .map(|prev| lidle > prev.3)
                        .unwrap_or(true);
                    if replace {
                        stalled_leaf = Some((leaf.clone(), leaf_eff, lts, lidle, path));
                    }
                }
            }
        }
    }

    let chain_idle_secs = mid
        .now
        .signed_duration_since(chain_best_dt)
        .num_seconds()
        .max(0) as u64;
    let chosen = if let Some(leaf_info) = stalled_leaf {
        Some(leaf_info)
    } else if live_descendant_count == 0 && chain_idle_secs >= mid.threshold_secs {
        Some((
            ctx.snap.clone(),
            ctx.snap.status,
            mid.own_ts.clone(),
            chain_idle_secs,
            vec![ctx.snap.task_id.clone()],
        ))
    } else {
        None
    };

    let Some((stalled_snap, stalled_eff, stalled_since, stalled_idle_secs, call_chain_path)) =
        chosen
    else {
        return Ok(CallChainStallAndStatsOutput {
            live_stats: mid.live_stats,
            last_activity_at: chain_best_ts,
            last_execution_at: chain_best_exec_ts,
            stall_diagnosis: None,
        });
    };

    let stalled_agent_key = stalled_snap
        .current_owner
        .clone()
        .or_else(|| stalled_snap.agent_key.clone())
        .unwrap_or_else(|| DEFAULT_CEO_AGENT_KEY.to_string());
    let proj_id = stalled_snap
        .project_id
        .as_deref()
        .or(ctx.snap.project_id.as_deref())
        .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
    let explicit_target = if is_global_project(proj_id) {
        DEFAULT_CEO_AGENT_KEY.to_string()
    } else {
        default_explicit_agent_for_project(proj_id)
    };
    let parent_agent = stalled_snap
        .parent_task_id
        .as_deref()
        .and_then(|pid| ctx.tasks.get(pid))
        .and_then(|p| p.current_owner.clone().or_else(|| p.agent_key.clone()))
        .filter(|k| !k.trim().is_empty() && k != "user" && *k != stalled_agent_key);
    let creator_agent = stalled_snap
        .creator_id
        .clone()
        .filter(|k| !k.trim().is_empty() && k != "user" && *k != stalled_agent_key);
    let superior_target = parent_agent.or(creator_agent).unwrap_or_else(|| {
        if stalled_agent_key == explicit_target {
            DEFAULT_CEO_AGENT_KEY.to_string()
        } else {
            explicit_target.clone()
        }
    });
    let stuck_step = infer_node_stuck_step(ctx.stats_map, &stalled_snap, stalled_eff);
    let stalled_role = stalled_snap
        .subagent_role
        .map(|r| format!("{r:?}").to_lowercase());
    let stalled_status = serde_json::to_value(stalled_eff)
        .ok()
        .and_then(|v| v.as_str().map(ToString::to_string))
        .unwrap_or_else(|| "running".to_string());

    Ok(CallChainStallAndStatsOutput {
        live_stats: mid.live_stats,
        last_activity_at: chain_best_ts.clone(),
        last_execution_at: chain_best_exec_ts,
        stall_diagnosis: Some(CallChainStallDiagnosis {
            suspected: true,
            threshold_secs: mid.threshold_secs,
            chain_last_activity_at: chain_best_ts,
            chain_idle_secs,
            stalled_task_id: stalled_snap.task_id,
            stalled_title: stalled_snap.title,
            stalled_agent_key,
            stalled_role,
            stalled_status,
            stalled_since,
            stalled_idle_secs,
            stuck_step,
            call_chain_path,
            superior_target,
            explicit_target,
        }),
    })
}

/// Compile-time wired S11 callchain activity, stall diagnosis & task live-stats chip.
#[compile_chips(typed)]
pub fn s11_callchain_stall_and_live_stats_plan<'a>() -> impl CompositeChip<CallChainStallPlanContext<'a>, CallChainStallPlanRequest, CallChainStallAndStatsOutput, > {
    StaticChain::bind_chips(
        "S11CallChainStallAndLiveStatsPlan",
        "callchain_stall_plan_request",
        "callchain_stall_and_stats_output",
        [
            Chip::new(
                "ResolveTaskLiveStatsAndOwnActivity",
                "callchain_stall_plan_request",
                "resolved_own_activity_and_stats",
                Effect::Pure,
                resolve_task_live_stats_and_own_activity,
            ),
            Chip::new(
                "DiagnoseSubtreeCallChainStall",
                "resolved_own_activity_and_stats",
                "callchain_stall_and_stats_output",
                Effect::Pure,
                diagnose_subtree_call_chain_stall,
            ),
        ],
    )
}

pub fn normalize_non_waiting_task_owner(effective: &mut TaskSnapshot) {
    if effective.status != TaskStatus::Waiting
        && effective
            .current_owner
            .as_deref()
            .map(|o| o.trim().is_empty() || o == "user")
            .unwrap_or(true)
    {
        effective.current_owner = effective
            .agent_key
            .clone()
            .or_else(|| effective.creator_id.clone())
            .or_else(|| Some(DEFAULT_CEO_AGENT_KEY.to_string()));
    }
}

pub fn resolve_projected_task_semantic_stage(
    effective: &TaskSnapshot,
    waiting_on_timer: bool,
    pending_managed_exec_count: usize,
    has_live_subtasks: bool,
    has_live_reviewer: bool,
) -> String {
    if pending_managed_exec_count > 0 && effective.status != TaskStatus::Running {
        return if pending_managed_exec_count > 1 {
            format!("等待 {pending_managed_exec_count} 个后台命令完成")
        } else {
            "等待后台命令完成".to_string()
        };
    }
    if waiting_on_timer {
        return "等待定时唤醒".to_string();
    }
    let waiting_semantic_facts = WaitingSemanticFacts {
        status: Some(effective.status),
        has_live_reviewer,
        has_live_child: has_live_subtasks,
        has_user_question: effective.pending_ask.is_some(),
        has_human_permission_request: effective.pending_approval.as_ref().is_some_and(|approval| {
            approval.kind == ApprovalKind::Permission
                && approval.requires_human
                && approval.current_approver == "human"
        }),
        awaits_manager_acceptance: effective.requires_manager_acceptance,
        awaits_review: effective.delivery_outcome == Some(DeliveryOutcome::ExecutedPendingReview)
            || effective.stage == Some(TaskStage::ReadyForReview),
    };
    if let Some(stage) = resolve_waiting_semantic_stage(waiting_semantic_facts) {
        stage.to_string()
    } else {
        resolve_task_semantic_stage(effective.status, effective.stage).to_string()
    }
}

fn advance_rfc3339_slot(slot: &mut Option<String>, event_ts: &str) {
    let parsed_new = parse_utc_rfc3339(event_ts);
    let parsed_old = slot.as_deref().and_then(parse_utc_rfc3339);
    let should_advance = match (parsed_new, parsed_old) {
        (Some(new_dt), Some(old_dt)) => new_dt > old_dt,
        (Some(_), None) => true,
        (None, None) => !event_ts.trim().is_empty(),
        (None, Some(_)) => false,
    };
    if should_advance {
        *slot = Some(event_ts.to_string());
    }
}

pub fn advance_task_real_progress_stats(
    entry: &mut TaskLiveStats,
    is_progress: bool,
    is_execution_activity: bool,
    event_ts: &str,
    step_label: Option<&str>,
    max_step_chars: usize,
) {
    if let Some(lbl) = step_label.map(str::trim).filter(|s| !s.is_empty()) {
        entry.last_step_label = Some(lbl.chars().take(max_step_chars).collect());
    }
    if is_progress {
        advance_rfc3339_slot(&mut entry.last_activity_at, event_ts);
    }
    if is_progress || is_execution_activity {
        advance_rfc3339_slot(&mut entry.last_execution_at, event_ts);
    }
}

pub fn project_enabled_provider_pool_json(
    provider_pool: &BTreeMap<String, ProviderPoolEntry>,
    default_provider_id: Option<&str>,
    default_protocol: ProviderProtocol,
    default_model: &str,
    codex_oauth_authorized: &HashMap<String, bool>,
) -> (String, Vec<Value>) {
    let def_id = default_provider_id
        .map(|id| canonical_provider_id(id).to_string())
        .filter(|id| provider_pool.get(id).map(|e| e.enabled).unwrap_or(false))
        .unwrap_or_else(|| match default_protocol {
            ProviderProtocol::Anthropic => "rcc-anthropic".to_string(),
            ProviderProtocol::OpenAiChat => "rcc-openai-chat".to_string(),
            ProviderProtocol::Responses | ProviderProtocol::CodexResponses => {
                "rcc-responses".to_string()
            }
        });
    let mut list: Vec<Value> = provider_pool
        .values()
        .filter(|e| e.enabled)
        .map(|e| {
            let oauth_authorized = if e.kind == "codex-oauth" {
                Some(codex_oauth_authorized.get(&e.id).copied().unwrap_or(false))
            } else {
                None
            };
            json!({
                "id": e.id,
                "kind": e.kind,
                "label": e.label,
                "model": e.model.clone().unwrap_or_else(|| {
                    if e.kind == "http" { default_model.to_string() } else { String::new() }
                }),
                "protocol": e.protocol,
                "oauthAuthorized": oauth_authorized,
                "isDefault": e.id == def_id,
            })
        })
        .collect();
    list.sort_by(|a, b| {
        let da = a.get("isDefault").and_then(Value::as_bool).unwrap_or(false);
        let db = b.get("isDefault").and_then(Value::as_bool).unwrap_or(false);
        db.cmp(&da).then_with(|| {
            let ia = a.get("id").and_then(Value::as_str).unwrap_or("");
            let ib = b.get("id").and_then(Value::as_str).unwrap_or("");
            ia.cmp(ib)
        })
    });
    (def_id, list)
}

/// Lightweight view of a projected task passed into pure scope/board/session JSON builders.
pub struct ScopeProjectedTaskRef<'a> {
    pub snapshot: &'a TaskSnapshot,
    pub runtime_status: AgentRuntimeStatus,
    pub semantic_stage: &'a str,
    pub last_activity_at: &'a str,
    pub last_execution_at: &'a str,
    pub available_operations_json: Value,
}

#[allow(clippy::too_many_arguments)]
pub fn synthesize_scope_status_json(
    caller_agent_key: &str,
    admitted: &AdmittedBoardProjection,
    tasks: &[ScopeProjectedTaskRef<'_>],
    proj_meta: Option<Value>,
    workspaces_snapshot: &[WorkspaceNode],
    dag_summary: Value,
    diagnosis: Value,
    global_max_cfg: usize,
    effective_global_max: usize,
    global_busy: usize,
    context_window_tokens: usize,
    policy: &CallChainProjectionPolicyTable,
) -> Value {
    let scoped_project_id = admitted.scoped_project.as_ref().map(|p| p.as_str());
    let caller_proj_id = project_id_from_agent_key(admitted.scope.caller_agent_key());
    let s11_by_id: HashMap<&str, &ProjectedTaskBoardFacts> = admitted
        .projected_tasks
        .iter()
        .map(|f| (f.task_id.as_str(), f))
        .collect();

    let project_busy = tasks
        .iter()
        .filter(|t| {
            s11_by_id
                .get(t.snapshot.task_id.as_str())
                .map(|f| f.runtime_status)
                .unwrap_or(t.runtime_status)
                == AgentRuntimeStatus::Busy
        })
        .count();
    let global_max = effective_global_max.max(2);
    let available_slots = global_max.saturating_sub(global_busy);

    let (
        mut running_count,
        mut queued_count,
        mut created_count,
        mut blocked_count,
        mut succeeded_count,
        mut stopped_count,
        mut failed_count,
    ) = (0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
    for t in tasks {
        let eff_status = s11_by_id
            .get(t.snapshot.task_id.as_str())
            .map(|f| f.effective_status)
            .unwrap_or(t.snapshot.status);
        match eff_status {
            TaskStatus::Running => running_count += 1,
            TaskStatus::Queued => queued_count += 1,
            TaskStatus::Created => created_count += 1,
            TaskStatus::Blocked | TaskStatus::Waiting => blocked_count += 1,
            TaskStatus::Succeeded => succeeded_count += 1,
            TaskStatus::Stopped => stopped_count += 1,
            TaskStatus::Failed => failed_count += 1,
            TaskStatus::ReadyForReview => {}
        }
    }
    let active_count = running_count + queued_count + created_count;

    let compact_tasks: Vec<Value> = tasks
        .iter()
        .take(policy.scope_compact_tasks_limit)
        .map(|t| {
            let s = t.snapshot;
            let s11 = s11_by_id.get(s.task_id.as_str());
            let eff_status = s11.map(|f| f.effective_status).unwrap_or(s.status);
            let rt_status = s11.map(|f| f.runtime_status).unwrap_or(t.runtime_status);
            let brief: String = s
                .checkpoint
                .as_ref()
                .map(|c| c.summary.as_str())
                .filter(|v| !v.trim().is_empty())
                .unwrap_or(&s.title)
                .chars()
                .take(policy.scope_brief_max_chars)
                .collect();
            json!({
                "taskId": s.task_id,
                "title": s.title,
                "status": eff_status,
                "semanticStage": t.semantic_stage,
                "runtimeStatus": rt_status,
                "agentKey": s.agent_key,
                "projectId": s.project_id,
                "currentOwner": s.current_owner,
                "parentTaskId": s.parent_task_id,
                "dependsOn": s.depends_on,
                "dependencyRequirements": s.dependency_requirements,
                "deliveryEventId": s.checkpoint.as_ref().map(|c| c.checkpoint_id.as_str()),
                "deliveryVersion": s.delivery_version,
                "writeScope": s.write_scope,
                "createdAt": s.created_at,
                "updatedAt": s.updated_at,
                "summary": brief,
            })
        })
        .collect();

    let workspaces_summary: Vec<Value> = workspaces_snapshot
        .iter()
        .filter_map(|w| {
            let projs: Vec<Value> = w
                .projects
                .iter()
                .filter(|p| {
                    admitted.can_see_foreign_projects
                        || (!caller_proj_id.is_empty() && caller_proj_id == p.id)
                })
                .map(|p| {
                    if !caller_proj_id.is_empty() && caller_proj_id == p.id {
                        json!({
                            "projectId": p.id,
                            "name": p.name,
                            "cwd": p.cwd,
                            "explicitAgentKey": agent_key_for_project(&p.id, ConsoleAgentRole::Explicit),
                            "implicitAgentKey": agent_key_for_project(&p.id, ConsoleAgentRole::Implicit),
                        })
                    } else {
                        json!({
                            "projectId": p.id,
                            "name": p.name,
                            "cwd": p.cwd,
                            "explicitAgentKey": agent_key_for_project(&p.id, ConsoleAgentRole::Explicit),
                        })
                    }
                })
                .collect();
            if !admitted.can_see_foreign_projects && projs.is_empty() {
                return None;
            }
            Some(json!({
                "workspaceId": w.id,
                "name": w.name,
                "cwd": w.cwd,
                "projects": projs,
            }))
        })
        .collect();

    let downstream_runtimes: Vec<Value> = tasks
        .iter()
        .filter(|t| {
            let eff_status = s11_by_id
                .get(t.snapshot.task_id.as_str())
                .map(|f| f.effective_status)
                .unwrap_or(t.snapshot.status);
            matches!(
                eff_status,
                TaskStatus::Running
                    | TaskStatus::Queued
                    | TaskStatus::Created
                    | TaskStatus::Waiting
            )
        })
        .take(policy.scope_downstream_runtimes_limit)
        .map(|t| {
            let s = t.snapshot;
            let eff_status = s11_by_id
                .get(s.task_id.as_str())
                .map(|f| f.effective_status)
                .unwrap_or(s.status);
            json!({
                "taskId": s.task_id,
                "title": s.title,
                "status": eff_status,
                "agentKey": s.agent_key,
                "subagentRole": s.subagent_role,
                "writeScope": s.write_scope,
                "dependsOn": s.depends_on,
                "dependencyRequirements": s.dependency_requirements,
                "deliveryEventId": s.checkpoint.as_ref().map(|c| c.checkpoint_id.as_str()),
                "deliveryVersion": s.delivery_version,
                "editableInQueue": matches!(eff_status, TaskStatus::Queued | TaskStatus::Created),
            })
        })
        .collect();

    json!({
        "scope": scoped_project_id.unwrap_or("global"),
        "callerAgentKey": caller_agent_key,
        "project": proj_meta,
        "workspaces": workspaces_summary,
        "downstreamRuntimes": downstream_runtimes,
        "dagSummary": dag_summary,
        "diagnosis": diagnosis,
        "stats": {
            "total": tasks.len(),
            "succeeded": succeeded_count,
            "blocked": blocked_count,
            "failed": failed_count,
            "activeAgents": active_count,
        },
        "tasksSummary": {
            "total": tasks.len(),
            "running": running_count,
            "queued": queued_count,
            "succeeded": succeeded_count,
            "blocked": blocked_count,
            "stopped": stopped_count,
            "failed": failed_count,
        },
        "tasks": compact_tasks,
        "resources": {
            "globalMaxConcurrency": global_max_cfg,
            "projectMaxConcurrency": global_max,
            "highConcurrency": true,
            "globalBusyCount": global_busy,
            "projectBusyCount": project_busy,
            "availableSlots": available_slots,
        },
        "contextWindowTokens": context_window_tokens,
    })
}

pub fn synthesize_unified_board_lanes_json(
    admitted: &AdmittedBoardProjection,
    tasks: &[ScopeProjectedTaskRef<'_>],
    policy: &CallChainProjectionPolicyTable,
) -> Map<String, Value> {
    let s11_by_id: HashMap<&str, &ProjectedTaskBoardFacts> = admitted
        .projected_tasks
        .iter()
        .map(|f| (f.task_id.as_str(), f))
        .collect();
    let lane = |target_lane: ProjectedBoardLaneKind| -> Vec<Value> {
        tasks
            .iter()
            .filter(|t| {
                s11_by_id
                    .get(t.snapshot.task_id.as_str())
                    .is_some_and(|f| f.board_lane == target_lane)
            })
            .map(|t| {
                let board_lane = s11_by_id
                    .get(t.snapshot.task_id.as_str())
                    .map(|f| f.board_lane)
                    .unwrap_or(target_lane);
                json!({
                    "taskId": t.snapshot.task_id,
                    "ticketId": t.snapshot.ticket_id,
                    "title": t.snapshot.title,
                    "status": t.snapshot.status,
                    "boardLane": board_lane,
                    "semanticStage": t.semantic_stage,
                    "agentKey": t.snapshot.agent_key,
                    "currentOwner": t.snapshot.current_owner,
                    "updatedAt": t.snapshot.updated_at,
                    "lastActivityAt": t.last_activity_at,
                    "lastExecutionAt": t.last_execution_at,
                    "availableOperations": t.available_operations_json,
                })
            })
            .collect()
    };
    let mut lanes = Map::new();
    lanes.insert("running".into(), json!(lane(ProjectedBoardLaneKind::Running)));
    lanes.insert("waiting".into(), json!(lane(ProjectedBoardLaneKind::Waiting)));
    lanes.insert(
        "readyForReview".into(),
        json!(lane(ProjectedBoardLaneKind::ReadyForReview)),
    );
    lanes.insert(
        "completedRecent".into(),
        json!(lane(ProjectedBoardLaneKind::Completed)
            .into_iter()
            .take(policy.board_completed_recent_limit)
            .collect::<Vec<_>>()),
    );
    lanes
}

pub fn synthesize_agent_sessions_summary_json(
    caller_agent_key: &str,
    project_id: Option<&str>,
    chat_count: usize,
    error_slots: Vec<Value>,
    agent_task_snaps: &[&TaskSnapshot],
    agent_tasks_json: Value,
    policy: &CallChainProjectionPolicyTable,
) -> Value {
    let active_count = agent_task_snaps
        .iter()
        .filter(|s| {
            matches!(
                s.status,
                TaskStatus::Running
                    | TaskStatus::Queued
                    | TaskStatus::Waiting
                    | TaskStatus::Blocked
            )
        })
        .count();
    let sessions: Vec<Value> = agent_task_snaps
        .iter()
        .take(policy.agent_sessions_summary_limit)
        .map(|s| {
            json!({
                "taskId": s.task_id,
                "ticketId": s.ticket_id,
                "title": s.title,
                "status": s.status,
                "agentKey": s.agent_key,
                "projectId": s.project_id,
                "checkpointCount": s.checkpoints.len(),
                "updatedAt": s.updated_at,
            })
        })
        .collect();
    json!({
        "agentKey": caller_agent_key,
        "projectId": project_id,
        "chatMessageCount": chat_count,
        "activeSessionTasks": active_count,
        "errorSlotCount": error_slots.len(),
        "errorSlots": error_slots,
        "sessions": sessions,
        "tasks": agent_tasks_json,
    })
}

// ---------------------------------------------------------------------------
// 2. Chat Journal Fold, Timeline Cutoff & Task Conclusion Dedupe Circuit
// ---------------------------------------------------------------------------

pub struct ChatJournalFoldPlanContext<'a> {
    pub raw_entries: &'a [JournalEntry],
    pub policy: &'a ChatFoldAndRollbackPolicyTable,
}

/// Compact hot request (`24` bytes `<= 64` bytes) for `s11_chat_journal_fold_and_dedupe_plan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatJournalFoldPlanRequest {
    pub before_seq_cutoff: Option<u64>,
    pub apply_tail_window: bool,
}

struct ScannedChatBoundaries {
    latest_rollback_seq: u64,
    session_boundary_ts: Option<String>,
    timeline_cutoff_ts: Option<String>,
    before_seq_cutoff: Option<u64>,
    apply_tail_window: bool,
}

pub fn fold_effective_chat_entries(entries: Vec<JournalEntry>) -> Vec<JournalEntry> {
    let mut effective = Vec::with_capacity(entries.len());
    for entry in entries {
        match entry.kind.as_str() {
            "chat.rollback" => {
                if let Some(before_seq) = entry.data.get("beforeSeq").and_then(Value::as_u64) {
                    effective.retain(|e: &JournalEntry| e.seq < before_seq);
                }
            }
            "chat.clear" => {
                effective.clear();
            }
            "chat.session_new" | "chat.compact" => {
                effective.clear();
                effective.push(entry);
            }
            _ => {
                effective.push(entry);
            }
        }
    }
    effective
}

fn scan_chat_boundaries_and_rollbacks(
    ctx: &ChatJournalFoldPlanContext<'_>,
    req: ChatJournalFoldPlanRequest,
) -> Result<ScannedChatBoundaries, String> {
    let mut latest_rollback_seq: u64 = 0;
    let mut session_boundary_ts: Option<String> = None;
    let mut timeline_cutoff_ts: Option<String> = None;
    for e in ctx.raw_entries {
        match e.kind.as_str() {
            "chat.clear" | "chat.session_new" => {
                latest_rollback_seq = e.seq;
                session_boundary_ts = Some(e.ts.clone());
                timeline_cutoff_ts = Some(e.ts.clone());
            }
            "chat.compact" => {
                latest_rollback_seq = e.seq;
                timeline_cutoff_ts = Some(e.ts.clone());
            }
            "chat.rollback" => {
                latest_rollback_seq = e.seq;
            }
            _ => {}
        }
    }
    Ok(ScannedChatBoundaries {
        latest_rollback_seq,
        session_boundary_ts,
        timeline_cutoff_ts,
        before_seq_cutoff: req.before_seq_cutoff,
        apply_tail_window: req.apply_tail_window,
    })
}

fn fold_effective_window_and_fingerprint(
    ctx: &ChatJournalFoldPlanContext<'_>,
    mid: ScannedChatBoundaries,
) -> Result<FoldedChatSnapshot, String> {
    let mut effective = fold_effective_chat_entries(ctx.raw_entries.to_vec());
    if let Some(before_seq) = mid.before_seq_cutoff {
        effective.retain(|e| e.seq < before_seq);
    }
    let total_effective_len = effective.len();
    let cap = ctx.policy.folded_tail_window;
    if mid.apply_tail_window && cap > 0 && effective.len() > cap {
        let drain_end = effective.len() - cap;
        effective.drain(..drain_end);
    }
    let first_seq = effective.first().map(|e| e.seq).unwrap_or(0);
    let latest_seq = effective.last().map(|e| e.seq).unwrap_or(0);
    let mut hasher = DefaultHasher::new();
    effective.len().hash(&mut hasher);
    first_seq.hash(&mut hasher);
    latest_seq.hash(&mut hasher);
    mid.latest_rollback_seq.hash(&mut hasher);
    mid.timeline_cutoff_ts.hash(&mut hasher);
    for m in &effective {
        m.seq.hash(&mut hasher);
        m.ts.hash(&mut hasher);
    }
    Ok(FoldedChatSnapshot {
        tail_entries: effective,
        total_effective_len,
        first_seq,
        latest_seq,
        latest_rollback_seq: mid.latest_rollback_seq,
        session_boundary_ts: mid.session_boundary_ts,
        timeline_cutoff_ts: mid.timeline_cutoff_ts,
        entries_fingerprint_hash: hasher.finish(),
    })
}

/// Compile-time wired S11 chat journal boundary, rollback & window fingerprint folding chip.
#[compile_chips(typed)]
pub fn s11_chat_journal_fold_and_dedupe_plan<'a>() -> impl CompositeChip<ChatJournalFoldPlanContext<'a>, ChatJournalFoldPlanRequest, FoldedChatSnapshot, > {
    StaticChain::bind_chips(
        "S11ChatJournalFoldAndDedupePlan",
        "chat_journal_fold_plan_request",
        "folded_chat_snapshot",
        [
            Chip::new(
                "ScanChatBoundariesAndRollbacks",
                "chat_journal_fold_plan_request",
                "scanned_chat_boundaries",
                Effect::Pure,
                scan_chat_boundaries_and_rollbacks,
            ),
            Chip::new(
                "FoldEffectiveWindowAndFingerprint",
                "scanned_chat_boundaries",
                "folded_chat_snapshot",
                Effect::Pure,
                fold_effective_window_and_fingerprint,
            ),
        ],
    )
}

pub fn strip_zero_width_and_trim(content: &str) -> String {
    content
        .replace(
            ['\u{200B}', '\u{200C}', '\u{200D}', '\u{2060}', '\u{FEFF}'],
            "",
        )
        .trim()
        .to_string()
}

pub fn build_chat_message_record(
    role: &str,
    content: &str,
    task_id: Option<&str>,
    images: &[ImageAttachment],
    delivery_event_id: Option<&str>,
    provider_id: Option<&str>,
) -> Option<BTreeMap<String, Value>> {
    let cleaned = strip_zero_width_and_trim(content);
    if role == "assistant" && images.is_empty() && cleaned.is_empty() {
        return None;
    }
    let persisted_content = if role == "assistant" {
        cleaned.as_str()
    } else {
        content
    };
    let mut m = BTreeMap::new();
    m.insert("role".into(), Value::String(role.to_string()));
    m.insert(
        "content".into(),
        Value::String(persisted_content.to_string()),
    );
    if let Some(tid) = task_id {
        m.insert("taskId".into(), Value::String(tid.to_string()));
    }
    if let Some(eid) = delivery_event_id.map(str::trim).filter(|s| !s.is_empty()) {
        m.insert("deliveryEventId".into(), Value::String(eid.to_string()));
    }
    if role == "user" {
        if let Some(pid) = provider_id.map(str::trim).filter(|s| !s.is_empty()) {
            m.insert("providerId".into(), Value::String(pid.to_string()));
        }
    }
    if !images.is_empty() {
        if let Ok(v) = serde_json::to_value(images) {
            m.insert("images".into(), v);
        }
    }
    Some(m)
}

pub fn plan_task_conclusion_chat_append(
    content: &str,
    agent_key: &str,
    task_id: &str,
    meta: Option<&TaskConclusionMeta>,
    history: &[JournalEntry],
) -> Option<(BTreeMap<String, Value>, Value)> {
    let trimmed = content.trim();
    if trimmed.is_empty() || agent_key.trim().is_empty() {
        return None;
    }
    let incoming_checkpoint_id = meta
        .and_then(|x| x.checkpoint_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let incoming_owner_epoch = meta.and_then(|x| x.owner_epoch).filter(|&ep| ep > 0);
    let mut dedupe_facts = TaskConclusionChatDedupeFacts {
        same_checkpoint_id: false,
        same_owner_epoch: false,
        same_trimmed_body: false,
        legacy_both_unversioned_same_task_conclusion: false,
    };
    for e in history
        .iter()
        .rev()
        .take_while(|e| e.data.get("role").and_then(Value::as_str) != Some("user"))
    {
        if e.data.get("taskId").and_then(Value::as_str) != Some(task_id) {
            continue;
        }
        let existing_is_conclusion = e
            .data
            .get("isTaskConclusion")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let existing_checkpoint_id = e
            .data
            .get("conclusionCheckpointId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let existing_owner_epoch = e
            .data
            .get("conclusionOwnerEpoch")
            .and_then(Value::as_u64)
            .filter(|&ep| ep > 0);
        if let (Some(a), Some(b)) = (existing_checkpoint_id, incoming_checkpoint_id) {
            if a == b {
                dedupe_facts.same_checkpoint_id = true;
            }
        }
        if existing_is_conclusion {
            if let (Some(a), Some(b)) = (existing_owner_epoch, incoming_owner_epoch) {
                if a == b {
                    dedupe_facts.same_owner_epoch = true;
                }
            }
        }
        if e.data.get("role").and_then(Value::as_str) == Some("assistant")
            && e.data
                .get("content")
                .and_then(Value::as_str)
                .is_some_and(|c| c.trim() == trimmed)
        {
            dedupe_facts.same_trimmed_body = true;
        }
        if existing_is_conclusion
            && existing_checkpoint_id.is_none()
            && existing_owner_epoch.is_none()
            && incoming_checkpoint_id.is_none()
            && incoming_owner_epoch.is_none()
        {
            dedupe_facts.legacy_both_unversioned_same_task_conclusion = true;
        }
    }
    if evaluate_task_conclusion_chat_dedupe(dedupe_facts)
        == TaskConclusionChatDedupeAction::SkipDuplicate
    {
        return None;
    }

    let mut m = BTreeMap::new();
    m.insert("role".into(), Value::String("assistant".to_string()));
    m.insert("content".into(), Value::String(trimmed.to_string()));
    m.insert("taskId".into(), Value::String(task_id.to_string()));
    m.insert("isTaskConclusion".into(), Value::Bool(true));
    if let Some(ckpt_id) = incoming_checkpoint_id {
        m.insert(
            "conclusionCheckpointId".into(),
            Value::String(ckpt_id.to_string()),
        );
    }
    if let Some(epoch) = incoming_owner_epoch {
        m.insert("conclusionOwnerEpoch".into(), Value::from(epoch));
    }
    let task_outcome = meta
        .map(|x| x.task_outcome.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("succeeded");
    if let Some(meta) = meta {
        if !meta.task_title.trim().is_empty() {
            m.insert(
                "taskTitle".into(),
                Value::String(meta.task_title.trim().to_string()),
            );
        }
        if !meta.task_outcome.trim().is_empty() {
            m.insert(
                "taskOutcome".into(),
                Value::String(meta.task_outcome.trim().to_string()),
            );
        }
        if let Some(deliv) = meta
            .delivery_outcome
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            m.insert("deliveryOutcome".into(), Value::String(deliv.to_string()));
        }
        if let Some(sum) = meta
            .conclusion_summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            m.insert("conclusionSummary".into(), Value::String(sum.to_string()));
        }
        if !meta.delegated_steps.is_empty() {
            m.insert(
                "delegatedSteps".into(),
                Value::Array(meta.delegated_steps.clone()),
            );
        }
    }
    let broadcast = json!({
        "role": "assistant",
        "agentKey": agent_key,
        "taskId": task_id,
        "isTaskConclusion": true,
        "taskOutcome": task_outcome,
    });
    Some((m, broadcast))
}

pub fn should_retain_task_after_timeline_cutoff(snap: &TaskSnapshot, cutoff_ts: &str) -> bool {
    let is_active = !matches!(
        classify_board_lane(snap),
        BoardLane::Completed | BoardLane::Archived
    );
    if is_active {
        return true;
    }
    if let (Some(c_dt), Some(t_dt)) = (
        parse_utc_rfc3339(cutoff_ts),
        parse_utc_rfc3339(&snap.created_at),
    ) {
        t_dt > c_dt
    } else {
        snap.created_at.as_str() > cutoff_ts
    }
}

// ---------------------------------------------------------------------------
// 3. Session Rollback & Rerun Target Adjudication Circuit
// ---------------------------------------------------------------------------

pub struct SessionRollbackPlanContext<'a> {
    pub effective_entries: &'a [JournalEntry],
    pub prevalidated_target: Option<&'a JournalEntry>,
    pub explicit_input: Option<&'a str>,
    pub explicit_provider_id: Option<&'a str>,
    pub explicit_images: &'a [ImageAttachment],
    pub all_tasks: &'a HashMap<String, TaskSnapshot>,
    pub owned_tasks: &'a [(String, String, bool)],
}

/// Compact hot request (`16` bytes `<= 64` bytes) for `s11_session_rollback_and_rerun_plan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionRollbackPlanRequest {
    pub seq: u64,
    pub require_user_role: bool,
}

struct ValidatedRollbackTarget {
    seq: u64,
    target_entry: JournalEntry,
    trimmed_input: Option<String>,
    inherited_provider: Option<String>,
    inherited_images: Vec<ImageAttachment>,
}

#[derive(Debug, Clone)]
pub struct SessionRollbackExecutionPlan {
    pub seq: u64,
    pub target_entry: JournalEntry,
    pub cutoff_ts: String,
    pub target_content: String,
    pub kept_count: usize,
    pub removed_task_ids: HashSet<String>,
    pub initial_archive_task_ids: Vec<String>,
    pub shared_main_rewind_task_ids: Vec<String>,
    pub trimmed_rerun_input: Option<String>,
    pub inherited_provider: Option<String>,
    pub inherited_images: Vec<ImageAttachment>,
}

pub fn ts_is_at_or_after_cutoff(ts: &str, cutoff_ts: &str) -> bool {
    if let (Some(c_dt), Some(e_dt)) = (parse_utc_rfc3339(cutoff_ts), parse_utc_rfc3339(ts)) {
        return e_dt >= c_dt;
    }
    ts >= cutoff_ts
}

fn validate_rollback_target_and_inheritance(
    ctx: &SessionRollbackPlanContext<'_>,
    req: SessionRollbackPlanRequest,
) -> Result<ValidatedRollbackTarget, String> {
    if req.seq == 0 {
        return Err("seq 必须大于 0".into());
    }
    let trimmed_input = match ctx.explicit_input {
        Some(raw) => {
            let t = raw.trim();
            if t.is_empty() {
                return Err("重跑输入不能为空".into());
            }
            Some(t.to_string())
        }
        None => None,
    };
    let target_entry = match ctx.prevalidated_target {
        Some(entry) => entry.clone(),
        None => ctx
            .effective_entries
            .iter()
            .find(|e| e.seq == req.seq)
            .cloned()
            .ok_or_else(|| format!("未找到消息 #{}", req.seq))?,
    };
    if req.require_user_role
        && target_entry.data.get("role").and_then(Value::as_str) != Some("user")
    {
        return Err(format!("消息 #{} 不是用户消息，无法重跑", req.seq));
    }

    let explicit_provider = ctx
        .explicit_provider_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let entry_provider = target_entry
        .data
        .get("providerId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let linked_task_provider = target_entry
        .data
        .get("taskId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|tid| {
            ctx.all_tasks
                .get(tid)
                .and_then(|t| t.provider_id.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        });
    let inherited_provider = explicit_provider
        .or(entry_provider)
        .or(linked_task_provider);
    let inherited_images = if !ctx.explicit_images.is_empty() {
        ctx.explicit_images.to_vec()
    } else {
        target_entry
            .data
            .get("images")
            .and_then(|v| serde_json::from_value::<Vec<ImageAttachment>>(v.clone()).ok())
            .unwrap_or_default()
    };

    Ok(ValidatedRollbackTarget {
        seq: req.seq,
        target_entry,
        trimmed_input,
        inherited_provider,
        inherited_images,
    })
}

fn classify_rollback_archive_and_rewind_targets(
    ctx: &SessionRollbackPlanContext<'_>,
    mid: ValidatedRollbackTarget,
) -> Result<SessionRollbackExecutionPlan, String> {
    let cutoff_ts = mid.target_entry.ts.clone();
    let target_content = mid
        .target_entry
        .data
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let kept_count = ctx
        .effective_entries
        .iter()
        .filter(|e| e.seq < mid.seq)
        .count();
    let removed_task_ids: HashSet<String> = ctx
        .effective_entries
        .iter()
        .filter(|e| e.seq >= mid.seq)
        .filter_map(|e| e.data.get("taskId").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect();

    let mut initial_archive_task_ids = Vec::new();
    let mut shared_main_rewind_task_ids = Vec::new();
    for (tid, created_at, is_shared_main) in ctx.owned_tasks {
        if ts_is_at_or_after_cutoff(created_at, &cutoff_ts)
            || (!*is_shared_main && removed_task_ids.contains(tid))
        {
            initial_archive_task_ids.push(tid.clone());
        } else if *is_shared_main {
            shared_main_rewind_task_ids.push(tid.clone());
        }
    }

    Ok(SessionRollbackExecutionPlan {
        seq: mid.seq,
        target_entry: mid.target_entry,
        cutoff_ts,
        target_content,
        kept_count,
        removed_task_ids,
        initial_archive_task_ids,
        shared_main_rewind_task_ids,
        trimmed_rerun_input: mid.trimmed_input,
        inherited_provider: mid.inherited_provider,
        inherited_images: mid.inherited_images,
    })
}

/// Compile-time wired S11 session rollback target validation, inheritance & task partitioning chip.
#[compile_chips(typed)]
pub fn s11_session_rollback_and_rerun_plan<'a>() -> impl CompositeChip<SessionRollbackPlanContext<'a>, SessionRollbackPlanRequest, SessionRollbackExecutionPlan, > {
    StaticChain::bind_chips(
        "S11SessionRollbackAndRerunPlan",
        "session_rollback_plan_request",
        "session_rollback_execution_plan",
        [
            Chip::new(
                "ValidateRollbackTargetAndInheritance",
                "session_rollback_plan_request",
                "validated_rollback_target",
                Effect::Pure,
                validate_rollback_target_and_inheritance,
            ),
            Chip::new(
                "ClassifyRollbackArchiveAndRewindTargets",
                "validated_rollback_target",
                "session_rollback_execution_plan",
                Effect::Pure,
                classify_rollback_archive_and_rewind_targets,
            ),
        ],
    )
}

pub fn rewind_shared_main_journal_entries(
    jentries: Vec<JournalEntry>,
    cutoff_ts: &str,
    target_content: &str,
    mirrored_window_ms: i64,
) -> Vec<JournalEntry> {
    let cutoff_dt = parse_utc_rfc3339(cutoff_ts);
    let mut filtered: Vec<JournalEntry> = jentries
        .into_iter()
        .filter(|e| !ts_is_at_or_after_cutoff(&e.ts, cutoff_ts))
        .collect();
    if !target_content.is_empty() {
        let matches_mirrored_input = filtered.last().is_some_and(|e| {
            if e.kind != "task.input" {
                return false;
            }
            let within_window = match (cutoff_dt, parse_utc_rfc3339(&e.ts)) {
                (Some(c), Some(t)) => {
                    let d = c.signed_duration_since(t).num_milliseconds();
                    (0..=mirrored_window_ms).contains(&d)
                }
                _ => false,
            };
            if !within_window {
                return false;
            }
            let txt = e
                .data
                .get("rawUserText")
                .or_else(|| e.data.get("text"))
                .or_else(|| e.data.get("directive"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            txt == target_content
        });
        if matches_mirrored_input {
            if let Some(popped) = filtered.pop() {
                let pop_dt = parse_utc_rfc3339(&popped.ts);
                while let Some(prev) = filtered.last() {
                    if !matches!(
                        prev.kind.as_str(),
                        "task.reopened" | "task.queued" | "task.started"
                    ) {
                        break;
                    }
                    let close_in_time = match (pop_dt, parse_utc_rfc3339(&prev.ts)) {
                        (Some(p), Some(t)) => {
                            let d = p.signed_duration_since(t).num_milliseconds();
                            (0..=mirrored_window_ms).contains(&d)
                        }
                        _ => false,
                    };
                    if close_in_time {
                        filtered.pop();
                    } else {
                        break;
                    }
                }
            }
        }
    }
    filtered
}

pub fn select_post_cutoff_child_archives(
    all_tasks: &HashMap<String, TaskSnapshot>,
    agent_key: &str,
    cutoff_ts: &str,
    archived_task_ids: &HashSet<String>,
    rewound_set: &HashSet<String>,
) -> Vec<String> {
    all_tasks
        .values()
        .filter(|t| !t.archived && !archived_task_ids.contains(&t.task_id))
        .filter(|t| {
            let from_parent = t
                .parent_task_id
                .as_deref()
                .is_some_and(|pid| archived_task_ids.contains(pid) || rewound_set.contains(pid));
            let created_by_agent = t.creator_id.as_deref() == Some(agent_key);
            (from_parent || created_by_agent) && ts_is_at_or_after_cutoff(&t.created_at, cutoff_ts)
        })
        .map(|t| t.task_id.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_journal(seq: u64, kind: &str, ts: &str, data: Value) -> JournalEntry {
        let map = data
            .as_object()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .collect();
        JournalEntry {
            seq,
            ts: ts.to_string(),
            kind: kind.to_string(),
            data: map,
        }
    }

    #[test]
    fn chat_journal_fold_chip_applies_session_boundary_rollback_and_cold_window() {
        let raw = vec![
            mk_journal(1, "chat.message", "2026-12-16T00:00:00Z", json!({"role":"user","content":"old"})),
            mk_journal(2, "chat.session_new", "2026-12-16T00:01:00Z", json!({"sessionId":"s2"})),
            mk_journal(3, "chat.message", "2026-12-16T00:02:00Z", json!({"role":"user","content":"m1"})),
            mk_journal(4, "chat.message", "2026-12-16T00:03:00Z", json!({"role":"assistant","content":"r1"})),
            mk_journal(5, "chat.message", "2026-12-16T00:04:00Z", json!({"role":"user","content":"m2"})),
            mk_journal(6, "chat.rollback", "2026-12-16T00:05:00Z", json!({"beforeSeq": 5})),
        ];
        let custom_policy = ChatFoldAndRollbackPolicyTable {
            folded_tail_window: 2,
            chat_cache_capacity: 16,
            mirrored_input_window_ms: 5_000,
        };
        let ctx = ChatJournalFoldPlanContext {
            raw_entries: &raw,
            policy: &custom_policy,
        };
        let snap = s11_chat_journal_fold_and_dedupe_plan()
            .run(
                &ctx,
                ChatJournalFoldPlanRequest {
                    before_seq_cutoff: None,
                    apply_tail_window: true,
                },
            )
            .expect("chat fold chip succeeds");
        assert_eq!(snap.total_effective_len, 3); // seq 2, 3, 4
        assert_eq!(snap.tail_entries.len(), 2); // cold window=2 keeps seq 3, 4
        assert_eq!(snap.first_seq, 3);
        assert_eq!(snap.latest_seq, 4);
        assert_eq!(snap.latest_rollback_seq, 6);
        assert_eq!(
            snap.session_boundary_ts.as_deref(),
            Some("2026-12-16T00:01:00Z")
        );
    }

    #[test]
    fn session_rollback_chip_validates_role_inherits_provider_and_rewinds_mirrored_input() {
        let entries = vec![
            mk_journal(
                1,
                "chat.message",
                "2026-12-16T01:00:00Z",
                json!({"role":"user","content":"keep","providerId":"prov-1"}),
            ),
            mk_journal(
                2,
                "chat.message",
                "2026-12-16T01:05:00Z",
                json!({"role":"user","content":"rerun-me","providerId":"prov-entry","taskId":"t-2"}),
            ),
            mk_journal(
                3,
                "chat.message",
                "2026-12-16T01:06:00Z",
                json!({"role":"assistant","content":"drop-me","taskId":"t-sub"}),
            ),
        ];
        let owned = vec![
            ("t-main".to_string(), "2026-12-16T00:50:00Z".to_string(), true),
            ("t-sub".to_string(), "2026-12-16T01:01:00Z".to_string(), false),
        ];
        let tasks = HashMap::new();
        let ctx = SessionRollbackPlanContext {
            effective_entries: &entries,
            prevalidated_target: None,
            explicit_input: Some("  edited question  "),
            explicit_provider_id: None,
            explicit_images: &[],
            all_tasks: &tasks,
            owned_tasks: &owned,
        };
        let plan = s11_session_rollback_and_rerun_plan()
            .run(
                &ctx,
                SessionRollbackPlanRequest {
                    seq: 2,
                    require_user_role: true,
                },
            )
            .expect("rollback chip succeeds");
        assert_eq!(plan.kept_count, 1);
        assert_eq!(plan.inherited_provider.as_deref(), Some("prov-entry"));
        assert_eq!(plan.trimmed_rerun_input.as_deref(), Some("edited question"));
        assert_eq!(plan.initial_archive_task_ids, vec!["t-sub".to_string()]);
        assert_eq!(plan.shared_main_rewind_task_ids, vec!["t-main".to_string()]);

        // Mirrored task.input 200ms before cutoff + task.reopened is popped cleanly
        let main_journal = vec![
            mk_journal(1, "task.created", "2026-12-16T00:50:00Z", json!({})),
            mk_journal(2, "task.reopened", "2026-12-16T01:04:59.700Z", json!({})),
            mk_journal(
                3,
                "task.input",
                "2026-12-16T01:04:59.800Z",
                json!({"rawUserText":"rerun-me"}),
            ),
            mk_journal(4, "model.text", "2026-12-16T01:05:02Z", json!({"text":"later"})),
        ];
        let rewound = rewind_shared_main_journal_entries(
            main_journal,
            "2026-12-16T01:05:00Z",
            "rerun-me",
            5_000,
        );
        assert_eq!(rewound.len(), 1);
        assert_eq!(rewound[0].kind, "task.created");
    }

    #[test]
    fn session_live_repro_whitebox_last_step_must_not_lose_intent_or_object() {
        use crate::subjects::s11_session_live_projection::{
            advance_task_live_tool_step, s11_live_tool_step_plan, LiveToolStepPlanContext,
            LiveToolStepPlanRequest,
        };
        let mut args = BTreeMap::new();
        args.insert(
            "path".to_string(),
            json!("crates/ha-runtime/src/projection.rs"),
        );
        args.insert("purpose".to_string(), json!("核查 liveStats 字段结构"));
        let call = ha_types::ToolCall {
            call_id: "repro-1".into(),
            name: "read_file".into(),
            arguments: args,
        };
        let ctx = LiveToolStepPlanContext {
            call: &call,
            parsed_shell: None,
            semantic: None,
            output: Some("line1\nline2"),
            event_ts: "2026-12-18T00:00:00Z",
        };
        let out = s11_live_tool_step_plan()
            .run(
                &ctx,
                LiveToolStepPlanRequest {
                    phase: ha_types::LiveToolPhase::Ok,
                    duration_ms: Some(12),
                    step_label_max_chars: 120,
                },
            )
            .expect("live tool step chip");
        let mut stats = TaskLiveStats::default();
        advance_task_live_tool_step(&mut stats, out.step, 3, 120, &out.formatted_label);
        let v = serde_json::to_value(&stats).unwrap();
        assert_eq!(v["recentTools"][0]["intent"].as_str(), Some("核查 liveStats 字段结构"));
        assert_eq!(v["recentTools"][0]["target"].as_str(), Some("src/projection.rs"));
    }
}

// ---- Shared TGS tree/phase/approval pure helpers (S11TaskTreeStatusAndPhaseChip) ----

pub fn tree_effective_task_status(
    effective_status: ha_types::TaskStatus,
    tree_live_descendant_count: usize,
    human_approval_required: bool,
    desc_waiting_human: bool,
    effective_blocked: bool,
    desc_blocked_waiting_human: bool,
) -> ha_types::TaskStatus {
    use ha_types::TaskStatus;
    if crate::status_projection_op::is_execution_active_task_status(effective_status)
        || tree_live_descendant_count > 0
    {
        TaskStatus::Running
    } else if human_approval_required || desc_waiting_human {
        if effective_blocked || desc_blocked_waiting_human {
            TaskStatus::Blocked
        } else {
            TaskStatus::Waiting
        }
    } else {
        effective_status
    }
}

/// Pure human-approval-required predicate reused by projection and dispatch.
pub fn is_human_approval_required_pure(
    eff_status: ha_types::TaskStatus,
    snap: &ha_types::TaskSnapshot,
) -> bool {
    if !crate::status_projection_op::is_attention_task_status(eff_status) {
        return false;
    }
    if snap.archived
        || matches!(
            snap.task_category,
            ha_types::TaskCategory::DesignMember
                | ha_types::TaskCategory::MemoryAudit
                | ha_types::TaskCategory::SystemDiagnostic
        )
        || matches!(
            snap.subagent_role,
            Some(ha_types::SubagentRole::Reviewer | ha_types::SubagentRole::Auditor)
        )
    {
        return false;
    }
    snap.pending_approval
        .as_ref()
        .is_some_and(|a| a.requires_human && a.current_approver == "human")
}

/// Shared TaskOpContext builder + enabled-op computation for runtime callers.
pub fn compute_enabled_task_ops_pure(
    effective: &ha_types::TaskSnapshot,
    is_paused: bool,
    is_agent_issued: bool,
    has_live_subtasks: bool,
    waiting_on_timer: bool,
    waiting_on_managed_exec: bool,
    caller_role: Option<ha_types::ConsoleAgentRole>,
    approval_channel: Option<ha_types::ApprovalChannel>,
    engineering_delivery_blocked_reason: Option<String>,
) -> Vec<crate::fsm::EnabledOp<crate::fsm::TaskOp>> {
    crate::fsm::enabled_task_operations(
        effective,
        &crate::fsm::TaskOpContext {
            is_agent_issued,
            has_live_subtasks,
            waiting_on_timer,
            waiting_on_managed_exec,
            is_paused,
            caller_role,
            approval_channel,
            engineering_delivery_blocked_reason,
        },
    )
}

/// Shared projected execution-phase resolution (S11TaskTreeStatusAndPhaseChip).
#[allow(clippy::too_many_arguments)]
pub fn resolve_projected_execution_phase_pure(
    subagent_role: Option<ha_types::SubagentRole>,
    has_live_auditor: bool,
    has_live_reviewer: bool,
    parent_rejected: bool,
    prior_sibling_rejected: bool,
    self_rejected: bool,
    desc_has_rejected_reviewer: bool,
) -> &'static str {
    match subagent_role {
        Some(ha_types::SubagentRole::Auditor) => return "auditing",
        Some(ha_types::SubagentRole::Reviewer) => return "reviewing",
        _ => {}
    }
    if has_live_auditor {
        return "auditing";
    }
    if has_live_reviewer {
        return "reviewing";
    }
    if self_rejected || parent_rejected || prior_sibling_rejected || desc_has_rejected_reviewer {
        return "rework";
    }
    "executing"
}
