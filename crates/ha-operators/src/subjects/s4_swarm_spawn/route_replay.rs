use super::*;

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

/// Step 1 (`s4_swarm_task_spawn`): resolves swarm role/target topology, cross-project registration,
/// and `deliveryEventId` idempotent replay short-circuit.
pub(super) fn resolve_swarm_route_and_replay(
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
