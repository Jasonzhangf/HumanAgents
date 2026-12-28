use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use pipeline_runtime::ontology::Effect;
use std::sync::Arc;
// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::{cmp, logic, mux};
pub struct CallChainStallPlanContext<'a> {
    pub tasks: &'a HashMap<String, Arc<TaskSnapshot>>,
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

pub(crate) fn parse_utc_rfc3339(raw: &str) -> Option<DateTime<Utc>> {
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

fn pick_latest_if_newer(
    best_dt: DateTime<Utc>,
    best_str: String,
    candidate: Option<(DateTime<Utc>, String)>,
) -> (DateTime<Utc>, String) {
    let take = candidate
        .as_ref()
        .is_some_and(|(dt, _)| *dt > best_dt);
    let cand_dt = candidate
        .as_ref()
        .map(|(dt, _)| *dt)
        .unwrap_or(best_dt);
    let cand_str = candidate
        .map(|(_, text)| text)
        .unwrap_or_else(|| best_str.clone());
    (
        mux::mux2_owned(take, cand_dt, best_dt),
        mux::mux2_owned(take, cand_str, best_str),
    )
}

fn node_last_activity_in_map(
    stats_map: &HashMap<String, TaskLiveStats>,
    t: &TaskSnapshot,
    fallback_now: DateTime<Utc>,
) -> (DateTime<Utc>, String) {
    let best_dt = parse_utc_rfc3339(&t.updated_at)
        .or_else(|| parse_utc_rfc3339(&t.created_at))
        .unwrap_or(fallback_now);
    let best_str = mux::mux2_owned(
        !t.updated_at.trim().is_empty(),
        t.updated_at.clone(),
        t.created_at.clone(),
    );
    let ckpt_candidate = t.checkpoint.as_ref().and_then(|c| {
        parse_utc_rfc3339(&c.created_at).map(|dt| (dt, c.created_at.clone()))
    });
    let (best_dt, best_str) = pick_latest_if_newer(best_dt, best_str, ckpt_candidate);
    let stats_candidate = stats_map
        .get(&t.task_id)
        .and_then(|ls| ls.last_activity_at.as_ref())
        .and_then(|ts| parse_utc_rfc3339(ts).map(|dt| (dt, ts.clone())));
    pick_latest_if_newer(best_dt, best_str, stats_candidate)
}

fn node_last_execution_in_map(
    stats_map: &HashMap<String, TaskLiveStats>,
    t: &TaskSnapshot,
    fallback_now: DateTime<Utc>,
) -> (DateTime<Utc>, String) {
    let (best_dt, best_str) = node_last_activity_in_map(stats_map, t, fallback_now);
    let exec_candidate = stats_map
        .get(&t.task_id)
        .and_then(|ls| ls.last_execution_at.as_ref())
        .and_then(|ts| parse_utc_rfc3339(ts).map(|dt| (dt, ts.clone())));
    pick_latest_if_newer(best_dt, best_str, exec_candidate)
}

fn infer_node_stuck_step(
    stats_map: &HashMap<String, TaskLiveStats>,
    t: &TaskSnapshot,
    eff_status: TaskStatus,
) -> String {
    mux::mux2_lazy(
        cmp::eq(eff_status, TaskStatus::Queued),
        eff_status,
        |_| "排队等待执行槽位".to_string(),
        |eff_status| {
            let active_step = t
                .plan_steps
                .iter()
                .find(|s| s.status == PlanStepStatus::InProgress)
                .map(|s| s.title.trim())
                .filter(|title| !title.is_empty())
                .map(|title| format!("计划步骤：{title}"));
            let last_step = stats_map
                .get(&t.task_id)
                .and_then(|ls| ls.last_step_label.as_deref())
                .map(str::trim)
                .filter(|lbl| !lbl.is_empty())
                .map(str::to_string);
            let checkpoint_title = t
                .checkpoint
                .as_ref()
                .map(|ckpt| ckpt.title.trim())
                .filter(|title| !title.is_empty())
                .map(|title| format!("最近阶段：{title}"));
            active_step
                .or(last_step)
                .or(checkpoint_title)
                .unwrap_or_else(|| resolve_task_semantic_stage(eff_status, t.stage).to_string())
        },
    )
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
    let stats = stats_map.get(&snap.task_id).cloned().unwrap_or_default();
    let needs_resolution = logic::or(cmp::is_none(&stats.provider_id), cmp::is_none(&stats.model));
    mux::mux2_lazy(
        needs_resolution,
        stats,
        |mut stats| {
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
            let effective_pid = mux::mux2_owned(
                snap.subagent_role.is_some(),
                role_provider.or(snap_provider),
                snap_provider.or(role_provider),
            )
            .or_else(|| default_provider_id.map(str::trim).filter(|s| !s.is_empty()));
            let found = effective_pid.and_then(|pid| {
                provider_pool
                    .get(pid)
                    .or_else(|| provider_pool.get(canonical_provider_id(pid)))
            });
            let provider_missing = stats.provider_id.is_none();
            let provider_candidate = effective_pid
                .map(|p| canonical_provider_id(p).to_string())
                .or_else(|| Some("default".to_string()));
            let prev_provider = stats.provider_id.take();
            stats.provider_id = mux::mux2_owned(provider_missing, provider_candidate, prev_provider);

            let model_missing = stats.model.is_none();
            let model_candidate = found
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
            let prev_model = stats.model.take();
            stats.model = mux::mux2_owned(model_missing, model_candidate, prev_model);
            stats
        },
        |stats| stats,
    )
}

fn resolve_task_live_stats_and_own_activity(
    ctx: &CallChainStallPlanContext<'_>,
    req: CallChainStallPlanRequest,
) -> Result<ResolvedOwnActivityAndStats, String> {
    let now = Utc
        .timestamp_millis_opt(req.now_unix_ms)
        .single()
        .unwrap_or_else(Utc::now);
    let mut live_stats = resolve_task_live_stats_pure(
        ctx.stats_map,
        ctx.snap,
        ctx.subagent_defaults,
        ctx.provider_pool,
        ctx.default_provider_id,
        ctx.default_model_id,
        ctx.fallback_endpoint_model,
    );
    live_stats.recompute_cache_hit_rate();
    let created_ms = parse_utc_rfc3339(&ctx.snap.created_at).map(|dt| dt.timestamp_millis());
    let terminal_end_ms = parse_utc_rfc3339(&ctx.snap.updated_at)
        .map(|dt| dt.timestamp_millis())
        .unwrap_or(req.now_unix_ms);
    let end_ms = mux::mux2_owned(ctx.snap.status.is_terminal(), terminal_end_ms, req.now_unix_ms);
    let wall_duration_ms = created_ms
        .map(|c| end_ms.saturating_sub(c).max(0) as u64)
        .unwrap_or(0);
    live_stats.duration_ms = wall_duration_ms.max(live_stats.total_latency_ms);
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

fn no_stall_output(
    live_stats: TaskLiveStats,
    last_activity_at: String,
    last_execution_at: String,
) -> CallChainStallAndStatsOutput {
    CallChainStallAndStatsOutput {
        live_stats,
        last_activity_at,
        last_execution_at,
        stall_diagnosis: None,
    }
}

fn effective_status_is_live(status: TaskStatus) -> bool {
    logic::or3(
        cmp::eq(status, TaskStatus::Running),
        cmp::eq(status, TaskStatus::Queued),
        cmp::eq(status, TaskStatus::Created),
    )
}

fn effective_status_can_be_active_upstream(status: TaskStatus) -> bool {
    logic::or(
        logic::or3(
            cmp::eq(status, TaskStatus::Created),
            cmp::eq(status, TaskStatus::Queued),
            cmp::eq(status, TaskStatus::Running),
        ),
        logic::or3(
            cmp::eq(status, TaskStatus::Waiting),
            cmp::eq(status, TaskStatus::Blocked),
            cmp::eq(status, TaskStatus::ReadyForReview),
        ),
    )
}

fn has_active_upstream_dep(
    ctx: &CallChainStallPlanContext<'_>,
    t: &TaskSnapshot,
) -> bool {
    let waiting_for_upstream = logic::and(
        logic::or(
            cmp::eq(t.status, TaskStatus::Queued),
            cmp::eq(t.status, TaskStatus::Created),
        ),
        t.depends_on.iter().any(|dep_id| {
            ctx.tasks.get(dep_id).is_some_and(|dep| {
                let dep_eff = effective_status_in_ctx(ctx.active, ctx.queue, dep);
                logic::and(
                    logic::not(dep.archived),
                    logic::and(
                        logic::not(cmp::eq(dep.stage, Some(TaskStage::Closed))),
                        logic::and(
                            cmp::eq(
                                dependency_edge_readiness(
                                    dep,
                                    t.dependency_requirements
                                        .get(dep_id)
                                        .copied()
                                        .unwrap_or_default(),
                                ),
                                DependencyReadiness::Waiting,
                            ),
                            effective_status_can_be_active_upstream(dep_eff),
                        ),
                    ),
                )
            })
        }),
    );
    waiting_for_upstream
}

fn build_stall_diagnosis_output(
    ctx: &CallChainStallPlanContext<'_>,
    mid: ResolvedOwnActivityAndStats,
    chain_best_ts: String,
    chain_best_exec_ts: String,
    chain_idle_secs: u64,
    stalled: (TaskSnapshot, TaskStatus, String, u64, Vec<String>),
) -> Result<CallChainStallAndStatsOutput, String> {
    let (stalled_snap, stalled_eff, stalled_since, stalled_idle_secs, call_chain_path) = stalled;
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
    let explicit_target = mux::mux2_owned(
        is_global_project(proj_id),
        DEFAULT_CEO_AGENT_KEY.to_string(),
        default_explicit_agent_for_project(proj_id),
    );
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
    let default_superior = mux::mux2_owned(
        stalled_agent_key == explicit_target,
        DEFAULT_CEO_AGENT_KEY.to_string(),
        explicit_target.clone(),
    );
    let superior_target = parent_agent.or(creator_agent).unwrap_or(default_superior);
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

fn diagnose_live_call_chain_stall(
    ctx: &CallChainStallPlanContext<'_>,
    mid: ResolvedOwnActivityAndStats,
) -> Result<CallChainStallAndStatsOutput, String> {
    let root_blocked = has_active_upstream_dep(ctx, ctx.snap);
    mux::mux2_lazy(
        root_blocked,
        mid,
        |mid| {
            Ok(no_stall_output(mid.live_stats, mid.own_ts, mid.own_exec_ts))
        },
        |mid| {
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
                    let child_eff = effective_status_in_ctx(ctx.active, ctx.queue, child);
                    let child_live = effective_status_is_live(child_eff);
                    let child_timer_wait = logic::and(
                        logic::not(ctx.active.contains(&child.task_id)),
                        ctx.timer_task_ids.contains(child.task_id.as_str()),
                    );
                    let track_child = logic::and(
                        logic::not(child.archived),
                        logic::and(child_live, logic::not(child_timer_wait)),
                    );
                    track_child.then(|| {
                        has_live_child = true;
                        live_descendant_count += 1;
                        visited.insert(child.task_id.clone()).then(|| {
                            let mut next_path = path.clone();
                            next_path.push(child.task_id.clone());
                            let (cdt, cts) = node_last_activity_in_map(ctx.stats_map, child, mid.now);
                            let (new_dt, new_ts) =
                                pick_latest_if_newer(chain_best_dt, chain_best_ts.clone(), Some((cdt, cts)));
                            chain_best_dt = new_dt;
                            chain_best_ts = new_ts;
                            let (cedt, cets) = node_last_execution_in_map(ctx.stats_map, child, mid.now);
                            let (new_exec_dt, new_exec_ts) = pick_latest_if_newer(
                                chain_best_exec_dt,
                                chain_best_exec_ts.clone(),
                                Some((cedt, cets)),
                            );
                            chain_best_exec_dt = new_exec_dt;
                            chain_best_exec_ts = new_exec_ts;
                            queue.push_back((child.task_id.clone(), next_path));
                        });
                    });
                }
                let is_descendant_leaf = logic::and(
                    cur_id != ctx.snap.task_id,
                    logic::not(has_live_child),
                );
                is_descendant_leaf
                    .then(|| ctx.tasks.get(&cur_id))
                    .flatten()
                    .filter(|leaf| logic::not(has_active_upstream_dep(ctx, leaf)))
                    .map(|leaf| {
                        let leaf_eff = effective_status_in_ctx(ctx.active, ctx.queue, leaf);
                        let (ldt, lts) = node_last_activity_in_map(ctx.stats_map, leaf, mid.now);
                        let lidle = mid.now.signed_duration_since(ldt).num_seconds().max(0) as u64;
                        let replace = logic::and(
                            lidle >= mid.threshold_secs,
                            stalled_leaf
                                .as_ref()
                                .is_none_or(|prev| lidle > prev.3),
                        );
                        let prev_leaf = stalled_leaf.take();
                        let next_leaf = Some((leaf.as_ref().clone(), leaf_eff, lts, lidle, path));
                        stalled_leaf = mux::mux2_owned(replace, next_leaf, prev_leaf);
                    });
            }

            let chain_idle_secs = mid
                .now
                .signed_duration_since(chain_best_dt)
                .num_seconds()
                .max(0) as u64;
            let root_stalled = logic::and(
                live_descendant_count == 0,
                chain_idle_secs >= mid.threshold_secs,
            )
            .then(|| {
                (
                    ctx.snap.clone(),
                    ctx.snap.status,
                    mid.own_ts.clone(),
                    chain_idle_secs,
                    vec![ctx.snap.task_id.clone()],
                )
            });
            let chosen = stalled_leaf.or(root_stalled);
            let stalled_activity_ts = chain_best_ts.clone();
            let stalled_exec_ts = chain_best_exec_ts.clone();
            mux::mux2_lazy(
                chosen.is_some(),
                (chosen, mid),
                |(chosen, mid)| {
                    let stalled = chosen.expect("chosen is some");
                    build_stall_diagnosis_output(
                        ctx,
                        mid,
                        stalled_activity_ts,
                        stalled_exec_ts,
                        chain_idle_secs,
                        stalled,
                    )
                },
                |(_, mid)| {
                    Ok(no_stall_output(
                        mid.live_stats,
                        chain_best_ts,
                        chain_best_exec_ts,
                    ))
                },
            )
        },
    )
}

fn diagnose_subtree_call_chain_stall(
    ctx: &CallChainStallPlanContext<'_>,
    mid: ResolvedOwnActivityAndStats,
) -> Result<CallChainStallAndStatsOutput, String> {
    let is_live_task = effective_status_is_live(ctx.snap.status);
    let skip = logic::or(logic::not(is_live_task), mid.waiting_on_timer);
    mux::mux2_lazy(
        skip,
        mid,
        |mid| Ok(no_stall_output(mid.live_stats, mid.own_ts, mid.own_exec_ts)),
        |mid| diagnose_live_call_chain_stall(ctx, mid),
    )
}

pub const CHIP_CHAIN_S11_CALLCHAIN_STALL_AND_LIVE_STATS_PLAN: ChipChainSpec<2> = ChipChainSpec::new(
    "S11CallChainStallAndLiveStatsPlan",
    "callchain_stall_plan_request",
    "callchain_stall_and_stats_output",
    [
        ChipStepSpec::new("ResolveTaskLiveStatsAndOwnActivity", "callchain_stall_plan_request", "resolved_own_activity_and_stats", Effect::Pure),
        ChipStepSpec::new("DiagnoseSubtreeCallChainStall", "resolved_own_activity_and_stats", "callchain_stall_and_stats_output", Effect::Pure),
    ],
);

/// Compile-time wired S11 callchain activity, stall diagnosis & task live-stats chip.

pub fn s11_callchain_stall_and_live_stats_plan<'a>() -> impl CompositeChip<CallChainStallPlanContext<'a>, CallChainStallPlanRequest, CallChainStallAndStatsOutput, > {
    Chain2::new(
        &CHIP_CHAIN_S11_CALLCHAIN_STALL_AND_LIVE_STATS_PLAN,
        resolve_task_live_stats_and_own_activity,
        diagnose_subtree_call_chain_stall,
    )
}

