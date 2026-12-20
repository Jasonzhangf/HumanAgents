use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchScopeKind {
    CrossProjectToExplicit,
    SameProjectToImplicitLeader,
    SameProjectReadonlySubagent,
    SameProjectWorkerSubagent,
}

impl DispatchScopeKind {
    pub fn from_route(route: &SwarmTopologyRoute) -> Result<Self, String> {
        match route {
            SwarmTopologyRoute::CrossProjectToTargetExplicit { .. } => {
                Ok(Self::CrossProjectToExplicit)
            }
            SwarmTopologyRoute::SameProjectHandoffToImplicitLeader { .. } => {
                Ok(Self::SameProjectToImplicitLeader)
            }
            SwarmTopologyRoute::SameProjectSpawnSubagent { subagent_role, .. } => {
                let row = appsdk_table_engine::find_rule(SUBAGENT_ROLE_DISPATCH_TABLE, |r| {
                    r.role == *subagent_role
                })
                .map_err(|code| {
                    format_agent_error(
                        AgentErrorCode::OperationFailed,
                        &format!("SUBAGENT_ROLE_DISPATCH_TABLE 规则冲突：{code}"),
                    )
                })?
                .ok_or_else(|| {
                    format_agent_error(
                        AgentErrorCode::InvalidInput,
                        &format!("未声明的子任务角色：{subagent_role:?}"),
                    )
                })?;
                if row.default_task_kind.is_some() {
                    Ok(Self::SameProjectReadonlySubagent)
                } else {
                    Ok(Self::SameProjectWorkerSubagent)
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchKindScope {
    TopLevel,
    ReadonlySubagent,
    WorkerSubagent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExplicitKindMatch {
    Absent,
    Consistent,
    InternalSubtaskManaged,
    ConflictsWithParentOrRole,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskKindSource {
    ExplicitTaskKind,
    ExplicitGateTier,
    SubagentRoleDefault,
    ParentTaskKind,
    BoundTicketKind,
    DefaultWork,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskKindRejectReason {
    ExplicitConflictsWithParentOrRole,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskKindSourceVerdict {
    Use(TaskKindSource),
    Reject(TaskKindRejectReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskKindSourceRule {
    pub scope: Option<DispatchKindScope>,
    pub explicit_match: ExplicitKindMatch,
    pub explicit_via_gate_tier: Option<bool>,
    pub has_parent_kind: Option<bool>,
    pub has_bound_ticket_kind: Option<bool>,
    pub verdict: TaskKindSourceVerdict,
}

// @table:decisions object=TaskKindSource module=task_dispatch
pub const TASK_KIND_SOURCE_TABLE: &[TaskKindSourceRule] = &[
    TaskKindSourceRule {
        scope: None,
        explicit_match: ExplicitKindMatch::ConflictsWithParentOrRole,
        explicit_via_gate_tier: None,
        has_parent_kind: None,
        has_bound_ticket_kind: None,
        verdict: TaskKindSourceVerdict::Reject(
            TaskKindRejectReason::ExplicitConflictsWithParentOrRole,
        ),
    },
    TaskKindSourceRule {
        scope: None,
        explicit_match: ExplicitKindMatch::Consistent,
        explicit_via_gate_tier: Some(false),
        has_parent_kind: None,
        has_bound_ticket_kind: None,
        verdict: TaskKindSourceVerdict::Use(TaskKindSource::ExplicitTaskKind),
    },
    TaskKindSourceRule {
        scope: None,
        explicit_match: ExplicitKindMatch::Consistent,
        explicit_via_gate_tier: Some(true),
        has_parent_kind: None,
        has_bound_ticket_kind: None,
        verdict: TaskKindSourceVerdict::Use(TaskKindSource::ExplicitGateTier),
    },
    TaskKindSourceRule {
        scope: Some(DispatchKindScope::ReadonlySubagent),
        explicit_match: ExplicitKindMatch::InternalSubtaskManaged,
        explicit_via_gate_tier: None,
        has_parent_kind: None,
        has_bound_ticket_kind: None,
        verdict: TaskKindSourceVerdict::Use(TaskKindSource::SubagentRoleDefault),
    },
    TaskKindSourceRule {
        scope: Some(DispatchKindScope::WorkerSubagent),
        explicit_match: ExplicitKindMatch::InternalSubtaskManaged,
        explicit_via_gate_tier: None,
        has_parent_kind: Some(true),
        has_bound_ticket_kind: None,
        verdict: TaskKindSourceVerdict::Use(TaskKindSource::ParentTaskKind),
    },
    TaskKindSourceRule {
        scope: Some(DispatchKindScope::TopLevel),
        explicit_match: ExplicitKindMatch::Absent,
        explicit_via_gate_tier: None,
        has_parent_kind: None,
        has_bound_ticket_kind: Some(true),
        verdict: TaskKindSourceVerdict::Use(TaskKindSource::BoundTicketKind),
    },
    TaskKindSourceRule {
        scope: Some(DispatchKindScope::TopLevel),
        explicit_match: ExplicitKindMatch::Absent,
        explicit_via_gate_tier: None,
        has_parent_kind: None,
        has_bound_ticket_kind: Some(false),
        verdict: TaskKindSourceVerdict::Use(TaskKindSource::DefaultWork),
    },
    TaskKindSourceRule {
        scope: Some(DispatchKindScope::ReadonlySubagent),
        explicit_match: ExplicitKindMatch::Absent,
        explicit_via_gate_tier: None,
        has_parent_kind: None,
        has_bound_ticket_kind: None,
        verdict: TaskKindSourceVerdict::Use(TaskKindSource::SubagentRoleDefault),
    },
    TaskKindSourceRule {
        scope: Some(DispatchKindScope::WorkerSubagent),
        explicit_match: ExplicitKindMatch::Absent,
        explicit_via_gate_tier: None,
        has_parent_kind: Some(true),
        has_bound_ticket_kind: None,
        verdict: TaskKindSourceVerdict::Use(TaskKindSource::ParentTaskKind),
    },
    TaskKindSourceRule {
        scope: Some(DispatchKindScope::WorkerSubagent),
        explicit_match: ExplicitKindMatch::Absent,
        explicit_via_gate_tier: None,
        has_parent_kind: Some(false),
        has_bound_ticket_kind: Some(true),
        verdict: TaskKindSourceVerdict::Use(TaskKindSource::BoundTicketKind),
    },
    TaskKindSourceRule {
        scope: Some(DispatchKindScope::WorkerSubagent),
        explicit_match: ExplicitKindMatch::Absent,
        explicit_via_gate_tier: None,
        has_parent_kind: Some(false),
        has_bound_ticket_kind: Some(false),
        verdict: TaskKindSourceVerdict::Use(TaskKindSource::DefaultWork),
    },
];

pub(crate) fn opt_eq<T: Copy + Eq>(rule: Option<T>, actual: T) -> bool {
    rule.is_none_or(|expected| expected == actual)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedDispatchKindAdmission {
    pub admission: &'static SwarmDispatchAdmissionRow,
    pub source: TaskKindSource,
}

/// Table-driven task-kind source & admission evaluation via `appsdk_table_engine::find_rule`.
/// Rejects fuzzy `"task"`, unknown kinds/tiers, explicit-vs-gateTier conflicts,
/// explicit-vs-parent/role conflicts, and rule-table conflicts fail-closed with zero side effects.
pub fn evaluate_dispatch_kind_admission_with_source_using_table(
    raw_task_kind: Option<&str>,
    raw_gate_tier: Option<&str>,
    subagent_role: Option<SubagentRole>,
    inherited_parent_kind: Option<TaskKind>,
    bound_active_ticket_kind: Option<&str>,
    source_rules: &[TaskKindSourceRule],
) -> Result<ResolvedDispatchKindAdmission, String> {
    let norm_task_kind = raw_task_kind.map(str::trim).filter(|s| !s.is_empty());
    let norm_gate_tier = raw_gate_tier.map(str::trim).filter(|s| !s.is_empty());

    let parsed_task_kind = match norm_task_kind {
        Some(raw) if raw.eq_ignore_ascii_case("task") => {
            return Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                "派发准入拒绝：严禁使用模糊类型 `task`；请明确指定 `simple` / `fast` / `search` / `discussion`（轻量免挂单）或 `bug` / `debug` / `feature` / `dev` / `work`（工程类须关联有效业务档案）。",
            ));
        }
        Some(raw) => {
            let row = try_lookup_admission_by_wire_kind(raw)
                .map_err(|code| {
                    format_agent_error(
                        AgentErrorCode::OperationFailed,
                        &format!("派发准入表规则冲突：{code}"),
                    )
                })?
                .ok_or_else(|| {
                    format_agent_error(
                        AgentErrorCode::InvalidInput,
                        &format!(
                            "派发准入拒绝：未知的任务类型 `{raw}`；仅支持 `simple` / `fast` / `search` / `discussion` / `bug` / `debug` / `feature` / `dev` / `work`。"
                        ),
                    )
                })?;
            Some(row)
        }
        None => None,
    };

    let parsed_gate_tier = match norm_gate_tier {
        Some(gt) if gt.eq_ignore_ascii_case("task") => {
            return Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                "派发准入拒绝：严禁使用模糊类型 `task`；请明确指定 `simple` / `fast` / `search` / `discussion`（轻量免挂单）或 `bug` / `debug` / `feature` / `dev` / `work`（工程类须关联有效业务档案）。",
            ));
        }
        Some(gt) => {
            let row = if let Some(tk) = resolve_gate_tier_task_kind(Some(gt)) {
                Some(lookup_admission_by_task_kind(tk))
            } else {
                try_lookup_admission_by_wire_kind(gt).map_err(|code| {
                    format_agent_error(
                        AgentErrorCode::OperationFailed,
                        &format!("派发准入表规则冲突：{code}"),
                    )
                })?
            };
            Some(row.ok_or_else(|| {
                format_agent_error(
                    AgentErrorCode::InvalidInput,
                    &format!(
                        "派发准入拒绝：未知的 gateTier `{gt}`（仅支持标准类型 simple / fast / search / discussion / bug / debug / feature / dev / work）。"
                    ),
                )
            })?)
        }
        None => None,
    };

    let role_default_kind = match subagent_role {
        Some(sr) => appsdk_table_engine::find_rule(SUBAGENT_ROLE_DISPATCH_TABLE, |r| r.role == sr)
            .map_err(|code| {
                format_agent_error(
                    AgentErrorCode::OperationFailed,
                    &format!("SUBAGENT_ROLE_DISPATCH_TABLE 规则冲突：{code}"),
                )
            })?
            .and_then(|r| r.default_task_kind),
        None => None,
    };
    let scope = match (subagent_role, role_default_kind) {
        (None, _) => DispatchKindScope::TopLevel,
        (Some(_), Some(_)) => DispatchKindScope::ReadonlySubagent,
        (Some(_), None) => DispatchKindScope::WorkerSubagent,
    };

    let parsed_bound_ticket = match bound_active_ticket_kind
        .map(str::trim)
        .filter(|k| !k.is_empty() && !k.eq_ignore_ascii_case("task"))
    {
        Some(tkt_kind) => try_lookup_admission_by_wire_kind(tkt_kind).map_err(|code| {
            format_agent_error(
                AgentErrorCode::OperationFailed,
                &format!("派发准入表规则冲突：{code}"),
            )
        })?,
        None => None,
    };

    let explicit_row = parsed_task_kind.or(parsed_gate_tier);
    let explicit_via_gate_tier = parsed_task_kind.is_none() && parsed_gate_tier.is_some();
    let explicit_match = match explicit_row {
        None => ExplicitKindMatch::Absent,
        Some(chosen) => match scope {
            DispatchKindScope::TopLevel => ExplicitKindMatch::Consistent,
            DispatchKindScope::ReadonlySubagent => {
                if role_default_kind.is_some_and(|rk| chosen.task_kind != rk) {
                    ExplicitKindMatch::InternalSubtaskManaged
                } else {
                    ExplicitKindMatch::Consistent
                }
            }
            DispatchKindScope::WorkerSubagent => match inherited_parent_kind {
                Some(pk) if chosen.task_kind == pk => ExplicitKindMatch::Consistent,
                Some(pk)
                    if chosen.task_kind.requires_plan_and_review()
                        && !pk.requires_plan_and_review() =>
                {
                    ExplicitKindMatch::ConflictsWithParentOrRole
                }
                Some(_) => ExplicitKindMatch::InternalSubtaskManaged,
                None => ExplicitKindMatch::Consistent,
            },
        },
    };

    let rule = appsdk_table_engine::find_rule(source_rules, |r| {
        opt_eq(r.scope, scope)
            && r.explicit_match == explicit_match
            && opt_eq(r.explicit_via_gate_tier, explicit_via_gate_tier)
            && opt_eq(r.has_parent_kind, inherited_parent_kind.is_some())
            && opt_eq(r.has_bound_ticket_kind, parsed_bound_ticket.is_some())
    })
    .map_err(|code| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            &format!("TASK_KIND_SOURCE_TABLE 规则冲突：{code}"),
        )
    })?
    .ok_or_else(|| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            "TASK_KIND_SOURCE_TABLE 无匹配规则（TABLE_NO_MATCH），拒绝静默兜底。",
        )
    })?;

    match rule.verdict {
        TaskKindSourceVerdict::Use(source) => {
            let admission = match source {
                TaskKindSource::ExplicitTaskKind => {
                    parsed_task_kind.expect("ExplicitTaskKind requires parsed_task_kind")
                }
                TaskKindSource::ExplicitGateTier => {
                    parsed_gate_tier.expect("ExplicitGateTier requires parsed_gate_tier")
                }
                TaskKindSource::SubagentRoleDefault => lookup_admission_by_task_kind(
                    role_default_kind.expect("SubagentRoleDefault requires role_default_kind"),
                ),
                TaskKindSource::ParentTaskKind => lookup_admission_by_task_kind(
                    inherited_parent_kind.expect("ParentTaskKind requires inherited_parent_kind"),
                ),
                TaskKindSource::BoundTicketKind => {
                    parsed_bound_ticket.expect("BoundTicketKind requires parsed_bound_ticket")
                }
                TaskKindSource::DefaultWork => lookup_admission_by_task_kind(TaskKind::Work),
            };
            Ok(ResolvedDispatchKindAdmission { admission, source })
        }
        TaskKindSourceVerdict::Reject(TaskKindRejectReason::ExplicitConflictsWithParentOrRole) => {
            let chosen = explicit_row.expect("conflict implies explicit row");
            match scope {
                DispatchKindScope::ReadonlySubagent => {
                    if chosen.task_kind.requires_plan_and_review()
                        && role_default_kind.is_some_and(|pk| !pk.requires_plan_and_review())
                    {
                        return Err(format_agent_error(
                            AgentErrorCode::SubticketRequiresEngineeringTicket,
                            &format!(
                                "[三层类别耦合拒绝] 派发类型冲突：只读子角色（planner/reviewer/auditor）固定为只读 Search 类别，严禁传入工程类 taskKind `{}`（{:?}）；请省略 taskKind（自动按只读角色默认 Search）或显式传 `search`（此拒绝来自只读子角色本身，而非继承自父任务）。",
                                chosen.wire_name, chosen.task_kind
                            ),
                        ));
                    }
                    Err(format_agent_error(
                        AgentErrorCode::InvalidInput,
                        &format!(
                            "只读子角色类型冲突：显式 taskKind `{}`（{:?}）与只读子角色默认类型 `{:?}` 冲突，请省略 taskKind 或显式传 `search`。",
                            chosen.wire_name, chosen.task_kind, role_default_kind
                        ),
                    ))
                }
                DispatchKindScope::WorkerSubagent => {
                    if chosen.task_kind.requires_plan_and_review()
                        && inherited_parent_kind.is_some_and(|pk| !pk.requires_plan_and_review())
                    {
                        return Err(format_agent_error(
                            AgentErrorCode::SubticketRequiresEngineeringTicket,
                            &format!(
                                "[三层类别耦合拒绝] 派发类型冲突：显式 taskKind `{}`（{:?}）与父任务类型 `{:?}` 冲突，禁止在轻量父任务下静默覆盖为工程类型。",
                                chosen.wire_name, chosen.task_kind, inherited_parent_kind
                            ),
                        ));
                    }
                    Err(format_agent_error(
                        AgentErrorCode::InvalidInput,
                        &format!(
                            "派发类型冲突：显式 taskKind `{}`（{:?}）与父任务继承类型 `{:?}` 冲突，请省略 taskKind 继承或保持一致。",
                            chosen.wire_name, chosen.task_kind, inherited_parent_kind
                        ),
                    ))
                }
                DispatchKindScope::TopLevel => {
                    unreachable!("top-level scope has no parent/role kind conflict");
                }
            }
        }
    }
}

pub fn evaluate_dispatch_kind_admission_with_source(
    raw_task_kind: Option<&str>,
    raw_gate_tier: Option<&str>,
    subagent_role: Option<SubagentRole>,
    inherited_parent_kind: Option<TaskKind>,
    bound_active_ticket_kind: Option<&str>,
) -> Result<ResolvedDispatchKindAdmission, String> {
    evaluate_dispatch_kind_admission_with_source_using_table(
        raw_task_kind,
        raw_gate_tier,
        subagent_role,
        inherited_parent_kind,
        bound_active_ticket_kind,
        TASK_KIND_SOURCE_TABLE,
    )
}

/// Evaluates dispatch kind classification strictly per Contract 3 using `TASK_KIND_SOURCE_TABLE`
/// and `SWARM_DISPATCH_ADMISSION_TABLE` via `appsdk_table_engine`.
pub fn evaluate_dispatch_kind_admission(
    raw_task_kind: Option<&str>,
    raw_gate_tier: Option<&str>,
    subagent_role: Option<SubagentRole>,
    inherited_parent_kind: Option<TaskKind>,
    bound_active_ticket_kind: Option<&str>,
) -> Result<&'static SwarmDispatchAdmissionRow, String> {
    evaluate_dispatch_kind_admission_with_source(
        raw_task_kind,
        raw_gate_tier,
        subagent_role,
        inherited_parent_kind,
        bound_active_ticket_kind,
    )
    .map(|resolved| resolved.admission)
}
