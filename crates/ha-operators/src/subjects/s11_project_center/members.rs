// @chip:circuit-pure
use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use pipeline_runtime::ontology::Effect;
use super::*;
use pipeline_runtime::operators::{cmp, logic, mux};

// ---------------------------------------------------------------------------
// 4. Circuit 2 (`S11MemberDualStatus`):
//    AggregateManagementMemberLoad -> RankExecutionMemberDualStatus
// ---------------------------------------------------------------------------

/// Compact hot input port (`8` bytes `<= 64` bytes) for `S11MemberDualStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectMemberStatusRequest {
    pub exec_member_limit: usize,
}

impl Default for ProjectMemberStatusRequest {
    fn default() -> Self {
        Self {
            exec_member_limit: 24,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ManagementMemberProjection {
    pub management: Vec<Value>,
    pub exec_member_limit: usize,
}

#[derive(Debug, Clone)]
pub struct AdmittedProjectMembers {
    pub members: Value,
}

fn aggregate_management_member_load(
    ctx: &ProjectCenterReadContext,
    req: ProjectMemberStatusRequest,
) -> Result<ManagementMemberProjection, String> {
    let topo = ctx.indexed_topology();
    let mgmt_keys: Vec<(String, &'static str, &'static str, bool)> =
        is_global_project(&ctx.project_id)
            .then(|| {
                let live = ctx
                    .agent_live_map
                    .get(DEFAULT_CEO_AGENT_KEY)
                    .copied()
                    .unwrap_or(true);
                vec![(
                    DEFAULT_CEO_AGENT_KEY.to_string(),
                    "ceo",
                    "CEO (全局经理)",
                    live,
                )]
            })
            .unwrap_or_else(|| {
                let exp_live = ctx
                    .agent_live_map
                    .get(&ctx.default_explicit)
                    .copied()
                    .unwrap_or(true);
                let imp_live = ctx
                    .agent_live_map
                    .get(&ctx.default_implicit)
                    .copied()
                    .unwrap_or(true);
                vec![
                    (
                        ctx.default_explicit.clone(),
                        "explicit",
                        "项目经理 (Explicit)",
                        exp_live,
                    ),
                    (
                        ctx.default_implicit.clone(),
                        "implicit",
                        "执行负责人 (Implicit)",
                        imp_live,
                    ),
                ]
            });

    let mut management = Vec::with_capacity(mgmt_keys.len());
    for (akey, role_str, display_title, is_live) in mgmt_keys {
        let own_tasks: Vec<&ProjectCenterTaskEntry> = ctx
            .tasks
            .iter()
            .filter(|pt| {
                pt.snapshot.subagent_role.is_none()
                    && (pt.snapshot.agent_key.as_deref() == Some(akey.as_str())
                        || pt.snapshot.current_owner.as_deref() == Some(akey.as_str()))
            })
            .collect();
        let active_owned_count = own_tasks
            .iter()
            .filter(|pt| {
                topo.computed[&pt.snapshot.task_id].board_col != ProjectCenterBoardColumn::Done
            })
            .count();
        let delegated_count = ctx
            .tasks
            .iter()
            .filter(|pt| {
                topo.computed[&pt.snapshot.task_id].board_col != ProjectCenterBoardColumn::Done
                    && (pt.snapshot.creator_id.as_deref() == Some(akey.as_str())
                        || pt.snapshot.manager_id.as_deref() == Some(akey.as_str()))
                    && (pt.snapshot.subagent_role.is_some()
                        || pt.snapshot.agent_key.as_deref() != Some(akey.as_str()))
            })
            .count();
        let pending_acceptance_count = ctx
            .tasks
            .iter()
            .filter(|pt| {
                topo.computed[&pt.snapshot.task_id].board_col
                    == ProjectCenterBoardColumn::PendingReview
                    && (pt.snapshot.manager_id.as_deref() == Some(akey.as_str())
                        || pt.snapshot.creator_id.as_deref() == Some(akey.as_str())
                        || pt.snapshot.current_owner.as_deref() == Some(akey.as_str()))
            })
            .count();

        let rep = own_tasks
            .iter()
            .find(|pt| ctx.active_set.contains(&pt.snapshot.task_id))
            .or_else(|| {
                own_tasks.iter().find(|pt| {
                    topo.computed[&pt.snapshot.task_id].board_col
                        == ProjectCenterBoardColumn::PendingReview
                })
            })
            .or_else(|| {
                own_tasks.iter().find(|pt| {
                    topo.computed[&pt.snapshot.task_id].board_col
                        == ProjectCenterBoardColumn::Pending
                })
            })
            .or_else(|| own_tasks.first())
            .copied();

        let in_active_pool = own_tasks
            .iter()
            .any(|pt| ctx.active_set.contains(&pt.snapshot.task_id));
        let has_ever_run = own_tasks.iter().any(|pt| task_has_ever_run(&pt.snapshot));
        let business_status = rep
            .map(|pt| Ok(topo.computed[&pt.snapshot.task_id].business_status))
            .unwrap_or_else(|| {
                evaluate_member_business_status(MemberBusinessStatusFacts {
                    has_task: false,
                    is_closed: false,
                    status: TaskStatus::Created,
                    has_unsatisfied_dependency: false,
                    awaits_review: false,
                    has_error: false,
                })
            })?;
        let runtime_status = evaluate_member_runtime_status(MemberRuntimeStatusFacts {
            agent_offline: !is_live,
            in_active_pool,
            has_ever_run,
        })?;
        let last_activity_at = own_tasks
            .iter()
            .map(|pt| {
                mux::mux2(
                    !pt.last_activity_at.is_empty(),
                    pt.last_activity_at.as_str(),
                    pt.snapshot.updated_at.as_str(),
                )
            })
            .max()
            .map(ToString::to_string);

        management.push(json!({
            "agentKey": akey,
            "role": role_str,
            "displayTitle": display_title,
            "activeOwnedCount": active_owned_count,
            "delegatedCount": delegated_count,
            "pendingAcceptanceCount": pending_acceptance_count,
            "businessStatus": business_status,
            "runtimeStatus": runtime_status,
            "lastActivityAt": last_activity_at,
        }));
    }

    Ok(ManagementMemberProjection {
        management,
        exec_member_limit: req.exec_member_limit.clamp(1, 200),
    })
}

fn rank_execution_member_dual_status(
    ctx: &ProjectCenterReadContext,
    mgmt: ManagementMemberProjection,
) -> Result<AdmittedProjectMembers, String> {
    let topo = ctx.indexed_topology();
    let mut exec_tasks: Vec<&ProjectCenterTaskEntry> = ctx
        .tasks
        .iter()
        .filter(|pt| {
            pt.snapshot.subagent_role.is_some()
                || pt
                    .snapshot
                    .agent_key
                    .as_deref()
                    .map(|k| {
                        let role = ConsoleAgentRole::from_agent_key(k);
                        logic::or3(
                            cmp::eq(role, ConsoleAgentRole::Patrol),
                            cmp::eq(role, ConsoleAgentRole::Auditor),
                            cmp::eq(role, ConsoleAgentRole::TechMaster),
                        )
                    })
                    .unwrap_or(false)
        })
        .collect();

    exec_tasks.sort_by(|a, b| {
        let a_col = topo.computed[&a.snapshot.task_id].board_col;
        let b_col = topo.computed[&b.snapshot.task_id].board_col;
        let rank = |col: ProjectCenterBoardColumn, tid: &str| -> u8 {
            let column_rank = mux::mux2(
                cmp::eq(col, ProjectCenterBoardColumn::InProgress),
                4u8,
                mux::mux2(
                    cmp::eq(col, ProjectCenterBoardColumn::PendingReview),
                    3u8,
                    mux::mux2(cmp::eq(col, ProjectCenterBoardColumn::Pending), 2u8, 1u8),
                ),
            );
            mux::mux2(ctx.active_set.contains(tid), 5u8, column_rank)
        };
        rank(b_col, &b.snapshot.task_id)
            .cmp(&rank(a_col, &a.snapshot.task_id))
            .then_with(|| b.snapshot.updated_at.cmp(&a.snapshot.updated_at))
            .then_with(|| a.snapshot.task_id.cmp(&b.snapshot.task_id))
    });

    let mut seen_exec_members: HashSet<(String, &'static str)> = HashSet::new();
    let execution: Vec<Value> = exec_tasks
        .into_iter()
        .filter(|pt| {
            let s = &pt.snapshot;
            let agent_key = s
                .agent_key
                .as_deref()
                .or(s.current_owner.as_deref())
                .unwrap_or(&ctx.default_implicit);
            let role = shared_task_card_summary(s).role_label;
            seen_exec_members.insert((agent_key.to_string(), role))
        })
        .take(mgmt.exec_member_limit)
        .map(|pt| {
            let s = &pt.snapshot;
            let cf = &topo.computed[&s.task_id];
            let agent_key = s
                .agent_key
                .as_deref()
                .or(s.current_owner.as_deref())
                .unwrap_or(&ctx.default_implicit);
            let role = shared_task_card_summary(s).role_label;
            let is_active_task = cf.board_col != ProjectCenterBoardColumn::Done;
            let progress = pt.current_progress();
            let last_act = mux::mux2_owned(
                !pt.last_activity_at.is_empty(),
                Some(pt.last_activity_at.clone()),
                mux::mux2_owned(!s.updated_at.is_empty(), Some(s.updated_at.clone()), None),
            );
            json!({
                "agentKey": agent_key,
                "role": role,
                "taskId": s.task_id,
                "taskTitle": s.title,
                "currentTaskId": is_active_task.then_some(s.task_id.as_str()),
                "currentTaskTitle": is_active_task.then_some(s.title.as_str()),
                "writeScope": s.write_scope,
                "scope": s.write_scope,
                "waitingReason": cf.waiting_reason,
                "latestProgress": progress,
                "lastProgress": progress,
                "businessStatus": cf.business_status,
                "runtimeStatus": cf.runtime_status,
                "lastActivityAt": last_act,
            })
        })
        .collect();

    Ok(AdmittedProjectMembers {
        members: json!({
            "management": mgmt.management,
            "execution": execution,
        }),
    })
}

pub const CHIP_CHAIN_S11_MEMBER_DUAL_STATUS: ChipChainSpec<2> = ChipChainSpec::new(
    "S11MemberDualStatus",
    "project_member_status_request",
    "admitted_project_members",
    [
        ChipStepSpec::new("AggregateManagementMemberLoad", "project_member_status_request", "management_member_projection", Effect::Pure),
        ChipStepSpec::new("RankExecutionMemberDualStatus", "management_member_projection", "admitted_project_members", Effect::Pure),
    ],
);

/// Compile-time wired S11 Project Center dual Business/Runtime member status chip (`S11MemberDualStatus`).

pub fn s11_member_dual_status(
) -> impl CompositeChip<ProjectCenterReadContext, ProjectMemberStatusRequest, AdmittedProjectMembers> {
    Chain2::new(
        &CHIP_CHAIN_S11_MEMBER_DUAL_STATUS,
        aggregate_management_member_load,
        rank_execution_member_dual_status,
    )
}
