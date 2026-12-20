use super::*;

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
    let end_ms = if ctx.snap.status.is_terminal() {
        parse_utc_rfc3339(&ctx.snap.updated_at)
            .map(|dt| dt.timestamp_millis())
            .unwrap_or(req.now_unix_ms)
    } else {
        req.now_unix_ms
    };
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

