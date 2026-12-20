use super::*;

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

