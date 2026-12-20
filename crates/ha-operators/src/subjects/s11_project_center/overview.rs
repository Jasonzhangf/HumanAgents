use super::*;


// ---------------------------------------------------------------------------
// 3. Circuit 1 (`S11ProjectOverview`):
//    IndexProjectTaskTopology -> AdjudicateOverviewAndDeliverables
// ---------------------------------------------------------------------------

/// Compact hot input port (`1` byte `<= 64` bytes) for `S11ProjectOverview`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProjectOverviewRequest {
    pub include_overview: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexedOverviewScope {
    pub include_overview: bool,
    pub total_tasks: usize,
}

#[derive(Debug, Clone)]
pub struct AdmittedProjectOverview {
    pub overview: Option<Value>,
    pub leaders: Vec<Value>,
}

fn build_urgent_action_guidance_json(
    item_kind: UrgentItemKind,
    source_project_id: &str,
    source_project_name: &str,
    route_agent_key: &str,
    source_task_id: Option<&str>,
) -> Result<(String, Value), String> {
    let row = evaluate_urgent_action_guidance(item_kind)?;
    let handler_kind = row.handler_kind.as_str().to_string();
    let handler_label = match row.handler_kind {
        UrgentHandlerKind::Human => "由你处理".to_string(),
        UrgentHandlerKind::Agent => {
            if is_global_project(source_project_id) {
                "由 CEO / 隐式编排内部自动裁决".to_string()
            } else {
                format!("由 {source_project_name} · 交互 Agent / 隐式 Agent 内部自动裁决")
            }
        }
    };
    let route_target_label = match item_kind {
        UrgentItemKind::Approval => "审批收件箱".to_string(),
        UrgentItemKind::DesignPausedForHuman => format!("{source_project_name} · Design 会审"),
        UrgentItemKind::AskUser
        | UrgentItemKind::DeadUpstream
        | UrgentItemKind::PendingReview
        | UrgentItemKind::Failed => {
            if is_global_project(source_project_id) {
                "全局总控 · CEO".to_string()
            } else {
                format!("{source_project_name} · 交互 Agent")
            }
        }
    };
    let guidance = json!({
        "handlerKind": handler_kind,
        "handlerLabel": handler_label,
        "statusLabel": row.status_label,
        "expectedInput": row.expected_input,
        "routeTargetAgentKey": route_agent_key,
        "routeTargetLabel": route_target_label,
        "routeTargetTaskId": source_task_id,
        "readOnly": row.read_only,
    });
    Ok((handler_kind, guidance))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallbackWaitingReasonKind {
    None,
    WaitingForReviewerChild,
    WaitingForSubtaskChild,
    PendingApprovalReason,
    ErrorMessage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskFallbackWaitingReasonRule {
    pub is_waiting: Option<bool>,
    pub is_blocked: Option<bool>,
    pub has_live_reviewer_child: Option<bool>,
    pub has_live_non_reviewer_child: Option<bool>,
    pub has_pending_approval: Option<bool>,
    pub has_error: Option<bool>,
    pub kind: FallbackWaitingReasonKind,
}

// @table:decisions object=TaskFallbackWaitingReason module=s11_project_center
pub const TASK_FALLBACK_WAITING_REASON_TABLE: &[TaskFallbackWaitingReasonRule] = &[
    TaskFallbackWaitingReasonRule {
        is_waiting: Some(true),
        is_blocked: None,
        has_live_reviewer_child: Some(true),
        has_live_non_reviewer_child: None,
        has_pending_approval: None,
        has_error: None,
        kind: FallbackWaitingReasonKind::WaitingForReviewerChild,
    },
    TaskFallbackWaitingReasonRule {
        is_waiting: Some(true),
        is_blocked: None,
        has_live_reviewer_child: Some(false),
        has_live_non_reviewer_child: Some(true),
        has_pending_approval: None,
        has_error: None,
        kind: FallbackWaitingReasonKind::WaitingForSubtaskChild,
    },
    TaskFallbackWaitingReasonRule {
        is_waiting: Some(true),
        is_blocked: None,
        has_live_reviewer_child: Some(false),
        has_live_non_reviewer_child: Some(false),
        has_pending_approval: Some(true),
        has_error: None,
        kind: FallbackWaitingReasonKind::PendingApprovalReason,
    },
    TaskFallbackWaitingReasonRule {
        is_waiting: Some(false),
        is_blocked: Some(true),
        has_live_reviewer_child: None,
        has_live_non_reviewer_child: None,
        has_pending_approval: Some(true),
        has_error: None,
        kind: FallbackWaitingReasonKind::PendingApprovalReason,
    },
    TaskFallbackWaitingReasonRule {
        is_waiting: Some(false),
        is_blocked: Some(true),
        has_live_reviewer_child: None,
        has_live_non_reviewer_child: None,
        has_pending_approval: Some(false),
        has_error: Some(true),
        kind: FallbackWaitingReasonKind::ErrorMessage,
    },
];

pub(super) fn resolve_fallback_waiting_reason(
    s: &TaskSnapshot,
    has_live_reviewer_child: bool,
    has_live_non_reviewer_child: bool,
) -> Option<String> {
    let is_waiting = s.status == TaskStatus::Waiting;
    let is_blocked = s.status == TaskStatus::Blocked;
    if !is_waiting && !is_blocked {
        return None;
    }
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let kind = appsdk_table_engine::find_rule(TASK_FALLBACK_WAITING_REASON_TABLE, |r| {
        m(r.is_waiting, is_waiting)
            && m(r.is_blocked, is_blocked)
            && m(r.has_live_reviewer_child, has_live_reviewer_child)
            && m(r.has_live_non_reviewer_child, has_live_non_reviewer_child)
            && m(r.has_pending_approval, s.pending_approval.is_some())
            && m(r.has_error, s.error.is_some())
    })
    .expect("TASK_FALLBACK_WAITING_REASON_TABLE rules must be disjoint")
    .map(|r| r.kind)
    .unwrap_or(FallbackWaitingReasonKind::None);

    match kind {
        FallbackWaitingReasonKind::None => None,
        FallbackWaitingReasonKind::WaitingForReviewerChild => {
            Some("等待独立审查结果".to_string())
        }
        FallbackWaitingReasonKind::WaitingForSubtaskChild => {
            Some("等待子任务交付结果".to_string())
        }
        FallbackWaitingReasonKind::PendingApprovalReason => {
            s.pending_approval.as_ref().map(|a| a.reason.clone())
        }
        FallbackWaitingReasonKind::ErrorMessage => s.error.as_ref().map(|e| e.message.clone()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverviewGoalSourceKind {
    RequirementsFile,
    ActiveRootTask,
    ProjectWorkspace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverviewGoalSourceRule {
    pub has_requirements_probe: Option<bool>,
    pub has_active_root_task: Option<bool>,
    pub source_kind: OverviewGoalSourceKind,
    pub source_code: &'static str,
}

// @table:decisions object=OverviewGoalSourceDecision module=s11_project_center
pub const OVERVIEW_GOAL_SOURCE_DECISION_TABLE: &[OverviewGoalSourceRule] = &[
    OverviewGoalSourceRule {
        has_requirements_probe: Some(true),
        has_active_root_task: None,
        source_kind: OverviewGoalSourceKind::RequirementsFile,
        source_code: "requirements_file",
    },
    OverviewGoalSourceRule {
        has_requirements_probe: Some(false),
        has_active_root_task: Some(true),
        source_kind: OverviewGoalSourceKind::ActiveRootTask,
        source_code: "active_root_task",
    },
    OverviewGoalSourceRule {
        has_requirements_probe: Some(false),
        has_active_root_task: Some(false),
        source_kind: OverviewGoalSourceKind::ProjectWorkspace,
        source_code: "project_workspace",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UrgentInternalProgressRule {
    pub is_pending_review: Option<bool>,
    pub is_failed_or_dead_upstream: Option<bool>,
    pub has_live_owner_task: Option<bool>,
    pub has_open_parent: Option<bool>,
    pub parent_is_running: Option<bool>,
    pub parent_is_waiting: Option<bool>,
    pub state_code: &'static str,
    pub label: &'static str,
    pub use_parent_actor: bool,
    pub include_handler_task_id: bool,
}

// @table:decisions object=UrgentInternalProgressState module=s11_project_center
pub const URGENT_INTERNAL_PROGRESS_STATE_TABLE: &[UrgentInternalProgressRule] = &[
    UrgentInternalProgressRule {
        is_pending_review: Some(true),
        is_failed_or_dead_upstream: Some(false),
        has_live_owner_task: Some(true),
        has_open_parent: None,
        parent_is_running: None,
        parent_is_waiting: None,
        state_code: "in_progress",
        label: "验收处理中（运行中）",
        use_parent_actor: false,
        include_handler_task_id: true,
    },
    UrgentInternalProgressRule {
        is_pending_review: Some(true),
        is_failed_or_dead_upstream: Some(false),
        has_live_owner_task: Some(false),
        has_open_parent: None,
        parent_is_running: None,
        parent_is_waiting: None,
        state_code: "awaiting_handler",
        label: "等待接收方验收",
        use_parent_actor: false,
        include_handler_task_id: false,
    },
    UrgentInternalProgressRule {
        is_pending_review: Some(false),
        is_failed_or_dead_upstream: Some(true),
        has_live_owner_task: None,
        has_open_parent: Some(true),
        parent_is_running: Some(true),
        parent_is_waiting: None,
        state_code: "in_progress",
        label: "父任务正在检查处置",
        use_parent_actor: true,
        include_handler_task_id: true,
    },
    UrgentInternalProgressRule {
        is_pending_review: Some(false),
        is_failed_or_dead_upstream: Some(true),
        has_live_owner_task: None,
        has_open_parent: Some(true),
        parent_is_running: Some(false),
        parent_is_waiting: Some(true),
        state_code: "waiting_parent",
        label: "等待父任务核查",
        use_parent_actor: true,
        include_handler_task_id: true,
    },
    UrgentInternalProgressRule {
        is_pending_review: Some(false),
        is_failed_or_dead_upstream: Some(true),
        has_live_owner_task: None,
        has_open_parent: Some(true),
        parent_is_running: Some(false),
        parent_is_waiting: Some(false),
        state_code: "orphan_pending",
        label: "无活跃父任务 · 等待交互 Agent 核查",
        use_parent_actor: false,
        include_handler_task_id: false,
    },
    UrgentInternalProgressRule {
        is_pending_review: Some(false),
        is_failed_or_dead_upstream: Some(true),
        has_live_owner_task: None,
        has_open_parent: Some(false),
        parent_is_running: None,
        parent_is_waiting: None,
        state_code: "orphan_pending",
        label: "无活跃父任务 · 等待交互 Agent 核查",
        use_parent_actor: false,
        include_handler_task_id: false,
    },
];

fn index_project_task_topology(
    ctx: &ProjectCenterReadContext,
    req: ProjectOverviewRequest,
) -> Result<IndexedOverviewScope, String> {
    ctx.indexed_topology();
    Ok(IndexedOverviewScope {
        include_overview: req.include_overview,
        total_tasks: ctx.tasks.len(),
    })
}

fn collect_overview_needs_attention(
    ctx: &ProjectCenterReadContext,
) -> Result<(Vec<Value>, HashSet<String>), String> {
        let mut needs_attention: Vec<Value> = Vec::new();
        let mut needs_attention_task_ids: HashSet<String> = HashSet::new();
        for pt in &ctx.tasks {
            let s = &pt.snapshot;
            let is_eligible_wait_state =
                shared_task_lifecycle_flags(s.status).is_waiting_or_paused
                    && s.stage != Some(TaskStage::Closed);
            let is_mem = s
                .agent_key
                .as_deref()
                .map(|k| ConsoleAgentRole::from_agent_key(k) == ConsoleAgentRole::Memory)
                .unwrap_or(false)
                || s.dispatch_purpose
                    .as_ref()
                    .is_some_and(|dp| lookup_dispatch_purpose_policy(dp.kind).is_memory_background);
            let is_internal_non_human_role = is_mem
                || matches!(
                    s.subagent_role,
                    Some(SubagentRole::Reviewer | SubagentRole::Auditor)
                );
            let has_explicit_human_approval = s
                .pending_approval
                .as_ref()
                .is_some_and(|ap| ap.requires_human);
            let is_feedback_ask_user = s.pending_ask.is_some()
                || s.pending_approval
                    .as_ref()
                    .is_some_and(|ap| ap.kind == ApprovalKind::Feedback);

            let kind = evaluate_task_needs_attention(TaskNeedsAttentionFacts {
                is_eligible_wait_state,
                is_internal_non_human_role,
                has_explicit_human_approval,
                is_feedback_ask_user,
            })?;

            match kind {
                TaskNeedsAttentionKind::None => {}
                TaskNeedsAttentionKind::AskUser => {
                    needs_attention_task_ids.insert(s.task_id.clone());
                    let initiator = s
                        .pending_approval
                        .as_ref()
                        .map(|a| a.origin_initiator.clone())
                        .or_else(|| s.agent_key.clone())
                        .unwrap_or_else(|| ctx.default_explicit.clone());
                    let question = s
                        .pending_ask
                        .as_ref()
                        .map(|a| a.question.clone())
                        .or_else(|| s.pending_approval.as_ref().map(|a| a.reason.clone()))
                        .unwrap_or_default();
                    let attr = resolve_task_source_attribution(ctx, s, Some(&initiator));
                    let display_title = clean_display_title(&s.title);
                    let (root_tid, root_title, parent_tid, parent_title) =
                        resolve_task_hierarchy_titles(ctx, s);
                    let (handler_kind, action_guidance) = build_urgent_action_guidance_json(
                        UrgentItemKind::AskUser,
                        &attr.source_project_id,
                        &attr.source_project_name,
                        &initiator,
                        Some(&s.task_id),
                    )?;
                    needs_attention.push(json!({
                        "kind": "ask_user",
                        "id": s.task_id,
                        "title": s.title,
                        "displayTitle": display_title,
                        "question": question,
                        "sourceTaskId": s.task_id,
                        "rootTaskId": root_tid,
                        "rootTaskTitle": root_title,
                        "parentTaskId": parent_tid,
                        "parentTaskTitle": parent_title,
                        "initiator": initiator,
                        "sourceMachine": attr.source_machine,
                        "sourceProjectId": attr.source_project_id,
                        "sourceProjectName": attr.source_project_name,
                        "sourceRole": attr.source_role,
                        "sourceActorLabel": attr.source_actor_label,
                        "handlerKind": handler_kind,
                        "actionGuidance": action_guidance,
                        "priorityTier": OverviewPriorityTier::Urgent.as_str(),
                        "updatedAt": s.updated_at,
                        "targetRoute": {
                            "view": "session",
                            "panel": Value::Null,
                            "projectId": attr.source_project_id,
                            "agentKey": initiator,
                            "taskId": s.task_id,
                            "designId": Value::Null,
                        }
                    }));
                }
                TaskNeedsAttentionKind::Approval => {
                    if let Some(ap) = s.pending_approval.as_ref() {
                        needs_attention_task_ids.insert(s.task_id.clone());
                        let attr =
                            resolve_task_source_attribution(ctx, s, Some(&ap.origin_initiator));
                        let display_title = clean_display_title(&s.title);
                        let (root_tid, root_title, parent_tid, parent_title) =
                            resolve_task_hierarchy_titles(ctx, s);
                        let (handler_kind, action_guidance) = build_urgent_action_guidance_json(
                            UrgentItemKind::Approval,
                            &attr.source_project_id,
                            &attr.source_project_name,
                            &ap.origin_initiator,
                            Some(&s.task_id),
                        )?;
                        needs_attention.push(json!({
                            "kind": "approval",
                            "id": ap.approval_id,
                            "title": s.title,
                            "displayTitle": display_title,
                            "question": ap.reason,
                            "sourceTaskId": s.task_id,
                            "rootTaskId": root_tid,
                            "rootTaskTitle": root_title,
                            "parentTaskId": parent_tid,
                            "parentTaskTitle": parent_title,
                            "initiator": ap.origin_initiator,
                            "sourceMachine": attr.source_machine,
                            "sourceProjectId": attr.source_project_id,
                            "sourceProjectName": attr.source_project_name,
                            "sourceRole": attr.source_role,
                            "sourceActorLabel": attr.source_actor_label,
                            "handlerKind": handler_kind,
                            "actionGuidance": action_guidance,
                            "priorityTier": OverviewPriorityTier::Urgent.as_str(),
                            "updatedAt": s.updated_at,
                            "targetRoute": {
                                "view": "approvals",
                                "panel": Value::Null,
                                "projectId": attr.source_project_id,
                                "agentKey": ap.origin_initiator,
                                "taskId": s.task_id,
                                "designId": Value::Null,
                            }
                        }));
                    }
                }
            }
        }

        for d in &ctx.design_sessions {
            if d.status == DesignSessionStatus::PausedForHuman {
                if let Some(ref tid) = d.active_task_id {
                    needs_attention_task_ids.insert(tid.clone());
                }
                let pid = if d.project_id.trim().is_empty() {
                    &ctx.project_id
                } else {
                    &d.project_id
                };
                let initiator = if is_global_project(pid) {
                    ctx.default_explicit.clone()
                } else {
                    ha_types::default_explicit_agent_for_project(pid)
                };
                let source_project_name = resolve_project_display_name(ctx, pid);
                let role_code = if is_global_project(pid) {
                    "ceo"
                } else {
                    "explicit"
                };
                let source_actor_label =
                    format_source_actor_label(pid, &source_project_name, role_code);
                let source_machine = if ctx.local_node_id.trim().is_empty() {
                    "本机".to_string()
                } else {
                    ctx.local_node_id.clone()
                };
                let (handler_kind, action_guidance) = build_urgent_action_guidance_json(
                    UrgentItemKind::DesignPausedForHuman,
                    pid,
                    &source_project_name,
                    &initiator,
                    d.active_task_id.as_deref(),
                )?;
                needs_attention.push(json!({
                    "kind": "design_paused_for_human",
                    "id": d.design_id,
                    "title": d.title,
                    "displayTitle": clean_display_title(&d.title),
                    "question": d
                        .status_message
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("Design 方案等待你介入或确认"),
                    "sourceTaskId": d.active_task_id,
                    "initiator": initiator,
                    "sourceMachine": source_machine,
                    "sourceProjectId": pid,
                    "sourceProjectName": source_project_name,
                    "sourceRole": role_code,
                    "sourceActorLabel": source_actor_label,
                    "handlerKind": handler_kind,
                    "actionGuidance": action_guidance,
                    "priorityTier": OverviewPriorityTier::Urgent.as_str(),
                    "updatedAt": d.updated_at,
                    "targetRoute": {
                        "view": "design",
                        "panel": "design",
                        "projectId": pid,
                        "agentKey": initiator,
                        "taskId": d.active_task_id,
                        "designId": d.design_id,
                    }
                }));
            }
        }

        Ok((needs_attention, needs_attention_task_ids))
}

fn build_project_overview_json(
    ctx: &ProjectCenterReadContext,
    topo: &IndexedProjectTopology,
) -> Result<Value, String> {
        let (needs_attention, needs_attention_task_ids) = collect_overview_needs_attention(ctx)?;
        let mut kpi_in_progress = 0usize;
        let mut kpi_pending_review = 0usize;
        let mut kpi_waiting = 0usize;
        let mut kpi_done = 0usize;
        for pt in &ctx.tasks {
            match topo.computed[&pt.snapshot.task_id].board_col {
                ProjectCenterBoardColumn::InProgress => kpi_in_progress += 1,
                ProjectCenterBoardColumn::PendingReview => kpi_pending_review += 1,
                ProjectCenterBoardColumn::Pending => kpi_waiting += 1,
                ProjectCenterBoardColumn::Done => kpi_done += 1,
            }
        }
        let kpi_needs_attention = needs_attention.len();

        let goal_stage = evaluate_project_goal_stage(ProjectGoalStageFacts {
            has_needs_attention: kpi_needs_attention > 0,
            has_in_progress: kpi_in_progress > 0,
            has_pending_review: kpi_pending_review > 0,
            has_waiting: kpi_waiting > 0,
            has_done: kpi_done > 0,
        })?;

        let goal_rule = appsdk_table_engine::find_rule(OVERVIEW_GOAL_SOURCE_DECISION_TABLE, |r| {
            r.has_requirements_probe
                .is_none_or(|v| v == ctx.requirements_goal_probe.is_some())
                && r.has_active_root_task
                    .is_none_or(|v| v == !topo.active_root_indices.is_empty())
        })
        .expect("OVERVIEW_GOAL_SOURCE_DECISION_TABLE rules must be disjoint")
        .expect("OVERVIEW_GOAL_SOURCE_DECISION_TABLE must be exhaustive");
        let (goal_title, goal_source, requirements_path) = match goal_rule.source_kind {
            OverviewGoalSourceKind::RequirementsFile => {
                let (req_title, req_path) = ctx
                    .requirements_goal_probe
                    .as_ref()
                    .expect("checked requirements_goal_probe");
                (req_title.clone(), goal_rule.source_code, Some(req_path.clone()))
            }
            OverviewGoalSourceKind::ActiveRootTask => {
                let first_act_idx = topo.active_root_indices[0];
                (
                    ctx.tasks[first_act_idx].snapshot.title.clone(),
                    goal_rule.source_code,
                    None,
                )
            }
            OverviewGoalSourceKind::ProjectWorkspace => {
                (ctx.project_name.clone(), goal_rule.source_code, None)
            }
        };

        let mut executing_now: Vec<Value> = ctx
            .tasks
            .iter()
            .filter(|pt| {
                topo.computed[&pt.snapshot.task_id].board_col
                    == ProjectCenterBoardColumn::InProgress
            })
            .map(|pt| {
                let s = &pt.snapshot;
                let owner = s
                    .current_owner
                    .as_deref()
                    .or(s.agent_key.as_deref())
                    .unwrap_or(&ctx.default_implicit);
                let attr = resolve_task_source_attribution(ctx, s, Some(owner));
                json!({
                    "taskId": s.task_id,
                    "title": s.title,
                    "displayTitle": clean_display_title(&s.title),
                    "owner": owner,
                    "ownerRole": shared_task_card_summary(s).role_label,
                    "sourceMachine": attr.source_machine,
                    "sourceProjectId": attr.source_project_id,
                    "sourceProjectName": attr.source_project_name,
                    "sourceRole": attr.source_role,
                    "sourceActorLabel": attr.source_actor_label,
                    "priorityTier": OverviewPriorityTier::Running.as_str(),
                    "currentStep": pt.current_progress(),
                    "subagentRole": s.subagent_role,
                    "runtimeStatus": pt.runtime_status,
                    "isRuntimeBusy": pt.runtime_status == AgentRuntimeStatus::Busy,
                    "waitingOnTimer": pt.waiting_on_timer,
                    "waitingOnManagedExec": pt.waiting_on_managed_exec,
                    "runningManagedExecCount": pt.running_managed_exec_count,
                    "lastActivityAt": pt.effective_last_activity_at(),
                    "liveStats": pt.live_stats,
                    "updatedAt": s.updated_at,
                })
            })
            .collect();
        executing_now.sort_by(|a, b| {
            b["updatedAt"]
                .as_str()
                .unwrap_or("")
                .cmp(a["updatedAt"].as_str().unwrap_or(""))
        });

        let build_goal_card = |root_idx: usize, is_active: bool| -> Value {
            let root = &ctx.tasks[root_idx];
            let subtree_ids = collect_subtree_ids_from_map(
                &root.snapshot.task_id,
                &topo.index_by_id,
                &topo.children_by_parent,
            );
            let total_nodes = subtree_ids.len();
            let mut done_nodes = 0usize;
            let mut in_prog = 0usize;
            let mut pend_rev = 0usize;
            let mut wait_cnt = 0usize;
            let mut live_summary: Option<String> = None;
            let mut has_busy_node = false;
            let mut latest_activity_at = root.effective_last_activity_at().to_string();
            for nid in &subtree_ids {
                if let (Some(&nidx), Some(cf)) =
                    (topo.index_by_id.get(nid), topo.computed.get(nid))
                {
                    let node = &ctx.tasks[nidx];
                    if node.runtime_status == AgentRuntimeStatus::Busy {
                        has_busy_node = true;
                    }
                    let node_act = node.effective_last_activity_at();
                    if node_act > latest_activity_at.as_str() {
                        latest_activity_at = node_act.to_string();
                    }
                    match cf.board_col {
                        ProjectCenterBoardColumn::InProgress => {
                            in_prog += 1;
                            if live_summary.is_none() {
                                live_summary = Some(node.current_progress());
                            }
                        }
                        ProjectCenterBoardColumn::PendingReview => pend_rev += 1,
                        ProjectCenterBoardColumn::Pending => wait_cnt += 1,
                        ProjectCenterBoardColumn::Done => {
                            if node.snapshot.status == TaskStatus::Succeeded {
                                done_nodes += 1;
                            }
                        }
                    }
                }
            }
            let current_summary = live_summary.unwrap_or_else(|| root.current_progress());
            let leader = topo
                .leader_by_root
                .get(&root.snapshot.task_id)
                .map(|(l, _)| l.clone())
                .unwrap_or_else(|| ctx.default_explicit.clone());
            let attr = resolve_task_source_attribution(ctx, &root.snapshot, Some(&leader));
            let tier = if is_active {
                if pend_rev > 0 {
                    OverviewPriorityTier::Urgent
                } else {
                    OverviewPriorityTier::Running
                }
            } else {
                OverviewPriorityTier::Completed
            };
            json!({
                "rootTaskId": root.snapshot.task_id,
                "title": root.snapshot.title,
                "displayTitle": clean_display_title(&root.snapshot.title),
                "leader": leader,
                "sourceMachine": attr.source_machine,
                "sourceProjectId": attr.source_project_id,
                "sourceProjectName": attr.source_project_name,
                "sourceRole": attr.source_role,
                "sourceActorLabel": attr.source_actor_label,
                "priorityTier": tier.as_str(),
                "isActive": is_active,
                "status": root.snapshot.status,
                "doneNodes": done_nodes,
                "totalNodes": total_nodes,
                "currentSummary": current_summary,
                "inProgressCount": in_prog,
                "pendingReviewCount": pend_rev,
                "waitingCount": wait_cnt,
                "hasBusyNode": has_busy_node,
                "lastActivityAt": latest_activity_at,
                "completedAt": (!is_active).then(|| root.snapshot.closed_at.as_deref().unwrap_or(&root.snapshot.updated_at)),
                "availableOperations": root.available_operations,
            })
        };

        let work_goals: Vec<Value> = topo
            .active_root_indices
            .iter()
            .take(12)
            .map(|&ridx| build_goal_card(ridx, true))
            .collect();
        let historical_total = topo.historical_root_indices.len();
        let historical_goals: Vec<Value> = topo
            .historical_root_indices
            .iter()
            .skip(ctx.history_offset)
            .take(ctx.history_limit)
            .map(|&ridx| build_goal_card(ridx, false))
            .collect();
        let historical_has_more =
            ctx.history_offset.saturating_add(historical_goals.len()) < historical_total;

        let mut deliverable_candidates: Vec<&ProjectCenterTaskEntry> = ctx
            .tasks
            .iter()
            .filter(|pt| {
                pt.snapshot.status == TaskStatus::Succeeded
                    || pt.snapshot.delivery_outcome == Some(DeliveryOutcome::VerifiedDelivered)
            })
            .collect();
        deliverable_candidates.sort_by(|a, b| {
            let a_ver =
                a.snapshot.delivery_outcome == Some(DeliveryOutcome::VerifiedDelivered);
            let b_ver =
                b.snapshot.delivery_outcome == Some(DeliveryOutcome::VerifiedDelivered);
            let a_ts = a
                .snapshot
                .closed_at
                .as_deref()
                .unwrap_or(&a.snapshot.updated_at);
            let b_ts = b
                .snapshot
                .closed_at
                .as_deref()
                .unwrap_or(&b.snapshot.updated_at);
            b_ver
                .cmp(&a_ver)
                .then_with(|| b_ts.cmp(a_ts))
                .then_with(|| a.snapshot.task_id.cmp(&b.snapshot.task_id))
        });
        let deliverables_total = deliverable_candidates.len();
        let recent_deliverables: Vec<Value> = deliverable_candidates
            .into_iter()
            .take(ctx.deliverables_limit)
            .map(|pt| {
                let s = &pt.snapshot;
                let cf = &topo.computed[&s.task_id];
                let (deliverable_content, full_content_available) = ctx
                    .deliverables_by_task_id
                    .get(&s.task_id)
                    .cloned()
                    .unwrap_or((None, false));
                let summary = s
                    .checkpoint
                    .as_ref()
                    .map(|c| c.summary.trim().to_string())
                    .filter(|v| !v.is_empty())
                    .or_else(|| {
                        deliverable_content
                            .as_deref()
                            .map(|v| v.chars().take(240).collect())
                    })
                    .unwrap_or_else(|| s.title.clone());
                let attr = resolve_task_source_attribution(ctx, s, None);
                let deliv_owner = s
                    .current_owner
                    .as_deref()
                    .or(s.agent_key.as_deref())
                    .unwrap_or(&ctx.default_implicit);
                json!({
                    "taskId": s.task_id,
                    "title": s.title,
                    "displayTitle": clean_display_title(&s.title),
                    "owner": deliv_owner,
                    "deliveryOutcome": s.delivery_outcome,
                    "reportPath": cf.report_path,
                    "summary": summary,
                    "deliverableContent": deliverable_content,
                    "completedAt": s.closed_at.as_deref().unwrap_or(&s.updated_at),
                    "fullContentAvailable": full_content_available,
                    "sourceMachine": attr.source_machine,
                    "sourceProjectId": attr.source_project_id,
                    "sourceProjectName": attr.source_project_name,
                    "sourceRole": attr.source_role,
                    "sourceActorLabel": attr.source_actor_label,
                    "priorityTier": OverviewPriorityTier::Completed.as_str(),
                    "liveStats": pt.live_stats,
                })
            })
            .collect();

        // Build unified 3-tier overview (Urgent / RunningByProject / Completed) via table engine.
        let mut urgent_candidates: Vec<(u8, String, String, Value)> = Vec::new();
        for item in &needs_attention {
            let mut val = item.clone();
            if let Some(obj) = val.as_object_mut() {
                obj.insert(
                    "urgentKind".to_string(),
                    item.get("kind").cloned().unwrap_or(Value::Null),
                );
            }
            let ts = item["updatedAt"].as_str().unwrap_or("").to_string();
            let id = item["id"].as_str().unwrap_or("").to_string();
            urgent_candidates.push((0, ts, id, val));
        }

        #[derive(Default)]
        struct ProjectRunAccum {
            project_name: String,
            in_progress: usize,
            pending_review: usize,
            waiting: usize,
            has_busy_node: bool,
            latest_updated_at: String,
            latest_activity_at: String,
            tasks: Vec<(u8, String, String, Value)>,
        }
        let mut project_groups: BTreeMap<String, ProjectRunAccum> = BTreeMap::new();

        for pt in &ctx.tasks {
            let s = &pt.snapshot;
            let cf = &topo.computed[&s.task_id];
            let needs_att = needs_attention_task_ids.contains(&s.task_id);
            let has_live_children = topo
                .children_by_parent
                .get(&s.task_id)
                .is_some_and(|cids| {
                    cids.iter().any(|cid| {
                        topo.index_by_id.get(cid).is_some_and(|&cidx| {
                            let cs = &ctx.tasks[cidx].snapshot;
                            let flags = shared_task_lifecycle_flags(cs.status);
                            !cs.archived
                                && cs.stage != Some(TaskStage::Closed)
                                && flags.is_live
                                && cs.status != TaskStatus::ReadyForReview
                        })
                    })
                });
            let has_dead_ancestor = has_terminated_ancestor(s, &ctx.snaps_by_id);
            let is_pending_review = cf.board_col == ProjectCenterBoardColumn::PendingReview
                && !has_live_children
                && !has_dead_ancestor;
            let raw_failed_unclosed = shared_task_lifecycle_flags(s.status).is_failed_or_cancelled
                && s.stage != Some(TaskStage::Closed);
            let superseded_by_newer_sibling = raw_failed_unclosed
                && s.parent_task_id.as_deref().is_some_and(|pid| {
                    topo.children_by_parent.get(pid).is_some_and(|cids| {
                        cids.iter().any(|cid| {
                            cid != &s.task_id
                                && topo.index_by_id.get(cid).is_some_and(|&cidx| {
                                    let cs = &ctx.tasks[cidx].snapshot;
                                    !cs.archived
                                        && cs.subagent_role == s.subagent_role
                                        && cs.created_at > s.created_at
                                        && matches!(
                                            cs.status,
                                            TaskStatus::Running
                                                | TaskStatus::Queued
                                                | TaskStatus::Created
                                                | TaskStatus::Waiting
                                                | TaskStatus::ReadyForReview
                                                | TaskStatus::Succeeded
                                        )
                                })
                        })
                    })
                });
            let parent_entry = s
                .parent_task_id
                .as_deref()
                .and_then(|pid| topo.index_by_id.get(pid).map(|&pidx| &ctx.tasks[pidx]))
                .filter(|pe| !pe.snapshot.archived && pe.snapshot.stage != Some(TaskStage::Closed));
            let parent_is_running = parent_entry.is_some_and(|pe| {
                matches!(pe.snapshot.status, TaskStatus::Running | TaskStatus::Queued)
                    || pe.runtime_status == AgentRuntimeStatus::Busy
            });
            let parent_is_waiting = parent_entry.is_some_and(|pe| {
                matches!(
                    pe.snapshot.status,
                    TaskStatus::Waiting | TaskStatus::ReadyForReview
                )
            });
            let failed_visibility = evaluate_failed_task_overview_visibility(
                FailedTaskOverviewVisibilityFacts {
                    is_failed_or_stopped_unclosed: raw_failed_unclosed,
                    has_dead_ancestor,
                    superseded_by_newer_sibling,
                    parent_is_actively_handling: parent_is_running,
                },
            )?;
            let is_failed_unclosed = matches!(
                failed_visibility,
                FailedTaskOverviewVisibility::ShowWithLiveHandling
                    | FailedTaskOverviewVisibility::ShowNeedsInternalRecovery
            );
            let is_completed = cf.board_col == ProjectCenterBoardColumn::Done
                && !shared_task_lifecycle_flags(s.status).is_failed_or_cancelled;
            let tier = evaluate_overview_priority_tier(OverviewPriorityTierFacts {
                needs_attention: needs_att,
                dead_upstream_blocked: cf.dead_producer,
                is_pending_review,
                is_failed_unclosed,
                is_completed,
            })?;

            let owner = s
                .current_owner
                .as_deref()
                .or(s.agent_key.as_deref())
                .unwrap_or(&ctx.default_implicit);
            let initiator = s
                .creator_id
                .as_deref()
                .or(s.manager_id.as_deref())
                .unwrap_or(owner);
            let attr = resolve_task_source_attribution(ctx, s, Some(owner));
            let display_title = clean_display_title(&s.title);
            let target_agent = if is_global_project(&attr.source_project_id) {
                DEFAULT_CEO_AGENT_KEY.to_string()
            } else {
                ha_types::default_explicit_agent_for_project(&attr.source_project_id)
            };

            if tier == OverviewPriorityTier::Urgent && !needs_att {
                let (urgent_kind_enum, urgent_kind, sort_rank, question) = if cf.dead_producer {
                    (
                        UrgentItemKind::DeadUpstream,
                        "dead_upstream",
                        1u8,
                        cf.waiting_reason
                            .clone()
                            .unwrap_or_else(|| "前置依赖已终止或无生产者，需核查或清理".to_string()),
                    )
                } else if is_pending_review {
                    let rank = if s.parent_task_id.is_none() || s.ticket_id.is_some() {
                        2u8
                    } else {
                        3u8
                    };
                    let summary = s
                        .checkpoint
                        .as_ref()
                        .map(|c| c.summary.trim().to_string())
                        .filter(|v| !v.is_empty())
                        .unwrap_or_else(|| pt.current_progress());
                    (UrgentItemKind::PendingReview, "pending_review", rank, summary)
                } else {
                    let summary = s
                        .error
                        .as_ref()
                        .map(|e| e.message.clone())
                        .filter(|v| !v.is_empty())
                        .unwrap_or_else(|| pt.current_progress());
                    (UrgentItemKind::Failed, "failed", 4u8, summary)
                };
                let (handler_kind, action_guidance) = build_urgent_action_guidance_json(
                    urgent_kind_enum,
                    &attr.source_project_id,
                    &attr.source_project_name,
                    &target_agent,
                    Some(&s.task_id),
                )?;
                let live_owner_task = (urgent_kind_enum == UrgentItemKind::PendingReview)
                    .then(|| {
                        ctx.tasks.iter().find(|cand| {
                            let cs = &cand.snapshot;
                            !cs.archived
                                && cs.stage != Some(TaskStage::Closed)
                                && (cs.current_owner.as_deref() == Some(owner)
                                    || cs.agent_key.as_deref() == Some(owner))
                                && (matches!(cs.status, TaskStatus::Running | TaskStatus::Queued)
                                    || cand.runtime_status == AgentRuntimeStatus::Busy)
                        })
                    })
                    .flatten();
                let is_pr_kind = urgent_kind_enum == UrgentItemKind::PendingReview;
                let is_fail_or_dead = matches!(
                    urgent_kind_enum,
                    UrgentItemKind::Failed | UrgentItemKind::DeadUpstream
                );
                let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
                let internal_progress = appsdk_table_engine::find_rule(
                    URGENT_INTERNAL_PROGRESS_STATE_TABLE,
                    |r| {
                        m(r.is_pending_review, is_pr_kind)
                            && m(r.is_failed_or_dead_upstream, is_fail_or_dead)
                            && m(r.has_live_owner_task, live_owner_task.is_some())
                            && m(r.has_open_parent, parent_entry.is_some())
                            && m(r.parent_is_running, parent_is_running)
                            && m(r.parent_is_waiting, parent_is_waiting)
                    },
                )
                .expect("URGENT_INTERNAL_PROGRESS_STATE_TABLE rules must be disjoint")
                .map(|rule| {
                    let actor_label = if is_pr_kind {
                        format_actor_key_display(ctx, owner, &attr)
                    } else if rule.use_parent_actor {
                        parent_entry
                            .map(|pe| clean_display_title(&pe.snapshot.title))
                            .filter(|t| !t.is_empty())
                            .unwrap_or_else(|| format_actor_key_display(ctx, &target_agent, &attr))
                    } else {
                        format_actor_key_display(ctx, &target_agent, &attr)
                    };
                    let last_act = if is_pr_kind {
                        live_owner_task
                            .map(|lt| lt.effective_last_activity_at())
                            .unwrap_or_else(|| pt.effective_last_activity_at())
                    } else if rule.use_parent_actor {
                        parent_entry
                            .map(|pe| pe.effective_last_activity_at())
                            .unwrap_or_else(|| pt.effective_last_activity_at())
                    } else {
                        pt.effective_last_activity_at()
                    };
                    let mut obj = json!({
                        "state": rule.state_code,
                        "label": rule.label,
                        "actorLabel": actor_label,
                        "lastActivityAt": last_act,
                    });
                    if rule.include_handler_task_id {
                        let handler_tid = if is_pr_kind {
                            live_owner_task.map(|lt| lt.snapshot.task_id.as_str())
                        } else {
                            parent_entry.map(|pe| pe.snapshot.task_id.as_str())
                        };
                        if let (Some(map), Some(htid)) = (obj.as_object_mut(), handler_tid) {
                            map.insert("handlerTaskId".into(), Value::String(htid.to_string()));
                        }
                    }
                    obj
                })
                .unwrap_or(Value::Null);
                let (root_tid, root_title, parent_tid, parent_title) =
                    resolve_task_hierarchy_titles(ctx, s);
                urgent_candidates.push((
                    sort_rank,
                    s.updated_at.clone(),
                    s.task_id.clone(),
                    json!({
                        "kind": urgent_kind,
                        "urgentKind": urgent_kind,
                        "id": s.task_id,
                        "sourceTaskId": s.task_id,
                        "rootTaskId": root_tid,
                        "rootTaskTitle": root_title,
                        "parentTaskId": parent_tid,
                        "parentTaskTitle": parent_title,
                        "title": s.title,
                        "displayTitle": display_title,
                        "question": question,
                        "initiator": initiator,
                        "owner": owner,
                        "sourceMachine": attr.source_machine,
                        "sourceProjectId": attr.source_project_id,
                        "sourceProjectName": attr.source_project_name,
                        "sourceRole": attr.source_role,
                        "sourceActorLabel": attr.source_actor_label,
                        "handlerKind": handler_kind,
                        "actionGuidance": action_guidance,
                        "internalProgress": internal_progress,
                        "priorityTier": OverviewPriorityTier::Urgent.as_str(),
                        "boardLane": cf.board_col.as_str(),
                        "businessStatus": cf.business_status,
                        "deadProducer": cf.dead_producer,
                        "availableOperations": pt.available_operations,
                        "updatedAt": s.updated_at,
                        "targetRoute": {
                            "view": "board",
                            "panel": "board",
                            "projectId": attr.source_project_id,
                            "agentKey": target_agent,
                            "taskId": s.task_id,
                            "designId": Value::Null,
                        }
                    }),
                ));
            }

            if matches!(
                cf.board_col,
                ProjectCenterBoardColumn::InProgress
                    | ProjectCenterBoardColumn::PendingReview
                    | ProjectCenterBoardColumn::Pending
            ) && !(cf.board_col == ProjectCenterBoardColumn::Pending && cf.dead_producer)
            {
                let entry = project_groups
                    .entry(attr.source_project_id.clone())
                    .or_insert_with(|| ProjectRunAccum {
                        project_name: attr.source_project_name.clone(),
                        ..Default::default()
                    });
                if s.updated_at > entry.latest_updated_at {
                    entry.latest_updated_at = s.updated_at.clone();
                }
                let eff_act = pt.effective_last_activity_at();
                if eff_act > entry.latest_activity_at.as_str() {
                    entry.latest_activity_at = eff_act.to_string();
                }
                let is_task_busy = pt.runtime_status == AgentRuntimeStatus::Busy;
                if is_task_busy {
                    entry.has_busy_node = true;
                }
                let lane_rank = match cf.board_col {
                    ProjectCenterBoardColumn::InProgress => {
                        entry.in_progress += 1;
                        0u8
                    }
                    ProjectCenterBoardColumn::PendingReview => {
                        entry.pending_review += 1;
                        1u8
                    }
                    ProjectCenterBoardColumn::Pending => {
                        entry.waiting += 1;
                        2u8
                    }
                    ProjectCenterBoardColumn::Done => 3u8,
                };
                entry.tasks.push((
                    lane_rank,
                    s.updated_at.clone(),
                    s.task_id.clone(),
                    json!({
                        "taskId": s.task_id,
                        "title": s.title,
                        "displayTitle": display_title,
                        "owner": owner,
                        "ownerRole": shared_task_card_summary(s).role_label,
                        "subagentRole": s.subagent_role,
                        "sourceMachine": attr.source_machine,
                        "sourceProjectId": attr.source_project_id,
                        "sourceProjectName": attr.source_project_name,
                        "sourceRole": attr.source_role,
                        "sourceActorLabel": attr.source_actor_label,
                        "boardLane": cf.board_col.as_str(),
                        "businessStatus": cf.business_status,
                        "currentProgress": pt.current_progress(),
                        "priorityTier": tier.as_str(),
                        "runtimeStatus": pt.runtime_status,
                        "isRuntimeBusy": is_task_busy,
                        "waitingOnTimer": pt.waiting_on_timer,
                        "waitingOnManagedExec": pt.waiting_on_managed_exec,
                        "runningManagedExecCount": pt.running_managed_exec_count,
                        "lastActivityAt": eff_act,
                        "liveStats": pt.live_stats,
                        "updatedAt": s.updated_at,
                        "targetRoute": {
                            "view": "board",
                            "panel": "board",
                            "projectId": attr.source_project_id,
                            "agentKey": target_agent,
                            "taskId": s.task_id,
                            "designId": Value::Null,
                        }
                    }),
                ));
            }
        }

        urgent_candidates.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| a.2.cmp(&b.2))
        });
        let urgent_total = urgent_candidates.len();
        let human_urgent_total = urgent_candidates
            .iter()
            .filter(|(_, _, _, v)| v["handlerKind"].as_str() == Some("human"))
            .count();
        let internal_urgent_total = urgent_total.saturating_sub(human_urgent_total);
        let urgent_items: Vec<Value> = urgent_candidates
            .into_iter()
            .take(40)
            .map(|(_, _, _, v)| v)
            .collect();

        let mut running_groups: Vec<(usize, usize, String, String, Value)> = project_groups
            .into_iter()
            .map(|(pid, mut acc)| {
                acc.tasks.sort_by(|a, b| {
                    a.0.cmp(&b.0)
                        .then_with(|| b.1.cmp(&a.1))
                        .then_with(|| a.2.cmp(&b.2))
                });
                let total_active = acc.in_progress + acc.pending_review + acc.waiting;
                let active_tasks: Vec<Value> =
                    acc.tasks.into_iter().take(6).map(|(_, _, _, v)| v).collect();
                let val = json!({
                    "projectId": pid,
                    "projectName": acc.project_name,
                    "inProgressCount": acc.in_progress,
                    "pendingReviewCount": acc.pending_review,
                    "waitingCount": acc.waiting,
                    "activeTaskCount": total_active,
                    "hasBusyNode": acc.has_busy_node,
                    "lastActivityAt": acc.latest_activity_at,
                    "latestUpdatedAt": acc.latest_updated_at,
                    "activeTasks": active_tasks,
                });
                (acc.in_progress, total_active, acc.latest_updated_at, pid, val)
            })
            .collect();
        running_groups.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| a.3.cmp(&b.3))
        });
        let running_by_project: Vec<Value> = running_groups
            .into_iter()
            .map(|(_, _, _, _, v)| v)
            .collect();

        let is_global_ceo_scope = is_global_project(&ctx.project_id) && !ctx.boot_check;
        let machine_name = if ctx.local_node_id.trim().is_empty() {
            "本机".to_string()
        } else {
            ctx.local_node_id.clone()
        };
        let online_nodes_count = ctx
            .cluster_nodes
            .iter()
            .filter(|n| n.get("online").and_then(Value::as_bool).unwrap_or(false))
            .count()
            .max(1);

        Ok(json!({
            "goal": {
                "title": goal_title,
                "currentStage": goal_stage,
                "source": goal_source,
                "requirementsPath": requirements_path,
            },
            "kpis": {
                "inProgress": kpi_in_progress,
                "pendingReview": kpi_pending_review,
                "waiting": kpi_waiting,
                "needsAttention": kpi_needs_attention,
            },
            "executingNow": executing_now,
            "workGoals": work_goals,
            "historicalGoals": historical_goals,
            "historicalGoalsTotal": historical_total,
            "historicalGoalsHasMore": historical_has_more,
            "needsAttention": needs_attention,
            "recentDeliverables": recent_deliverables.clone(),
            "recentDeliverablesTotal": deliverables_total,
            "tieredOverview": {
                "isGlobalCeoScope": is_global_ceo_scope,
                "machineName": machine_name,
                "counts": {
                    "urgent": urgent_total,
                    "humanUrgent": human_urgent_total,
                    "internalUrgent": internal_urgent_total,
                    "running": kpi_in_progress + kpi_waiting,
                    "inProgress": kpi_in_progress,
                    "waiting": kpi_waiting,
                    "pendingReview": kpi_pending_review,
                    "completed": deliverables_total,
                    "projects": ctx.total_managed_projects.max(1),
                    "activeProjects": running_by_project.len(),
                    "onlineNodes": online_nodes_count,
                    "totalNodes": ctx.cluster_nodes.len().max(1),
                },
                "urgent": urgent_items,
                "urgentTotal": urgent_total,
                "runningByProject": running_by_project,
                "completed": recent_deliverables,
                "clusterNodes": ctx.cluster_nodes,
            },
        }))
}

fn adjudicate_overview_and_deliverables(
    ctx: &ProjectCenterReadContext,
    scope: IndexedOverviewScope,
) -> Result<AdmittedProjectOverview, String> {
    let topo = ctx.indexed_topology();
    let overview = if scope.include_overview {
        Some(build_project_overview_json(ctx, topo)?)
    } else {
        None
    };
    Ok(AdmittedProjectOverview {
        overview,
        leaders: topo.leaders_json.clone(),
    })
}

/// Compile-time wired S11 Project Center Overview read-model chip (`S11ProjectOverview`).
#[compile_chips(typed)]
pub fn s11_project_overview(
) -> impl CompositeChip<ProjectCenterReadContext, ProjectOverviewRequest, AdmittedProjectOverview> {
    StaticChain::bind_chips(
        "S11ProjectOverview",
        "project_overview_request",
        "admitted_project_overview",
        [
            Chip::new(
                "IndexProjectTaskTopology",
                "project_overview_request",
                "indexed_overview_scope",
                Effect::Pure,
                index_project_task_topology,
            ),
            Chip::new(
                "AdjudicateOverviewAndDeliverables",
                "indexed_overview_scope",
                "admitted_project_overview",
                Effect::Pure,
                adjudicate_overview_and_deliverables,
            ),
        ],
    )
}
