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
        admission: &ha_operators::fsm::SwarmDispatchAdmissionRow,
        raw_bug_ids: &[String],
    ) -> Result<Vec<String>, String> {
        use ha_operators::fsm::{validate_dispatch_archive_facts, DispatchBugFact};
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

    /// Single shared authoritative Ticket admission path (`classify_ticket_dispatch_kind` +
    /// `validate_dispatch_bug_ids`), used by Agent tools, HTTP entrypoints, and `tickets.rs`.
    pub(crate) fn admit_ticket_dispatch_and_bugs(
        &self,
        target_proj: &str,
        raw_kind: &str,
        raw_bug_ids: &[String],
    ) -> Result<(&'static ha_operators::fsm::SwarmDispatchAdmissionRow, Vec<String>), String> {
        let policy = ha_operators::fsm::classify_ticket_dispatch_kind(raw_kind)?;
        let normalized_bug_ids =
            self.validate_dispatch_bug_ids(target_proj, policy.admission, raw_bug_ids)?;
        Ok((policy.admission, normalized_bug_ids))
    }
}

pub(super) fn op_ticket_create(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let target_proj = ctx
            .args
            .trimmed("projectId")
            .or(ctx.snap.project_id.as_deref())
            .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID)
            .to_string();
        let assignee = ctx.args.trimmed("assigneeAgentKey").map(String::from);
        let caller_proj_early = ha_types::project_id_from_agent_key(ctx.holder).to_string();
        let effective_desc = ctx.args.str_or("description", "").to_string();

        if let Some(ref req_assignee) = assignee {
            let target_proj_early = ha_types::project_id_from_agent_key(req_assignee);
            let is_cross_proj =
                !target_proj_early.is_empty() && target_proj_early != caller_proj_early;
            if is_cross_proj
                && !ha_operators::fsm::lookup_role_policy_for_key(req_assignee, None, false)
                    .external_inbound_allowed
            {
                let explicit_key =
                    ha_types::default_explicit_agent_for_project(target_proj_early);
                return Err(ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::CrossProjectAccessDenied,
                    &format!(
                        "跨项目封装红线：跨项目 Ticket 只能挂单到目标项目的显式 Agent（{explicit_key}），禁止直接指派给对方隐式 Agent（{req_assignee}）。"
                    ),
                ));
            }
        }

        let Some(title) = ctx.args.trimmed("title").map(String::from) else {
            return Err(ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::InvalidInput,
                "派发契约拒绝：ticket.create 缺少必填字段 title。",
            ));
        };
        let kind_norm = ctx.args.trimmed_or("kind", "").to_ascii_lowercase();
        let raw_bug_ids = ctx.args.str_vec("bugIds");
        let (admission, bug_ids) =
            ctx.rt
                .admit_ticket_dispatch_and_bugs(&target_proj, &kind_norm, &raw_bug_ids)?;

        if let Some((remote_dev_id, remote_dev_name)) =
            ctx.rt.remote_machine_for_project(&target_proj)
        {
            let is_cross_proj_tkt = !target_proj.is_empty()
                && ha_types::canonical_project_id(&target_proj) != caller_proj_early;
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
            let default_remote_assignee = format!("remote:{remote_dev_id}");
            let local_origin_tkt = ctx
                .rt
                .mint_dispatch_ticket_with_kind_and_bugs(
                    &target_proj,
                    parent_tkt_for_remote,
                    Some(&kind_norm),
                    &title,
                    &effective_desc,
                    ctx.holder,
                    Some(ctx.task_id),
                    assignee
                        .as_deref()
                        .unwrap_or(default_remote_assignee.as_str()),
                    None,
                    &bug_ids,
                )
                .map_err(|e| e.to_string())?
                .ticket_id;

            let res = ctx
                .rt
                .dispatch_cross_machine_ticket(
                    &remote_dev_id,
                    ctx.task_id,
                    &target_proj,
                    &title,
                    &effective_desc,
                    &kind_norm,
                    &bug_ids,
                    parent_tkt_for_remote.map(str::to_string),
                    Some(local_origin_tkt.clone()),
                )
                .map_err(|e| {
                    ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::OperationFailed,
                        &format!("跨机器 Ticket 投递到 {remote_dev_id} 失败：{e}"),
                    )
                })?;

            return ok_json(json!({
                "created": res["ok"],
                "remote": true,
                "originTicketId": local_origin_tkt,
                "targetMachineId": remote_dev_id,
                "targetMachineName": remote_dev_name,
                "delivery": res,
                "nextActionHint": "跨机器 Ticket 已派发，目标节点完成回传后框架会自动唤醒你。如当前无其他立即可处理事项，建议调用 turn.end(outcome=\"succeeded\", summary=\"...\") 进入 IDLE 状态以随时承接新项目，无需原地轮询等待。",
            }));
        }

        let (rec, newly_created) = ctx
            .rt
            .create_structured_ticket_with_wakeup_status_admitted(
                &target_proj,
                &kind_norm,
                &title,
                &effective_desc,
                assignee.as_deref(),
                ctx.holder,
                Some(ctx.task_id),
                &bug_ids,
                None,
                false,
                Some((admission, bug_ids.clone())),
            )
            .map_err(|e| e.to_string())?;

        ok_json(json!({
            "created": newly_created,
            "reused": !newly_created,
            "ticket": ctx.rt.project_single_ticket(&rec),
            "nextActionHint": "Ticket 已派发给目标项目，下游回传 summary 或需裁决时框架会自动唤醒你。如当前无其他立即可处理事项，建议直接调用 turn.end(outcome=\"succeeded\", summary=\"...\") 进入 IDLE 状态以随时承接新项目，无需原地 sleep 轮询等待。"
        }))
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
    let view = ctx
        .rt
        .project_bug_view(target_proj, kind, include_closed, None, query, None, 0)
        .map_err(|e| e.to_string())?;
    let projected_bugs: Vec<Value> = view
        .items
        .into_iter()
        .map(|item| {
            let mut val = json!(item.bug);
            if let Some(obj) = val.as_object_mut() {
                obj.insert("availableOperations".into(), json!(item.operations));
            }
            val
        })
        .collect();
    ok_json(json!({
        "projectId": target_proj,
        "query": query,
        "includeClosed": include_closed,
        "count": projected_bugs.len(),
        "bugs": projected_bugs,
    }))
}

pub(super) fn op_bug_create(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let target_proj = ctx
        .args
        .trimmed("projectId")
        .or(ctx.snap.project_id.as_deref());
    let kind = ha_types::BugKind::parse_loose(ctx.args.trimmed_or("kind", "bug"));
    let norm_severity = ha_types::normalize_bug_severity(ctx.args.trimmed("severity"));
    let is_blocking_bug = ha_types::is_blocking_bug_severity(Some(&norm_severity));
    let title = ctx.args.str_or("title", "").trim();

    let rec = ctx
        .rt
        .create_bug(
            target_proj,
            kind,
            title,
            ctx.args.str_or("description", ""),
            Some(&norm_severity),
            ctx.args.trimmed("source"),
            ctx.args.str_vec("tags"),
            ctx.args.str_vec("evidence"),
            ctx.holder,
        )
        .map_err(|e| e.to_string())?;

    let hint = if is_blocking_bug {
        "该 Bug 为 P0/P1 阻断级，已入账。仅当其直接阻断当前主线交付时才处理或上报裁决。"
    } else {
        "该 Bug 为非 P0/P1（不阻断主线），已入账留痕；请立即继续当前主线任务，严禁为该旁支 Bug 中断主线或另开修复子任务。"
    };
    ok_json(json!({
        "created": true,
        "severity": norm_severity,
        "blocking": is_blocking_bug,
        "bug": project_bug_with_ops(&rec),
        "nextActionHint": hint,
    }))
}

pub(super) fn op_bug_reopen(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let bug_id = ctx.args.trimmed_or("bugId", "");
    if bug_id.is_empty() {
        return Err(ha_operators::fsm::format_agent_error(
            ha_operators::fsm::AgentErrorCode::InvalidInput,
            "bug.reopen 必须提供非空 bugId",
        ));
    }
    let rec = ctx
        .rt
        .reopen_bug(
            bug_id,
            ctx.args.str_or("reason", ""),
            ctx.args.trimmed("evidence"),
            ctx.args.trimmed("source"),
            ctx.holder,
        )
        .map_err(|e| e.to_string())?;
    ok_json(json!({ "reopened": true, "bug": project_bug_with_ops(&rec) }))
}

pub(super) fn op_bug_update(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let bug_id = ctx.args.trimmed_or("bugId", "");
    if bug_id.is_empty() {
        return Err(ha_operators::fsm::format_agent_error(
            ha_operators::fsm::AgentErrorCode::InvalidInput,
            "bug.update 必须提供非空 bugId",
        ));
    }
    let requested_status = match ctx.args.raw("status") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let Some(raw) = v.as_str().map(str::trim) else {
                return Err(ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::InvalidInput,
                    "bug.update 非法 status 参数：必须为合法状态字符串（open | in_progress | resolved | closed | reopened）。",
                ));
            };
            if raw.is_empty() {
                None
            } else {
                let Some(parsed) = BugStatus::parse_loose(raw) else {
                    return Err(ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::InvalidInput,
                        &format!(
                            "bug.update 拒绝静默忽略未知 status：`{raw}`（允许值：open | in_progress | resolved | closed | reopened）。"
                        ),
                    ));
                };
                Some(parsed)
            }
        }
    };
    let rec = ctx
        .rt
        .update_bug_with_actor(
            bug_id,
            requested_status,
            ctx.args.str("note"),
            ctx.args.str("evidence"),
            ctx.args.str("resolution"),
            ctx.args.trimmed("linkedTicketId"),
            Some(ctx.task_id),
            ctx.holder,
        )
        .map_err(|e| e.to_string())?;
    ok_json(json!({ "updated": true, "bug": project_bug_with_ops(&rec) }))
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
    let ticket_id = ctx.args.trimmed_or("ticketId", "");
    if ticket_id.is_empty() {
        return Err(ha_operators::fsm::format_agent_error(
            ha_operators::fsm::AgentErrorCode::InvalidInput,
            "ticket.update 必须提供非空 ticketId",
        ));
    }
    let requested_status = match ctx.args.raw("status") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let Some(raw) = v.as_str().map(str::trim) else {
                return Err(ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::InvalidInput,
                    "ticket.update 非法 status 参数：必须为合法状态字符串（open | triaged | in_progress | resolved | rejected）。",
                ));
            };
            if raw.is_empty() {
                None
            } else {
                match serde_json::from_value::<TicketStatus>(Value::String(raw.to_ascii_lowercase()))
                {
                    Ok(st) if st != TicketStatus::Unknown => Some(st),
                    _ => {
                        return Err(ha_operators::fsm::format_agent_error(
                            ha_operators::fsm::AgentErrorCode::InvalidInput,
                            &format!(
                                "ticket.update 拒绝未知 status：`{raw}`（严禁落入 Unknown 静默回退；允许值：open | triaged | in_progress | resolved | rejected）。"
                            ),
                        ));
                    }
                }
            }
        }
    };

    let rec = ctx
        .rt
        .update_structured_ticket(
            ticket_id,
            ctx.holder,
            requested_status,
            ctx.args.str("linkedTaskId"),
            ctx.args.str("note"),
        )
        .map_err(|e| e.to_string())?;
    ok_json(json!({ "updated": true, "ticket": ctx.rt.project_single_ticket(&rec) }))
}

pub(super) fn op_ticket_resolve(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    finish_ticket(ctx, false)
}

pub(super) fn op_ticket_reject(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    finish_ticket(ctx, true)
}

fn finish_ticket(ctx: &KernelToolCtx<'_>, rejected: bool) -> Result<String, String> {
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
    let tid = ctx.args.trimmed_or("ticketId", "");
    let res_text = ctx.args.alias_trimmed(keys).unwrap_or("");

    if ctx.snap.subagent_role.is_some() {
        return Err(ha_operators::fsm::format_agent_error(
            ha_operators::fsm::AgentErrorCode::RoleToolNotAllowed,
            "权限契约拒绝：内部叶子子任务（Worker / Planner / Reviewer / Auditor）严禁直接调用 ticket.resolve 或 ticket.reject 推进父级入站 Ticket 进入终态；请通过 turn.end 将执行/审查结果交回父任务，由持有协作承诺的父任务统一验收结案。",
        ));
    }
    if tid.is_empty() {
        return Err(ha_operators::fsm::format_agent_error(
            ha_operators::fsm::AgentErrorCode::InvalidInput,
            "交还 Ticket 必须提供非空 ticketId",
        ));
    }
    if res_text.is_empty() {
        return Err(ha_operators::fsm::format_agent_error(
            ha_operators::fsm::AgentErrorCode::MissingRequiredSummary,
            "交还 Ticket 必须携带非空 summary / resolution 字段，严禁空摘要结案。",
        ));
    }

    let mut ticket_review_receipt_id = None;
    if let Some(target_ticket) = ctx.rt.get_structured_ticket(tid) {
        if let Some(linked_tid) = target_ticket
            .linked_task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if ctx.snap.parent_task_id.as_deref() == Some(linked_tid) {
                return Err(ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::RoleToolNotAllowed,
                    &format!(
                        "权限契约拒绝：子任务 `{}` 严禁直接结案父任务 `{linked_tid}` 关联的入站 Ticket `{}`。",
                        ctx.task_id, tid
                    ),
                ));
            }
        }
        if !rejected {
            match ctx.rt.evaluate_ticket_delivery_acceptance(
                &target_ticket,
                ha_operators::review_op::AcceptanceConsumer::TicketResolve,
                parsed_do,
            ) {
                ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict::Allow {
                    verified_receipt,
                } => {
                    ticket_review_receipt_id = verified_receipt.map(|r| r.receipt_id);
                }
                ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict::Deny {
                    reason,
                    ..
                } => {
                    return Err(reason);
                }
            }
        }
    }

    let rec = ctx
        .rt
        .resolve_or_reject_ticket_with_outcome(tid, ctx.holder, rejected, res_text, parsed_do)
        .map_err(|e| e.to_string())?;
    ctx.rt.record_dispatch_event(
        rec.linked_task_id.as_deref().unwrap_or(ctx.task_id),
        None,
        Some(&rec.ticket_id),
        ctx.holder,
        Some(&rec.from_agent_key),
        None,
        None,
        if rejected { "ticket.reject" } else { "ticket.resolve" },
        if rejected { "rejected" } else { "resolved" },
        ticket_review_receipt_id.as_deref(),
        Some(res_text),
    );
    ok_json(json!({
        "ok": true,
        "ticket": ctx.rt.project_single_ticket(&rec),
        "reviewReceiptId": ticket_review_receipt_id,
    }))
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
            .create_structured_ticket(
                &proj_id,
                "fast",
                "轻量工单",
                "测试",
                Some(&explicit_key),
                "user",
                None,
            )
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
