// @chip:circuit-pure
use ha_types::circuit_ops::{when, mux2_lazy, mux_opt_lazy};
use super::*;
use pipeline_runtime::operators::parse_gate;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestedSwarmRole {
    Lead,
    Subagent(SubagentRole),
}

/// Strict parser for `role` / `subagentRole` / `subagent_role`.
/// Ablates legacy synonym fallbacks (`"implementer"`, `"leader"`) and `.ok().or_else(...)` silent
/// downgrades: any unrecognized non-empty value fails closed before any side effect.
pub fn parse_swarm_spawn_role_strict(
    raw_role: Option<&str>,
) -> Result<Option<RequestedSwarmRole>, String> {
    let Some(trimmed) = parse_gate::first_non_empty(&[raw_role.as_deref()]) else {
        return Ok(None);
    };
    let lowered = trimmed.to_ascii_lowercase();
    let mut parsed = None;
    when(lowered == "lead", || parsed = Some(RequestedSwarmRole::Lead));
    when(lowered == "worker", || {
        parsed = Some(RequestedSwarmRole::Subagent(SubagentRole::Worker));
    });
    when(lowered == "reviewer", || {
        parsed = Some(RequestedSwarmRole::Subagent(SubagentRole::Reviewer));
    });
    when(lowered == "auditor", || {
        parsed = Some(RequestedSwarmRole::Subagent(SubagentRole::Auditor));
    });
    when(lowered == "tech_master", || {
        parsed = Some(RequestedSwarmRole::Subagent(SubagentRole::TechMaster));
    });
    parsed.map(Some).ok_or_else(|| {
        format_agent_error(
            AgentErrorCode::InvalidInput,
            &format!(
                "派发准入拒绝：非法或已废止的 Swarm 角色 `{lowered}`（仅允许 `lead` / `worker` / `reviewer` / `auditor` / `tech_master`，禁止同义词静默回退）。"
            ),
        )
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwarmTopologyRoute {
    /// Cross-project delegation: ONLY allowed from `Ceo` or `Explicit` to `<target_proj>:explicit`.
    /// Must create/reuse cross-project Ticket, keep `parent_task_id = None`, and never bind `linked_task_id` to shared Explicit session.
    CrossProjectToTargetExplicit {
        target_project_id: String,
        target_explicit_key: String,
    },
    /// Same-project execution handoff: `Explicit` (or `Ceo` in global project) hands off execution
    /// to `<project>:implicit` as the SOLE Swarm Leader for that task (0 synthetic tickets minted).
    SameProjectHandoffToImplicitLeader {
        project_id: String,
        implicit_leader_key: String,
    },
    /// Internal Swarm fan-out: `Implicit` Swarm Leader spawns leaf `Worker` / `Reviewer` / `Auditor`
    /// subtasks (0 subtickets minted, inheriting parent's business archive).
    SameProjectSpawnSubagent {
        project_id: String,
        assignee_agent_key: String,
        subagent_role: SubagentRole,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SameProjectSwarmCallerClass {
    ExplicitOrCeo,
    Implicit,
    TechMasterDirect,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SameProjectSwarmRoleVerdict {
    HandoffToImplicitLeader,
    SpawnSubagent(SubagentRole),
    RejectExplicitSubagentReviewRole,
    RejectImplicitNestedLead,
    RejectCallerRoleNotAllowed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SameProjectSwarmRoleAdmissionRow {
    pub caller_class: SameProjectSwarmCallerClass,
    pub requested_role: Option<Option<RequestedSwarmRole>>,
    pub verdict: SameProjectSwarmRoleVerdict,
}

// @table:decisions object=SameProjectSwarmRoleAdmission module=dispatch_policy_op
pub const SAME_PROJECT_SWARM_ROLE_ADMISSION_TABLE: &[SameProjectSwarmRoleAdmissionRow] = &[
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::ExplicitOrCeo,
        requested_role: Some(None),
        verdict: SameProjectSwarmRoleVerdict::HandoffToImplicitLeader,
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::ExplicitOrCeo,
        requested_role: Some(Some(RequestedSwarmRole::Lead)),
        verdict: SameProjectSwarmRoleVerdict::HandoffToImplicitLeader,
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::ExplicitOrCeo,
        requested_role: Some(Some(RequestedSwarmRole::Subagent(SubagentRole::Worker))),
        verdict: SameProjectSwarmRoleVerdict::SpawnSubagent(SubagentRole::Worker),
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::ExplicitOrCeo,
        requested_role: Some(Some(RequestedSwarmRole::Subagent(SubagentRole::TechMaster))),
        verdict: SameProjectSwarmRoleVerdict::HandoffToImplicitLeader,
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::ExplicitOrCeo,
        requested_role: Some(Some(RequestedSwarmRole::Subagent(SubagentRole::Reviewer))),
        verdict: SameProjectSwarmRoleVerdict::SpawnSubagent(SubagentRole::Reviewer),
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::ExplicitOrCeo,
        requested_role: Some(Some(RequestedSwarmRole::Subagent(SubagentRole::Auditor))),
        verdict: SameProjectSwarmRoleVerdict::RejectExplicitSubagentReviewRole,
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::Implicit,
        requested_role: Some(Some(RequestedSwarmRole::Lead)),
        verdict: SameProjectSwarmRoleVerdict::RejectImplicitNestedLead,
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::Implicit,
        requested_role: Some(None),
        verdict: SameProjectSwarmRoleVerdict::SpawnSubagent(SubagentRole::Worker),
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::Implicit,
        requested_role: Some(Some(RequestedSwarmRole::Subagent(SubagentRole::Worker))),
        verdict: SameProjectSwarmRoleVerdict::SpawnSubagent(SubagentRole::Worker),
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::Implicit,
        requested_role: Some(Some(RequestedSwarmRole::Subagent(SubagentRole::Reviewer))),
        verdict: SameProjectSwarmRoleVerdict::SpawnSubagent(SubagentRole::Reviewer),
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::Implicit,
        requested_role: Some(Some(RequestedSwarmRole::Subagent(SubagentRole::Auditor))),
        verdict: SameProjectSwarmRoleVerdict::SpawnSubagent(SubagentRole::Auditor),
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::Implicit,
        requested_role: Some(Some(RequestedSwarmRole::Subagent(SubagentRole::TechMaster))),
        verdict: SameProjectSwarmRoleVerdict::SpawnSubagent(SubagentRole::TechMaster),
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::TechMasterDirect,
        requested_role: Some(Some(RequestedSwarmRole::Lead)),
        verdict: SameProjectSwarmRoleVerdict::SpawnSubagent(SubagentRole::Worker),
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::TechMasterDirect,
        requested_role: Some(None),
        verdict: SameProjectSwarmRoleVerdict::SpawnSubagent(SubagentRole::Worker),
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::TechMasterDirect,
        requested_role: Some(Some(RequestedSwarmRole::Subagent(SubagentRole::Worker))),
        verdict: SameProjectSwarmRoleVerdict::SpawnSubagent(SubagentRole::Worker),
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::TechMasterDirect,
        requested_role: Some(Some(RequestedSwarmRole::Subagent(SubagentRole::Reviewer))),
        verdict: SameProjectSwarmRoleVerdict::SpawnSubagent(SubagentRole::Reviewer),
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::TechMasterDirect,
        requested_role: Some(Some(RequestedSwarmRole::Subagent(SubagentRole::Auditor))),
        verdict: SameProjectSwarmRoleVerdict::SpawnSubagent(SubagentRole::Auditor),
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::TechMasterDirect,
        requested_role: Some(Some(RequestedSwarmRole::Subagent(SubagentRole::TechMaster))),
        verdict: SameProjectSwarmRoleVerdict::SpawnSubagent(SubagentRole::TechMaster),
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::Other,
        requested_role: None,
        verdict: SameProjectSwarmRoleVerdict::RejectCallerRoleNotAllowed,
    },
];

/// Evaluates caller authority, single-Swarm-Leader discipline (Contract 2), and cross-project
/// encapsulation (Contract 1) before any ticket/task side effect.
pub fn evaluate_swarm_role_and_target_admission(
    caller_holder: &str,
    caller_subagent_role: Option<SubagentRole>,
    caller_is_design_member: bool,
    caller_project_id: Option<&str>,
    explicit_to_agent_key: Option<&str>,
    raw_requested_role: Option<&str>,
) -> Result<SwarmTopologyRoute, String> {
    let caller_canonical = parse_canonical_agent_key(caller_holder).map_err(|e| {
        format_agent_error(
            AgentErrorCode::InvalidInput,
            &format!("调用方身份 `{caller_holder}` 非法：{e}"),
        )
    })?;
    let caller_profile = resolve_role_profile_id(
        caller_canonical.role,
        caller_subagent_role,
        caller_is_design_member,
        false,
    );

    let requested_role = parse_swarm_spawn_role_strict(raw_requested_role)?;
    let caller_proj_norm = caller_project_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| canonical_project_id(s).to_string())
        .unwrap_or_else(|| caller_canonical.project_id.clone());

    let target_canonical = mux_opt_lazy(
        parse_gate::first_non_empty(&[explicit_to_agent_key.as_deref()]),
        |raw_to| {
            parse_canonical_agent_key(raw_to)
                .map(Some)
                .map_err(|e| {
                    format_agent_error(
                        AgentErrorCode::InvalidInput,
                        &format!("目标 toAgentKey `{raw_to}` 非法：{e}"),
                    )
                })
        },
        || Ok(None),
    )?;

    let bad_ceo_target = target_canonical
        .as_ref()
        .is_some_and(|tc| tc.role == ConsoleAgentRole::Ceo && !tc.is_global);
    let Some(()) = (!bad_ceo_target).then_some(()) else {
        let tc = target_canonical.as_ref().expect("checked CEO target");
        return Err(format_agent_error(
            AgentErrorCode::InvalidInput,
            &format!(
                "非法目标 `{}`：CEO 仅存在于全局作用域 {}。",
                tc.canonical,
                ha_types::DEFAULT_CEO_AGENT_KEY
            ),
        ));
    };

    let target_proj_norm = target_canonical
        .as_ref()
        .map(|tc| tc.project_id.clone())
        .unwrap_or_else(|| caller_proj_norm.clone());
    let is_cross_project = !target_proj_norm.is_empty() && target_proj_norm != caller_proj_norm;

    let Some(()) = (!is_cross_project).then_some(()) else {
        let external_inbound_denied = target_canonical.as_ref().is_some_and(|tc| {
            let target_scope = lookup_role_scope_and_tool(resolve_role_profile_id(
                tc.role,
                None,
                false,
                false,
            ));
            !target_scope.external_inbound_allowed
        });
        let Some(()) = (!external_inbound_denied).then_some(()) else {
            let tc = target_canonical.as_ref().expect("checked denied target");
            let expected_exp = default_explicit_agent_for_project(&target_proj_norm);
            return Err(format_agent_error(
                AgentErrorCode::CrossProjectAccessDenied,
                &format!(
                    "跨项目封装红线：外部禁止直接访问或派发其他项目的内部角色（{}），跨项目委托只能发往目标项目显式入口（{expected_exp}）。",
                    tc.canonical
                ),
            ));
        };
        let Some(()) = (caller_profile != RoleProfileId::Implicit).then_some(()) else {
            return Err(format_agent_error(
                AgentErrorCode::CrossProjectAccessDenied,
                "跨项目封装红线（跨项目元任务递归拦截）：Implicit Swarm Leader 仅负责本项目内部执行编排，禁止跨项目派发；跨项目诉求请交回 Explicit / CEO 委托。",
            ));
        };
        let delegated_subagent = matches!(requested_role, Some(RequestedSwarmRole::Subagent(_)));
        let Some(()) = (!delegated_subagent).then_some(()) else {
            return Err(format_agent_error(
                AgentErrorCode::CrossProjectAccessDenied,
                "跨项目封装红线：跨项目委托只能交由目标项目 Explicit 接单分诊，禁止跨项目直接指定内部 worker / reviewer / auditor 子角色。",
            ));
        };
        return Ok(SwarmTopologyRoute::CrossProjectToTargetExplicit {
            target_explicit_key: default_explicit_agent_for_project(&target_proj_norm),
            target_project_id: target_proj_norm,
        });
    };

    // Same-project routing:
    let effective_proj = mux2_lazy(
        target_proj_norm.is_empty(),
        || DEFAULT_GLOBAL_PROJECT_ID.to_string(),
        || target_proj_norm,
    );
    let mut caller_class = SameProjectSwarmCallerClass::Other;
    when(
        matches!(
            caller_profile,
            RoleProfileId::Explicit | RoleProfileId::Ceo
        ),
        || caller_class = SameProjectSwarmCallerClass::ExplicitOrCeo,
    );
    when(
        matches!(caller_profile, RoleProfileId::Implicit),
        || caller_class = SameProjectSwarmCallerClass::Implicit,
    );
    when(
        matches!(caller_profile, RoleProfileId::TechMasterRole),
        || caller_class = SameProjectSwarmCallerClass::TechMasterDirect,
    );
    let rule = appsdk_table_engine::find_rule(SAME_PROJECT_SWARM_ROLE_ADMISSION_TABLE, |r| {
        r.caller_class == caller_class
            && r.requested_role
                .is_none_or(|expected| expected == requested_role)
    })
    .map_err(|code| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            &format!("SAME_PROJECT_SWARM_ROLE_ADMISSION_TABLE 规则冲突：{code}"),
        )
    })?
    .ok_or_else(|| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            "SAME_PROJECT_SWARM_ROLE_ADMISSION_TABLE 无匹配规则（TABLE_NO_MATCH）。",
        )
    })?;

    let mut outcome: Result<SwarmTopologyRoute, String> =
        Err("SAME_PROJECT_SWARM_ROLE_ADMISSION_TABLE produced unhandled verdict".to_string());
    when(
        matches!(
            rule.verdict,
            SameProjectSwarmRoleVerdict::HandoffToImplicitLeader
        ),
        || {
            let invalid_handoff_target = target_canonical.as_ref().is_some_and(|tc| {
                !matches!(
                    tc.role,
                    ConsoleAgentRole::Implicit
                        | ConsoleAgentRole::Explicit
                        | ConsoleAgentRole::Ceo
                )
            });
            let leader_key = default_implicit_agent_for_project(&effective_proj);
            let invalid_target_error = target_canonical
                .as_ref()
                .filter(|tc| {
                    !matches!(
                        tc.role,
                        ConsoleAgentRole::Implicit
                            | ConsoleAgentRole::Explicit
                            | ConsoleAgentRole::Ceo
                    )
                })
                .map(|tc| {
                    format_agent_error(
                        AgentErrorCode::RoleToolNotAllowed,
                        &format!(
                            "同项目移交目标非法：Explicit / CEO 同项目执行移交只能面向本项目唯一 Swarm Leader（{leader_key}），禁止投递给 `{}`。",
                            tc.canonical
                        ),
                    )
                });
            outcome = mux2_lazy(
                invalid_handoff_target,
                || Err(invalid_target_error.expect("invalid target checked")),
                || {
                    Ok(SwarmTopologyRoute::SameProjectHandoffToImplicitLeader {
                        implicit_leader_key: leader_key,
                        project_id: effective_proj.clone(),
                    })
                },
            );
        },
    );
    when(
        matches!(
            rule.verdict,
            SameProjectSwarmRoleVerdict::RejectExplicitSubagentReviewRole
        ),
        || {
            outcome = Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                "同项目派发拒绝：Explicit / CEO 禁止直接指定深审只读角色 `auditor`（仅允许直接派生 `worker` / `reviewer` 实现 2 跳闭环）。如需独立深度审计，请省略 `role` 交由本项目 Implicit Lead 编排派生 `auditor`。",
            ));
        },
    );
    when(
        matches!(
            rule.verdict,
            SameProjectSwarmRoleVerdict::RejectImplicitNestedLead
        ),
        || {
            outcome = Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                "Swarm 拓扑深度限制：Implicit 已是当前工程任务唯一 Swarm Leader，严禁嵌套派生下级 `lead`（禁止 Lead -> Lead 套娃）；请直接派生 `worker` / `reviewer` / `auditor` / `tech_master` 子任务。",
            ));
        },
    );
    when(
        matches!(
            rule.verdict,
            SameProjectSwarmRoleVerdict::SpawnSubagent(_)
        ),
        || {
            let SameProjectSwarmRoleVerdict::SpawnSubagent(sub_role) = rule.verdict else {
                return;
            };
            let target_role = mux2_lazy(
                caller_class == SameProjectSwarmCallerClass::TechMasterDirect,
                || ConsoleAgentRole::TechMaster,
                || ConsoleAgentRole::Implicit,
            );
            let target_agent_key = agent_key_for_project(&effective_proj, target_role);
            let mismatch_error = target_canonical
                .as_ref()
                .filter(|tc| tc.role != target_role)
                .map(|tc| {
                    format_agent_error(
                        AgentErrorCode::RoleToolNotAllowed,
                        &format!(
                            "内部子任务只能在 `{target_agent_key}` 执行域内运行，禁止通过 swarm.spawn 反向派发给 `{}`（如需向上汇报或跨项目请求请通过 turn.end / ask.agent）。",
                            tc.canonical
                        ),
                    )
                });
            outcome = mismatch_error.map_or_else(
                || {
                    Ok(SwarmTopologyRoute::SameProjectSpawnSubagent {
                        assignee_agent_key: target_agent_key,
                        project_id: effective_proj,
                        subagent_role: sub_role,
                    })
                },
                Err,
            );
        },
    );
    when(
        matches!(
            rule.verdict,
            SameProjectSwarmRoleVerdict::RejectCallerRoleNotAllowed
        ),
        || {
            outcome = Err(format_agent_error(
                AgentErrorCode::RoleToolNotAllowed,
                "当前角色无权调用 swarm.spawn / task.create 派生子任务，请由主流程完成。",
            ));
        },
    );
    outcome
}

#[cfg(test)]
mod q2_two_hop_flattening_tests {
    use super::*;

    #[test]
    fn explicit_coordinator_spawns_worker_and_reviewer_directly_while_preserving_implicit_isolation() {
        // 2-hop default: `<project>:explicit` directly spawns Worker and Reviewer (omitted or local :implicit target).
        for raw_to in [None, Some("demo:implicit")] {
            let worker_route = evaluate_swarm_role_and_target_admission(
                "demo:explicit",
                None,
                false,
                Some("demo"),
                raw_to,
                Some("worker"),
            )
            .expect("explicit should directly spawn worker");
            assert_eq!(
                worker_route,
                SwarmTopologyRoute::SameProjectSpawnSubagent {
                    project_id: "demo".to_string(),
                    assignee_agent_key: "demo:implicit".to_string(),
                    subagent_role: SubagentRole::Worker,
                }
            );

            let reviewer_route = evaluate_swarm_role_and_target_admission(
                "demo:explicit",
                None,
                false,
                Some("demo"),
                raw_to,
                Some("reviewer"),
            )
            .expect("explicit should directly spawn reviewer");
            assert_eq!(
                reviewer_route,
                SwarmTopologyRoute::SameProjectSpawnSubagent {
                    project_id: "demo".to_string(),
                    assignee_agent_key: "demo:implicit".to_string(),
                    subagent_role: SubagentRole::Reviewer,
                }
            );
        }

        // Omitting role or passing "lead" still delegates to `:implicit` for large multi-subgraph orchestration.
        for raw_role in [None, Some("lead")] {
            let lead_route = evaluate_swarm_role_and_target_admission(
                "demo:explicit",
                None,
                false,
                Some("demo"),
                None,
                raw_role,
            )
            .expect("explicit omitting role should hand off to implicit leader");
            assert_eq!(
                lead_route,
                SwarmTopologyRoute::SameProjectHandoffToImplicitLeader {
                    project_id: "demo".to_string(),
                    implicit_leader_key: "demo:implicit".to_string(),
                }
            );
        }

        // Deep audit role (`auditor`) stays delegated via `:implicit`.
        let auditor_err = evaluate_swarm_role_and_target_admission(
            "demo:explicit",
            None,
            false,
            Some("demo"),
            None,
            Some("auditor"),
        )
        .expect_err("explicit must not direct-spawn auditor");
        assert!(auditor_err.contains("auditor"), "unexpected error: {auditor_err}");

        // Cross-project `:implicit` isolation MUST remain strictly denied (HTTP 403 / CrossProjectAccessDenied).
        for (caller, target) in [
            ("demo:explicit", "other:implicit"),
            ("global:ceo", "other:implicit"),
            ("demo:implicit", "other:implicit"),
        ] {
            let err = evaluate_swarm_role_and_target_admission(
                caller,
                None,
                false,
                Some(if caller == "global:ceo" { "global" } else { "demo" }),
                Some(target),
                Some("worker"),
            )
            .expect_err("cross-project implicit must remain rejected");
            assert!(
                err.contains("CrossProjectAccessDenied") || err.contains("跨项目"),
                "expected cross-project denial for {caller} -> {target}, got: {err}"
            );
        }

        // Cross-project direct subagent role specification to `:explicit` also stays denied.
        let cross_worker_err = evaluate_swarm_role_and_target_admission(
            "demo:explicit",
            None,
            false,
            Some("demo"),
            Some("other:explicit"),
            Some("worker"),
        )
        .expect_err("cross-project direct worker spawn must be rejected");
        assert!(
            cross_worker_err.contains("CrossProjectAccessDenied")
                || cross_worker_err.contains("跨项目"),
            "unexpected error: {cross_worker_err}"
        );
    }

    #[test]
    fn admission_table_has_no_ambiguous_or_missing_rows() {
        let roles = [
            None,
            Some(RequestedSwarmRole::Lead),
            Some(RequestedSwarmRole::Subagent(SubagentRole::Worker)),
            Some(RequestedSwarmRole::Subagent(SubagentRole::Reviewer)),
            Some(RequestedSwarmRole::Subagent(SubagentRole::Auditor)),
            Some(RequestedSwarmRole::Subagent(SubagentRole::TechMaster)),
        ];
        for caller_class in [
            SameProjectSwarmCallerClass::ExplicitOrCeo,
            SameProjectSwarmCallerClass::Implicit,
            SameProjectSwarmCallerClass::TechMasterDirect,
            SameProjectSwarmCallerClass::Other,
        ] {
            for requested_role in roles {
                let rule = appsdk_table_engine::find_rule(
                    SAME_PROJECT_SWARM_ROLE_ADMISSION_TABLE,
                    |r| {
                        r.caller_class == caller_class
                            && r.requested_role
                                .is_none_or(|expected| expected == requested_role)
                    },
                )
                .expect("table rules must be disjoint");
                assert!(
                    rule.is_some(),
                    "missing rule for caller_class={caller_class:?} role={requested_role:?}"
                );
            }
        }
    }

    #[test]
    fn tech_master_non_worker_dispatches_workers_even_for_lead_and_leaves_stay_blocked() {
        for (caller_holder, caller_sub) in [
            ("demo:tech_master", None),
            ("demo:explicit", Some(SubagentRole::TechMaster)),
        ] {
            for raw_role in [None, Some("worker"), Some("lead")] {
                let route = evaluate_swarm_role_and_target_admission(
                    caller_holder,
                    caller_sub,
                    false,
                    Some("demo"),
                    None,
                    raw_role,
                )
                .expect("non-worker TechMaster must dispatch worker");
                assert_eq!(
                    route,
                    SwarmTopologyRoute::SameProjectSpawnSubagent {
                        project_id: "demo".to_string(),
                        assignee_agent_key: "demo:tech_master".to_string(),
                        subagent_role: SubagentRole::Worker,
                    },
                    "caller={caller_holder} sub={caller_sub:?} raw_role={raw_role:?}"
                );
            }
        }

        for leaf_sub in [SubagentRole::Worker, SubagentRole::TechMaster] {
            let err = evaluate_swarm_role_and_target_admission(
                "demo:implicit",
                Some(leaf_sub),
                false,
                Some("demo"),
                None,
                Some("worker"),
            )
            .expect_err("leaf subagent must remain blocked from spawning workers");
            assert!(
                err.contains("无权") || err.contains("RoleToolNotAllowed"),
                "unexpected leaf error for {leaf_sub:?}: {err}"
            );
        }
    }
}
