// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::{cmp, logic, mux, parse_gate};

pub fn normalize_non_waiting_task_owner(effective: &mut TaskSnapshot) {
    logic::and(
        cmp::ne(effective.status, TaskStatus::Waiting),
        effective
            .current_owner
            .as_deref()
            .map(|o| o.trim().is_empty() || o == "user")
            .unwrap_or(true),
    )
    .then(|| {
        effective.current_owner = effective
            .agent_key
            .clone()
            .or_else(|| effective.creator_id.clone())
            .or_else(|| Some(DEFAULT_CEO_AGENT_KEY.to_string()));
    })
    .unwrap_or(());
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ProjectedWaitInputs<'a> {
    pub waiting_on_timer: bool,
    pub timer_fire_at: Option<&'a str>,
    pub timer_summary: Option<&'a str>,
    pub pending_managed_exec_count: usize,
    pub managed_exec_summary: Option<&'a str>,
    pub has_live_subtasks: bool,
    pub has_live_reviewer: bool,
    pub live_child_summary: Option<&'a str>,
    pub live_reviewer_summary: Option<&'a str>,
    pub has_live_delegated_peer: bool,
    pub delegated_peer_summary: Option<&'a str>,
    pub has_live_outgoing_ticket: bool,
    pub outgoing_ticket_summary: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectedWaitResolution {
    pub semantic_stage: String,
    pub wait_detail: Option<String>,
    pub wait_fire_at: Option<String>,
}

fn non_empty_trimmed(opt: Option<&str>) -> Option<String> {
    opt.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| parse_gate::truncate_chars(s, 96, "…").0)
}

pub fn resolve_projected_task_wait_context(
    effective: &TaskSnapshot,
    inputs: ProjectedWaitInputs<'_>,
) -> ProjectedWaitResolution {
    let pending_managed = logic::and(
        inputs.pending_managed_exec_count > 0,
        cmp::ne(effective.status, TaskStatus::Running),
    );
    let waiting_on_timer = logic::and(
        inputs.waiting_on_timer,
        cmp::ne(effective.status, TaskStatus::Running),
    );
    let has_user_question = effective.pending_ask.is_some();
    let has_human_permission_request = effective.pending_approval.as_ref().is_some_and(|approval| {
        approval.kind == ApprovalKind::Permission
            && approval.requires_human
            && approval.current_approver == "human"
    });
    let awaits_manager_acceptance = effective.requires_manager_acceptance;
    let awaits_review = effective.delivery_outcome == Some(DeliveryOutcome::ExecutedPendingReview)
        || effective.stage == Some(TaskStage::ReadyForReview);

    let waiting_semantic_facts = WaitingSemanticFacts {
        status: Some(effective.status),
        has_live_reviewer: inputs.has_live_reviewer,
        has_live_child: inputs.has_live_subtasks,
        has_live_delegated_peer: inputs.has_live_delegated_peer,
        has_live_outgoing_ticket: inputs.has_live_outgoing_ticket,
        has_user_question,
        has_human_permission_request,
        awaits_manager_acceptance,
        awaits_review,
    };
    let table_stage = resolve_waiting_semantic_stage(waiting_semantic_facts);
    let is_waiting = cmp::eq(effective.status, TaskStatus::Waiting);
    let is_blocked = cmp::eq(effective.status, TaskStatus::Blocked);
    let is_hold_status = logic::or(is_waiting, is_blocked);
    let ask_detail = effective
        .pending_ask
        .as_ref()
        .and_then(|ask| non_empty_trimmed(Some(ask.question.as_str())))
        .map(|q| format!("等待你回复：{q}"));
    let perm_detail = effective
        .pending_approval
        .as_ref()
        .and_then(|appr| non_empty_trimmed(Some(appr.reason.as_str())))
        .map(|r| format!("等待权限授权：{r}"));
    let exec_detail = non_empty_trimmed(inputs.managed_exec_summary)
        .map(|s| format!("等待后台命令：{s}"))
        .or_else(|| Some("等待后台命令完成".to_string()));
    let timer_detail = non_empty_trimmed(inputs.timer_summary)
        .map(|s| format!("定时唤醒：{s}"))
        .or_else(|| Some("等待定时唤醒".to_string()));
    let reviewer_detail = non_empty_trimmed(inputs.live_reviewer_summary)
        .map(|s| format!("等待审查：{s}"))
        .or_else(|| Some("等待独立审查回执".to_string()));
    let child_detail = non_empty_trimmed(inputs.live_child_summary)
        .map(|s| format!("等待子任务：{s}"))
        .or_else(|| Some("等待子任务回传交付".to_string()));
    let peer_detail = non_empty_trimmed(inputs.delegated_peer_summary)
        .map(|s| format!("等待后台编排：{s}"))
        .or_else(|| Some("等待后台编排完成".to_string()));
    let ticket_detail = non_empty_trimmed(inputs.outgoing_ticket_summary)
        .map(|s| format!("等待跨项目工单：{s}"))
        .or_else(|| Some("等待跨项目工单回执".to_string()));

    mux::priority_mux_lazy(
        (
            effective,
            inputs,
            table_stage,
            exec_detail,
            timer_detail,
            reviewer_detail,
            child_detail,
            peer_detail,
            ticket_detail,
            ask_detail,
            perm_detail,
        ),
        [
            (
                pending_managed,
                |(_, inp, _, exec_d, _, _, _, _, _, _, _)| ProjectedWaitResolution {
                    semantic_stage: mux::mux2_owned(
                        inp.pending_managed_exec_count > 1,
                        format!("等待 {} 个后台命令完成", inp.pending_managed_exec_count),
                        "等待后台命令完成".to_string(),
                    ),
                    wait_detail: exec_d,
                    wait_fire_at: None,
                },
            ),
            (
                waiting_on_timer,
                |(_, inp, _, _, timer_d, _, _, _, _, _, _)| ProjectedWaitResolution {
                    semantic_stage: "等待定时唤醒".to_string(),
                    wait_detail: timer_d,
                    wait_fire_at: inp
                        .timer_fire_at
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
                },
            ),
            (
                logic::and(is_waiting, inputs.has_live_reviewer),
                |(_, _, _, _, _, rev_d, _, _, _, _, _)| ProjectedWaitResolution {
                    semantic_stage: "等待审查".to_string(),
                    wait_detail: rev_d,
                    wait_fire_at: None,
                },
            ),
            (
                logic::and(is_waiting, inputs.has_live_subtasks),
                |(_, _, _, _, _, _, child_d, _, _, _, _)| ProjectedWaitResolution {
                    semantic_stage: "等待内部交付".to_string(),
                    wait_detail: child_d,
                    wait_fire_at: None,
                },
            ),
            (
                logic::and(is_waiting, inputs.has_live_delegated_peer),
                |(_, _, _, _, _, _, _, peer_d, _, _, _)| ProjectedWaitResolution {
                    semantic_stage: "等待后台编排".to_string(),
                    wait_detail: peer_d,
                    wait_fire_at: None,
                },
            ),
            (
                logic::and(is_waiting, inputs.has_live_outgoing_ticket),
                |(_, _, _, _, _, _, _, _, tkt_d, _, _)| ProjectedWaitResolution {
                    semantic_stage: "等待跨项目工单".to_string(),
                    wait_detail: tkt_d,
                    wait_fire_at: None,
                },
            ),
            (
                logic::and(is_waiting, has_user_question),
                |(_, _, _, _, _, _, _, _, _, ask_d, _)| ProjectedWaitResolution {
                    semantic_stage: "等待你回复".to_string(),
                    wait_detail: ask_d.or_else(|| Some("等待你回复".to_string())),
                    wait_fire_at: None,
                },
            ),
            (
                logic::and(is_waiting, awaits_manager_acceptance),
                |_| ProjectedWaitResolution {
                    semantic_stage: "等待交付验收".to_string(),
                    wait_detail: Some("等待创建者验收交付结果".to_string()),
                    wait_fire_at: None,
                },
            ),
            (
                logic::and(is_waiting, awaits_review),
                |_| ProjectedWaitResolution {
                    semantic_stage: "等待审查".to_string(),
                    wait_detail: Some("已提交执行结果，等待审查结论".to_string()),
                    wait_fire_at: None,
                },
            ),
            (
                logic::and(is_blocked, has_human_permission_request),
                |(_, _, _, _, _, _, _, _, _, _, perm_d)| ProjectedWaitResolution {
                    semantic_stage: "等待权限授权".to_string(),
                    wait_detail: perm_d.or_else(|| Some("等待权限授权".to_string())),
                    wait_fire_at: None,
                },
            ),
            (
                logic::and(is_hold_status, cmp::is_some(&table_stage)),
                |(_, _, st, _, _, _, _, _, _, _, _)| ProjectedWaitResolution {
                    semantic_stage: st.unwrap_or("等待中").to_string(),
                    wait_detail: None,
                    wait_fire_at: None,
                },
            ),
            (
                is_waiting,
                |_| ProjectedWaitResolution {
                    semantic_stage: "空等异常（无等待目标）".to_string(),
                    wait_detail: Some("无在途子任务、后台编排、工单、定时器或命令，等待自动巡检唤醒".to_string()),
                    wait_fire_at: None,
                },
            ),
        ],
        |(eff, _, _, _, _, _, _, _, _, _, _)| ProjectedWaitResolution {
            semantic_stage: resolve_task_semantic_stage(eff.status, eff.stage).to_string(),
            wait_detail: None,
            wait_fire_at: None,
        },
    )
}

pub fn resolve_projected_task_semantic_stage(
    effective: &TaskSnapshot,
    waiting_on_timer: bool,
    pending_managed_exec_count: usize,
    has_live_subtasks: bool,
    has_live_reviewer: bool,
) -> String {
    resolve_projected_task_wait_context(
        effective,
        ProjectedWaitInputs {
            waiting_on_timer,
            pending_managed_exec_count,
            has_live_subtasks,
            has_live_reviewer,
            ..Default::default()
        },
    )
    .semantic_stage
}

fn advance_rfc3339_slot(slot: &mut Option<String>, event_ts: &str) {
    let parsed_new = parse_utc_rfc3339(event_ts);
    let parsed_old = slot.as_deref().and_then(parse_utc_rfc3339);
    let should_advance = 'advance: {
        let Some(new_dt) = parsed_new else {
            break 'advance parsed_old.is_none() && !event_ts.trim().is_empty();
        };
        let Some(old_dt) = parsed_old else {
            break 'advance true;
        };
        break 'advance new_dt > old_dt;
    };
    should_advance
        .then(|| *slot = Some(event_ts.to_string()))
        .unwrap_or(());
}

pub fn advance_task_real_progress_stats(
    entry: &mut TaskLiveStats,
    is_progress: bool,
    is_execution_activity: bool,
    event_ts: &str,
    step_label: Option<&str>,
    max_step_chars: usize,
) {
    step_label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|lbl| {
            entry.last_step_label = Some(lbl.chars().take(max_step_chars).collect());
        });
    is_progress
        .then(|| advance_rfc3339_slot(&mut entry.last_activity_at, event_ts))
        .unwrap_or(());
    logic::or(is_progress, is_execution_activity)
        .then(|| advance_rfc3339_slot(&mut entry.last_execution_at, event_ts))
        .unwrap_or(());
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
        .unwrap_or_else(|| {
            mux::mux2_owned(
                cmp::eq(default_protocol, ProviderProtocol::Anthropic),
                "rcc-anthropic".to_string(),
                mux::mux2_owned(
                    cmp::eq(default_protocol, ProviderProtocol::OpenAiChat),
                    "rcc-openai-chat".to_string(),
                    "rcc-responses".to_string(),
                ),
            )
        });
    let mut list: Vec<Value> = provider_pool
        .values()
        .filter(|e| e.enabled)
        .map(|e| {
            let oauth_authorized = cmp::eq(e.kind.as_str(), "codex-oauth")
                .then(|| codex_oauth_authorized.get(&e.id).copied().unwrap_or(false));
            json!({
                "id": e.id,
                "kind": e.kind,
                "label": e.label,
                "model": e.model.clone().unwrap_or_else(|| {
                    mux::mux2_owned(
                        cmp::eq(e.kind.as_str(), "http"),
                        default_model.to_string(),
                        String::new(),
                    )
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

pub fn synthesize_scope_status_json(
    (caller_agent_key, admitted): (&str, &AdmittedBoardProjection),
    tasks: &[ScopeProjectedTaskRef<'_>],
    (proj_meta, workspaces_snapshot): (Option<Value>, &[WorkspaceNode]),
    (dag_summary, diagnosis): (Value, Value),
    (global_max_cfg, effective_global_max, global_busy, context_window_tokens): (
        usize,
        usize,
        usize,
        usize,
    ),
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
        cmp::eq(eff_status, TaskStatus::Running).then(|| running_count += 1);
        cmp::eq(eff_status, TaskStatus::Queued).then(|| queued_count += 1);
        cmp::eq(eff_status, TaskStatus::Created).then(|| created_count += 1);
        logic::or(
            cmp::eq(eff_status, TaskStatus::Blocked),
            cmp::eq(eff_status, TaskStatus::Waiting),
        )
        .then(|| blocked_count += 1);
        cmp::eq(eff_status, TaskStatus::Succeeded).then(|| succeeded_count += 1);
        cmp::eq(eff_status, TaskStatus::Stopped).then(|| stopped_count += 1);
        cmp::eq(eff_status, TaskStatus::Failed).then(|| failed_count += 1);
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
                    logic::or(
                        admitted.can_see_foreign_projects,
                        logic::and(
                            !caller_proj_id.is_empty(),
                            cmp::eq(caller_proj_id, p.id.as_str()),
                        ),
                    )
                })
                .map(|p| {
                    let is_caller_project =
                        logic::and(!caller_proj_id.is_empty(), cmp::eq(caller_proj_id, p.id.as_str()));
                    is_caller_project
                        .then(|| {
                            json!({
                                "projectId": p.id,
                                "name": p.name,
                                "cwd": p.cwd,
                                "explicitAgentKey": agent_key_for_project(&p.id, ConsoleAgentRole::Explicit),
                                "implicitAgentKey": agent_key_for_project(&p.id, ConsoleAgentRole::Implicit),
                            })
                        })
                        .unwrap_or_else(|| {
                            json!({
                                "projectId": p.id,
                                "name": p.name,
                                "cwd": p.cwd,
                                "explicitAgentKey": agent_key_for_project(&p.id, ConsoleAgentRole::Explicit),
                            })
                        })
                })
                .collect();
            logic::or(admitted.can_see_foreign_projects, !projs.is_empty()).then(|| {
                json!({
                    "workspaceId": w.id,
                    "name": w.name,
                    "cwd": w.cwd,
                    "projects": projs,
                })
            })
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
    lanes.insert(
        "running".into(),
        json!(lane(ProjectedBoardLaneKind::Running)),
    );
    lanes.insert(
        "waiting".into(),
        json!(lane(ProjectedBoardLaneKind::Waiting)),
    );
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
