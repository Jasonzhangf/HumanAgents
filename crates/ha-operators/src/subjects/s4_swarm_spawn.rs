//! S4 Swarm Task Spawn Planning (`S4_SWARM_TASK_SPAWN`):
//! pure, zero-IO 4-stage `#[appsdk_chip_compiler::compile_chips(typed)]` `CompositeChip` circuit.
//!
//! Pipeline stages:
//!   `ResolveSwarmRouteAndReplay`
//!     -> `AdjudicateSwarmClassificationAndArchive`
//!     -> `EnforceBreakerLineageAndDirective`
//!     -> `BuildAdmittedSwarmSpawnPlan`
//!
//! Extracts ~430 lines of role/target routing, idempotent replay detection, ticket/archive
//! conservation, single-implicit-leader guard, review circuit-breaker gate, reviewer evidence
//! formatting, wait-graph dead-edge validation, and `TaskCreateInput` construction out of
//! `ha-runtime/src/dispatch/task/create.rs`.

use crate::dag_sched_op::{validate_dependency_edges_for_dispatch, validate_task_wait_graph_admission};
use crate::fsm::dispatch_policy_op::{
    dispatch_next_action_hint, evaluate_dispatch_kind_admission_with_source,
    evaluate_swarm_role_and_target_admission, evaluate_swarm_send_task_admission,
    evaluate_task_create_dispatch_plan, lookup_subagent_role_dispatch,
    parse_dispatch_delivery_mode, parse_swarm_spawn_role_strict, validate_dispatch_archive_facts,
    ArchiveSource, DependencyPolicy, DispatchBugFact, DispatchDeliveryMode, DispatchScopeKind,
    DispatchTicketBindingPolicy, ParentBindingPolicy, ProviderSource, RequestedSwarmRole,
    StartConditionPolicy, SwarmDispatchAdmissionRow, SwarmTopologyRoute, TaskCreateDispatchFacts,
    TaskCreateDispatchPlan, WorkspaceSource, WriteScopePolicy,
};
use crate::fsm::ProjectSwarmConcurrencyPolicy;
use crate::fsm::{
    format_agent_error, validate_task_ticket_kind_coupling, AgentErrorCode,
};
use crate::review_op::{
    evaluate_review_circuit_breaker, format_review_circuit_breaker_error,
    has_valid_review_escalation_recipient, summarize_valid_review_round,
    ReviewCircuitBreakerAction, ReviewCircuitBreakerFacts, ReviewCircuitBreakerSurface,
};
use crate::task_ops::TaskCreateInput;
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    canonical_project_id, is_global_project, BugRecord, ConsoleAgentRole, DependencyRequirement,
    JsonOpArgs, SubagentRole, TaskCategory, TaskSnapshot, TaskStage, TaskStatus, TicketRecord,
    TicketStatus, ToolCall, DEFAULT_GLOBAL_PROJECT_ID,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

fn is_active_ticket_status(status: TicketStatus) -> bool {
    matches!(
        status,
        TicketStatus::Open | TicketStatus::Triaged | TicketStatus::InProgress
    )
}

// @table:decisions object=SwarmRoleLabel module=s4_swarm_spawn
pub const SWARM_ROLE_LABEL_TABLE: &[(Option<SubagentRole>, &'static str)] = &[
    (Some(SubagentRole::Worker), "worker"),
    (Some(SubagentRole::Reviewer), "reviewer"),
    (Some(SubagentRole::Auditor), "auditor"),
    (None, "lead"),
];

pub fn swarm_role_label_for(subagent_role: Option<SubagentRole>) -> &'static str {
    appsdk_table_engine::find_rule(SWARM_ROLE_LABEL_TABLE, |(role, _)| *role == subagent_role)
        .expect("SWARM_ROLE_LABEL_TABLE rules must be disjoint")
        .expect("SWARM_ROLE_LABEL_TABLE must be exhaustive")
        .1
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImplicitLeaderConflictRule {
    pub is_same_project_implicit_handoff: Option<bool>,
    pub candidate_is_live_implicit_for_assignee: Option<bool>,
    pub matches_explicit_ticket: Option<bool>,
    pub has_overlapping_bug: Option<bool>,
    pub should_coalesce: bool,
}

// @table:decisions object=ImplicitLeaderConflictDecision module=s4_swarm_spawn
pub const IMPLICIT_LEADER_CONFLICT_DECISION_TABLE: &[ImplicitLeaderConflictRule] = &[
    ImplicitLeaderConflictRule {
        is_same_project_implicit_handoff: Some(false),
        candidate_is_live_implicit_for_assignee: None,
        matches_explicit_ticket: None,
        has_overlapping_bug: None,
        should_coalesce: false,
    },
    ImplicitLeaderConflictRule {
        is_same_project_implicit_handoff: Some(true),
        candidate_is_live_implicit_for_assignee: Some(false),
        matches_explicit_ticket: None,
        has_overlapping_bug: None,
        should_coalesce: false,
    },
    ImplicitLeaderConflictRule {
        is_same_project_implicit_handoff: Some(true),
        candidate_is_live_implicit_for_assignee: Some(true),
        matches_explicit_ticket: Some(true),
        has_overlapping_bug: None,
        should_coalesce: false,
    },
    ImplicitLeaderConflictRule {
        is_same_project_implicit_handoff: Some(true),
        candidate_is_live_implicit_for_assignee: Some(true),
        matches_explicit_ticket: Some(false),
        has_overlapping_bug: Some(false),
        should_coalesce: false,
    },
    ImplicitLeaderConflictRule {
        is_same_project_implicit_handoff: Some(true),
        candidate_is_live_implicit_for_assignee: Some(true),
        matches_explicit_ticket: Some(false),
        has_overlapping_bug: Some(true),
        should_coalesce: true,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwarmFanoutAdmissionDecision {
    Allow,
    RejectExceedsProjectSwarmCap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwarmFanoutAdmissionRule {
    pub is_worker_role: Option<bool>,
    pub has_unsatisfied_live_dep: Option<bool>,
    pub exceeds_project_fanout_cap: Option<bool>,
    pub decision: SwarmFanoutAdmissionDecision,
}

// @table:decisions object=SwarmFanoutAdmission module=s4_swarm_spawn
pub const SWARM_FANOUT_ADMISSION_TABLE: &[SwarmFanoutAdmissionRule] = &[
    SwarmFanoutAdmissionRule {
        is_worker_role: Some(false),
        has_unsatisfied_live_dep: None,
        exceeds_project_fanout_cap: None,
        decision: SwarmFanoutAdmissionDecision::Allow,
    },
    SwarmFanoutAdmissionRule {
        is_worker_role: Some(true),
        has_unsatisfied_live_dep: Some(true),
        exceeds_project_fanout_cap: None,
        decision: SwarmFanoutAdmissionDecision::Allow,
    },
    SwarmFanoutAdmissionRule {
        is_worker_role: Some(true),
        has_unsatisfied_live_dep: Some(false),
        exceeds_project_fanout_cap: Some(false),
        decision: SwarmFanoutAdmissionDecision::Allow,
    },
    SwarmFanoutAdmissionRule {
        is_worker_role: Some(true),
        has_unsatisfied_live_dep: Some(false),
        exceeds_project_fanout_cap: Some(true),
        decision: SwarmFanoutAdmissionDecision::RejectExceedsProjectSwarmCap,
    },
];

pub fn evaluate_swarm_fanout_admission(
    is_worker_role: bool,
    has_unsatisfied_live_dep: bool,
    exceeds_project_fanout_cap: bool,
) -> SwarmFanoutAdmissionDecision {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::find_rule(SWARM_FANOUT_ADMISSION_TABLE, |r| {
        m(r.is_worker_role, is_worker_role)
            && m(r.has_unsatisfied_live_dep, has_unsatisfied_live_dep)
            && m(r.exceeds_project_fanout_cap, exceeds_project_fanout_cap)
    })
    .expect("SWARM_FANOUT_ADMISSION_TABLE rules must be disjoint")
    .expect("SWARM_FANOUT_ADMISSION_TABLE must be exhaustive")
    .decision
}

/// Pure shard expander for `task.create` / `swarm.spawn` (`shards` batch fan-out, capped by project Swarm policy).
pub fn expand_swarm_spawn_shards(call: &ToolCall) -> Result<Option<Vec<ToolCall>>, String> {
    let default_policy = ProjectSwarmConcurrencyPolicy {
        high_concurrency: true,
        max_concurrency: 17,
        mode: crate::fsm::ProjectSwarmMode::Parallel,
        effective_worker_queue_cap: 16,
        max_parallel_fanout: 16,
        allow_multi_worker_fanout: true,
    };
    expand_swarm_spawn_shards_with_policy(call, &default_policy)
}

/// Pure shard expander enforcing per-project `ProjectSwarmConcurrencyPolicy` for Worker batches.
pub fn expand_swarm_spawn_shards_with_policy(
    call: &ToolCall,
    policy: &ProjectSwarmConcurrencyPolicy,
) -> Result<Option<Vec<ToolCall>>, String> {
    let Some(shards) = call.arguments.get("shards").and_then(Value::as_array) else {
        return Ok(None);
    };
    if shards.is_empty() {
        return Ok(None);
    }
    if shards.len() > 16 {
        return Err(format_agent_error(
            AgentErrorCode::InvalidInput,
            &format!(
                "shards 批量派发最多支持 16 个分片（当前 {} 个）。",
                shards.len()
            ),
        ));
    }
    let args_helper = JsonOpArgs(&call.arguments);
    let base_title = args_helper.trimmed_or("title", "子任务");
    let base_role = args_helper.alias_trimmed(&["role", "subagentRole", "subagent_role"]);
    let mut expanded = Vec::with_capacity(shards.len());
    let mut unblocked_worker_shards = 0usize;
    for (idx, shard) in shards.iter().enumerate() {
        let shard_obj = shard.as_object().ok_or_else(|| {
            format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!("shards[{idx}] 必须是 JSON 对象。"),
            )
        })?;
        let mut shard_args = call.arguments.clone();
        shard_args.remove("shards");
        for (k, v) in shard_obj {
            shard_args.insert(k.clone(), v.clone());
        }
        if !shard_obj.contains_key("title") {
            shard_args.insert(
                "title".into(),
                Value::String(format!("{base_title} #{}", idx + 1)),
            );
        }
        let shard_helper = JsonOpArgs(&shard_args);
        let shard_role_raw = shard_helper
            .alias_trimmed(&["role", "subagentRole", "subagent_role"])
            .or(base_role);
        let is_worker_shard = match shard_role_raw
            .and_then(|raw| parse_swarm_spawn_role_strict(Some(raw)).ok().flatten())
        {
            Some(RequestedSwarmRole::Subagent(role)) => {
                crate::shared_chips::shared_actor_role_identity("", Some(role), false).is_worker
            }
            Some(_) => false,
            None => shard_helper.trimmed("toAgentKey").is_none(),
        };
        let shard_has_deps = !shard_helper.str_vec("dependsOn").is_empty();
        if is_worker_shard && !shard_has_deps {
            unblocked_worker_shards += 1;
        }
        let mut shard_call = call.clone();
        shard_call.call_id = format!("{}:shard:{idx}", call.call_id);
        shard_call.arguments = shard_args;
        expanded.push(shard_call);
    }
    if evaluate_swarm_fanout_admission(
        unblocked_worker_shards > 0,
        false,
        unblocked_worker_shards > policy.max_parallel_fanout,
    ) == SwarmFanoutAdmissionDecision::RejectExceedsProjectSwarmCap
    {
        return Err(format_agent_error(
            AgentErrorCode::InvalidInput,
            &format!(
                "项目 Swarm 并发受限：当前项目总并发上限为 {}（Swarm 并行{}，同时最多扇出 {} 路 Worker），本次 shards 请求 {} 路并行 Worker 超出上限。请将并行分片缩减至 {} 路以内，或在当前轮次完成后分批串行派发。",
                policy.max_concurrency,
                if policy.allow_multi_worker_fanout {
                    "已开启"
                } else {
                    "已关闭/仅显式+隐式"
                },
                policy.max_parallel_fanout,
                unblocked_worker_shards,
                policy.max_parallel_fanout,
            ),
        ));
    }
    Ok(Some(expanded))
}

/// Pure formatter for Reviewer evidence directives referencing only assigned `Worker` checkpoints.
pub fn format_reviewer_worker_evidence_from_tasks<'a>(
    parent_task_id: &str,
    reviewed_delivery_version: u64,
    depends_on: &[String],
    snapshots: impl IntoIterator<Item = &'a TaskSnapshot>,
) -> String {
    let mut references = Vec::new();
    for task in snapshots {
        if task.archived
            || task.parent_task_id.as_deref() != Some(parent_task_id)
            || !crate::shared_chips::shared_actor_role_identity("", task.subagent_role, false)
                .is_worker
            || (!depends_on.is_empty() && !depends_on.contains(&task.task_id))
            || !matches!(task.status, TaskStatus::Succeeded | TaskStatus::ReadyForReview)
        {
            continue;
        }
        if let Some(checkpoint) = task.checkpoints.last().or(task.checkpoint.as_ref()) {
            references.push(format!(
                "Worker deliveryVersion={}: swarm.read(taskId=\"{}\", checkpointId=\"{}\", includeTranscript=false)",
                task.delivery_version, task.task_id, checkpoint.checkpoint_id
            ));
        }
    }
    references.sort();
    references.insert(
        0,
        format!("Reviewed task `{parent_task_id}` is at deliveryVersion={reviewed_delivery_version}."),
    );
    references.join("\n")
}

/// Pure formatter for the Swarm Board `[brief]` message posted upon spawning a subagent or implicit leader.
pub fn format_swarm_spawn_board_brief(
    swarm_role_label: &str,
    created_snap: &TaskSnapshot,
    effective_directive: &str,
) -> String {
    let brief_excerpt: String = effective_directive.chars().take(420).collect();
    let scope_note = if created_snap.write_scope.is_empty() {
        String::new()
    } else {
        format!(" | scope=[{}]", created_snap.write_scope.join(", "))
    };
    let dep_note = if created_snap.depends_on.is_empty() {
        String::new()
    } else {
        format!(" | dependsOn=[{}]", created_snap.depends_on.join(", "))
    };
    format!(
        "[brief] 派发 {swarm_role_label} target={} ({}{scope_note}{dep_note})\n{}",
        created_snap.task_id, created_snap.title, brief_excerpt
    )
}

/// Read-only context supplied to `S4SwarmTaskSpawn`.
pub struct SwarmSpawnContext<'a> {
    pub tasks: &'a HashMap<String, TaskSnapshot>,
    pub caller_snap: &'a TaskSnapshot,
    pub caller_task_id: &'a str,
    pub holder: &'a str,
    pub caller_is_shared_main_session: bool,
    pub project_exists: &'a dyn Fn(&str) -> bool,
    pub find_project_cwd: &'a dyn Fn(&str) -> Option<String>,
    pub lookup_ticket: &'a dyn Fn(&str) -> Option<TicketRecord>,
    pub lookup_bug: &'a dyn Fn(&str) -> Option<BugRecord>,
    pub resolve_task_bug_ids: &'a dyn Fn(&str) -> Vec<String>,
    pub format_bugs_context: &'a dyn Fn(&[String]) -> String,
    pub subagent_role_has_provider: &'a dyn Fn(&str) -> bool,
    pub is_shared_main_session: &'a dyn Fn(&TaskSnapshot) -> bool,
    pub is_task_effectively_terminal: &'a dyn Fn(&TaskSnapshot) -> bool,
    pub list_agent_tasks: &'a dyn Fn(&str) -> Vec<TaskSnapshot>,
    pub check_caller_requires_engineering_review: &'a dyn Fn() -> Result<bool, String>,
    pub load_caller_origin_reference: &'a dyn Fn() -> Option<String>,
    pub load_reviewer_parent_delivery_version: &'a dyn Fn() -> Option<u64>,
    pub project_swarm_policy: &'a dyn Fn(&str) -> ProjectSwarmConcurrencyPolicy,
}

#[derive(Debug, Clone)]
pub struct SwarmTaskSpawnRequestBody {
    pub arguments: BTreeMap<String, Value>,
    pub candidate_task_id: String,
}

/// Compact hot-port request (`8B <= 64B`) entering `S4SwarmTaskSpawn`.
#[derive(Debug, Clone)]
pub struct SwarmTaskSpawnRequest(pub Box<SwarmTaskSpawnRequestBody>);

#[derive(Debug, Clone)]
pub enum ResolvedSwarmRouteBody {
    ReplayExisting {
        existing_task_id: String,
        swarm_role_label: &'static str,
        next_action_hint: Option<&'static str>,
    },
    Proceed {
        arguments: BTreeMap<String, Value>,
        candidate_task_id: String,
        title: String,
        effective_directive: String,
        route: SwarmTopologyRoute,
        is_cross_project: bool,
        dispatch_proj: String,
        assignee_agent_key: String,
        parsed_subagent_role: Option<SubagentRole>,
        target_proj_id: Option<String>,
        explicit_delivery_id: Option<String>,
    },
}

/// Stage 1 -> Stage 2 port (`8B`).
#[derive(Debug, Clone)]
pub struct ResolvedSwarmRoutePort(pub Box<ResolvedSwarmRouteBody>);

#[derive(Debug, Clone)]
pub struct CoalesceIntoLiveLeaderPlan {
    pub live_task_id: String,
    pub conflict_bug_id: String,
    pub assignee_agent_key: String,
    pub coalesced_text: String,
    pub auto_reopen_bug_ids: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum AdjudicatedSwarmArchiveBody {
    ReplayExisting {
        existing_task_id: String,
        swarm_role_label: &'static str,
        next_action_hint: Option<&'static str>,
    },
    CoalesceIntoLiveLeader(Box<CoalesceIntoLiveLeaderPlan>),
    Proceed {
        arguments: BTreeMap<String, Value>,
        candidate_task_id: String,
        title: String,
        effective_directive: String,
        route: SwarmTopologyRoute,
        dispatch_proj: String,
        assignee_agent_key: String,
        parsed_subagent_role: Option<SubagentRole>,
        target_proj_id: Option<String>,
        explicit_delivery_id: Option<String>,
        admission: &'static SwarmDispatchAdmissionRow,
        dispatch_plan: TaskCreateDispatchPlan,
        explicit_ticket: Option<TicketRecord>,
        inheritable_parent_ticket: Option<TicketRecord>,
        bug_ids: Vec<String>,
        depends_on: Vec<String>,
        dependency_requirements: BTreeMap<String, DependencyRequirement>,
        requires_manager_acceptance: bool,
        write_scope: Vec<String>,
        explicit_worktree_cwd: Option<String>,
        explicit_provider_arg: Option<String>,
        resolved_steer_target: Option<String>,
        queue_order_predecessor: Option<String>,
        deferred: bool,
        auto_reopen_bug_ids: Vec<String>,
    },
}

/// Stage 2 -> Stage 3 port (`8B`).
#[derive(Debug, Clone)]
pub struct AdjudicatedSwarmArchivePort(pub Box<AdjudicatedSwarmArchiveBody>);

#[derive(Debug, Clone)]
pub enum EnrichedSwarmDirectiveBody {
    ReplayExisting {
        existing_task_id: String,
        swarm_role_label: &'static str,
        next_action_hint: Option<&'static str>,
    },
    CoalesceIntoLiveLeader(Box<CoalesceIntoLiveLeaderPlan>),
    Proceed {
        arguments: BTreeMap<String, Value>,
        candidate_task_id: String,
        title: String,
        effective_directive: String,
        route: SwarmTopologyRoute,
        dispatch_proj: String,
        assignee_agent_key: String,
        parsed_subagent_role: Option<SubagentRole>,
        target_proj_id: Option<String>,
        explicit_delivery_id: Option<String>,
        admission: &'static SwarmDispatchAdmissionRow,
        dispatch_plan: TaskCreateDispatchPlan,
        explicit_ticket: Option<TicketRecord>,
        inheritable_parent_ticket: Option<TicketRecord>,
        bug_ids: Vec<String>,
        depends_on: Vec<String>,
        dependency_requirements: BTreeMap<String, DependencyRequirement>,
        requires_manager_acceptance: bool,
        write_scope: Vec<String>,
        write_scope_stripped_for_readonly: bool,
        explicit_worktree_cwd: Option<String>,
        explicit_provider_arg: Option<String>,
        resolved_steer_target: Option<String>,
        deferred: bool,
        auto_reopen_bug_ids: Vec<String>,
    },
}

/// Stage 3 -> Stage 4 port (`8B`).
#[derive(Debug, Clone)]
pub struct EnrichedSwarmDirectivePort(pub Box<EnrichedSwarmDirectiveBody>);

/// Full host execution specification for creating & binding a new Swarm task.
#[derive(Debug, Clone)]
pub struct SwarmCreateExecutionPlan {
    pub candidate_new_tid: String,
    pub dispatch_proj: String,
    pub assignee_agent_key: String,
    pub title: String,
    pub effective_directive: String,
    pub task_input: TaskCreateInput,
    pub admission: &'static SwarmDispatchAdmissionRow,
    pub mint_cross_project_ticket: bool,
    pub pre_existing_ticket_id: Option<String>,
    pub requires_inbound_ticket_bind: bool,
    pub hold_enqueue_until_ticket_bound: bool,
    pub auto_dispatch_on_create: bool,
    pub deferred: bool,
    pub bug_ids: Vec<String>,
    pub auto_reopen_bug_ids: Vec<String>,
    pub write_scope_stripped_for_readonly: bool,
    pub swarm_role_label: &'static str,
    pub post_swarm_board_brief: bool,
    pub caller_board_author_role: &'static str,
    pub next_action_hint: Option<&'static str>,
}

/// Admitted execution plan emitted by `S4SwarmTaskSpawn`.
#[derive(Debug, Clone)]
pub enum AdmittedSwarmSpawnPlan {
    ReplayExisting {
        existing_task_id: String,
        swarm_role_label: &'static str,
        next_action_hint: Option<&'static str>,
    },
    CoalesceIntoLiveLeader(Box<CoalesceIntoLiveLeaderPlan>),
    SteerExisting {
        target_task_id: String,
        directive: String,
    },
    CreateTask(Box<SwarmCreateExecutionPlan>),
}

/// Step 1 (`s4_swarm_task_spawn`): resolves swarm role/target topology, cross-project registration,
/// and `deliveryEventId` idempotent replay short-circuit.
fn resolve_swarm_route_and_replay(
    ctx: &SwarmSpawnContext<'_>,
    req_box: SwarmTaskSpawnRequest,
) -> Result<ResolvedSwarmRoutePort, String> {
    let req = *req_box.0;
    let args = JsonOpArgs(&req.arguments);
    let title = args.trimmed_or("title", "子任务").to_string();
    let effective_directive = args.str_or("directive", "").to_string();

    let explicit_to_agent = args.trimmed("toAgentKey");
    let raw_requested_role = args.alias_trimmed(&["role", "subagentRole", "subagent_role"]);
    let route = evaluate_swarm_role_and_target_admission(
        ctx.holder,
        ctx.caller_snap.subagent_role,
        ctx.caller_snap.is_design_member(),
        ctx.caller_snap.project_id.as_deref(),
        explicit_to_agent,
        raw_requested_role,
    )?;

    let (is_cross_project, dispatch_proj, assignee_agent_key, parsed_subagent_role) = match &route {
        SwarmTopologyRoute::CrossProjectToTargetExplicit {
            target_project_id,
            target_explicit_key,
        } => {
            if !is_global_project(target_project_id) && !(ctx.project_exists)(target_project_id) {
                return Err(format_agent_error(
                    AgentErrorCode::ResourceNotFound,
                    &format!(
                        "目标项目不存在：{target_project_id}，拒绝跨项目派发（请先通过 swarm.list 核对已注册项目）。"
                    ),
                ));
            }
            (
                true,
                target_project_id.clone(),
                target_explicit_key.clone(),
                None,
            )
        }
        SwarmTopologyRoute::SameProjectHandoffToImplicitLeader {
            project_id,
            implicit_leader_key,
        } => (false, project_id.clone(), implicit_leader_key.clone(), None),
        SwarmTopologyRoute::SameProjectSpawnSubagent {
            project_id,
            assignee_agent_key,
            subagent_role,
        } => (
            false,
            project_id.clone(),
            assignee_agent_key.clone(),
            Some(*subagent_role),
        ),
    };

    let target_proj_id = if is_global_project(&dispatch_proj) {
        ctx.caller_snap
            .project_id
            .clone()
            .filter(|p| !is_cross_project && !p.trim().is_empty())
            .or_else(|| Some(DEFAULT_GLOBAL_PROJECT_ID.to_string()))
    } else {
        Some(dispatch_proj.clone())
    };

    let explicit_delivery_id = args
        .alias_trimmed(&["deliveryEventId", "deliveryId", "eventId"])
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    if let Some(ref eid) = explicit_delivery_id {
        let expected_subagent_parent = parsed_subagent_role.map(|_| {
            args.alias_trimmed(&["parentTaskId", "parent_task_id"])
                .unwrap_or(ctx.caller_task_id)
        });
        let replay = ctx
            .tasks
            .values()
            .filter(|t| {
                !t.archived
                    && t.subagent_role == parsed_subagent_role
                    && t.agent_key.as_deref() == Some(assignee_agent_key.as_str())
                    && target_proj_id
                        .as_deref()
                        .map(|p| t.project_id.as_deref() == Some(p))
                        .unwrap_or(true)
                    && expected_subagent_parent
                        .map(|pid| t.parent_task_id.as_deref() == Some(pid))
                        .unwrap_or(true)
                    && t.consumed_delivery_ids.iter().any(|x| x == eid)
            })
            .max_by(|a, b| a.updated_at.cmp(&b.updated_at));
        if let Some(existing) = replay {
            return Ok(ResolvedSwarmRoutePort(Box::new(
                ResolvedSwarmRouteBody::ReplayExisting {
                    existing_task_id: existing.task_id.clone(),
                    swarm_role_label: swarm_role_label_for(existing.subagent_role),
                    next_action_hint: dispatch_next_action_hint(ConsoleAgentRole::from_agent_key(
                        ctx.holder,
                    )),
                },
            )));
        }
    }

    Ok(ResolvedSwarmRoutePort(Box::new(
        ResolvedSwarmRouteBody::Proceed {
            arguments: req.arguments,
            candidate_task_id: req.candidate_task_id,
            title,
            effective_directive,
            route,
            is_cross_project,
            dispatch_proj,
            assignee_agent_key,
            parsed_subagent_role,
            target_proj_id,
            explicit_delivery_id,
        },
    )))
}

/// Step 2 (`s4_swarm_task_spawn`): validates explicit/inherited Tickets, classifies `TaskKind` via
/// `SWARM_DISPATCH_ADMISSION_TABLE`, evaluates `evaluate_task_create_dispatch_plan`, validates
/// Bug/Feature archive coupling, and enforces Contract 2 (Single Implicit Swarm Leader Guard).
fn resolve_explicit_and_inherited_tickets(
    ctx: &SwarmSpawnContext<'_>,
    args: &JsonOpArgs<'_, BTreeMap<String, Value>>,
    dispatch_proj: &str,
    is_cross_project: bool,
    explicit_caller_has_bugs: bool,
) -> Result<(Option<TicketRecord>, Option<TicketRecord>), String> {
    let explicit_ticket_arg = args
        .alias_trimmed(&["ticketId", "ticket_id"])
        .filter(|s| !s.is_empty());
    let explicit_ticket = if let Some(req_tid) = explicit_ticket_arg {
        let t = (ctx.lookup_ticket)(req_tid).ok_or_else(|| {
            format_agent_error(
                AgentErrorCode::ResourceNotFound,
                &format!("派发契约拒绝：指定的 ticketId `{req_tid}` 不存在。"),
            )
        })?;
        if canonical_project_id(&t.project_id) != canonical_project_id(dispatch_proj) {
            return Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!(
                    "派发契约拒绝：ticketId `{req_tid}` 归属项目 `{}`，与目标项目 `{dispatch_proj}` 不一致。",
                    t.project_id
                ),
            ));
        }
        if !is_active_ticket_status(t.status) {
            return Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!(
                    "派发契约拒绝：ticketId `{req_tid}` 已处于终态（{:?}），禁止继续绑定新派发任务。",
                    t.status
                ),
            ));
        }
        Some(t)
    } else {
        None
    };

    let inheritable_parent_ticket = if !is_cross_project && !explicit_caller_has_bugs {
        ctx.caller_snap.ticket_id.as_deref().and_then(|ptid| {
            (ctx.lookup_ticket)(ptid).filter(|t| {
                is_active_ticket_status(t.status)
                    && canonical_project_id(&t.project_id) == canonical_project_id(dispatch_proj)
            })
        })
    } else {
        None
    };
    Ok((explicit_ticket, inheritable_parent_ticket))
}

fn parse_swarm_dependency_requirements(
    args: &JsonOpArgs<'_, BTreeMap<String, Value>>,
    arguments: &BTreeMap<String, Value>,
) -> Result<(Vec<String>, BTreeMap<String, DependencyRequirement>), String> {
    let depends_on = args.str_vec("dependsOn");
    let mut dependency_requirements = BTreeMap::new();
    if let Some(requirements) = arguments
        .get("dependencyRequirements")
        .and_then(Value::as_object)
    {
        for (dependency_id, raw_requirement) in requirements {
            let requirement = match raw_requirement.as_str() {
                Some("submitted") => DependencyRequirement::Submitted,
                Some("accepted") => DependencyRequirement::Accepted,
                Some("verified") => DependencyRequirement::Verified,
                _ => {
                    return Err(format_agent_error(
                        AgentErrorCode::InvalidInput,
                        &format!(
                            "dependencyRequirements[{dependency_id}] must be submitted, accepted, or verified"
                        ),
                    ))
                }
            };
            if !depends_on.iter().any(|id| id == dependency_id) {
                return Err(format_agent_error(
                    AgentErrorCode::InvalidInput,
                    &format!(
                        "dependencyRequirements references `{dependency_id}` outside dependsOn"
                    ),
                ));
            }
            dependency_requirements.insert(dependency_id.clone(), requirement);
        }
    }
    Ok((depends_on, dependency_requirements))
}

fn resolve_and_validate_dispatch_bugs(
    ctx: &SwarmSpawnContext<'_>,
    dispatch_proj: &str,
    admission: &'static SwarmDispatchAdmissionRow,
    candidate_bug_ids: &[String],
    explicit_caller_has_bugs: bool,
) -> Result<(Vec<String>, Vec<String>), String> {
    let mut resolved_bug_facts = Vec::new();
    let mut missing_bug_ids = Vec::new();
    let mut auto_reopen_bug_ids = Vec::new();
    let canon_dispatch_proj = canonical_project_id(dispatch_proj);
    for bid in candidate_bug_ids {
        match (ctx.lookup_bug)(bid) {
            Some(b) => {
                let mut is_closed_like = b.status.is_closed_like();
                if is_closed_like && canonical_project_id(&b.project_id) == canon_dispatch_proj {
                    auto_reopen_bug_ids.push(b.bug_id.clone());
                    is_closed_like = false;
                }
                resolved_bug_facts.push(DispatchBugFact {
                    bug_id: b.bug_id,
                    project_id: b.project_id,
                    kind: b.kind,
                    is_closed_like,
                });
            }
            None if explicit_caller_has_bugs => {
                missing_bug_ids.push(bid.clone());
            }
            None => {}
        }
    }
    let bug_ids = validate_dispatch_archive_facts(
        dispatch_proj,
        admission,
        &resolved_bug_facts,
        &missing_bug_ids,
    )?;
    Ok((bug_ids, auto_reopen_bug_ids))
}

#[allow(clippy::too_many_arguments)]
fn find_coalescing_live_implicit_leader(
    ctx: &SwarmSpawnContext<'_>,
    route: &SwarmTopologyRoute,
    assignee_agent_key: &str,
    explicit_ticket: Option<&TicketRecord>,
    bug_ids: &[String],
    title: &str,
    effective_directive: &str,
    auto_reopen_bug_ids: &[String],
) -> Option<CoalesceIntoLiveLeaderPlan> {
    let is_same_project_implicit_handoff = matches!(
        route,
        SwarmTopologyRoute::SameProjectHandoffToImplicitLeader { .. }
    );
    if !is_same_project_implicit_handoff || bug_ids.is_empty() {
        return None;
    }
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    for t in ctx.tasks.values() {
        let candidate_is_live_implicit = !t.archived
            && t.subagent_role.is_none()
            && t.agent_key.as_deref() == Some(assignee_agent_key)
            && t.stage != Some(TaskStage::Closed)
            && !(ctx.is_task_effectively_terminal)(t);
        let matches_explicit_ticket = explicit_ticket
            .is_some_and(|req_tkt| t.ticket_id.as_deref() == Some(req_tkt.ticket_id.as_str()));
        let conflict_bid = (candidate_is_live_implicit && !matches_explicit_ticket)
            .then(|| {
                let live_bugs = (ctx.resolve_task_bug_ids)(&t.task_id);
                bug_ids
                    .iter()
                    .find(|bid| live_bugs.iter().any(|lb| lb.eq_ignore_ascii_case(bid.as_str())))
            })
            .flatten();
        let should_coalesce = appsdk_table_engine::find_rule(
            IMPLICIT_LEADER_CONFLICT_DECISION_TABLE,
            |r| {
                m(
                    r.is_same_project_implicit_handoff,
                    is_same_project_implicit_handoff,
                ) && m(
                    r.candidate_is_live_implicit_for_assignee,
                    candidate_is_live_implicit,
                ) && m(r.matches_explicit_ticket, matches_explicit_ticket)
                    && m(r.has_overlapping_bug, conflict_bid.is_some())
            },
        )
        .expect("IMPLICIT_LEADER_CONFLICT_DECISION_TABLE rules must be disjoint")
        .expect("IMPLICIT_LEADER_CONFLICT_DECISION_TABLE must be exhaustive")
        .should_coalesce;

        if should_coalesce {
            let conflict_bug_id = conflict_bid.expect("checked overlapping bug").clone();
            let trimmed = effective_directive.trim();
            let coalesced_text = if trimmed.is_empty() {
                title.to_string()
            } else {
                trimmed.to_string()
            };
            return Some(CoalesceIntoLiveLeaderPlan {
                live_task_id: t.task_id.clone(),
                conflict_bug_id,
                assignee_agent_key: assignee_agent_key.to_string(),
                coalesced_text,
                auto_reopen_bug_ids: auto_reopen_bug_ids.to_vec(),
            });
        }
    }
    None
}

fn adjudicate_swarm_classification_and_archive(
    ctx: &SwarmSpawnContext<'_>,
    resolved_box: ResolvedSwarmRoutePort,
) -> Result<AdjudicatedSwarmArchivePort, String> {
    let (
        arguments,
        candidate_task_id,
        title,
        effective_directive,
        route,
        is_cross_project,
        dispatch_proj,
        assignee_agent_key,
        parsed_subagent_role,
        target_proj_id,
        explicit_delivery_id,
    ) = match *resolved_box.0 {
        ResolvedSwarmRouteBody::ReplayExisting {
            existing_task_id,
            swarm_role_label,
            next_action_hint,
        } => {
            return Ok(AdjudicatedSwarmArchivePort(Box::new(
                AdjudicatedSwarmArchiveBody::ReplayExisting {
                    existing_task_id,
                    swarm_role_label,
                    next_action_hint,
                },
            )));
        }
        ResolvedSwarmRouteBody::Proceed {
            arguments,
            candidate_task_id,
            title,
            effective_directive,
            route,
            is_cross_project,
            dispatch_proj,
            assignee_agent_key,
            parsed_subagent_role,
            target_proj_id,
            explicit_delivery_id,
        } => (
            arguments,
            candidate_task_id,
            title,
            effective_directive,
            route,
            is_cross_project,
            dispatch_proj,
            assignee_agent_key,
            parsed_subagent_role,
            target_proj_id,
            explicit_delivery_id,
        ),
    };

    let args = JsonOpArgs(&arguments);
    let raw_bug_ids: Vec<String> = args
        .str_vec("bugIds")
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let explicit_caller_has_bugs = !raw_bug_ids.is_empty();
    let (explicit_ticket, inheritable_parent_ticket) = resolve_explicit_and_inherited_tickets(
        ctx,
        &args,
        &dispatch_proj,
        is_cross_project,
        explicit_caller_has_bugs,
    )?;

    let scope = DispatchScopeKind::from_route(&route)?;
    let inherited_parent_kind = parsed_subagent_role.and(ctx.caller_snap.task_kind);
    let resolved_kind = evaluate_dispatch_kind_admission_with_source(
        args.alias_trimmed(&["taskKind", "kind"]),
        args.alias_trimmed(&["gateTier", "taskTier", "complexity"]),
        parsed_subagent_role,
        inherited_parent_kind,
        explicit_ticket.as_ref().map(|t| t.kind.as_str()),
    )?;
    let admission = resolved_kind.admission;

    let (depends_on, dependency_requirements) =
        parse_swarm_dependency_requirements(&args, &arguments)?;

    let requires_manager_acceptance = args.bool_or("requiresManagerAcceptance", false);
    let write_scope = args.str_vec("writeScope");
    let explicit_worktree_cwd = args
        .alias_trimmed(&["workspaceCwd", "workspace_cwd"])
        .map(ToString::to_string);
    let explicit_provider_arg = args.trimmed("providerId").map(String::from);
    let delivery_mode =
        parse_dispatch_delivery_mode(args.alias_trimmed(&["deliveryMode", "delivery_mode"]))?;
    let steer_target_tid = args.alias_trimmed(&["targetTaskId", "target_task_id"]);
    let after_task_id = args.alias_trimmed(&["afterTaskId", "after_task_id"]);
    let deferred = args.bool_or("deferred", false);

    let resolved_steer_target = if delivery_mode == DispatchDeliveryMode::Steer {
        steer_target_tid.map(String::from).or_else(|| {
            (ctx.list_agent_tasks)(&assignee_agent_key)
                .into_iter()
                .find(|t| matches!(t.status, TaskStatus::Running | TaskStatus::Waiting))
                .map(|t| t.task_id)
        })
    } else {
        None
    };
    let queue_order_predecessor = if delivery_mode == DispatchDeliveryMode::Queue {
        after_task_id.map(String::from).or_else(|| {
            (ctx.list_agent_tasks)(&assignee_agent_key)
                .into_iter()
                .find(|t| {
                    t.task_id != ctx.caller_task_id
                        && matches!(
                            t.status,
                            TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created
                        )
                })
                .map(|t| t.task_id)
        })
    } else {
        None
    };
    let role_has_configured_provider = parsed_subagent_role
        .and_then(lookup_subagent_role_dispatch)
        .is_some_and(|row| (ctx.subagent_role_has_provider)(row.provider_role_key));

    let candidate_inbound_ticket_id = explicit_ticket
        .as_ref()
        .map(|t| t.ticket_id.as_str())
        .or_else(|| inheritable_parent_ticket.as_ref().map(|t| t.ticket_id.as_str()));
    let has_reusable_implicit_for_ticket = !is_cross_project
        && parsed_subagent_role.is_none()
        && candidate_inbound_ticket_id.is_some_and(|tkt| {
            ctx.tasks.values().any(|t| {
                !t.archived
                    && t.subagent_role.is_none()
                    && t.agent_key.as_deref() == Some(assignee_agent_key.as_str())
                    && t.stage != Some(TaskStage::Closed)
                    && !crate::shared_chips::shared_task_lifecycle_flags(t.status)
                        .is_waiting_or_paused
                    && t.ticket_id.as_deref() == Some(tkt)
            })
        });
    let will_have_dependencies = !depends_on.is_empty()
        || (delivery_mode == DispatchDeliveryMode::Queue && queue_order_predecessor.is_some());

    let dispatch_plan = evaluate_task_create_dispatch_plan(TaskCreateDispatchFacts {
        scope,
        caller_is_shared_main_session: ctx.caller_is_shared_main_session,
        task_kind_source: resolved_kind.source,
        delivery_mode,
        has_explicit_bug_ids: explicit_caller_has_bugs,
        has_explicit_ticket: explicit_ticket.is_some(),
        has_inheritable_parent_ticket: inheritable_parent_ticket.is_some(),
        has_explicit_worktree_cwd: explicit_worktree_cwd.is_some(),
        has_parent_worktree_cwd: ctx
            .caller_snap
            .workspace_cwd
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty()),
        has_requested_write_scope: !write_scope.is_empty(),
        role_has_configured_provider,
        has_explicit_provider_id: explicit_provider_arg.is_some(),
        has_live_steer_target: resolved_steer_target.is_some(),
        deferred,
        has_reusable_implicit_for_ticket,
        has_dependencies: will_have_dependencies,
    })?;

    let candidate_bug_ids: Vec<String> = match dispatch_plan.archive_source {
        ArchiveSource::ExplicitBugIds => raw_bug_ids,
        ArchiveSource::ExplicitTicketBugs => explicit_ticket
            .as_ref()
            .map(|t| t.bug_ids.clone())
            .unwrap_or_default(),
        ArchiveSource::ParentTaskLineage => (ctx.resolve_task_bug_ids)(ctx.caller_task_id),
        ArchiveSource::NoneRequiredOrEmpty => Vec::new(),
    };

    let coupled_ticket_for_kind = explicit_ticket
        .clone()
        .or_else(|| inheritable_parent_ticket.clone());
    if let Some(ref coupled_tkt) = coupled_ticket_for_kind {
        validate_task_ticket_kind_coupling(
            TaskCategory::Standard,
            Some(admission.task_kind),
            Some(coupled_tkt.kind.as_str()),
            !candidate_bug_ids.is_empty(),
        )?;
    }

    let (bug_ids, auto_reopen_bug_ids) = resolve_and_validate_dispatch_bugs(
        ctx,
        &dispatch_proj,
        admission,
        &candidate_bug_ids,
        explicit_caller_has_bugs,
    )?;

    if let Some(coalesce_plan) = find_coalescing_live_implicit_leader(
        ctx,
        &route,
        &assignee_agent_key,
        explicit_ticket.as_ref(),
        &bug_ids,
        &title,
        &effective_directive,
        &auto_reopen_bug_ids,
    ) {
        return Ok(AdjudicatedSwarmArchivePort(Box::new(
            AdjudicatedSwarmArchiveBody::CoalesceIntoLiveLeader(Box::new(coalesce_plan)),
        )));
    }

    Ok(AdjudicatedSwarmArchivePort(Box::new(
        AdjudicatedSwarmArchiveBody::Proceed {
            arguments,
            candidate_task_id,
            title,
            effective_directive,
            route,
            dispatch_proj,
            assignee_agent_key,
            parsed_subagent_role,
            target_proj_id,
            explicit_delivery_id,
            admission,
            dispatch_plan,
            explicit_ticket,
            inheritable_parent_ticket,
            bug_ids,
            depends_on,
            dependency_requirements,
            requires_manager_acceptance,
            write_scope,
            explicit_worktree_cwd,
            explicit_provider_arg,
            resolved_steer_target,
            queue_order_predecessor,
            deferred,
            auto_reopen_bug_ids,
        },
    )))
}

/// Step 3 (`s4_swarm_task_spawn`): applies write-scope & dependency policies, enforces the
/// subtask review circuit breaker, and enriches `effective_directive` with origin anchor,
/// Reviewer worker evidence, Bug context, and `forkFromTaskId` lineage.
fn enforce_breaker_lineage_and_directive(
    ctx: &SwarmSpawnContext<'_>,
    adj_box: AdjudicatedSwarmArchivePort,
) -> Result<EnrichedSwarmDirectivePort, String> {
    let (
        arguments,
        candidate_task_id,
        title,
        mut effective_directive,
        route,
        dispatch_proj,
        assignee_agent_key,
        parsed_subagent_role,
        target_proj_id,
        explicit_delivery_id,
        admission,
        dispatch_plan,
        explicit_ticket,
        inheritable_parent_ticket,
        bug_ids,
        mut depends_on,
        dependency_requirements,
        requires_manager_acceptance,
        mut write_scope,
        explicit_worktree_cwd,
        explicit_provider_arg,
        resolved_steer_target,
        queue_order_predecessor,
        deferred,
        auto_reopen_bug_ids,
    ) = match *adj_box.0 {
        AdjudicatedSwarmArchiveBody::ReplayExisting {
            existing_task_id,
            swarm_role_label,
            next_action_hint,
        } => {
            return Ok(EnrichedSwarmDirectivePort(Box::new(
                EnrichedSwarmDirectiveBody::ReplayExisting {
                    existing_task_id,
                    swarm_role_label,
                    next_action_hint,
                },
            )));
        }
        AdjudicatedSwarmArchiveBody::CoalesceIntoLiveLeader(plan) => {
            return Ok(EnrichedSwarmDirectivePort(Box::new(
                EnrichedSwarmDirectiveBody::CoalesceIntoLiveLeader(plan),
            )));
        }
        AdjudicatedSwarmArchiveBody::Proceed {
            arguments,
            candidate_task_id,
            title,
            effective_directive,
            route,
            dispatch_proj,
            assignee_agent_key,
            parsed_subagent_role,
            target_proj_id,
            explicit_delivery_id,
            admission,
            dispatch_plan,
            explicit_ticket,
            inheritable_parent_ticket,
            bug_ids,
            depends_on,
            dependency_requirements,
            requires_manager_acceptance,
            write_scope,
            explicit_worktree_cwd,
            explicit_provider_arg,
            resolved_steer_target,
            queue_order_predecessor,
            deferred,
            auto_reopen_bug_ids,
        } => (
            arguments,
            candidate_task_id,
            title,
            effective_directive,
            route,
            dispatch_proj,
            assignee_agent_key,
            parsed_subagent_role,
            target_proj_id,
            explicit_delivery_id,
            admission,
            dispatch_plan,
            explicit_ticket,
            inheritable_parent_ticket,
            bug_ids,
            depends_on,
            dependency_requirements,
            requires_manager_acceptance,
            write_scope,
            explicit_worktree_cwd,
            explicit_provider_arg,
            resolved_steer_target,
            queue_order_predecessor,
            deferred,
            auto_reopen_bug_ids,
        ),
    };

    let write_scope_stripped_for_readonly = match dispatch_plan.write_scope_policy {
        WriteScopePolicy::KeepSoftHint => false,
        WriteScopePolicy::ClearForControlPlaneHandoff | WriteScopePolicy::KeepEmpty => {
            write_scope.clear();
            false
        }
        WriteScopePolicy::StripForReadonlyRoleAndFlag => {
            write_scope.clear();
            true
        }
    };

    match dispatch_plan.dependency_policy {
        DependencyPolicy::PreserveExplicit => {}
        DependencyPolicy::PreserveAndAppendQueueOrder => {
            if let Some(prev_tid) = queue_order_predecessor {
                if !depends_on.iter().any(|d| d == &prev_tid) {
                    depends_on.push(prev_tid);
                }
            }
        }
    }

    if let Some(sub_role) = parsed_subagent_role {
        let summary =
            summarize_valid_review_round(&ctx.caller_snap.review_receipts, Some(ctx.caller_task_id));
        let requires_engineering_review = (ctx.check_caller_requires_engineering_review)()?;
        let subject_to_breaker = matches!(sub_role, SubagentRole::Worker | SubagentRole::Reviewer);
        let ticket_issuer = ctx
            .caller_snap
            .ticket_id
            .as_deref()
            .and_then(|tid| (ctx.lookup_ticket)(tid))
            .map(|t| t.from_agent_key);
        let parent_agent = ctx
            .caller_snap
            .parent_task_id
            .as_deref()
            .and_then(|pid| ctx.tasks.get(pid))
            .and_then(|p| p.agent_key.clone().or_else(|| p.current_owner.clone()));
        let has_valid_escalation_recipient = has_valid_review_escalation_recipient(
            ctx.caller_snap,
            ctx.holder,
            ticket_issuer.as_deref(),
            parent_agent.as_deref(),
        );
        let action = evaluate_review_circuit_breaker(ReviewCircuitBreakerFacts {
            surface: ReviewCircuitBreakerSurface::TaskCreateSubtask,
            current_delivery_version: ctx.caller_snap.delivery_version,
            latest_reviewed_delivery_version: summary.latest_reviewed_delivery_version,
            latest_valid_verdict: summary.latest_valid_verdict,
            valid_rejection_count: summary.valid_rejection_count,
            requires_engineering_review,
            subject_to_breaker,
            has_valid_escalation_recipient,
        })?;
        if action != ReviewCircuitBreakerAction::Allow {
            return Err(format_review_circuit_breaker_error(
                action,
                summary.valid_rejection_count,
            ));
        }
    }

    if let Some(sub_role) = parsed_subagent_role {
        if let Some(reference) = (ctx.load_caller_origin_reference)() {
            effective_directive.push_str(&format!("\n\n{reference}"));
        }
        if !bug_ids.is_empty() {
            effective_directive.push_str(&format!("\nBug/Feature IDs: {}", bug_ids.join(", ")));
        }
        if crate::shared_chips::shared_actor_role_identity("", Some(sub_role), false).is_reviewer {
            let reviewed_version = (ctx.load_reviewer_parent_delivery_version)().ok_or_else(|| {
                format_agent_error(
                    AgentErrorCode::OperationFailed,
                    "Reviewer 派发无法从 Organ Journal 读取被审任务当前交付版本。",
                )
            })?;
            let evidence = format_reviewer_worker_evidence_from_tasks(
                ctx.caller_task_id,
                reviewed_version,
                &depends_on,
                ctx.tasks.values(),
            );
            effective_directive.push_str(&format!("\n{evidence}"));
        }
    } else if !bug_ids.is_empty() {
        let bug_ctx = (ctx.format_bugs_context)(&bug_ids);
        if !bug_ctx.is_empty() {
            effective_directive = format!("{effective_directive}{bug_ctx}");
        }
    }

    let args = JsonOpArgs(&arguments);
    let fork_from_task_id = args.alias_trimmed(&["forkFromTaskId", "fork_from_task_id"]);
    if let Some(fork_id) = fork_from_task_id {
        let src_task = ctx.tasks.get(fork_id).ok_or_else(|| {
            format_agent_error(
                AgentErrorCode::ResourceNotFound,
                &format!("forkFromTaskId 源任务不存在：{fork_id}"),
            )
        })?;
        if canonical_project_id(src_task.project_id.as_deref().unwrap_or(""))
            != canonical_project_id(&dispatch_proj)
        {
            return Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!(
                    "forkFromTaskId 拒绝跨项目继承上下文：源任务 `{fork_id}` 属于项目 `{}`，目标项目为 `{dispatch_proj}`。",
                    src_task.project_id.as_deref().unwrap_or("global")
                ),
            ));
        }
        effective_directive.push_str(&format!(
            "\n\nSource: swarm.read(taskId=\"{fork_id}\", includeTranscript=false)"
        ));
    }

    Ok(EnrichedSwarmDirectivePort(Box::new(
        EnrichedSwarmDirectiveBody::Proceed {
            arguments,
            candidate_task_id,
            title,
            effective_directive,
            route,
            dispatch_proj,
            assignee_agent_key,
            parsed_subagent_role,
            target_proj_id,
            explicit_delivery_id,
            admission,
            dispatch_plan,
            explicit_ticket,
            inheritable_parent_ticket,
            bug_ids,
            depends_on,
            dependency_requirements,
            requires_manager_acceptance,
            write_scope,
            write_scope_stripped_for_readonly,
            explicit_worktree_cwd,
            explicit_provider_arg,
            resolved_steer_target,
            deferred,
            auto_reopen_bug_ids,
        },
    )))
}

/// Step 4 (`s4_swarm_task_spawn`): adjudicates `SteerExistingLiveTask`, parent lineage binding,
/// dead dependency-edge validation, workspace/provider/ticket resolution, and constructs the
/// complete `AdmittedSwarmSpawnPlan`.
fn build_admitted_swarm_spawn_plan(
    ctx: &SwarmSpawnContext<'_>,
    enriched_box: EnrichedSwarmDirectivePort,
) -> Result<AdmittedSwarmSpawnPlan, String> {
    let (
        arguments,
        candidate_task_id,
        title,
        effective_directive,
        route,
        dispatch_proj,
        assignee_agent_key,
        parsed_subagent_role,
        target_proj_id,
        explicit_delivery_id,
        admission,
        dispatch_plan,
        explicit_ticket,
        inheritable_parent_ticket,
        bug_ids,
        depends_on,
        dependency_requirements,
        requires_manager_acceptance,
        write_scope,
        write_scope_stripped_for_readonly,
        explicit_worktree_cwd,
        explicit_provider_arg,
        resolved_steer_target,
        deferred,
        auto_reopen_bug_ids,
    ) = match *enriched_box.0 {
        EnrichedSwarmDirectiveBody::ReplayExisting {
            existing_task_id,
            swarm_role_label,
            next_action_hint,
        } => {
            return Ok(AdmittedSwarmSpawnPlan::ReplayExisting {
                existing_task_id,
                swarm_role_label,
                next_action_hint,
            });
        }
        EnrichedSwarmDirectiveBody::CoalesceIntoLiveLeader(plan) => {
            return Ok(AdmittedSwarmSpawnPlan::CoalesceIntoLiveLeader(plan));
        }
        EnrichedSwarmDirectiveBody::Proceed {
            arguments,
            candidate_task_id,
            title,
            effective_directive,
            route,
            dispatch_proj,
            assignee_agent_key,
            parsed_subagent_role,
            target_proj_id,
            explicit_delivery_id,
            admission,
            dispatch_plan,
            explicit_ticket,
            inheritable_parent_ticket,
            bug_ids,
            depends_on,
            dependency_requirements,
            requires_manager_acceptance,
            write_scope,
            write_scope_stripped_for_readonly,
            explicit_worktree_cwd,
            explicit_provider_arg,
            resolved_steer_target,
            deferred,
            auto_reopen_bug_ids,
        } => (
            arguments,
            candidate_task_id,
            title,
            effective_directive,
            route,
            dispatch_proj,
            assignee_agent_key,
            parsed_subagent_role,
            target_proj_id,
            explicit_delivery_id,
            admission,
            dispatch_plan,
            explicit_ticket,
            inheritable_parent_ticket,
            bug_ids,
            depends_on,
            dependency_requirements,
            requires_manager_acceptance,
            write_scope,
            write_scope_stripped_for_readonly,
            explicit_worktree_cwd,
            explicit_provider_arg,
            resolved_steer_target,
            deferred,
            auto_reopen_bug_ids,
        ),
    };

    if dispatch_plan.start_condition == StartConditionPolicy::SteerExistingLiveTask {
        let target_tid = resolved_steer_target.expect("SteerExistingLiveTask requires target");
        let target_snap = ctx.tasks.get(&target_tid).ok_or_else(|| {
            format_agent_error(
                AgentErrorCode::ResourceNotFound,
                &format!("steer 目标任务不存在：{target_tid}"),
            )
        })?;
        evaluate_swarm_send_task_admission(
            ctx.holder,
            ctx.caller_task_id,
            target_snap,
            Some("steer"),
            !effective_directive.trim().is_empty(),
            true,
        )?;
        return Ok(AdmittedSwarmSpawnPlan::SteerExisting {
            target_task_id: target_tid,
            directive: effective_directive,
        });
    }

    let args = JsonOpArgs(&arguments);
    let effective_parent_task_id: Option<String> = match dispatch_plan.parent_binding {
        ParentBindingPolicy::ForbiddenOnCrossProject => {
            if args
                .alias_trimmed(&["parentTaskId", "parent_task_id"])
                .is_some()
            {
                return Err(format_agent_error(
                    AgentErrorCode::CrossProjectAccessDenied,
                    "跨项目封装红线：跨项目协作严禁绑定跨项目 `parentTaskId`；跨项目边界统一通过 Ticket 回执跟踪。",
                ));
            }
            None
        }
        ParentBindingPolicy::DetachedPeerFromSharedSession => {
            if let Some(explicit_pid) = args
                .alias_trimmed(&["parentTaskId", "parent_task_id"])
                .filter(|pid| *pid != ctx.caller_task_id)
            {
                let (parent_proj, parent_is_shared) = match ctx.tasks.get(explicit_pid) {
                    Some(p) => (p.project_id.clone(), (ctx.is_shared_main_session)(p)),
                    None => {
                        return Err(format_agent_error(
                            AgentErrorCode::ResourceNotFound,
                            &format!("父任务 `{explicit_pid}` 不存在，拒绝创建孤儿子任务。"),
                        ));
                    }
                };
                if parent_is_shared {
                    None
                } else {
                    if let Some(parent_proj) = parent_proj {
                        if !is_global_project(&dispatch_proj)
                            && !is_global_project(&parent_proj)
                            && canonical_project_id(&parent_proj)
                                != canonical_project_id(&dispatch_proj)
                        {
                            return Err(format_agent_error(
                                AgentErrorCode::CrossProjectAccessDenied,
                                &format!(
                                    "跨项目封装红线：禁止将项目 `{dispatch_proj}` 的任务挂载到其他项目父任务 `{explicit_pid}`（{parent_proj}）之下。"
                                ),
                            ));
                        }
                    }
                    Some(explicit_pid.to_string())
                }
            } else {
                None
            }
        }
        ParentBindingPolicy::BindSameProjectParent => {
            let pid = args
                .alias_trimmed(&["parentTaskId", "parent_task_id"])
                .unwrap_or(ctx.caller_task_id);
            if let Some(parent_proj) = ctx.tasks.get(pid).and_then(|p| p.project_id.clone()) {
                if !is_global_project(&dispatch_proj)
                    && !is_global_project(&parent_proj)
                    && canonical_project_id(&parent_proj) != canonical_project_id(&dispatch_proj)
                {
                    return Err(format_agent_error(
                        AgentErrorCode::CrossProjectAccessDenied,
                        &format!(
                            "跨项目封装红线：禁止将项目 `{dispatch_proj}` 的任务挂载到其他项目父任务 `{pid}`（{parent_proj}）之下。"
                        ),
                    ));
                }
            }
            Some(pid.to_string())
        }
    };

    validate_task_wait_graph_admission(
        "",
        effective_parent_task_id.as_deref(),
        &depends_on,
        ctx.tasks,
    )
    .map_err(|msg| format_agent_error(AgentErrorCode::InvalidInput, &msg))?;
    validate_dependency_edges_for_dispatch(&depends_on, &dependency_requirements, ctx.tasks)
        .map_err(|msg| format_agent_error(AgentErrorCode::InvalidInput, &msg))?;

    let is_worker_role =
        crate::shared_chips::shared_actor_role_identity("", parsed_subagent_role, false).is_worker;
    let has_unsatisfied_live_dep = depends_on.iter().any(|dep_id| {
        ctx.tasks
            .get(dep_id)
            .is_some_and(|dep| !(ctx.is_task_effectively_terminal)(dep))
    });
    if is_worker_role && !has_unsatisfied_live_dep {
        let policy_proj = target_proj_id.as_deref().unwrap_or(&dispatch_proj);
        let policy = (ctx.project_swarm_policy)(policy_proj);
        let canon_target = canonical_project_id(policy_proj);
        let live_unblocked_workers = ctx
            .tasks
            .values()
            .filter(|t| {
                !t.archived
                    && crate::shared_chips::shared_actor_role_identity("", t.subagent_role, false)
                        .is_worker
                    && canonical_project_id(
                        t.project_id.as_deref().unwrap_or(DEFAULT_GLOBAL_PROJECT_ID),
                    ) == canon_target
                    && !(ctx.is_task_effectively_terminal)(t)
                    && t.depends_on.iter().all(|dep_id| {
                        ctx.tasks
                            .get(dep_id)
                            .is_none_or(|dep| (ctx.is_task_effectively_terminal)(dep))
                    })
            })
            .count();
        if evaluate_swarm_fanout_admission(
            true,
            false,
            live_unblocked_workers >= policy.max_parallel_fanout,
        ) == SwarmFanoutAdmissionDecision::RejectExceedsProjectSwarmCap
        {
            return Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!(
                    "项目 Swarm 并发受限：项目 {} 当前已有 {} 路活跃 Worker，达到并发扇出上限 {}（总并发={}，Swarm 并行={}）。请等待当前活跃 Worker 完成并唤醒后再派发下一路任务，或调高项目 Swarm 并发上限。",
                    policy_proj,
                    live_unblocked_workers,
                    policy.max_parallel_fanout,
                    policy.max_concurrency,
                    if policy.allow_multi_worker_fanout {
                        "开"
                    } else {
                        "关"
                    },
                ),
            ));
        }
    }

    let target_cwd = match dispatch_plan.workspace_source {
        WorkspaceSource::TargetProjectDefault => (ctx.find_project_cwd)(&dispatch_proj),
        WorkspaceSource::ExplicitWorktreeCwd => explicit_worktree_cwd,
        WorkspaceSource::InheritParentWorktree => ctx.caller_snap.workspace_cwd.clone(),
        WorkspaceSource::FallbackProjectCwd => target_proj_id
            .as_deref()
            .and_then(|pid| (ctx.find_project_cwd)(pid)),
    };
    let effective_provider_id = match dispatch_plan.provider_source {
        ProviderSource::SubagentRoleConfiguredDefault | ProviderSource::RuntimeRoleDefault => None,
        ProviderSource::ExplicitProviderArg => explicit_provider_arg,
    };
    let persisted_bug_ids = if dispatch_plan.persist_bug_ids_on_task {
        bug_ids.clone()
    } else {
        Vec::new()
    };

    let pre_existing_ticket_id = match dispatch_plan.ticket_binding {
        DispatchTicketBindingPolicy::ReuseExplicitCrossTicket
        | DispatchTicketBindingPolicy::BindExistingInboundTicket => {
            explicit_ticket.map(|t| t.ticket_id)
        }
        DispatchTicketBindingPolicy::InheritActiveParentTicket => {
            inheritable_parent_ticket.map(|t| t.ticket_id)
        }
        DispatchTicketBindingPolicy::MintCrossProjectTicket
        | DispatchTicketBindingPolicy::NoTicket => None,
    };

    let requires_inbound_ticket_bind = matches!(
        dispatch_plan.ticket_binding,
        DispatchTicketBindingPolicy::BindExistingInboundTicket
            | DispatchTicketBindingPolicy::InheritActiveParentTicket
    ) && pre_existing_ticket_id.is_some();
    let hold_enqueue_until_ticket_bound =
        dispatch_plan.start_condition == StartConditionPolicy::HoldEnqueueUntilInboundTicketBound;
    let auto_dispatch_on_create = matches!(
        dispatch_plan.start_condition,
        StartConditionPolicy::EnqueueImmediate | StartConditionPolicy::EnqueueWaitingDependencies
    );
    let mint_cross_project_ticket =
        dispatch_plan.ticket_binding == DispatchTicketBindingPolicy::MintCrossProjectTicket;

    let explicit_leader_agent_key = args
        .alias_trimmed(&["leaderAgentKey", "leader_agent_key"])
        .map(ToString::to_string)
        .or_else(|| {
            if parsed_subagent_role.is_some() {
                ctx.caller_snap.leader_agent_key.clone()
            } else if matches!(
                route,
                SwarmTopologyRoute::SameProjectHandoffToImplicitLeader { .. }
            ) {
                Some(assignee_agent_key.clone())
            } else {
                None
            }
        });
    let explicit_model_override = args
        .alias_trimmed(&["modelOverride", "model_override"])
        .map(ToString::to_string);

    let task_input = TaskCreateInput {
        task_id: Some(candidate_task_id.clone()),
        title: title.clone(),
        directive: effective_directive.clone(),
        project_id: target_proj_id,
        parent_task_id: effective_parent_task_id,
        ticket_id: pre_existing_ticket_id.clone(),
        creator_id: Some(ctx.holder.to_string()),
        manager_id: Some(ctx.holder.to_string()),
        leader_agent_key: explicit_leader_agent_key,
        initial_owner: Some(assignee_agent_key.clone()),
        agent_key: Some(assignee_agent_key.clone()),
        workspace_cwd: target_cwd,
        subagent_role: parsed_subagent_role,
        task_kind: Some(admission.task_kind),
        provider_id: effective_provider_id,
        model_override: explicit_model_override,
        depends_on,
        dependency_requirements,
        requires_manager_acceptance,
        write_scope,
        bug_ids: persisted_bug_ids,
        canonical_dispatch_kind: Some(admission.wire_name.to_string()),
        delivery_event_id: explicit_delivery_id,
        ..Default::default()
    };

    let post_swarm_board_brief = parsed_subagent_role.is_some()
        || matches!(
            route,
            SwarmTopologyRoute::SameProjectHandoffToImplicitLeader { .. }
        );
    let caller_board_author_role = if ctx.caller_snap.subagent_role.is_none() {
        "leader"
    } else {
        "member"
    };

    Ok(AdmittedSwarmSpawnPlan::CreateTask(Box::new(
        SwarmCreateExecutionPlan {
            candidate_new_tid: candidate_task_id,
            dispatch_proj,
            assignee_agent_key,
            title,
            effective_directive,
            task_input,
            admission,
            mint_cross_project_ticket,
            pre_existing_ticket_id,
            requires_inbound_ticket_bind,
            hold_enqueue_until_ticket_bound,
            auto_dispatch_on_create,
            deferred,
            bug_ids,
            auto_reopen_bug_ids,
            write_scope_stripped_for_readonly,
            swarm_role_label: swarm_role_label_for(parsed_subagent_role),
            post_swarm_board_brief,
            caller_board_author_role,
            next_action_hint: dispatch_next_action_hint(ConsoleAgentRole::from_agent_key(
                ctx.holder,
            )),
        },
    )))
}

/// Compile-time wired 4-stage S4 Swarm Task Spawn planner (`S4SwarmTaskSpawn`).
#[compile_chips(typed)]
pub fn s4_swarm_task_spawn<'a>(
) -> impl CompositeChip<SwarmSpawnContext<'a>, SwarmTaskSpawnRequest, AdmittedSwarmSpawnPlan> + 'a {
    StaticChain::bind_chips(
        "S4SwarmTaskSpawn",
        "swarm_task_spawn_request",
        "admitted_swarm_spawn_plan",
        [
            Chip::new(
                "ResolveSwarmRouteAndReplay",
                "swarm_task_spawn_request",
                "resolved_swarm_route",
                Effect::Pure,
                resolve_swarm_route_and_replay,
            ),
            Chip::new(
                "AdjudicateSwarmClassificationAndArchive",
                "resolved_swarm_route",
                "adjudicated_swarm_archive",
                Effect::Pure,
                adjudicate_swarm_classification_and_archive,
            ),
            Chip::new(
                "EnforceBreakerLineageAndDirective",
                "adjudicated_swarm_archive",
                "enriched_swarm_directive",
                Effect::Pure,
                enforce_breaker_lineage_and_directive,
            ),
            Chip::new(
                "BuildAdmittedSwarmSpawnPlan",
                "enriched_swarm_directive",
                "admitted_swarm_spawn_plan",
                Effect::Pure,
                build_admitted_swarm_spawn_plan,
            ),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::{default_explicit_agent_for_project, default_implicit_agent_for_project, TaskKind};
    use serde_json::json;

    fn sample_snap(task_id: &str, proj: &str, agent: &str) -> TaskSnapshot {
        serde_json::from_value(json!({
            "taskId": task_id,
            "title": format!("Task {task_id}"),
            "directive": "execute",
            "projectId": proj,
            "agentKey": agent,
            "currentOwner": agent,
            "taskKind": TaskKind::Debug,
            "ownerEpoch": 1,
            "status": TaskStatus::Running,
            "stage": TaskStage::Executing,
            "createdAt": "2026-12-15T00:00:00Z",
            "updatedAt": "2026-12-15T00:01:00Z"
        }))
        .unwrap()
    }

    #[test]
    fn inspect_and_port_wiring_match_for_s4_swarm_task_spawn() {
        let insp = s4_swarm_task_spawn().inspect();
        assert_eq!(insp.graph.id, "S4SwarmTaskSpawn");
        assert_eq!(
            insp.execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            [
                "ResolveSwarmRouteAndReplay",
                "AdjudicateSwarmClassificationAndArchive",
                "EnforceBreakerLineageAndDirective",
                "BuildAdmittedSwarmSpawnPlan",
            ]
        );
        pipeline_runtime::graph_topology(&insp.graph).unwrap();
        assert!(std::mem::size_of::<SwarmTaskSpawnRequest>() <= 64);
        assert!(std::mem::size_of::<ResolvedSwarmRoutePort>() <= 64);
        assert!(std::mem::size_of::<AdjudicatedSwarmArchivePort>() <= 64);
        assert!(std::mem::size_of::<EnrichedSwarmDirectivePort>() <= 64);
    }

    #[test]
    fn expand_swarm_spawn_shards_caps_at_16_and_fills_numbered_titles() {
        let call = ToolCall {
            call_id: "c-1".into(),
            name: "swarm.spawn".into(),
            arguments: BTreeMap::from([
                ("title".into(), json!("模块审计")),
                (
                    "shards".into(),
                    json!([{"directive": "part A"}, {"title": "自定义 B", "directive": "part B"}]),
                ),
            ]),
        };
        let expanded = expand_swarm_spawn_shards(&call).unwrap().unwrap();
        assert_eq!(expanded.len(), 2);
        assert_eq!(expanded[0].call_id, "c-1:shard:0");
        assert_eq!(expanded[0].arguments["title"], json!("模块审计 #1"));
        assert_eq!(expanded[1].arguments["title"], json!("自定义 B"));

        let too_many = ToolCall {
            call_id: "c-big".into(),
            name: "swarm.spawn".into(),
            arguments: BTreeMap::from([(
                "shards".into(),
                Value::Array(vec![json!({"directive": "x"}); 17]),
            )]),
        };
        assert!(expand_swarm_spawn_shards(&too_many).is_err());
    }

    #[test]
    fn s4_swarm_task_spawn_plans_worker_spawn_and_strips_readonly_write_scope() {
        let imp = default_implicit_agent_for_project("p1");
        let exp = default_explicit_agent_for_project("p1");
        let mut caller = sample_snap("lead-1", "p1", &imp);
        caller.creator_id = Some(exp);
        caller.workspace_cwd = Some("/tmp/p1".into());
        caller.delivery_version = 4;

        let mut tasks = HashMap::new();
        tasks.insert("lead-1".into(), caller.clone());

        let ctx = SwarmSpawnContext {
            tasks: &tasks,
            caller_snap: &caller,
            caller_task_id: "lead-1",
            holder: &imp,
            caller_is_shared_main_session: false,
            project_exists: &|p| p == "p1",
            find_project_cwd: &|_| Some("/tmp/p1".into()),
            lookup_ticket: &|_| None,
            lookup_bug: &|_| None,
            resolve_task_bug_ids: &|_| Vec::new(),
            format_bugs_context: &|_| String::new(),
            subagent_role_has_provider: &|_| false,
            is_shared_main_session: &|_| false,
            is_task_effectively_terminal: &|t| t.status.is_terminal(),
            list_agent_tasks: &|_| Vec::new(),
            check_caller_requires_engineering_review: &|| Ok(true),
            load_caller_origin_reference: &|| Some("[Origin Anchor]".into()),
            load_reviewer_parent_delivery_version: &|| Some(4),
            project_swarm_policy: &|_| {
                crate::fsm::evaluate_project_swarm_concurrency_policy(
                    &ha_types::ProjectConcurrencyConfig {
                        high_concurrency: true,
                        max_concurrency: 8,
                    },
                )
            },
        };

        // Reviewer with requested writeScope -> stripped & flagged + parent deliveryVersion evidence
        let rev_plan = s4_swarm_task_spawn()
            .run(
                &ctx,
                SwarmTaskSpawnRequest(Box::new(SwarmTaskSpawnRequestBody {
                    arguments: BTreeMap::from([
                        ("title".into(), json!("审查改动")),
                        ("directive".into(), json!("执行独立代码审查")),
                        ("role".into(), json!("reviewer")),
                        ("taskKind".into(), json!("search")),
                        ("writeScope".into(), json!(["src/lib.rs"])),
                    ]),
                    candidate_task_id: "task-rev-9".into(),
                })),
            )
            .unwrap();
        match rev_plan {
            AdmittedSwarmSpawnPlan::CreateTask(p) => {
                assert_eq!(p.swarm_role_label, "reviewer");
                assert!(p.write_scope_stripped_for_readonly);
                assert!(p.task_input.write_scope.is_empty());
                assert!(p.effective_directive.contains("deliveryVersion=4"));
                assert!(p.effective_directive.contains("[Origin Anchor]"));
            }
            other => panic!("expected CreateTask, got {other:?}"),
        }
    }

    #[test]
    fn swarm_fanout_policy_gates_parallel_workers_and_shards_while_allowing_serial_chains_and_reviewers() {
        let imp = default_implicit_agent_for_project("p1");
        let exp = default_explicit_agent_for_project("p1");
        let mut caller = sample_snap("lead-1", "p1", &imp);
        caller.creator_id = Some(exp);
        caller.workspace_cwd = Some("/Volumes/extension/tmp/p1".into());
        caller.delivery_version = 1;

        let serial_policy = crate::fsm::evaluate_project_swarm_concurrency_policy(
            &ha_types::ProjectConcurrencyConfig {
                high_concurrency: false,
                max_concurrency: 2,
            },
        );
        assert_eq!(serial_policy.max_parallel_fanout, 1);

        // 2 parallel worker shards rejected when max_parallel_fanout = 1
        let two_worker_shards = ToolCall {
            call_id: "c-shards-2".into(),
            name: "swarm.spawn".into(),
            arguments: BTreeMap::from([
                ("title".into(), json!("并行工作")),
                ("role".into(), json!("worker")),
                (
                    "shards".into(),
                    json!([{"directive": "part 1"}, {"directive": "part 2"}]),
                ),
            ]),
        };
        assert!(expand_swarm_spawn_shards_with_policy(&two_worker_shards, &serial_policy).is_err());

        // 2 parallel reviewer shards remain allowed
        let two_reviewer_shards = ToolCall {
            call_id: "c-rev-shards-2".into(),
            name: "swarm.spawn".into(),
            arguments: BTreeMap::from([
                ("title".into(), json!("并行审查")),
                ("role".into(), json!("reviewer")),
                (
                    "shards".into(),
                    json!([{"directive": "rev 1"}, {"directive": "rev 2"}]),
                ),
            ]),
        };
        assert_eq!(
            expand_swarm_spawn_shards_with_policy(&two_reviewer_shards, &serial_policy)
                .unwrap()
                .unwrap()
                .len(),
            2
        );

        let parallel_policy = crate::fsm::evaluate_project_swarm_concurrency_policy(
            &ha_types::ProjectConcurrencyConfig {
                high_concurrency: true,
                max_concurrency: 4,
            },
        );
        assert_eq!(
            expand_swarm_spawn_shards_with_policy(&two_worker_shards, &parallel_policy)
                .unwrap()
                .unwrap()
                .len(),
            2
        );

        // Live unblocked worker blocks spawning a 2nd unblocked worker under serial policy
        let mut w1 = sample_snap("w-1", "p1", "p1:worker");
        w1.subagent_role = Some(SubagentRole::Worker);
        w1.parent_task_id = Some("lead-1".into());
        let mut tasks = HashMap::new();
        tasks.insert("lead-1".into(), caller.clone());
        tasks.insert("w-1".into(), w1);

        let ctx = SwarmSpawnContext {
            tasks: &tasks,
            caller_snap: &caller,
            caller_task_id: "lead-1",
            holder: &imp,
            caller_is_shared_main_session: false,
            project_exists: &|p| p == "p1",
            find_project_cwd: &|_| Some("/Volumes/extension/tmp/p1".into()),
            lookup_ticket: &|_| None,
            lookup_bug: &|_| None,
            resolve_task_bug_ids: &|_| Vec::new(),
            format_bugs_context: &|_| String::new(),
            subagent_role_has_provider: &|_| false,
            is_shared_main_session: &|_| false,
            is_task_effectively_terminal: &|t| t.status.is_terminal(),
            list_agent_tasks: &|_| Vec::new(),
            check_caller_requires_engineering_review: &|| Ok(false),
            load_caller_origin_reference: &|| None,
            load_reviewer_parent_delivery_version: &|| Some(1),
            project_swarm_policy: &|_| serial_policy,
        };

        let second_unblocked = s4_swarm_task_spawn().run(
            &ctx,
            SwarmTaskSpawnRequest(Box::new(SwarmTaskSpawnRequestBody {
                arguments: BTreeMap::from([
                    ("title".into(), json!("第二路并行 worker")),
                    ("directive".into(), json!("concurrent work")),
                    ("role".into(), json!("worker")),
                    ("taskKind".into(), json!("search")),
                ]),
                candidate_task_id: "w-2".into(),
            })),
        );
        assert!(second_unblocked.is_err());

        // Reviewer remains allowed under serial policy while Worker w-1 is running
        let reviewer_spawn = s4_swarm_task_spawn().run(
            &ctx,
            SwarmTaskSpawnRequest(Box::new(SwarmTaskSpawnRequestBody {
                arguments: BTreeMap::from([
                    ("title".into(), json!("只读复核")),
                    ("directive".into(), json!("review work")),
                    ("role".into(), json!("reviewer")),
                    ("taskKind".into(), json!("search")),
                ]),
                candidate_task_id: "rev-1".into(),
            })),
        );
        assert!(reviewer_spawn.is_ok(), "reviewer should not be blocked by worker fanout cap: {reviewer_spawn:?}");

        // Once w-1 is terminal (Succeeded), sequential follow-up worker w-3 (with dependsOn=["w-1"]) is allowed
        let mut tasks_after_done = tasks.clone();
        tasks_after_done.get_mut("w-1").unwrap().status = TaskStatus::Succeeded;
        tasks_after_done.get_mut("w-1").unwrap().stage = Some(TaskStage::Closed);
        let ctx_done = SwarmSpawnContext {
            tasks: &tasks_after_done,
            caller_snap: &caller,
            caller_task_id: "lead-1",
            holder: &imp,
            caller_is_shared_main_session: false,
            project_exists: &|p| p == "p1",
            find_project_cwd: &|_| Some("/Volumes/extension/tmp/p1".into()),
            lookup_ticket: &|_| None,
            lookup_bug: &|_| None,
            resolve_task_bug_ids: &|_| Vec::new(),
            format_bugs_context: &|_| String::new(),
            subagent_role_has_provider: &|_| false,
            is_shared_main_session: &|_| false,
            is_task_effectively_terminal: &|t| t.status.is_terminal(),
            list_agent_tasks: &|_| Vec::new(),
            check_caller_requires_engineering_review: &|| Ok(false),
            load_caller_origin_reference: &|| None,
            load_reviewer_parent_delivery_version: &|| Some(1),
            project_swarm_policy: &|_| serial_policy,
        };
        let chained_worker = s4_swarm_task_spawn().run(
            &ctx_done,
            SwarmTaskSpawnRequest(Box::new(SwarmTaskSpawnRequestBody {
                arguments: BTreeMap::from([
                    ("title".into(), json!("串联后续 worker")),
                    ("directive".into(), json!("chained work")),
                    ("role".into(), json!("worker")),
                    ("taskKind".into(), json!("search")),
                    ("dependsOn".into(), json!(["w-1"])),
                ]),
                candidate_task_id: "w-3".into(),
            })),
        );
        assert!(chained_worker.is_ok(), "sequential worker after terminal w-1 failed: {chained_worker:?}");
    }
}
