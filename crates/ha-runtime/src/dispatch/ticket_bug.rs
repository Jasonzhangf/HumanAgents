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
    /// Single authoritative Bug-ID contract validator shared by `ticket.create` and `task.create`.
    pub(crate) fn validate_dispatch_bug_ids(
        &self,
        target_proj: &str,
        expected_bug_kind: Option<ha_types::BugKind>,
        raw_bug_ids: &[String],
        require_non_empty: bool,
        kind_label: &str,
    ) -> Result<Vec<String>, String> {
        let mut cleaned: Vec<String> = Vec::new();
        for raw in raw_bug_ids {
            let s = raw.trim();
            if !s.is_empty() && !cleaned.iter().any(|x| x == s) {
                cleaned.push(s.to_string());
            }
        }
        if require_non_empty && cleaned.is_empty() {
            let need_hint = match expected_bug_kind {
                Some(ha_types::BugKind::Bug) => "kind=\"bug\" 的 Bug 单号（BUG-...）",
                Some(ha_types::BugKind::Feature) => "kind=\"feature\" 的需求单号（FEAT-...）",
                None => "对应的 Bug/Feature 单号（BUG-... 或 FEAT-...）",
            };
            return Err(format!(
                "派发契约拒绝：当前类型为 `{kind_label}`（非简单/fast 任务），必须先通过 bug.search / bug.create 建立{need_hint}，并在派发时显式填入 bugIds=[...]。仅 simple / fast / search / discussion 可不挂单。"
            ));
        }
        let canon_target = ha_types::canonical_project_id(target_proj);
        for bid in &cleaned {
            let Some(bug) = self.get_bug(bid) else {
                return Err(format!(
                    "派发契约拒绝：bugIds 中的单号 `{bid}` 不存在（框架拒绝静默忽略非法单号）。请先用 bug.search 核实或 bug.create 建单。"
                ));
            };
            if !ha_types::is_global_project(&canon_target)
                && !ha_types::is_global_project(&bug.project_id)
                && ha_types::canonical_project_id(&bug.project_id) != canon_target
            {
                return Err(format!(
                    "派发契约拒绝：单号 `{bid}` 属于项目 `{}`，与目标项目 `{canon_target}` 不匹配。",
                    bug.project_id
                ));
            }
            if bug.status.is_closed_like() {
                return Err(format!(
                    "派发契约拒绝：单号 `{bid}` 当前状态为 `{:?}`（已关闭/已解决），严禁挂单派发。请先 bug.reopen 或新建有效单号。",
                    bug.status
                ));
            }
            if let Some(ref exp_kind) = expected_bug_kind {
                if &bug.kind != exp_kind {
                    return Err(format!(
                        "派发契约拒绝：类型不匹配——当前派发类型为 `{kind_label}`，要求单号类型为 `{}`，但 `{bid}` 的实际类型为 `{}`。请选对单据类型或建对应类型的单号。",
                        exp_kind.as_str(),
                        bug.kind.as_str()
                    ));
                }
            }
        }
        Ok(cleaned)
    }
}

pub(super) fn op_ticket_create(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let target_proj = ctx
            .args
            .str("projectId")
            .or(ctx.snap.project_id.as_deref())
            .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
        let assignee = ctx.args.str("assigneeAgentKey");
        let caller_proj_early = ha_types::project_id_from_agent_key(ctx.holder);
        if let Some(req_assignee) = ctx.args.trimmed("assigneeAgentKey") {
            let target_proj_early = ha_types::project_id_from_agent_key(req_assignee);
            let is_cross_proj =
                !target_proj_early.is_empty() && target_proj_early != caller_proj_early;
            if is_cross_proj
                && !ha_operators::fsm::lookup_role_policy_for_key(req_assignee, None, false)
                    .external_inbound_allowed
            {
                let explicit_key = ha_types::default_explicit_agent_for_project(target_proj_early);
                return Err(ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::CrossProjectAccessDenied,
                    &format!(
                        "跨项目封装红线：跨项目 Ticket 只能挂单到目标项目的显式 Agent（{explicit_key}），禁止直接指派给对方隐式 Agent（{req_assignee}）。"
                    ),
                ));
            }
        }
        let kind_raw = ctx.args.trimmed_or("kind", "");
        let policy = ha_operators::fsm::classify_ticket_dispatch_kind(kind_raw)?;
        let kind_norm = kind_raw.to_ascii_lowercase();
        let kind = kind_norm.as_str();
        let title = ctx
            .args
            .trimmed("title")
            .ok_or("派发契约拒绝：ticket.create 缺少必填字段 title。")?;
        let effective_desc = ctx.args.str_or("description", "").to_string();
        let raw_bug_ids = ctx.args.str_vec("bugIds");
        let bug_ids = ctx.rt.validate_dispatch_bug_ids(
            target_proj,
            policy.expected_bug_kind,
            &raw_bug_ids,
            policy.require_bug_ids,
            kind,
        )?;
        let is_cross_proj_tkt = !target_proj.is_empty()
            && ha_types::canonical_project_id(target_proj) != caller_proj_early;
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
        if let Some((remote_dev_id, remote_dev_name)) = ctx.rt.remote_machine_for_project(target_proj)
        {
            let bug_ctx = ctx.rt.format_bugs_context_for_ticket(&bug_ids);
            let local_origin_tkt = ctx
                .rt
                .mint_dispatch_ticket_with_bugs(
                    target_proj,
                    parent_tkt_for_remote,
                    title,
                    &effective_desc,
                    ctx.holder,
                    Some(ctx.task_id),
                    assignee.unwrap_or(&format!("remote:{remote_dev_id}")),
                    None,
                    &bug_ids,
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
                    w.projects.iter().find(|p| p.id == target_proj).map(|p| {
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
                "projectId": target_proj,
                "workspaceId": ws_id,
                "workspaceName": ws_name,
                "workspaceCwd": ws_cwd,
                "projectName": proj_name,
                "kind": kind,
                "title": title,
                "description": effective_desc,
                "bugIds": bug_ids,
                "bugContext": bug_ctx,
                "assigneeAgentKey": assignee,
                "fromAgentKey": ctx.holder,
                "fromTaskId": ctx.task_id,
                "originTicketId": local_origin_tkt,
            });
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
        let rec = ctx
            .rt
            .create_structured_ticket_with_bugs(
                target_proj,
                kind,
                title,
                &effective_desc,
                assignee,
                ctx.holder,
                Some(ctx.task_id),
                &bug_ids,
            )
            .map_err(|e| e.to_string())?;
        ok_json(json!({
            "created": true,
            "ticket": ctx.rt.project_single_ticket(&rec),
            "nextActionHint": "Ticket 已派发给目标项目，下游回传 summary 或需裁决时框架会自动唤醒你。如当前无其他立即可处理事项，建议直接调用 turn.end(outcome=\"succeeded\", summary=\"...\") 进入 IDLE 状态以随时承接新项目，无需原地 sleep 轮询等待。"
        }))
    })
}

pub(super) fn op_bug_search(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let target_proj = ctx.args.trimmed("projectId").or(ctx.snap.project_id.as_deref());
    let query = ctx.args.str_or("query", "");
    let kind = ctx.args.str("kind").map(ha_types::BugKind::parse_loose);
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
    let target_proj = ctx.args.trimmed("projectId").or(ctx.snap.project_id.as_deref());
    let kind = ha_types::BugKind::parse_loose(ctx.args.str_or("kind", "bug"));
    let norm_severity = ha_types::normalize_bug_severity(ctx.args.str("severity"));
    let is_blocking_bug = ha_types::is_blocking_bug_severity(Some(&norm_severity));
    let rec = ctx
        .rt
        .create_bug(
            target_proj,
            kind,
            ctx.args.str_or("title", ""),
            ctx.args.str_or("description", ""),
            Some(&norm_severity),
            ctx.args.str("source"),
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
    let rec = ctx
        .rt
        .reopen_bug(
            ctx.args.str_or("bugId", ""),
            ctx.args.str_or("reason", ""),
            ctx.args.str("evidence"),
            ctx.args.str("source"),
            ctx.holder,
        )
        .map_err(|e| e.to_string())?;
    ok_json(json!({ "reopened": true, "bug": project_bug_with_ops(&rec) }))
}

pub(super) fn op_bug_update(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let status = match ctx.args.raw("status") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let raw = v.as_str().map(str::trim).ok_or_else(|| {
                "bug.update 非法 status 参数：必须为合法状态字符串（open | in_progress | resolved | closed | reopened）。".to_string()
            })?;
            if raw.is_empty() {
                None
            } else {
                let parsed = BugStatus::parse_loose(raw).ok_or_else(|| {
                    format!(
                        "bug.update 拒绝静默忽略未知 status：`{raw}`（允许值：open | in_progress | resolved | closed | reopened）。"
                    )
                })?;
                Some(parsed)
            }
        }
    };
    let rec = ctx
        .rt
        .update_bug(
            ctx.args.str_or("bugId", ""),
            status,
            ctx.args.str("note"),
            ctx.args.str("evidence"),
            ctx.args.str("resolution"),
            ctx.args.str("linkedTicketId"),
            ctx.holder,
        )
        .map_err(|e| e.to_string())?;
    ok_json(json!({ "updated": true, "bug": project_bug_with_ops(&rec) }))
}

pub(super) fn op_ticket_list(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let target_proj = ctx.args.str("projectId").or(ctx.snap.project_id.as_deref());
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
    let status = match ctx.args.raw("status") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let raw = v.as_str().map(str::trim).ok_or_else(|| {
                "ticket.update 非法 status 参数：必须为合法状态字符串（open | triaged | in_progress | resolved | rejected）。".to_string()
            })?;
            if raw.is_empty() {
                None
            } else {
                match serde_json::from_value::<TicketStatus>(Value::String(raw.to_ascii_lowercase()))
                {
                    Ok(st) if st != TicketStatus::Unknown => Some(st),
                    _ => {
                        return Err(format!(
                            "ticket.update 拒绝未知 status：`{raw}`（严禁落入 Unknown 静默回退；允许值：open | triaged | in_progress | resolved | rejected）。"
                        ));
                    }
                }
            }
        }
    };
    let rec = ctx
        .rt
        .update_structured_ticket(
            ctx.args.str_or("ticketId", ""),
            ctx.holder,
            status,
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
    let tid = ctx.args.str_or("ticketId", "");
    let keys: &[&str] = if rejected {
        &["summary", "reason", "resolution"]
    } else {
        &["summary", "resolution", "reason"]
    };
    let res_text = ctx
        .args
        .alias_trimmed(keys)
        .ok_or("交还 Ticket 必须携带非空 summary / resolution 字段，严禁空摘要结案。")?;
    let mut ticket_review_receipt_id: Option<String> = None;
    if !rejected {
        let target_ticket = ctx
            .rt
            .list_structured_tickets(None)
            .into_iter()
            .find(|t| t.ticket_id == tid);
        let linked_tid = target_ticket.as_ref().and_then(|t| t.linked_task_id.clone());
        let check_tid = linked_tid.as_deref().unwrap_or(ctx.task_id);
        match ctx.rt.check_review_receipt_gate(check_tid)? {
            Some(rec) => ticket_review_receipt_id = Some(rec.receipt_id),
            None => {
                if let Some(ref tkt) = target_ticket {
                    let k = tkt.kind.trim().to_ascii_lowercase();
                    if matches!(k.as_str(), "bug" | "debug" | "feature" | "dev" | "coding" | "work")
                    {
                        let latest = tkt.review_receipts.last().ok_or_else(|| {
                            ha_operators::fsm::format_agent_error(
                                ha_operators::fsm::AgentErrorCode::ErpReviewReceiptMissing,
                                &format!(
                                    "[ERP 验收门禁拒绝] 当前阶段：Ticket `{}`（类型 `{}`）待验收结案，缺失必填验收字段：`ReviewReceipt(verdict=\"ok\")` 与独立 `.md` 审查报告。\n可选下一步：\n1. 正常交付：先派发独立只读 Reviewer `task.create(subagentRole=\"reviewer\")` 生成独立 `.md` 报告（`review.write_report`）并取得 `verdict=\"ok\"` 回执后再 `ticket.resolve`；\n2. 重复/过时/放弃：直接调用 `ticket.reject(ticketId=\"{}\", reason=\"...\")` 关闭工单。\n（详见内置 Skill `internal-collaboration-ticket`）",
                                    tkt.ticket_id, tkt.kind, tkt.ticket_id
                                ),
                            )
                        })?;
                        if latest.verdict != "ok" {
                            return Err(ha_operators::fsm::format_agent_error(
                                ha_operators::fsm::AgentErrorCode::ErpReviewReceiptMissing,
                                &format!(
                                    "验收门禁拒绝：Ticket `{}` 最新独立 Review（{}）结论为 `{}`，尚未通过审查。",
                                    tkt.ticket_id, latest.receipt_id, latest.verdict
                                ),
                            ));
                        }
                        let rp = latest.report_path.as_deref().ok_or_else(|| {
                            ha_operators::fsm::format_agent_error(
                                ha_operators::fsm::AgentErrorCode::ErpReviewReceiptMissing,
                                &format!(
                                    "验收门禁拒绝：Ticket `{}` 的审查回执 `{}` 缺少独立 .md 报告路径。",
                                    tkt.ticket_id, latest.receipt_id
                                ),
                            )
                        })?;
                        ha_operators::review_op::validate_review_report_file(rp).map_err(|e| {
                            ha_operators::fsm::format_agent_error(
                                ha_operators::fsm::AgentErrorCode::ErpReviewReceiptMissing,
                                &format!(
                                    "验收门禁拒绝（Ticket `{}` 审查回执 `{}`）：{e}",
                                    tkt.ticket_id, latest.receipt_id
                                ),
                            )
                        })?;
                        ticket_review_receipt_id = Some(latest.receipt_id.clone());
                    }
                }
            }
        }
    }
    let rec = ctx
        .rt
        .resolve_or_reject_ticket(tid, ctx.holder, rejected, res_text)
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
