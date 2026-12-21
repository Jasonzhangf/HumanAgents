// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::{cmp, logic, mux};

pub(super) fn is_active_ticket_status(status: TicketStatus) -> bool {
    logic::or3(
        cmp::eq(status, TicketStatus::Open),
        cmp::eq(status, TicketStatus::Triaged),
        cmp::eq(status, TicketStatus::InProgress),
    )
}

// @table:decisions object=SwarmRoleLabel module=s4_swarm_spawn
pub const SWARM_ROLE_LABEL_TABLE: &[(Option<SubagentRole>, &'static str)] = &[
    (Some(SubagentRole::Worker), "worker"),
    (Some(SubagentRole::Reviewer), "reviewer"),
    (Some(SubagentRole::Auditor), "auditor"),
    (Some(SubagentRole::TechMaster), "tech_master"),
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
        berserk_mode: false,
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
    let Some(()) = logic::not(shards.is_empty()).then_some(()) else {
        return Ok(None);
    };
    let Some(()) = (shards.len() <= 16).then_some(()) else {
        return Err(format_agent_error(
            AgentErrorCode::InvalidInput,
            &format!(
                "shards 批量派发最多支持 16 个分片（当前 {} 个）。",
                shards.len()
            ),
        ));
    };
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
        (!shard_obj.contains_key("title")).then(|| {
            shard_args.insert(
                "title".into(),
                Value::String(format!("{base_title} #{}", idx + 1)),
            );
        });
        let shard_helper = JsonOpArgs(&shard_args);
        let shard_role_raw = shard_helper
            .alias_trimmed(&["role", "subagentRole", "subagent_role"])
            .or(base_role);
        let parsed_role =
            shard_role_raw.and_then(|raw| parse_swarm_spawn_role_strict(Some(raw)).ok().flatten());
        let is_worker_shard = 'role: {
            let Some(RequestedSwarmRole::Subagent(role)) = parsed_role else {
                break 'role logic::and(
                    parsed_role.is_none(),
                    shard_helper.trimmed("toAgentKey").is_none(),
                );
            };
            break 'role crate::shared_chips::shared_actor_role_identity("", Some(role), false)
                .is_worker;
        };
        let shard_has_deps = !shard_helper.str_vec("dependsOn").is_empty();
        logic::and(is_worker_shard, !shard_has_deps).then(|| unblocked_worker_shards += 1);
        let mut shard_call = call.clone();
        shard_call.call_id = format!("{}:shard:{idx}", call.call_id);
        shard_call.arguments = shard_args;
        expanded.push(shard_call);
    }
    let admission = evaluate_swarm_fanout_admission(
        unblocked_worker_shards > 0,
        false,
        unblocked_worker_shards > policy.max_parallel_fanout,
    );
    let Some(()) = cmp::ne(
        admission,
        SwarmFanoutAdmissionDecision::RejectExceedsProjectSwarmCap,
    )
    .then_some(()) else {
        return Err(format_agent_error(
            AgentErrorCode::InvalidInput,
            &format!(
                "项目 Swarm 并发受限：当前项目总并发上限为 {}（Swarm 并行{}，同时最多扇出 {} 路 Worker），本次 shards 请求 {} 路并行 Worker 超出上限。请将并行分片缩减至 {} 路以内，或在当前轮次完成后分批串行派发。",
                policy.max_concurrency,
                mux::mux2(
                    policy.allow_multi_worker_fanout,
                    "已开启",
                    "已关闭/仅显式+隐式",
                ),
                policy.max_parallel_fanout,
                unblocked_worker_shards,
                policy.max_parallel_fanout,
            ),
        ));
    };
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
        let eligible = logic::and3(
            !task.archived,
            cmp::eq(task.parent_task_id.as_deref(), Some(parent_task_id)),
            crate::shared_chips::shared_actor_role_identity("", task.subagent_role, false)
                .is_worker,
        ) && logic::and(
            logic::or(depends_on.is_empty(), depends_on.contains(&task.task_id)),
            logic::or(
                cmp::eq(task.status, TaskStatus::Succeeded),
                cmp::eq(task.status, TaskStatus::ReadyForReview),
            ),
        );
        let Some(()) = eligible.then_some(()) else {
            continue;
        };
        task.checkpoints
            .last()
            .or(task.checkpoint.as_ref())
            .map(|checkpoint| {
                references.push(format!(
                    "Worker deliveryVersion={}: swarm.read(taskId=\"{}\", checkpointId=\"{}\", includeTranscript=false)",
                    task.delivery_version, task.task_id, checkpoint.checkpoint_id
                ));
            });
    }
    references.sort();
    references.insert(
        0,
        format!(
            "Reviewed task `{parent_task_id}` is at deliveryVersion={reviewed_delivery_version}."
        ),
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
    let scope_note = mux::mux2_owned(
        created_snap.write_scope.is_empty(),
        String::new(),
        format!(" | scope=[{}]", created_snap.write_scope.join(", ")),
    );
    let dep_note = mux::mux2_owned(
        created_snap.depends_on.is_empty(),
        String::new(),
        format!(" | dependsOn=[{}]", created_snap.depends_on.join(", ")),
    );
    format!(
        "[brief] 派发 {swarm_role_label} target={} ({}{scope_note}{dep_note})\n{}",
        created_snap.task_id, created_snap.title, brief_excerpt
    )
}
