// @chip:circuit-pure
//! Single-source 4-table Execution DAG for goal updates, soft inflight task/resource
//! reconciliation, dynamic coordinator tail context projection, and `swarm.send` routing.
//!
//! Zero I/O, zero hard-blocking on stale goals, and zero manual table scans: every decision
//! evaluates an exhaustive `HitMode::Unique` `FlagRowPolicy` table.

use ha_types::circuit_ops::{mux2_lazy, on_some, when};
use ha_types::ConsoleAgentRole;
use pipeline_runtime::operators::flag_lut::{FlagRow, FlagRowPolicy, ANY, IS, NOT};
use pipeline_runtime::operators::parse_gate;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const MAX_RECEIPT_INFLIGHT_TASKS: usize = 15;
pub const MAX_RECEIPT_MANAGED_EXEC_JOBS: usize = 10;
pub const MAX_RECEIPT_BROWSER_SESSIONS: usize = 10;
pub const MAX_TAIL_INFLIGHT_TASKS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskUpdateGoalPermission {
    Allow,
    Deny,
}

// @table:permissions object=TaskUpdateGoalPermission module=execution_dag_op
// Inputs: [role_can_emit_user_chat_or_implicit, caller_is_subagent]
pub const TASK_UPDATE_GOAL_PERMISSION_TABLE: &[FlagRow<TaskUpdateGoalPermission, 2>] = &[
    FlagRow { when: [IS, NOT], out: TaskUpdateGoalPermission::Allow },
    FlagRow { when: [IS, IS], out: TaskUpdateGoalPermission::Deny },
    FlagRow { when: [NOT, ANY], out: TaskUpdateGoalPermission::Deny },
];

pub fn evaluate_task_update_goal_permission(
    role: ConsoleAgentRole,
    can_emit_user_chat: bool,
    caller_is_subagent: bool,
) -> TaskUpdateGoalPermission {
    let role_allowed = can_emit_user_chat || role == ConsoleAgentRole::Implicit;
    FlagRowPolicy { rules: TASK_UPDATE_GOAL_PERMISSION_TABLE }
        .decide([role_allowed, caller_is_subagent])
        .expect("exhaustive unique TaskUpdateGoalPermission table")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwarmSendRouteDecision {
    /// Target an explicit non-self `taskId` via `evaluate_swarm_send_task_admission`.
    RouteToTargetTaskId,
    /// Resolve active same-project `:implicit` root task for direct steer; fall back to `comm_send`.
    RouteToSameProjectImplicitActiveTaskOrComm,
    /// Forward to `op_comm_send` (ignoring an erroneous self `taskId` when an external target exists).
    RouteViaCommSend,
    /// Reject pure self-send (`taskId == ctx.task_id` with no distinct external `toAgentKey`).
    DenySelfSend,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwarmSendRoutingFacts {
    pub has_task_id: bool,
    pub task_id_is_self: bool,
    pub has_to_agent_key: bool,
    pub to_agent_differs_from_caller: bool,
    pub to_agent_is_same_project_implicit: bool,
}

// @table:decisions object=SwarmSendRouting module=execution_dag_op hit=unique
// Inputs: [has_task_id, task_id_is_self, has_to_agent_key, to_agent_differs_from_caller, to_agent_is_same_project_implicit]
pub const SWARM_SEND_ROUTING_TABLE: &[FlagRow<SwarmSendRouteDecision, 5>] = &[
    // Self taskId paired with same-project :implicit toAgentKey -> route directly to active :implicit root (or comm_send).
    FlagRow { when: [IS, IS, IS, IS, IS], out: SwarmSendRouteDecision::RouteToSameProjectImplicitActiveTaskOrComm },
    // Self taskId paired with another external toAgentKey -> ignore self taskId and route via comm_send.
    FlagRow { when: [IS, IS, IS, IS, NOT], out: SwarmSendRouteDecision::RouteViaCommSend },
    // Self taskId with no toAgentKey -> reject (never self-swallow with fake success).
    FlagRow { when: [IS, IS, NOT, ANY, ANY], out: SwarmSendRouteDecision::DenySelfSend },
    // Self taskId with toAgentKey pointing back to self -> reject.
    FlagRow { when: [IS, IS, IS, NOT, ANY], out: SwarmSendRouteDecision::DenySelfSend },
    // Non-self taskId -> route directly to that taskId.
    FlagRow { when: [IS, NOT, ANY, ANY, ANY], out: SwarmSendRouteDecision::RouteToTargetTaskId },
    // No taskId, targeting same-project :implicit -> direct steer active :implicit root (or comm_send).
    FlagRow { when: [NOT, ANY, IS, IS, IS], out: SwarmSendRouteDecision::RouteToSameProjectImplicitActiveTaskOrComm },
    // No taskId, all other targets -> route via comm_send.
    FlagRow { when: [NOT, ANY, NOT, ANY, ANY], out: SwarmSendRouteDecision::RouteViaCommSend },
    FlagRow { when: [NOT, ANY, IS, NOT, ANY], out: SwarmSendRouteDecision::RouteViaCommSend },
    FlagRow { when: [NOT, ANY, IS, IS, NOT], out: SwarmSendRouteDecision::RouteViaCommSend },
];

pub fn evaluate_swarm_send_routing(facts: SwarmSendRoutingFacts) -> SwarmSendRouteDecision {
    FlagRowPolicy { rules: SWARM_SEND_ROUTING_TABLE }
        .decide([
            facts.has_task_id,
            facts.task_id_is_self,
            facts.has_to_agent_key,
            facts.to_agent_differs_from_caller,
            facts.to_agent_is_same_project_implicit,
        ])
        .expect("exhaustive unique SwarmSendRouting table")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectInflightTaskClass {
    Ignore,
    ActiveImplicitRoot,
    ActiveSubagent,
    ActiveOtherTask,
}

// @table:decisions object=ProjectInflightTaskClass module=execution_dag_op hit=unique
// Inputs: [is_self, is_in_flight, is_implicit_root, is_subagent]
pub const PROJECT_INFLIGHT_TASK_CLASS_TABLE: &[FlagRow<ProjectInflightTaskClass, 4>] = &[
    FlagRow { when: [IS, ANY, ANY, ANY], out: ProjectInflightTaskClass::Ignore },
    FlagRow { when: [NOT, NOT, ANY, ANY], out: ProjectInflightTaskClass::Ignore },
    FlagRow { when: [NOT, IS, IS, ANY], out: ProjectInflightTaskClass::ActiveImplicitRoot },
    FlagRow { when: [NOT, IS, NOT, IS], out: ProjectInflightTaskClass::ActiveSubagent },
    FlagRow { when: [NOT, IS, NOT, NOT], out: ProjectInflightTaskClass::ActiveOtherTask },
];

pub fn evaluate_project_inflight_task_class(
    is_self: bool,
    is_in_flight: bool,
    is_implicit_root: bool,
    is_subagent: bool,
) -> ProjectInflightTaskClass {
    FlagRowPolicy { rules: PROJECT_INFLIGHT_TASK_CLASS_TABLE }
        .decide([is_self, is_in_flight, is_implicit_root, is_subagent])
        .expect("exhaustive unique ProjectInflightTaskClass table")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalUpdateAdvisoryKind {
    NoInflightOrResources,
    SoftAppendCheckTasks,
    SoftAppendCheckResources,
    SoftAppendCheckTasksAndResources,
    SoftReplaceReconcileTasks,
    SoftReplaceReconcileResources,
    SoftReplaceReconcileTasksAndResources,
}

// @table:decisions object=GoalUpdateAdvisoryPolicy module=execution_dag_op hit=unique
// Inputs: [mode_is_replace, has_inflight_tasks, has_active_resources]
pub const GOAL_UPDATE_ADVISORY_POLICY_TABLE: &[FlagRow<GoalUpdateAdvisoryKind, 3>] = &[
    FlagRow { when: [ANY, NOT, NOT], out: GoalUpdateAdvisoryKind::NoInflightOrResources },
    FlagRow { when: [NOT, IS, NOT], out: GoalUpdateAdvisoryKind::SoftAppendCheckTasks },
    FlagRow { when: [NOT, NOT, IS], out: GoalUpdateAdvisoryKind::SoftAppendCheckResources },
    FlagRow { when: [NOT, IS, IS], out: GoalUpdateAdvisoryKind::SoftAppendCheckTasksAndResources },
    FlagRow { when: [IS, IS, NOT], out: GoalUpdateAdvisoryKind::SoftReplaceReconcileTasks },
    FlagRow { when: [IS, NOT, IS], out: GoalUpdateAdvisoryKind::SoftReplaceReconcileResources },
    FlagRow { when: [IS, IS, IS], out: GoalUpdateAdvisoryKind::SoftReplaceReconcileTasksAndResources },
];

pub fn evaluate_goal_update_advisory(
    mode_is_replace: bool,
    has_inflight_tasks: bool,
    has_active_resources: bool,
) -> GoalUpdateAdvisoryKind {
    FlagRowPolicy { rules: GOAL_UPDATE_ADVISORY_POLICY_TABLE }
        .decide([mode_is_replace, has_inflight_tasks, has_active_resources])
        .expect("exhaustive unique GoalUpdateAdvisoryPolicy table")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnContextInflightProjectionMode {
    None,
    ProjectInflightWithGoalUpdateHint,
    ProjectInflightOnly,
    GoalUpdateHintOnly,
    LiveChildrenOnly,
}

// @table:decisions object=TurnContextInflightProjection module=execution_dag_op hit=unique
// Inputs: [role_is_coordinator, role_is_implicit_root, is_design_member, has_inflight_tasks, has_human_followup_input]
pub const TURN_CONTEXT_INFLIGHT_PROJECTION_TABLE: &[FlagRow<TurnContextInflightProjectionMode, 5>] = &[
    // Design members never receive execution inflight digests.
    FlagRow { when: [ANY, ANY, IS, ANY, ANY], out: TurnContextInflightProjectionMode::None },
    // Coordinator (`Explicit`/`Ceo`/`TechMaster`) with inflight tasks + human follow-up -> list + soft update_goal hint.
    FlagRow { when: [IS, ANY, NOT, IS, IS], out: TurnContextInflightProjectionMode::ProjectInflightWithGoalUpdateHint },
    // Coordinator with inflight tasks (non-followup wakeup) -> compact inflight list only.
    FlagRow { when: [IS, ANY, NOT, IS, NOT], out: TurnContextInflightProjectionMode::ProjectInflightOnly },
    // Coordinator with no inflight tasks + human follow-up -> soft update_goal hint only.
    FlagRow { when: [IS, ANY, NOT, NOT, IS], out: TurnContextInflightProjectionMode::GoalUpdateHintOnly },
    // Coordinator with no inflight tasks and no follow-up -> nothing.
    FlagRow { when: [IS, ANY, NOT, NOT, NOT], out: TurnContextInflightProjectionMode::None },
    // Implicit root with live children -> preserve existing `<live-children>` digest.
    FlagRow { when: [NOT, IS, NOT, IS, ANY], out: TurnContextInflightProjectionMode::LiveChildrenOnly },
    // Implicit root without live children -> nothing.
    FlagRow { when: [NOT, IS, NOT, NOT, ANY], out: TurnContextInflightProjectionMode::None },
    // Non-coordinator, non-implicit-root (workers/reviewers/etc.) -> nothing.
    FlagRow { when: [NOT, NOT, NOT, ANY, ANY], out: TurnContextInflightProjectionMode::None },
];

pub fn evaluate_turn_context_inflight_projection(
    role_is_coordinator: bool,
    role_is_implicit_root: bool,
    is_design_member: bool,
    has_inflight_tasks: bool,
    has_human_followup_input: bool,
) -> TurnContextInflightProjectionMode {
    FlagRowPolicy { rules: TURN_CONTEXT_INFLIGHT_PROJECTION_TABLE }
        .decide([
            role_is_coordinator,
            role_is_implicit_root,
            is_design_member,
            has_inflight_tasks,
            has_human_followup_input,
        ])
        .expect("exhaustive unique TurnContextInflightProjection table")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalUpdateExecutionStep {
    AuthorizeGoalUpdate,
    PersistGoalPatch,
    CollectProjectInflightTasks,
    CollectActiveResources,
    BuildSoftReconcileReceipt,
}

/// Ordered execution steps for goal update soft reconciliation.
pub const GOAL_UPDATE_EXECUTION_DAG_STEPS: &[GoalUpdateExecutionStep] = &[
    GoalUpdateExecutionStep::AuthorizeGoalUpdate,
    GoalUpdateExecutionStep::PersistGoalPatch,
    GoalUpdateExecutionStep::CollectProjectInflightTasks,
    GoalUpdateExecutionStep::CollectActiveResources,
    GoalUpdateExecutionStep::BuildSoftReconcileReceipt,
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InflightProjectTaskSummary {
    pub task_id: String,
    pub agent_key: String,
    pub role_label: String,
    pub status: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_task_id: Option<String>,
    pub is_implicit_root: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bug_ids: Vec<String>,
}

fn format_inflight_task_bracket_meta(t: &InflightProjectTaskSummary) -> String {
    let mut parts: Vec<String> = Vec::new();
    on_some(
        t.goal_id.as_deref().map(str::trim).filter(|s| !s.is_empty()),
        |gid| parts.push(gid.to_string()),
    );
    when(!t.tags.is_empty(), || {
        parts.push(format!("tags:{}", t.tags.join(",")));
    });
    on_some(
        t.ticket_id.as_deref().map(str::trim).filter(|s| !s.is_empty()),
        |tid| parts.push(format!("tkt:{tid}")),
    );
    when(!t.bug_ids.is_empty(), || {
        parts.push(format!("bugs:{}", t.bug_ids.join(",")));
    });
    parts.push(t.role_label.clone());
    parts.push(t.status.clone());
    parts.join(" | ")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveManagedExecSummary {
    pub job_id: String,
    pub task_id: String,
    pub command_preview: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveBrowserSessionSummary {
    pub session_id: String,
    pub title: String,
    pub url: String,
}

fn advisory_text(kind: GoalUpdateAdvisoryKind, task_count: usize, exec_count: usize, browser_count: usize) -> Option<String> {
    let mut text: Option<String> = None;
    let res_part = format!("后台命令 {exec_count} 项、浏览器会话 {browser_count} 个");
    let rows = [
        (
            GoalUpdateAdvisoryKind::NoInflightOrResources,
            None,
        ),
        (
            GoalUpdateAdvisoryKind::SoftAppendCheckTasks,
            Some(format!(
                "目标已补充更新；当前项目仍有 {task_count} 个在途任务。请自行评估这些已派发任务是否需要补充转向（swarm.send(taskId=\"...\")）、调整依赖（swarm.rewire）或停止（swarm.stop）。"
            )),
        ),
        (
            GoalUpdateAdvisoryKind::SoftAppendCheckResources,
            Some(format!(
                "目标已补充更新；当前有活跃资源（{res_part}）。请自行评估是否需要保留继续运行或主动清理。"
            )),
        ),
        (
            GoalUpdateAdvisoryKind::SoftAppendCheckTasksAndResources,
            Some(format!(
                "目标已补充更新；当前项目仍有 {task_count} 个在途任务及活跃资源（{res_part}）。请自行评估已派发任务是否需要转向/调整/停止，以及相关后台资源是否需要回收。"
            )),
        ),
        (
            GoalUpdateAdvisoryKind::SoftReplaceReconcileTasks,
            Some(format!(
                "目标已替换更新；当前项目仍有 {task_count} 个按旧目标派发的在途任务（内核未硬性中止）。请逐项判断它们是否需要转向（swarm.send(taskId=\"...\")）、调整依赖（swarm.rewire）或停止（swarm.stop），再推进新方向。"
            )),
        ),
        (
            GoalUpdateAdvisoryKind::SoftReplaceReconcileResources,
            Some(format!(
                "目标已替换更新；当前仍有活跃资源（{res_part}，内核未硬性中止）。请自行判断是否需要清理回收这些旧目标资源。"
            )),
        ),
        (
            GoalUpdateAdvisoryKind::SoftReplaceReconcileTasksAndResources,
            Some(format!(
                "目标已替换更新；当前项目仍有 {task_count} 个在途任务及活跃资源（{res_part}，内核未硬性中止）。请逐项判断已派发任务是否需要转向（swarm.send(taskId=\"...\")）、调整依赖（swarm.rewire）或停止（swarm.stop），并决定哪些后台命令/浏览器需要回收。"
            )),
        ),
    ];
    for (k, msg) in rows {
        let hit = k == kind;
        text = mux2_lazy(hit, || msg, || text);
    }
    text
}

pub fn build_goal_update_receipt(
    task_id: &str,
    mode: &str,
    goal_patch_seq: u64,
    title: &str,
    inflight_tasks: &[InflightProjectTaskSummary],
    managed_exec_jobs: &[ActiveManagedExecSummary],
    browser_sessions: &[ActiveBrowserSessionSummary],
) -> Value {
    let mode_is_replace = mode.eq_ignore_ascii_case("replace");
    let has_inflight_tasks = !inflight_tasks.is_empty();
    let has_active_resources = !managed_exec_jobs.is_empty() || !browser_sessions.is_empty();
    let advisory_kind = evaluate_goal_update_advisory(
        mode_is_replace,
        has_inflight_tasks,
        has_active_resources,
    );
    let advisory = advisory_text(
        advisory_kind,
        inflight_tasks.len(),
        managed_exec_jobs.len(),
        browser_sessions.len(),
    );

    let tasks_json: Vec<Value> = inflight_tasks
        .iter()
        .take(MAX_RECEIPT_INFLIGHT_TASKS)
        .map(|t| {
            json!({
                "taskId": t.task_id,
                "agentKey": t.agent_key,
                "role": t.role_label,
                "status": t.status,
                "title": parse_gate::truncate_chars(&t.title, 80, "...").0,
                "parentTaskId": t.parent_task_id,
                "isImplicitRoot": t.is_implicit_root,
                "goalId": t.goal_id,
                "tags": t.tags,
                "ticketId": t.ticket_id,
                "bugIds": t.bug_ids,
            })
        })
        .collect();
    let exec_json: Vec<Value> = managed_exec_jobs
        .iter()
        .take(MAX_RECEIPT_MANAGED_EXEC_JOBS)
        .map(|j| {
            json!({
                "jobId": j.job_id,
                "taskId": j.task_id,
                "status": j.status,
                "command": parse_gate::truncate_chars(&j.command_preview, 100, "...").0,
            })
        })
        .collect();
    let browser_json: Vec<Value> = browser_sessions
        .iter()
        .take(MAX_RECEIPT_BROWSER_SESSIONS)
        .map(|b| {
            json!({
                "sessionId": b.session_id,
                "title": parse_gate::truncate_chars(&b.title, 80, "...").0,
                "url": parse_gate::truncate_chars(&b.url, 120, "...").0,
            })
        })
        .collect();

    let mut out = json!({
        "ok": true,
        "taskId": task_id,
        "mode": mode,
        "goalPatchSeq": goal_patch_seq,
        "title": title,
        "inflightTaskCount": inflight_tasks.len(),
        "inflightTasks": tasks_json,
        "activeResources": {
            "managedExecCount": managed_exec_jobs.len(),
            "managedExecJobs": exec_json,
            "browserSessionCount": browser_sessions.len(),
            "browserSessions": browser_json,
        },
        "reconcileAdvisoryKind": format!("{advisory_kind:?}"),
    });
    on_some(advisory.zip(out.as_object_mut()), |(msg, obj)| {
        obj.insert("reconcileAdvisory".into(), Value::String(msg));
    });
    out
}

pub fn format_coordinator_inflight_tail_digest(
    mode: TurnContextInflightProjectionMode,
    tasks: &[InflightProjectTaskSummary],
) -> Option<String> {
    format_coordinator_inflight_tail_digest_with_trajectory(mode, tasks, None)
}

pub fn format_coordinator_inflight_tail_digest_with_trajectory(
    mode: TurnContextInflightProjectionMode,
    tasks: &[InflightProjectTaskSummary],
    goal_trajectory: Option<&str>,
) -> Option<String> {
    let include_tasks = matches!(
        mode,
        TurnContextInflightProjectionMode::ProjectInflightWithGoalUpdateHint
            | TurnContextInflightProjectionMode::ProjectInflightOnly
    ) && !tasks.is_empty();
    let include_hint = matches!(
        mode,
        TurnContextInflightProjectionMode::ProjectInflightWithGoalUpdateHint
            | TurnContextInflightProjectionMode::GoalUpdateHintOnly
    );

    let mut sections: Vec<String> = Vec::new();
    when(include_tasks, || {
        let mut lines: Vec<String> = tasks
            .iter()
            .take(MAX_TAIL_INFLIGHT_TASKS)
            .map(|t| {
                let title = parse_gate::truncate_chars(&t.title, 64, "...").0;
                let meta = format_inflight_task_bracket_meta(t);
                format!("- {} [{}] {}", t.task_id, meta, title)
            })
            .collect();
        let remaining = tasks.len().saturating_sub(MAX_TAIL_INFLIGHT_TASKS);
        when(remaining > 0, || {
            lines.push(format!("- ... (+{remaining} more in swarm.list)"));
        });
        sections.push(format!(
            "<inflight-project-tasks count=\"{}\">\nIn-flight project tasks (sole interactive session multi-task router — match inbound input against [goal:X | tags | tkt | bugs] FIRST: route follow-ups to the matched taskId via swarm.send(targetTaskId=...) + scoped task.op(action=\"update_goal\", goalId=\"goal:X\", ...); mint a new goalId via swarm.spawn(..., goalId=\"goal:Y\", tags=[...]) for brand-new tasks; call ask.user(mode=\"spec_confirm\") when ambiguous across >=2 active tagged tasks):\n{}\n</inflight-project-tasks>",
            tasks.len(),
            lines.join("\n")
        ));
    });
    when(include_hint, || {
        sections.push(crate::goal_patch_op::format_goal_update_check_block(
            goal_trajectory,
        ));
    });
    mux2_lazy(
        sections.is_empty(),
        || None,
        || Some(sections.join("\n\n")),
    )
}

pub fn format_self_send_error_hint(inflight_tasks: &[InflightProjectTaskSummary]) -> String {
    let preview: Vec<String> = inflight_tasks
        .iter()
        .take(5)
        .map(|t| {
            let tag_prefix = mux2_lazy(
                t.goal_id.as_deref().map(str::trim).is_some_and(|s| !s.is_empty()),
                || format!("{} ", t.goal_id.as_deref().unwrap_or("").trim()),
                String::new,
            );
            format!(
                "{} ({}{}, {})",
                t.task_id,
                tag_prefix,
                t.role_label,
                parse_gate::truncate_chars(&t.title, 40, "...").0
            )
        })
        .collect();
    mux2_lazy(
        preview.is_empty(),
        || "swarm.send 禁止向当前任务自身（targetTaskId == self）发送指令。当前项目无其他在途任务；若要给其他角色发消息，请改用 comm.send(toAgentKey, message)。".to_string(),
        || {
            format!(
                "swarm.send 禁止向当前任务自身（targetTaskId == self）发送指令。请改传目标真实 targetTaskId 或改用 comm.send(toAgentKey, message)。当前项目在途任务：{}",
                preview.join("；")
            )
        },
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionIngressReviveDecision {
    AlreadyCurrentIngress,
    ClaimDirectly,
    PromptTransferConfirmation,
    TransferIngressAndRevive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionIngressReviveFacts {
    pub role_uses_transferable_ingress: bool,
    pub target_is_current_ingress: bool,
    pub has_other_active_ingress: bool,
    pub confirm_transfer_ingress: bool,
}

// @table:decisions object=SessionIngressRevivePolicy module=execution_dag_op hit=unique
// Inputs: [role_uses_transferable_ingress, target_is_current_ingress, has_other_active_ingress, confirm_transfer_ingress]
pub const SESSION_INGRESS_REVIVE_POLICY_TABLE: &[FlagRow<SessionIngressReviveDecision, 4>] = &[
    FlagRow { when: [NOT, ANY, ANY, ANY], out: SessionIngressReviveDecision::ClaimDirectly },
    FlagRow { when: [IS, IS, ANY, ANY], out: SessionIngressReviveDecision::AlreadyCurrentIngress },
    FlagRow { when: [IS, NOT, NOT, ANY], out: SessionIngressReviveDecision::ClaimDirectly },
    FlagRow { when: [IS, NOT, IS, NOT], out: SessionIngressReviveDecision::PromptTransferConfirmation },
    FlagRow { when: [IS, NOT, IS, IS], out: SessionIngressReviveDecision::TransferIngressAndRevive },
];

pub fn evaluate_session_ingress_revive(
    facts: SessionIngressReviveFacts,
) -> SessionIngressReviveDecision {
    FlagRowPolicy { rules: SESSION_INGRESS_REVIVE_POLICY_TABLE }
        .decide([
            facts.role_uses_transferable_ingress,
            facts.target_is_current_ingress,
            facts.has_other_active_ingress,
            facts.confirm_transfer_ingress,
        ])
        .expect("exhaustive unique SessionIngressRevivePolicy table")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionChatIntakeIngressDecision {
    Allow,
    RequireTransferConfirmation,
    TransferIngressAndAllow,
    AllowSlashNewTransfer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionChatIntakeIngressFacts {
    pub role_uses_transferable_ingress: bool,
    pub target_is_current_ingress: bool,
    pub has_other_active_ingress: bool,
    pub confirm_transfer_ingress: bool,
    pub is_slash_new: bool,
}

// @table:decisions object=SessionChatIntakeIngress module=execution_dag_op hit=unique
// Inputs: [role_uses_transferable_ingress, target_is_current_ingress, has_other_active_ingress, confirm_transfer_ingress, is_slash_new]
pub const SESSION_CHAT_INTAKE_INGRESS_TABLE: &[FlagRow<SessionChatIntakeIngressDecision, 5>] = &[
    FlagRow { when: [ANY, ANY, ANY, ANY, IS], out: SessionChatIntakeIngressDecision::AllowSlashNewTransfer },
    FlagRow { when: [NOT, ANY, ANY, ANY, NOT], out: SessionChatIntakeIngressDecision::Allow },
    FlagRow { when: [IS, IS, ANY, ANY, NOT], out: SessionChatIntakeIngressDecision::Allow },
    FlagRow { when: [IS, NOT, NOT, ANY, NOT], out: SessionChatIntakeIngressDecision::Allow },
    FlagRow { when: [IS, NOT, IS, NOT, NOT], out: SessionChatIntakeIngressDecision::RequireTransferConfirmation },
    FlagRow { when: [IS, NOT, IS, IS, NOT], out: SessionChatIntakeIngressDecision::TransferIngressAndAllow },
];

pub fn evaluate_session_chat_intake_ingress(
    facts: SessionChatIntakeIngressFacts,
) -> SessionChatIntakeIngressDecision {
    FlagRowPolicy { rules: SESSION_CHAT_INTAKE_INGRESS_TABLE }
        .decide([
            facts.role_uses_transferable_ingress,
            facts.target_is_current_ingress,
            facts.has_other_active_ingress,
            facts.confirm_transfer_ingress,
            facts.is_slash_new,
        ])
        .expect("exhaustive unique SessionChatIntakeIngress table")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_four_tables_are_exhaustive_unique_partitions() {
        for role_ok in [false, true] {
            for is_sub in [false, true] {
                let d = FlagRowPolicy { rules: TASK_UPDATE_GOAL_PERMISSION_TABLE }
                    .decide([role_ok, is_sub]);
                assert!(d.is_ok(), "TASK_UPDATE_GOAL_PERMISSION_TABLE failed for [{role_ok}, {is_sub}]");
            }
        }
        for a in [false, true] {
            for b in [false, true] {
                for c in [false, true] {
                    for d in [false, true] {
                        for e in [false, true] {
                            let res = FlagRowPolicy { rules: SWARM_SEND_ROUTING_TABLE }
                                .decide([a, b, c, d, e]);
                            assert!(res.is_ok(), "SWARM_SEND_ROUTING_TABLE failed for [{a},{b},{c},{d},{e}]");
                            let p = FlagRowPolicy { rules: TURN_CONTEXT_INFLIGHT_PROJECTION_TABLE }
                                .decide([a, b, c, d, e]);
                            assert!(p.is_ok(), "TURN_CONTEXT_INFLIGHT_PROJECTION_TABLE failed for [{a},{b},{c},{d},{e}]");
                        }
                    }
                }
            }
        }
        for a in [false, true] {
            for b in [false, true] {
                for c in [false, true] {
                    for d in [false, true] {
                        let res = FlagRowPolicy { rules: PROJECT_INFLIGHT_TASK_CLASS_TABLE }
                            .decide([a, b, c, d]);
                        assert!(res.is_ok(), "PROJECT_INFLIGHT_TASK_CLASS_TABLE failed for [{a},{b},{c},{d}]");
                    }
                }
            }
        }
        for a in [false, true] {
            for b in [false, true] {
                for c in [false, true] {
                    let res = FlagRowPolicy { rules: GOAL_UPDATE_ADVISORY_POLICY_TABLE }
                        .decide([a, b, c]);
                    assert!(res.is_ok(), "GOAL_UPDATE_ADVISORY_POLICY_TABLE failed for [{a},{b},{c}]");
                }
            }
        }
        for a in [false, true] {
            for b in [false, true] {
                for c in [false, true] {
                    for d in [false, true] {
                        let rev = FlagRowPolicy { rules: SESSION_INGRESS_REVIVE_POLICY_TABLE }
                            .decide([a, b, c, d]);
                        assert!(rev.is_ok(), "SESSION_INGRESS_REVIVE_POLICY_TABLE failed for [{a},{b},{c},{d}]");
                        for e in [false, true] {
                            let intake = FlagRowPolicy { rules: SESSION_CHAT_INTAKE_INGRESS_TABLE }
                                .decide([a, b, c, d, e]);
                            assert!(intake.is_ok(), "SESSION_CHAT_INTAKE_INGRESS_TABLE failed for [{a},{b},{c},{d},{e}]");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn swarm_send_routing_table_fixes_self_task_id_with_implicit_target() {
        assert_eq!(
            evaluate_swarm_send_routing(SwarmSendRoutingFacts {
                has_task_id: true,
                task_id_is_self: true,
                has_to_agent_key: true,
                to_agent_differs_from_caller: true,
                to_agent_is_same_project_implicit: true,
            }),
            SwarmSendRouteDecision::RouteToSameProjectImplicitActiveTaskOrComm
        );
        assert_eq!(
            evaluate_swarm_send_routing(SwarmSendRoutingFacts {
                has_task_id: true,
                task_id_is_self: true,
                has_to_agent_key: false,
                to_agent_differs_from_caller: false,
                to_agent_is_same_project_implicit: false,
            }),
            SwarmSendRouteDecision::DenySelfSend
        );
        assert_eq!(
            evaluate_swarm_send_routing(SwarmSendRoutingFacts {
                has_task_id: true,
                task_id_is_self: true,
                has_to_agent_key: true,
                to_agent_differs_from_caller: true,
                to_agent_is_same_project_implicit: false,
            }),
            SwarmSendRouteDecision::RouteViaCommSend
        );
        assert_eq!(
            evaluate_swarm_send_routing(SwarmSendRoutingFacts {
                has_task_id: false,
                task_id_is_self: false,
                has_to_agent_key: true,
                to_agent_differs_from_caller: true,
                to_agent_is_same_project_implicit: true,
            }),
            SwarmSendRouteDecision::RouteToSameProjectImplicitActiveTaskOrComm
        );
    }

    #[test]
    fn goal_update_receipt_and_tail_digest_are_bounded_and_soft() {
        let tasks: Vec<InflightProjectTaskSummary> = (0..20)
            .map(|i| InflightProjectTaskSummary {
                task_id: format!("task-{i}"),
                agent_key: "proj-1:implicit".into(),
                role_label: if i == 0 { "implicit" } else { "worker" }.into(),
                status: "running".into(),
                title: format!("task title {i} {}", "x".repeat(120)),
                parent_task_id: (i != 0).then(|| "task-0".into()),
                is_implicit_root: i == 0,
                goal_id: (i == 0).then(|| "goal:A".into()),
                tags: if i == 0 { vec!["auth".into()] } else { Vec::new() },
                ticket_id: (i == 0).then(|| "tkt-0".into()),
                bug_ids: if i == 0 { vec!["BUG-0".into()] } else { Vec::new() },
            })
            .collect();
        let execs = vec![ActiveManagedExecSummary {
            job_id: "exec-1".into(),
            task_id: "task-1".into(),
            command_preview: "cargo test".repeat(40),
            status: "running".into(),
        }];
        let browsers = vec![ActiveBrowserSessionSummary {
            session_id: "br-1".into(),
            title: "Preview".into(),
            url: "http://localhost:3000".into(),
        }];
        let receipt = build_goal_update_receipt(
            "task-root",
            "replace",
            2,
            "New goal",
            &tasks,
            &execs,
            &browsers,
        );
        let serialized = serde_json::to_string_pretty(&receipt).unwrap();
        assert!(serialized.chars().count() < 12_000, "len={}", serialized.chars().count());
        assert_eq!(receipt["inflightTaskCount"], 20);
        assert_eq!(receipt["inflightTasks"].as_array().unwrap().len(), MAX_RECEIPT_INFLIGHT_TASKS);
        assert_eq!(receipt["inflightTasks"][0]["goalId"], "goal:A");
        assert_eq!(receipt["reconcileAdvisoryKind"], "SoftReplaceReconcileTasksAndResources");
        assert!(receipt["reconcileAdvisory"].as_str().unwrap().contains("未硬性中止"));

        let empty_receipt = build_goal_update_receipt("task-root", "append", 1, "T", &[], &[], &[]);
        assert!(empty_receipt.get("reconcileAdvisory").is_none());

        let digest = format_coordinator_inflight_tail_digest(
            TurnContextInflightProjectionMode::ProjectInflightWithGoalUpdateHint,
            &tasks,
        )
        .unwrap();
        assert!(digest.contains("<inflight-project-tasks count=\"20\">"));
        assert!(digest.contains("[goal:A | tags:auth | tkt:tkt-0 | bugs:BUG-0 | implicit | running]"));
        assert!(digest.contains("... (+12 more in swarm.list)"));
        assert!(digest.contains("<goal-update-check>"));
        assert!(digest.contains("update_goal"));
        assert!(digest.contains("confirmFullGoalPivot=true"));

        let with_traj = format_coordinator_inflight_tail_digest_with_trajectory(
            TurnContextInflightProjectionMode::GoalUpdateHintOnly,
            &[],
            Some("原始大目标锚点 (Root Goal): 全链路交付"),
        )
        .unwrap();
        assert!(with_traj.contains("原始大目标锚点 (Root Goal): 全链路交付"));
        assert!(with_traj.contains("【Steering 比对与任务表原子更新铁律】"));
        assert_eq!(
            format_coordinator_inflight_tail_digest(
                TurnContextInflightProjectionMode::LiveChildrenOnly,
                &tasks
            ),
            None
        );
    }

    #[test]
    fn session_ingress_revive_and_chat_intake_tables_enforce_single_ingress() {
        assert_eq!(
            evaluate_session_ingress_revive(SessionIngressReviveFacts {
                role_uses_transferable_ingress: true,
                target_is_current_ingress: false,
                has_other_active_ingress: true,
                confirm_transfer_ingress: false,
            }),
            SessionIngressReviveDecision::PromptTransferConfirmation
        );
        assert_eq!(
            evaluate_session_ingress_revive(SessionIngressReviveFacts {
                role_uses_transferable_ingress: true,
                target_is_current_ingress: false,
                has_other_active_ingress: true,
                confirm_transfer_ingress: true,
            }),
            SessionIngressReviveDecision::TransferIngressAndRevive
        );
        assert_eq!(
            evaluate_session_ingress_revive(SessionIngressReviveFacts {
                role_uses_transferable_ingress: true,
                target_is_current_ingress: true,
                has_other_active_ingress: true,
                confirm_transfer_ingress: false,
            }),
            SessionIngressReviveDecision::AlreadyCurrentIngress
        );
        assert_eq!(
            evaluate_session_chat_intake_ingress(SessionChatIntakeIngressFacts {
                role_uses_transferable_ingress: true,
                target_is_current_ingress: false,
                has_other_active_ingress: true,
                confirm_transfer_ingress: false,
                is_slash_new: false,
            }),
            SessionChatIntakeIngressDecision::RequireTransferConfirmation
        );
        assert_eq!(
            evaluate_session_chat_intake_ingress(SessionChatIntakeIngressFacts {
                role_uses_transferable_ingress: true,
                target_is_current_ingress: false,
                has_other_active_ingress: true,
                confirm_transfer_ingress: false,
                is_slash_new: true,
            }),
            SessionChatIntakeIngressDecision::AllowSlashNewTransfer
        );
        assert_eq!(
            evaluate_session_chat_intake_ingress(SessionChatIntakeIngressFacts {
                role_uses_transferable_ingress: true,
                target_is_current_ingress: false,
                has_other_active_ingress: true,
                confirm_transfer_ingress: true,
                is_slash_new: false,
            }),
            SessionChatIntakeIngressDecision::TransferIngressAndAllow
        );
    }
}
