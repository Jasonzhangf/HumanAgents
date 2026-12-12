use super::{ok_json, BoxToolFuture, KernelToolCtx};
use crate::KernelRuntime;
use ha_types::{BugRecord, BugStatus, TicketStatus, DEFAULT_GLOBAL_PROJECT_ID};
use serde_json::{json, Value};

fn project_bug_with_ops(rec: &BugRecord) -> Value {
    let ops = ha_operators::fsm::enabled_bug_operations(rec);
    let mut val = json!(rec);
    if let Some(obj) = val.as_object_mut() {
        obj.insert("availableOperations".into(), json!(ops));
    }
    val
}

impl KernelRuntime {
    /// Delegates directly to Direction A's `ha_operators::fsm::validate_dispatch_archive_facts`
    /// (zero second archive validation implementation).
    pub(crate) fn validate_dispatch_bug_ids(
        &self,
        target_proj: &str,
        expected_bug_kind: Option<ha_types::BugKind>,
        raw_bug_ids: &[String],
        require_non_empty: bool,
        kind_label: &str,
    ) -> Result<Vec<String>, String> {
        use ha_operators::fsm::{
            lookup_admission_by_wire_kind, validate_dispatch_archive_facts, ArchiveRequirement,
            CanonicalDispatchKind, DispatchBugFact, DispatchReviewPolicy,
            SwarmDispatchAdmissionRow,
        };
        let synthetic_row = SwarmDispatchAdmissionRow {
            canonical_kind: match (require_non_empty, &expected_bug_kind) {
                (false, _) => CanonicalDispatchKind::Fast,
                (true, Some(ha_types::BugKind::Bug)) => CanonicalDispatchKind::Bug,
                (true, Some(ha_types::BugKind::Feature)) => CanonicalDispatchKind::Feature,
                (true, None) => CanonicalDispatchKind::Work,
            },
            wire_name: match (require_non_empty, &expected_bug_kind) {
                (false, _) => "fast",
                (true, Some(ha_types::BugKind::Bug)) => "bug",
                (true, Some(ha_types::BugKind::Feature)) => "feature",
                (true, None) => "work",
            },
            task_kind: ha_types::TaskKind::Work,
            archive_requirement: match (require_non_empty, expected_bug_kind) {
                (false, _) => ArchiveRequirement::None,
                (true, Some(ha_types::BugKind::Bug)) => ArchiveRequirement::ActiveBug,
                (true, Some(ha_types::BugKind::Feature)) => ArchiveRequirement::ActiveFeature,
                (true, None) => ArchiveRequirement::ActiveBugOrFeature,
            },
            review_policy: if require_non_empty {
                DispatchReviewPolicy::RequiredAlways
            } else {
                DispatchReviewPolicy::Exempt
            },
        };
        let admission = lookup_admission_by_wire_kind(kind_label).unwrap_or(&synthetic_row);
        let mut cleaned: Vec<String> = Vec::new();
        let mut resolved_facts: Vec<DispatchBugFact> = Vec::new();
        let mut missing_ids: Vec<String> = Vec::new();
        for raw in raw_bug_ids {
            let s = raw.trim();
            if !s.is_empty() && !cleaned.iter().any(|x| x == s) {
                cleaned.push(s.to_string());
                match self.get_bug(s) {
                    Some(b) => resolved_facts.push(DispatchBugFact {
                        bug_id: b.bug_id,
                        project_id: b.project_id,
                        kind: b.kind,
                        is_closed_like: b.status.is_closed_like(),
                    }),
                    None => missing_ids.push(s.to_string()),
                }
            }
        }
        validate_dispatch_archive_facts(target_proj, admission, &resolved_facts, &missing_ids)
    }
}

pub(super) fn op_ticket_create(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        struct TicketCreateDagCtx {
            target_proj: String,
            assignee: Option<String>,
            caller_proj_early: String,
            kind_norm: String,
            policy: Option<ha_operators::fsm::TicketKindPolicy>,
            title: String,
            effective_desc: String,
            bug_ids: Vec<String>,
            remote_plan: Option<(String, Option<String>, Option<String>, Value)>,
            output: Option<Value>,
            rejection: Option<String>,
        }
        let mut tctx = TicketCreateDagCtx {
            target_proj: ctx
                .args
                .trimmed("projectId")
                .or(ctx.snap.project_id.as_deref())
                .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID)
                .to_string(),
            assignee: ctx.args.trimmed("assigneeAgentKey").map(String::from),
            caller_proj_early: ha_types::project_id_from_agent_key(ctx.holder).to_string(),
            kind_norm: String::new(),
            policy: None,
            title: String::new(),
            effective_desc: ctx.args.str_or("description", "").to_string(),
            bug_ids: Vec::new(),
            remote_plan: None,
            output: None,
            rejection: None,
        };

        ha_operators::fsm::execute_dag_sync(
            &ha_operators::fsm::TICKET_LIFECYCLE_DAG,
            &mut tctx,
            |node, tctx| -> Result<Option<ha_operators::fsm::TicketLifecycleBranch>, String> {
                match node {
                    ha_operators::fsm::TicketLifecycleNode::ValidateTicketInputAndScope => {
                        if let Some(ref req_assignee) = tctx.assignee {
                            let target_proj_early =
                                ha_types::project_id_from_agent_key(req_assignee);
                            let is_cross_proj = !target_proj_early.is_empty()
                                && target_proj_early != tctx.caller_proj_early;
                            if is_cross_proj
                                && !ha_operators::fsm::lookup_role_policy_for_key(
                                    req_assignee,
                                    None,
                                    false,
                                )
                                .external_inbound_allowed
                            {
                                let explicit_key =
                                    ha_types::default_explicit_agent_for_project(target_proj_early);
                                tctx.rejection = Some(ha_operators::fsm::format_agent_error(
                                    ha_operators::fsm::AgentErrorCode::CrossProjectAccessDenied,
                                    &format!(
                                        "跨项目封装红线：跨项目 Ticket 只能挂单到目标项目的显式 Agent（{explicit_key}），禁止直接指派给对方隐式 Agent（{req_assignee}）。"
                                    ),
                                ));
                                return Ok(Some(
                                    ha_operators::fsm::TicketLifecycleBranch::Rejected,
                                ));
                            }
                        }
                        let Some(title) = ctx.args.trimmed("title") else {
                            tctx.rejection = Some(ha_operators::fsm::format_agent_error(
                                ha_operators::fsm::AgentErrorCode::InvalidInput,
                                "派发契约拒绝：ticket.create 缺少必填字段 title。",
                            ));
                            return Ok(Some(ha_operators::fsm::TicketLifecycleBranch::Rejected));
                        };
                        tctx.title = title.to_string();
                        tctx.kind_norm = ctx.args.trimmed_or("kind", "").to_ascii_lowercase();
                        Ok(Some(ha_operators::fsm::TicketLifecycleBranch::Next))
                    }
                    ha_operators::fsm::TicketLifecycleNode::EvaluateTicketFsmAndGuards => {
                        let policy = match ha_operators::fsm::classify_ticket_dispatch_kind(
                            &tctx.kind_norm,
                        ) {
                            Ok(p) => p,
                            Err(msg) => {
                                tctx.rejection = Some(msg);
                                return Ok(Some(
                                    ha_operators::fsm::TicketLifecycleBranch::Rejected,
                                ));
                            }
                        };
                        let raw_bug_ids = ctx.args.str_vec("bugIds");
                        let bug_ids = match ctx.rt.validate_dispatch_bug_ids(
                            &tctx.target_proj,
                            policy.expected_bug_kind.clone(),
                            &raw_bug_ids,
                            policy.require_bug_ids,
                            &tctx.kind_norm,
                        ) {
                            Ok(ids) => ids,
                            Err(msg) => {
                                tctx.rejection = Some(msg);
                                return Ok(Some(
                                    ha_operators::fsm::TicketLifecycleBranch::Rejected,
                                ));
                            }
                        };
                        tctx.policy = Some(policy);
                        tctx.bug_ids = bug_ids;
                        Ok(Some(ha_operators::fsm::TicketLifecycleBranch::Next))
                    }
                    ha_operators::fsm::TicketLifecycleNode::CommitTicketMutation => {
                        let is_cross_proj_tkt = !tctx.target_proj.is_empty()
                            && ha_types::canonical_project_id(&tctx.target_proj)
                                != tctx.caller_proj_early;
                        let holder_dispatch_policy = ha_operators::fsm::lookup_task_dispatch_policy(
                            ha_operators::fsm::resolve_role_profile_id(
                                ha_types::ConsoleAgentRole::from_agent_key(ctx.holder),
                                ctx.snap.subagent_role,
                                ctx.snap.is_design_member(),
                                false,
                            ),
                        );
                        let parent_tkt_for_remote = if is_cross_proj_tkt
                            && !holder_dispatch_policy.can_forward_cross_project_parent_ticket
                        {
                            None
                        } else {
                            ctx.snap.ticket_id.as_deref()
                        };
                        if let Some((remote_dev_id, remote_dev_name)) =
                            ctx.rt.remote_machine_for_project(&tctx.target_proj)
                        {
                            let bug_ctx = ctx.rt.format_bugs_context_for_ticket(&tctx.bug_ids);
                            let default_remote_assignee = format!("remote:{remote_dev_id}");
                            let local_origin_tkt = ctx
                                .rt
                                .mint_dispatch_ticket_with_bugs(
                                    &tctx.target_proj,
                                    parent_tkt_for_remote,
                                    &tctx.title,
                                    &tctx.effective_desc,
                                    ctx.holder,
                                    Some(ctx.task_id),
                                    tctx.assignee
                                        .as_deref()
                                        .unwrap_or(default_remote_assignee.as_str()),
                                    None,
                                    &tctx.bug_ids,
                                )
                                .ok()
                                .map(|t| t.ticket_id);
                            let (ws_id, ws_name, ws_cwd, proj_name) = ctx
                                .rt
                                .read_state()
                                .workspaces
                                .workspaces
                                .iter()
                                .find_map(|w| {
                                    w.projects
                                        .iter()
                                        .find(|p| p.id == tctx.target_proj)
                                        .map(|p| {
                                            (
                                                Some(w.id.clone()),
                                                Some(w.name.clone()),
                                                Some(w.cwd.clone()),
                                                Some(p.name.clone()),
                                            )
                                        })
                                })
                                .unwrap_or((None, None, None, None));
                            let payload = json!({
                                "projectId": tctx.target_proj,
                                "workspaceId": ws_id,
                                "workspaceName": ws_name,
                                "workspaceCwd": ws_cwd,
                                "projectName": proj_name,
                                "kind": tctx.kind_norm,
                                "title": tctx.title,
                                "description": tctx.effective_desc,
                                "bugIds": tctx.bug_ids,
                                "bugContext": bug_ctx,
                                "assigneeAgentKey": tctx.assignee,
                                "fromAgentKey": ctx.holder,
                                "fromTaskId": ctx.task_id,
                                "originTicketId": local_origin_tkt,
                            });
                            tctx.remote_plan = Some((
                                remote_dev_id,
                                remote_dev_name,
                                local_origin_tkt,
                                payload,
                            ));
                            return Ok(Some(
                                ha_operators::fsm::TicketLifecycleBranch::RemotePlanned,
                            ));
                        }
                        match ctx.rt.create_structured_ticket_with_bugs(
                            &tctx.target_proj,
                            &tctx.kind_norm,
                            &tctx.title,
                            &tctx.effective_desc,
                            tctx.assignee.as_deref(),
                            ctx.holder,
                            Some(ctx.task_id),
                            &tctx.bug_ids,
                        ) {
                            Ok(rec) => {
                                tctx.output = Some(json!({
                                    "created": true,
                                    "ticket": ctx.rt.project_single_ticket(&rec),
                                    "nextActionHint": "Ticket 已派发给目标项目，下游回传 summary 或需裁决时框架会自动唤醒你。如当前无其他立即可处理事项，建议直接调用 turn.end(outcome=\"succeeded\", summary=\"...\") 进入 IDLE 状态以随时承接新项目，无需原地 sleep 轮询等待。"
                                }));
                                Ok(Some(ha_operators::fsm::TicketLifecycleBranch::Next))
                            }
                            Err(e) => {
                                tctx.rejection = Some(e.to_string());
                                Ok(Some(ha_operators::fsm::TicketLifecycleBranch::Rejected))
                            }
                        }
                    }
                    ha_operators::fsm::TicketLifecycleNode::FinalizeTicketLifecycle => Ok(None),
                }
            },
        )?;

        if let Some(err) = tctx.rejection {
            return Err(err);
        }
        if let Some((remote_dev_id, remote_dev_name, local_origin_tkt, payload)) = tctx.remote_plan
        {
            let res = ctx
                .rt
                .send_remote_envelope(&remote_dev_id, "ticket.create", payload, "durable_queue")
                .await
                .map_err(|e| {
                    ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::OperationFailed,
                        &format!("跨机器 Ticket 投递到 {remote_dev_id} 失败：{e}"),
                    )
                })?;
            return ok_json(json!({
                "created": res.ok,
                "remote": true,
                "originTicketId": local_origin_tkt,
                "targetMachineId": remote_dev_id,
                "targetMachineName": remote_dev_name,
                "delivery": res,
                "nextActionHint": "跨机器 Ticket 已派发，目标节点完成回传后框架会自动唤醒你。如当前无其他立即可处理事项，建议调用 turn.end(outcome=\"succeeded\", summary=\"...\") 进入 IDLE 状态以随时承接新项目，无需原地轮询等待。",
            }));
        }
        ok_json(tctx.output.unwrap_or_else(|| json!({ "created": true })))
    })
}

pub(super) fn op_bug_search(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let target_proj = ctx
        .args
        .trimmed("projectId")
        .or(ctx.snap.project_id.as_deref());
    let query = ctx.args.str_or("query", "");
    let kind = ctx.args.trimmed("kind").map(ha_types::BugKind::parse_loose);
    let include_closed = ctx.args.bool_or("includeClosed", true);
    let bugs = ctx.rt.search_bugs(target_proj, query, kind, include_closed);
    let projected_bugs: Vec<Value> = bugs.iter().map(project_bug_with_ops).collect();
    ok_json(json!({
        "projectId": target_proj,
        "query": query,
        "includeClosed": include_closed,
        "count": projected_bugs.len(),
        "bugs": projected_bugs,
    }))
}

pub(super) fn op_bug_create(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    struct BugCreateDagCtx<'a> {
        target_proj: Option<&'a str>,
        kind: ha_types::BugKind,
        norm_severity: String,
        is_blocking_bug: bool,
        title: &'a str,
        output: Option<Value>,
        rejection: Option<String>,
    }
    let norm_severity = ha_types::normalize_bug_severity(ctx.args.trimmed("severity"));
    let mut bctx = BugCreateDagCtx {
        target_proj: ctx
            .args
            .trimmed("projectId")
            .or(ctx.snap.project_id.as_deref()),
        kind: ha_types::BugKind::parse_loose(ctx.args.trimmed_or("kind", "bug")),
        is_blocking_bug: ha_types::is_blocking_bug_severity(Some(&norm_severity)),
        norm_severity,
        title: ctx.args.str_or("title", "").trim(),
        output: None,
        rejection: None,
    };

    ha_operators::fsm::execute_dag_sync(
        &ha_operators::fsm::BUG_LIFECYCLE_DAG,
        &mut bctx,
        |node, bctx| -> Result<Option<ha_operators::fsm::BugLifecycleBranch>, String> {
            match node {
                ha_operators::fsm::BugLifecycleNode::ValidateBugInputAndScope => {
                    if bctx.title.is_empty() {
                        bctx.rejection = Some(ha_operators::fsm::format_agent_error(
                            ha_operators::fsm::AgentErrorCode::InvalidInput,
                            "title is required for bug.create（请提供非空标题）",
                        ));
                        return Ok(Some(ha_operators::fsm::BugLifecycleBranch::Rejected));
                    }
                    if let Some(pid) = bctx.target_proj {
                        if !ha_types::is_global_project(pid) && !ctx.rt.project_exists(pid) {
                            bctx.rejection = Some(ha_operators::fsm::format_agent_error(
                                ha_operators::fsm::AgentErrorCode::ResourceNotFound,
                                &format!("目标项目不存在：{pid}，无法创建 Bug/Feature"),
                            ));
                            return Ok(Some(ha_operators::fsm::BugLifecycleBranch::Rejected));
                        }
                    }
                    Ok(Some(ha_operators::fsm::BugLifecycleBranch::Next))
                }
                ha_operators::fsm::BugLifecycleNode::EvaluateBugFsmOrDedupe => {
                    Ok(Some(ha_operators::fsm::BugLifecycleBranch::Next))
                }
                ha_operators::fsm::BugLifecycleNode::CommitBugMutation => {
                    match ctx.rt.create_bug(
                        bctx.target_proj,
                        bctx.kind.clone(),
                        bctx.title,
                        ctx.args.str_or("description", ""),
                        Some(&bctx.norm_severity),
                        ctx.args.trimmed("source"),
                        ctx.args.str_vec("tags"),
                        ctx.args.str_vec("evidence"),
                        ctx.holder,
                    ) {
                        Ok(rec) => {
                            let hint = if bctx.is_blocking_bug {
                                "该 Bug 为 P0/P1 阻断级，已入账。仅当其直接阻断当前主线交付时才处理或上报裁决。"
                            } else {
                                "该 Bug 为非 P0/P1（不阻断主线），已入账留痕；请立即继续当前主线任务，严禁为该旁支 Bug 中断主线或另开修复子任务。"
                            };
                            bctx.output = Some(json!({
                                "created": true,
                                "severity": bctx.norm_severity,
                                "blocking": bctx.is_blocking_bug,
                                "bug": project_bug_with_ops(&rec),
                                "nextActionHint": hint,
                            }));
                            Ok(Some(ha_operators::fsm::BugLifecycleBranch::Next))
                        }
                        Err(e) => {
                            bctx.rejection = Some(e.to_string());
                            Ok(Some(ha_operators::fsm::BugLifecycleBranch::Rejected))
                        }
                    }
                }
                ha_operators::fsm::BugLifecycleNode::FinalizeBugLifecycle => Ok(None),
            }
        },
    )?;

    if let Some(err) = bctx.rejection {
        return Err(err);
    }
    ok_json(bctx.output.unwrap_or_else(|| json!({ "created": true })))
}

pub(super) fn op_bug_reopen(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    struct BugReopenDagCtx<'a> {
        bug_id: &'a str,
        reason: &'a str,
        output: Option<Value>,
        rejection: Option<String>,
    }
    let mut bctx = BugReopenDagCtx {
        bug_id: ctx.args.trimmed_or("bugId", ""),
        reason: ctx.args.str_or("reason", ""),
        output: None,
        rejection: None,
    };

    ha_operators::fsm::execute_dag_sync(
        &ha_operators::fsm::BUG_LIFECYCLE_DAG,
        &mut bctx,
        |node, bctx| -> Result<Option<ha_operators::fsm::BugLifecycleBranch>, String> {
            match node {
                ha_operators::fsm::BugLifecycleNode::ValidateBugInputAndScope => {
                    if bctx.bug_id.is_empty() {
                        bctx.rejection = Some(ha_operators::fsm::format_agent_error(
                            ha_operators::fsm::AgentErrorCode::InvalidInput,
                            "bug.reopen 必须提供非空 bugId",
                        ));
                        return Ok(Some(ha_operators::fsm::BugLifecycleBranch::Rejected));
                    }
                    Ok(Some(ha_operators::fsm::BugLifecycleBranch::Next))
                }
                ha_operators::fsm::BugLifecycleNode::EvaluateBugFsmOrDedupe => {
                    Ok(Some(ha_operators::fsm::BugLifecycleBranch::Next))
                }
                ha_operators::fsm::BugLifecycleNode::CommitBugMutation => {
                    match ctx.rt.reopen_bug(
                        bctx.bug_id,
                        bctx.reason,
                        ctx.args.trimmed("evidence"),
                        ctx.args.trimmed("source"),
                        ctx.holder,
                    ) {
                        Ok(rec) => {
                            bctx.output =
                                Some(json!({ "reopened": true, "bug": project_bug_with_ops(&rec) }));
                            Ok(Some(ha_operators::fsm::BugLifecycleBranch::Next))
                        }
                        Err(e) => {
                            bctx.rejection = Some(e.to_string());
                            Ok(Some(ha_operators::fsm::BugLifecycleBranch::Rejected))
                        }
                    }
                }
                ha_operators::fsm::BugLifecycleNode::FinalizeBugLifecycle => Ok(None),
            }
        },
    )?;

    if let Some(err) = bctx.rejection {
        return Err(err);
    }
    ok_json(bctx.output.unwrap_or_else(|| json!({ "reopened": true })))
}

pub(super) fn op_bug_update(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    struct BugUpdateDagCtx<'a> {
        bug_id: &'a str,
        requested_status: Option<BugStatus>,
        output: Option<Value>,
        rejection: Option<String>,
    }
    let mut bctx = BugUpdateDagCtx {
        bug_id: ctx.args.trimmed_or("bugId", ""),
        requested_status: None,
        output: None,
        rejection: None,
    };

    ha_operators::fsm::execute_dag_sync(
        &ha_operators::fsm::BUG_LIFECYCLE_DAG,
        &mut bctx,
        |node, bctx| -> Result<Option<ha_operators::fsm::BugLifecycleBranch>, String> {
            match node {
                ha_operators::fsm::BugLifecycleNode::ValidateBugInputAndScope => {
                    if bctx.bug_id.is_empty() {
                        bctx.rejection = Some(ha_operators::fsm::format_agent_error(
                            ha_operators::fsm::AgentErrorCode::InvalidInput,
                            "bug.update 必须提供非空 bugId",
                        ));
                        return Ok(Some(ha_operators::fsm::BugLifecycleBranch::Rejected));
                    }
                    bctx.requested_status = match ctx.args.raw("status") {
                        None | Some(Value::Null) => None,
                        Some(v) => {
                            let Some(raw) = v.as_str().map(str::trim) else {
                                bctx.rejection = Some(ha_operators::fsm::format_agent_error(
                                    ha_operators::fsm::AgentErrorCode::InvalidInput,
                                    "bug.update 非法 status 参数：必须为合法状态字符串（open | in_progress | resolved | closed | reopened）。",
                                ));
                                return Ok(Some(ha_operators::fsm::BugLifecycleBranch::Rejected));
                            };
                            if raw.is_empty() {
                                None
                            } else {
                                let Some(parsed) = BugStatus::parse_loose(raw) else {
                                    bctx.rejection = Some(ha_operators::fsm::format_agent_error(
                                        ha_operators::fsm::AgentErrorCode::InvalidInput,
                                        &format!(
                                            "bug.update 拒绝静默忽略未知 status：`{raw}`（允许值：open | in_progress | resolved | closed | reopened）。"
                                        ),
                                    ));
                                    return Ok(Some(
                                        ha_operators::fsm::BugLifecycleBranch::Rejected,
                                    ));
                                };
                                Some(parsed)
                            }
                        }
                    };
                    Ok(Some(ha_operators::fsm::BugLifecycleBranch::Next))
                }
                ha_operators::fsm::BugLifecycleNode::EvaluateBugFsmOrDedupe => {
                    Ok(Some(ha_operators::fsm::BugLifecycleBranch::Next))
                }
                ha_operators::fsm::BugLifecycleNode::CommitBugMutation => {
                    match ctx.rt.update_bug(
                        bctx.bug_id,
                        bctx.requested_status.clone(),
                        ctx.args.str("note"),
                        ctx.args.str("evidence"),
                        ctx.args.str("resolution"),
                        ctx.args.trimmed("linkedTicketId"),
                        ctx.holder,
                    ) {
                        Ok(rec) => {
                            bctx.output =
                                Some(json!({ "updated": true, "bug": project_bug_with_ops(&rec) }));
                            Ok(Some(ha_operators::fsm::BugLifecycleBranch::Next))
                        }
                        Err(e) => {
                            bctx.rejection = Some(e.to_string());
                            Ok(Some(ha_operators::fsm::BugLifecycleBranch::Rejected))
                        }
                    }
                }
                ha_operators::fsm::BugLifecycleNode::FinalizeBugLifecycle => Ok(None),
            }
        },
    )?;

    if let Some(err) = bctx.rejection {
        return Err(err);
    }
    ok_json(bctx.output.unwrap_or_else(|| json!({ "updated": true })))
}

pub(super) fn op_ticket_list(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let target_proj = ctx
        .args
        .trimmed("projectId")
        .or(ctx.snap.project_id.as_deref());
    let structured = ctx.rt.list_structured_tickets(target_proj);
    let projected_tickets: Vec<Value> = structured
        .iter()
        .map(|t| ctx.rt.project_single_ticket(t))
        .collect();
    let legacy = target_proj
        .map(|p| ctx.rt.list_project_tickets(p))
        .unwrap_or_default();
    ok_json(json!({
        "projectId": target_proj,
        "tickets": projected_tickets,
        "boardTickets": legacy
    }))
}

pub(super) fn op_ticket_update(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    struct TicketUpdateDagCtx<'a> {
        ticket_id: &'a str,
        requested_status: Option<TicketStatus>,
        output: Option<Value>,
        rejection: Option<String>,
    }
    let mut tctx = TicketUpdateDagCtx {
        ticket_id: ctx.args.trimmed_or("ticketId", ""),
        requested_status: None,
        output: None,
        rejection: None,
    };

    ha_operators::fsm::execute_dag_sync(
        &ha_operators::fsm::TICKET_LIFECYCLE_DAG,
        &mut tctx,
        |node, tctx| -> Result<Option<ha_operators::fsm::TicketLifecycleBranch>, String> {
            match node {
                ha_operators::fsm::TicketLifecycleNode::ValidateTicketInputAndScope => {
                    if tctx.ticket_id.is_empty() {
                        tctx.rejection = Some(ha_operators::fsm::format_agent_error(
                            ha_operators::fsm::AgentErrorCode::InvalidInput,
                            "ticket.update 必须提供非空 ticketId",
                        ));
                        return Ok(Some(ha_operators::fsm::TicketLifecycleBranch::Rejected));
                    }
                    tctx.requested_status = match ctx.args.raw("status") {
                        None | Some(Value::Null) => None,
                        Some(v) => {
                            let Some(raw) = v.as_str().map(str::trim) else {
                                tctx.rejection = Some(ha_operators::fsm::format_agent_error(
                                    ha_operators::fsm::AgentErrorCode::InvalidInput,
                                    "ticket.update 非法 status 参数：必须为合法状态字符串（open | triaged | in_progress | resolved | rejected）。",
                                ));
                                return Ok(Some(
                                    ha_operators::fsm::TicketLifecycleBranch::Rejected,
                                ));
                            };
                            if raw.is_empty() {
                                None
                            } else {
                                match serde_json::from_value::<TicketStatus>(Value::String(
                                    raw.to_ascii_lowercase(),
                                )) {
                                    Ok(st) if st != TicketStatus::Unknown => Some(st),
                                    _ => {
                                        tctx.rejection = Some(ha_operators::fsm::format_agent_error(
                                            ha_operators::fsm::AgentErrorCode::InvalidInput,
                                            &format!(
                                                "ticket.update 拒绝未知 status：`{raw}`（严禁落入 Unknown 静默回退；允许值：open | triaged | in_progress | resolved | rejected）。"
                                            ),
                                        ));
                                        return Ok(Some(
                                            ha_operators::fsm::TicketLifecycleBranch::Rejected,
                                        ));
                                    }
                                }
                            }
                        }
                    };
                    Ok(Some(ha_operators::fsm::TicketLifecycleBranch::Next))
                }
                ha_operators::fsm::TicketLifecycleNode::EvaluateTicketFsmAndGuards => {
                    Ok(Some(ha_operators::fsm::TicketLifecycleBranch::Next))
                }
                ha_operators::fsm::TicketLifecycleNode::CommitTicketMutation => {
                    match ctx.rt.update_structured_ticket(
                        tctx.ticket_id,
                        ctx.holder,
                        tctx.requested_status,
                        ctx.args.str("linkedTaskId"),
                        ctx.args.str("note"),
                    ) {
                        Ok(rec) => {
                            tctx.output = Some(
                                json!({ "updated": true, "ticket": ctx.rt.project_single_ticket(&rec) }),
                            );
                            Ok(Some(ha_operators::fsm::TicketLifecycleBranch::Next))
                        }
                        Err(e) => {
                            tctx.rejection = Some(e.to_string());
                            Ok(Some(ha_operators::fsm::TicketLifecycleBranch::Rejected))
                        }
                    }
                }
                ha_operators::fsm::TicketLifecycleNode::FinalizeTicketLifecycle => Ok(None),
            }
        },
    )?;

    if let Some(err) = tctx.rejection {
        return Err(err);
    }
    ok_json(tctx.output.unwrap_or_else(|| json!({ "updated": true })))
}

pub(super) fn op_ticket_resolve(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    finish_ticket(ctx, false)
}

pub(super) fn op_ticket_reject(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    finish_ticket(ctx, true)
}

fn finish_ticket(ctx: &KernelToolCtx<'_>, rejected: bool) -> Result<String, String> {
    struct TicketFinishDagCtx<'a> {
        tid: &'a str,
        res_text: &'a str,
        delivery_outcome: Option<ha_types::DeliveryOutcome>,
        ticket_review_receipt_id: Option<String>,
        output: Option<Value>,
        rejection: Option<String>,
    }
    let parsed_do = match ctx.args.trimmed("deliveryOutcome") {
        Some(raw) => Some(ha_types::DeliveryOutcome::parse_loose(raw).ok_or_else(|| {
            ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::InvalidInput,
                &format!("非法 deliveryOutcome `{raw}`。"),
            )
        })?),
        None => None,
    };
    let keys: &[&str] = if rejected {
        &["summary", "reason", "resolution"]
    } else {
        &["summary", "resolution", "reason"]
    };
    let mut tctx = TicketFinishDagCtx {
        tid: ctx.args.trimmed_or("ticketId", ""),
        res_text: ctx.args.alias_trimmed(keys).unwrap_or(""),
        delivery_outcome: parsed_do,
        ticket_review_receipt_id: None,
        output: None,
        rejection: None,
    };

    ha_operators::fsm::execute_dag_sync(
        &ha_operators::fsm::TICKET_LIFECYCLE_DAG,
        &mut tctx,
        |node, tctx| -> Result<Option<ha_operators::fsm::TicketLifecycleBranch>, String> {
            match node {
                ha_operators::fsm::TicketLifecycleNode::ValidateTicketInputAndScope => {
                    if ctx.snap.subagent_role.is_some() {
                        tctx.rejection = Some(ha_operators::fsm::format_agent_error(
                            ha_operators::fsm::AgentErrorCode::RoleToolNotAllowed,
                            "权限契约拒绝：内部叶子子任务（Worker / Planner / Reviewer / Auditor）严禁直接调用 ticket.resolve 或 ticket.reject 推进父级入站 Ticket 进入终态；请通过 turn.end 将执行/审查结果交回父任务，由持有协作承诺的父任务统一验收结案。",
                        ));
                        return Ok(Some(ha_operators::fsm::TicketLifecycleBranch::Rejected));
                    }
                    if tctx.tid.is_empty() {
                        tctx.rejection = Some(ha_operators::fsm::format_agent_error(
                            ha_operators::fsm::AgentErrorCode::InvalidInput,
                            "交还 Ticket 必须提供非空 ticketId",
                        ));
                        return Ok(Some(ha_operators::fsm::TicketLifecycleBranch::Rejected));
                    }
                    if tctx.res_text.is_empty() {
                        tctx.rejection = Some(ha_operators::fsm::format_agent_error(
                            ha_operators::fsm::AgentErrorCode::MissingRequiredSummary,
                            "交还 Ticket 必须携带非空 summary / resolution 字段，严禁空摘要结案。",
                        ));
                        return Ok(Some(ha_operators::fsm::TicketLifecycleBranch::Rejected));
                    }
                    if let Some(target_ticket) = ctx.rt.get_structured_ticket(tctx.tid) {
                        if let Some(linked_tid) = target_ticket
                            .linked_task_id
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            if ctx.snap.parent_task_id.as_deref() == Some(linked_tid) {
                                tctx.rejection = Some(ha_operators::fsm::format_agent_error(
                                    ha_operators::fsm::AgentErrorCode::RoleToolNotAllowed,
                                    &format!(
                                        "权限契约拒绝：子任务 `{}` 严禁直接结案父任务 `{linked_tid}` 关联的入站 Ticket `{}`。",
                                        ctx.task_id, tctx.tid
                                    ),
                                ));
                                return Ok(Some(
                                    ha_operators::fsm::TicketLifecycleBranch::Rejected,
                                ));
                            }
                        }
                    }
                    Ok(Some(ha_operators::fsm::TicketLifecycleBranch::Next))
                }
                ha_operators::fsm::TicketLifecycleNode::EvaluateTicketFsmAndGuards => {
                    if !rejected {
                        if let Some(target_ticket) = ctx.rt.get_structured_ticket(tctx.tid) {
                            match ctx.rt.evaluate_ticket_delivery_acceptance(
                                &target_ticket,
                                ha_operators::review_op::AcceptanceConsumer::TicketResolve,
                                tctx.delivery_outcome,
                            ) {
                                ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict::Allow {
                                    verified_receipt,
                                } => {
                                    tctx.ticket_review_receipt_id =
                                        verified_receipt.map(|r| r.receipt_id);
                                }
                                ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict::Deny {
                                    reason,
                                    ..
                                } => {
                                    tctx.rejection = Some(reason);
                                    return Ok(Some(
                                        ha_operators::fsm::TicketLifecycleBranch::Rejected,
                                    ));
                                }
                            }
                        }
                    }
                    Ok(Some(ha_operators::fsm::TicketLifecycleBranch::Next))
                }
                ha_operators::fsm::TicketLifecycleNode::CommitTicketMutation => {
                    match ctx.rt.resolve_or_reject_ticket_with_outcome(
                        tctx.tid,
                        ctx.holder,
                        rejected,
                        tctx.res_text,
                        tctx.delivery_outcome,
                    ) {
                        Ok(rec) => {
                            ctx.rt.record_dispatch_event(
                                rec.linked_task_id.as_deref().unwrap_or(ctx.task_id),
                                None,
                                Some(&rec.ticket_id),
                                ctx.holder,
                                Some(&rec.from_agent_key),
                                None,
                                None,
                                if rejected {
                                    "ticket.reject"
                                } else {
                                    "ticket.resolve"
                                },
                                if rejected { "rejected" } else { "resolved" },
                                tctx.ticket_review_receipt_id.as_deref(),
                                Some(tctx.res_text),
                            );
                            tctx.output = Some(json!({
                                "ok": true,
                                "ticket": ctx.rt.project_single_ticket(&rec),
                                "reviewReceiptId": tctx.ticket_review_receipt_id,
                            }));
                            Ok(Some(ha_operators::fsm::TicketLifecycleBranch::Next))
                        }
                        Err(e) => {
                            tctx.rejection = Some(e.to_string());
                            Ok(Some(ha_operators::fsm::TicketLifecycleBranch::Rejected))
                        }
                    }
                }
                ha_operators::fsm::TicketLifecycleNode::FinalizeTicketLifecycle => Ok(None),
            }
        },
    )?;

    if let Some(err) = tctx.rejection {
        return Err(err);
    }
    ok_json(tctx.output.unwrap_or_else(|| json!({ "ok": true })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CreateTrustLevel;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_operators::task_ops::TaskCreateInput;
    use ha_types::ToolCall;
    use std::collections::BTreeMap;

    #[tokio::test]
    async fn bug_and_ticket_tools_fail_closed_on_unknown_status_and_project_available_operations() {
        let dir = std::env::temp_dir().join(format!(
            "ha-tkt-bug-failclosed-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let ws_dir = dir.join("ws");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("DemoWS", ws_dir.to_str().unwrap());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let host_task = rt
            .create_task(
                TaskCreateInput {
                    title: "Explicit host".into(),
                    directive: "triage".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(explicit_key.clone()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();

        let mut bug_create_args = BTreeMap::new();
        bug_create_args.insert("projectId".into(), json!(proj_id));
        bug_create_args.insert("title".into(), json!("状态机非法状态拒绝静默忽略"));
        bug_create_args.insert("description".into(), json!("复现并校验"));
        let bug_res = rt
            .handle_kernel_tool(
                &host_task.snapshot.task_id,
                &host_task.snapshot,
                &explicit_key,
                &ToolCall {
                    call_id: "c-bug-create".into(),
                    name: "bug.create".into(),
                    arguments: bug_create_args,
                },
                &[],
            )
            .await
            .unwrap();
        assert!(bug_res.ok, "{}", bug_res.output);
        let bug_val: Value = serde_json::from_str(&bug_res.output).unwrap();
        let bug_id = bug_val["bug"]["bugId"].as_str().unwrap().to_string();
        assert!(
            bug_val["bug"]["availableOperations"].is_array(),
            "bug.create output must include declarative availableOperations: {bug_val}"
        );

        // Unrecognized non-empty status on bug.update MUST fail closed instead of silently ignoring status
        let mut bad_bug_upd = BTreeMap::new();
        bad_bug_upd.insert("bugId".into(), json!(bug_id));
        bad_bug_upd.insert("status".into(), json!("completed_bogus"));
        let bad_bug_res = rt
            .handle_kernel_tool(
                &host_task.snapshot.task_id,
                &host_task.snapshot,
                &explicit_key,
                &ToolCall {
                    call_id: "c-bug-bad".into(),
                    name: "bug.update".into(),
                    arguments: bad_bug_upd,
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            !bad_bug_res.ok,
            "bug.update must fail closed on invalid status: {}",
            bad_bug_res.output
        );
        assert_eq!(rt.get_bug(&bug_id).unwrap().status, BugStatus::Open);

        let tkt = rt
            .create_structured_ticket(&proj_id, "fast", "轻量工单", "测试", Some(&explicit_key), "user", None)
            .unwrap();
        let mut bad_tkt_upd = BTreeMap::new();
        bad_tkt_upd.insert("ticketId".into(), json!(tkt.ticket_id));
        bad_tkt_upd.insert("status".into(), json!("done_bogus"));
        let bad_tkt_res = rt
            .handle_kernel_tool(
                &host_task.snapshot.task_id,
                &host_task.snapshot,
                &explicit_key,
                &ToolCall {
                    call_id: "c-tkt-bad".into(),
                    name: "ticket.update".into(),
                    arguments: bad_tkt_upd,
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            !bad_tkt_res.ok,
            "ticket.update must fail closed on Unknown status: {}",
            bad_tkt_res.output
        );

        let mut list_args = BTreeMap::new();
        list_args.insert("projectId".into(), json!(proj_id));
        let list_res = rt
            .handle_kernel_tool(
                &host_task.snapshot.task_id,
                &host_task.snapshot,
                &explicit_key,
                &ToolCall {
                    call_id: "c-tkt-list".into(),
                    name: "ticket.list".into(),
                    arguments: list_args,
                },
                &[],
            )
            .await
            .unwrap();
        assert!(list_res.ok);
        let list_val: Value = serde_json::from_str(&list_res.output).unwrap();
        assert!(
            list_val["tickets"][0]["availableOperations"].is_array(),
            "ticket.list output must include declarative availableOperations: {list_val}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
