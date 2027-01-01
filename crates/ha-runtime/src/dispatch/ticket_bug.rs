use super::{err_outcome, err_text, ok_payload, BoxToolFuture, DispatchArgsExt, KernelToolCtx};
use crate::bugs::BugCreateChipInput;
use crate::tickets::StructuredTicketCreateInput;
use crate::KernelRuntime;
use ha_operators::fsm::{project_bug_with_ops, AgentErrorCode};
use ha_types::{BugStatus, TicketStatus, DEFAULT_GLOBAL_PROJECT_ID};
use serde_json::{json, Value};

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

    pub(crate) fn preview_next_portfolio_goal_id(&self, caller_task_id: &str) -> Option<String> {
        let st = self.read_scheduler();
        let snap = st.tasks.get(caller_task_id)?;
        if snap.archived
            || snap.stage == Some(ha_types::TaskStage::Closed)
            || !Self::is_shared_main_session_task(snap)
        {
            return None;
        }
        let (_, _, items) =
            ha_operators::goal_patch_op::fold_portfolio_goals(&snap.goal_patches, None);
        if let Some(unlinked) = items
            .iter()
            .find(|it| it.status.eq_ignore_ascii_case("active") && it.linked_task_ids.is_empty())
        {
            return Some(unlinked.goal_id.clone());
        }
        let sibling_used = collect_agent_used_goal_bodies(&st, snap.agent_key.as_deref());
        Some(next_unused_portfolio_goal_id(&items, &sibling_used))
    }

    /// Automatically associates a dispatched task or ticket with a `goal:X` short tag and
    /// semantic `tags` inside the sole interactive session's `<task-portfolio-ledger>`
    /// (`emit_task_input = false`, preserving frozen KV-cache prefixes and avoiding self-wakeup).
    pub(crate) async fn auto_register_dispatched_task_goal_tag(
        self: &std::sync::Arc<Self>,
        caller_task_id: &str,
        explicit_goal_id: Option<&str>,
        explicit_tags: &[String],
        title_for_portfolio: &str,
        linked_ids: &[String],
        skip_auto_mint: bool,
    ) -> (Option<String>, Vec<String>) {
        let mut clean_tags: Vec<String> = Vec::new();
        for raw in explicit_tags {
            let t = raw.trim();
            if !t.is_empty() && !clean_tags.iter().any(|x| x.eq_ignore_ascii_case(t)) {
                clean_tags.push(t.to_string());
            }
        }
        let mut clean_linked: Vec<String> = Vec::new();
        for raw in linked_ids {
            let id = raw.trim();
            if !id.is_empty() && !clean_linked.iter().any(|x| x == id) {
                clean_linked.push(id.to_string());
            }
        }
        let explicit_goal = explicit_goal_id
            .map(ha_types::normalize_goal_short_tag)
            .filter(|s| !s.is_empty());

        let (caller_snap, sibling_used) = {
            let st = self.read_scheduler();
            let snap = st.tasks.get(caller_task_id).cloned();
            let used = collect_agent_used_goal_bodies(
                &st,
                snap.as_ref().and_then(|s| s.agent_key.as_deref()),
            );
            (snap, used)
        };
        let Some(snap) = caller_snap else {
            return (explicit_goal, clean_tags);
        };
        if snap.archived || snap.stage == Some(ha_types::TaskStage::Closed) {
            return (explicit_goal, clean_tags);
        }
        let is_shared_main = Self::is_shared_main_session_task(&snap);
        if !is_shared_main && explicit_goal.is_none() {
            return (None, clean_tags);
        }

        let (_, _, items) =
            ha_operators::goal_patch_op::fold_portfolio_goals(&snap.goal_patches, None);
        let effective_goal_id = if let Some(ref gid) = explicit_goal {
            Some(gid.clone())
        } else {
            let matched_existing = items.iter().rev().find(|it| {
                clean_linked
                    .iter()
                    .any(|lid| it.linked_task_ids.iter().any(|x| x == lid))
            });
            if let Some(it) = matched_existing {
                Some(it.goal_id.clone())
            } else if is_shared_main && !skip_auto_mint {
                if let Some(unlinked) = items.iter().find(|it| {
                    it.status.eq_ignore_ascii_case("active") && it.linked_task_ids.is_empty()
                }) {
                    Some(unlinked.goal_id.clone())
                } else {
                    Some(next_unused_portfolio_goal_id(&items, &sibling_used))
                }
            } else {
                None
            }
        };

        let Some(ref gid) = effective_goal_id else {
            return (None, clean_tags);
        };

        let clean_title = title_for_portfolio.trim();
        let base_title = if clean_title.is_empty() {
            gid.as_str()
        } else {
            clean_title
        };
        let existing = items.iter().find(|it| it.goal_id.eq_ignore_ascii_case(gid));
        match existing {
            None => {
                let patch_text = if clean_tags.is_empty() {
                    base_title.to_string()
                } else {
                    format!("[tags: {}] {}", clean_tags.join(", "), base_title)
                };
                if let Err(err) = self
                    .amend_task_goal_portfolio(
                        caller_task_id,
                        (ha_types::GoalPatchMode::Append, &patch_text, None),
                        ha_types::GoalPortfolioPatchMeta {
                            goal_id: Some(gid.clone()),
                            goal_status: Some("active".into()),
                            linked_task_ids: clean_linked,
                        },
                        Vec::new(),
                        (None, false),
                    )
                    .await
                {
                    eprintln!(
                        "[dispatch][goal-tag] append portfolio tag {gid} on {caller_task_id} skipped: {err}"
                    );
                }
            }
            Some(ex) => {
                let missing_link = clean_linked
                    .iter()
                    .any(|lid| !ex.linked_task_ids.iter().any(|x| x == lid));
                let needs_reactivate = !ex.status.eq_ignore_ascii_case("active");
                let needs_tags = !clean_tags.is_empty() && !ex.primary_text.contains("[tags:");
                let primary_is_placeholder = ex.primary_text.trim().is_empty()
                    || ex.primary_text.trim() == ha_types::PENDING_REQUIREMENT_TITLE
                    || ex.primary_text.contains(ha_types::PENDING_REQUIREMENT_TITLE);
                let clean_primary = if primary_is_placeholder
                    && !base_title.is_empty()
                    && base_title != ha_types::PENDING_REQUIREMENT_TITLE
                {
                    base_title
                } else {
                    ex.primary_text.as_str()
                };
                let replaces_placeholder =
                    primary_is_placeholder && clean_primary != ex.primary_text.as_str();
                if missing_link || needs_reactivate || needs_tags || replaces_placeholder {
                    let (mode, patch_text) = if needs_tags {
                        (
                            ha_types::GoalPatchMode::Replace,
                            format!("[tags: {}] {}", clean_tags.join(", "), clean_primary),
                        )
                    } else if replaces_placeholder {
                        (
                            ha_types::GoalPatchMode::Replace,
                            clean_primary.to_string(),
                        )
                    } else {
                        (
                            ha_types::GoalPatchMode::Append,
                            format!("Linked dispatch: {base_title}"),
                        )
                    };
                    if let Err(err) = self
                        .amend_task_goal_portfolio(
                            caller_task_id,
                            (mode, &patch_text, None),
                            ha_types::GoalPortfolioPatchMeta {
                                goal_id: Some(gid.clone()),
                                goal_status: Some("active".into()),
                                linked_task_ids: clean_linked,
                            },
                            Vec::new(),
                            (None, false),
                        )
                        .await
                    {
                        eprintln!(
                            "[dispatch][goal-tag] update portfolio tag {gid} on {caller_task_id} skipped: {err}"
                        );
                    }
                }
            }
        }
        (effective_goal_id, clean_tags)
    }
}

fn collect_agent_used_goal_bodies(
    st: &crate::TaskSchedulerState,
    agent_key: Option<&str>,
) -> std::collections::BTreeSet<String> {
    let mut used = std::collections::BTreeSet::new();
    let Some(ak) = agent_key else {
        return used;
    };
    for task in st.tasks.values() {
        if !crate::session_task_tags::is_active_interactive_root(task)
            || task.agent_key.as_deref() != Some(ak)
        {
            continue;
        }
        for tag in crate::session_task_tags::task_active_goal_tags(task) {
            let body = crate::session_task_tags::normalize_tag_body(&tag);
            if !body.is_empty() {
                used.insert(body);
            }
        }
    }
    used
}

fn next_unused_portfolio_goal_id(
    items: &[ha_operators::goal_patch_op::PortfolioGoalItem],
    sibling_used_bodies: &std::collections::BTreeSet<String>,
) -> String {
    let mut used = sibling_used_bodies.clone();
    for it in items {
        let body = crate::session_task_tags::normalize_tag_body(&it.goal_id);
        if !body.is_empty() {
            used.insert(body);
        }
    }
    crate::session_task_tags::next_goal_tag(&used)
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
        let caller_role_early = ha_types::ConsoleAgentRole::from_agent_key(ctx.holder);
        let effective_desc = ctx.args.str_or("description", "").to_string();
        let caller_is_subagent = ctx.snap.policy_subagent_role().is_some();
        let caller_project_is_global = ha_types::is_global_project(&caller_proj_early);
        let target_is_global = ha_types::is_global_project(&target_proj);
        if target_proj != caller_proj_early
            && !caller_project_is_global
            && !ctx.args.bool_or("humanConfirmedCrossProject", false)
        {
            if let Some((sig, projs)) = ctx.rt.active_correlated_failure_breaker_for_project(
                &caller_proj_early,
                chrono::Utc::now().timestamp_millis(),
            ) {
                return err_outcome(
                    AgentErrorCode::OperationFailed,
                    &format!(
                        "跨项目同源故障熔断生效中（签名 `{sig}`，受影响项目：{}）：180s 窗口内多项目命中同一底层基础设施/Provider 故障，已暂停自发跨项目建票风暴；请等待底层恢复或上报用户/CEO 统一处置。",
                        projs.join(", ")
                    ),
                );
            }
        }
        let mut advisory_warnings: Vec<String> = Vec::new();
        let ceo_route = ha_operators::fsm::evaluate_comm_send_route(
            ha_operators::fsm::CommSendRouteFacts {
                is_cross_project: target_proj != caller_proj_early,
                caller_role: caller_role_early,
                target_role: if target_is_global {
                    ha_types::ConsoleAgentRole::Ceo
                } else {
                    ha_types::ConsoleAgentRole::Explicit
                },
                auto_fix: false,
                caller_is_subagent,
                caller_project_is_global,
            },
        );
        if ceo_route.disposition
            == ha_operators::fsm::CommSendTargetDisposition::DenyNonExplicitToCeo
        {
            let explicit_key = ha_types::default_explicit_agent_for_project(&caller_proj_early);
            let warn = format!(
                "CEO 升级提示：当前由 {} 直接向 global:ceo 建票（建议同步抄送本项目 @{explicit_key}）。",
                ctx.holder
            );
            eprintln!("[ticket.create][advisory] {warn}");
            advisory_warnings.push(warn);
        }

        if let Some(ref req_assignee) = assignee {
            let target_proj_early = ha_types::project_id_from_agent_key(req_assignee);
            let is_cross_proj =
                !target_proj_early.is_empty() && target_proj_early != caller_proj_early;
            let assignee_route = ha_operators::fsm::evaluate_comm_send_route(
                ha_operators::fsm::CommSendRouteFacts {
                    is_cross_project: is_cross_proj,
                    caller_role: caller_role_early,
                    target_role: ha_types::ConsoleAgentRole::from_agent_key(req_assignee),
                    auto_fix: false,
                    caller_is_subagent,
                    caller_project_is_global,
                },
            );
            if assignee_route.disposition
                == ha_operators::fsm::CommSendTargetDisposition::DenyCrossProjectImplicit
            {
                let explicit_key =
                    ha_types::default_explicit_agent_for_project(target_proj_early);
                let warn = format!(
                    "跨项目协作提示：直接指派给了 {req_assignee}（已自动镜像全局 Board；建议同步 @{explicit_key}）。"
                );
                eprintln!("[ticket.create][advisory] {warn}");
                advisory_warnings.push(warn);
            }
        }

        let title = ctx
            .args
            .req_str_with("title", "派发契约拒绝：ticket.create 缺少必填字段 title。")?
            .to_string();
        let explicit_goal_id = ctx
            .args
            .opt_str_any(&["goalId", "goal_id"])
            .map(str::to_string);
        let explicit_tags = ctx.args.opt_str_vec("tags");
        let kind_norm = ctx.args.trimmed_or("kind", "").to_ascii_lowercase();
        let raw_bug_ids = ctx.args.opt_str_vec("bugIds");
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
                    ctx.snap.policy_subagent_role(),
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
                    (&target_proj, parent_tkt_for_remote, Some(&kind_norm)),
                    (&title, &effective_desc),
                    (ctx.holder, Some(ctx.task_id)),
                    (
                        assignee
                            .as_deref()
                            .unwrap_or(default_remote_assignee.as_str()),
                        None,
                    ),
                    &bug_ids,
                )
                .map_err(|e| e.to_string())?
                .ticket_id;

            let res = ctx
                .rt
                .dispatch_cross_machine_ticket(
                    (&remote_dev_id, ctx.task_id, &target_proj),
                    (&title, &effective_desc, &kind_norm),
                    &bug_ids,
                    (
                        parent_tkt_for_remote.map(str::to_string),
                        Some(local_origin_tkt.clone()),
                    ),
                )
                .map_err(|e| {
                    err_text(
                        AgentErrorCode::OperationFailed,
                        &format!("跨机器 Ticket 投递到 {remote_dev_id} 失败：{e}"),
                    )
                })?;

            let (registered_goal_id, registered_tags) = ctx
                .rt
                .auto_register_dispatched_task_goal_tag(
                    ctx.task_id,
                    explicit_goal_id.as_deref(),
                    &explicit_tags,
                    &title,
                    std::slice::from_ref(&local_origin_tkt),
                    false,
                )
                .await;
            return ok_payload(json!({
                "created": res["ok"],
                "remote": true,
                "originTicketId": local_origin_tkt,
                "goalId": registered_goal_id,
                "tags": registered_tags,
                "targetMachineId": remote_dev_id,
                "targetMachineName": remote_dev_name,
                "delivery": res,
                "nextActionHint": "跨机器 Ticket 已派发，目标节点完成回传后框架会自动唤醒你。如当前无其他立即可处理事项，建议调用 turn.end(outcome=\"succeeded\", summary=\"...\") 进入 IDLE 状态以随时承接新项目，无需原地轮询等待。",
            }));
        }

        let (rec, newly_created) = ctx
            .rt
            .create_structured_ticket_with_wakeup_status_admitted(StructuredTicketCreateInput {
                target_proj: &target_proj,
                kind: &kind_norm,
                title: &title,
                description: &effective_desc,
                requested_assignee: assignee.as_deref(),
                from_agent_key: ctx.holder,
                from_task_id: Some(ctx.task_id),
                bug_ids: &bug_ids,
                remote_origin: None,
                suppress_explicit_wakeup: false,
                pre_admitted: Some((admission, bug_ids.clone())),
            })
            .map_err(|e| e.to_string())?;

        let mut linked_ids = vec![rec.ticket_id.clone()];
        if let Some(ref ltid) = rec.linked_task_id {
            if !ltid.trim().is_empty() {
                linked_ids.push(ltid.clone());
            }
        }
        let (registered_goal_id, registered_tags) = ctx
            .rt
            .auto_register_dispatched_task_goal_tag(
                ctx.task_id,
                explicit_goal_id.as_deref(),
                &explicit_tags,
                &title,
                &linked_ids,
                false,
            )
            .await;

        let mut payload = json!({
            "created": newly_created,
            "reused": !newly_created,
            "goalId": registered_goal_id,
            "tags": registered_tags,
            "ticket": ctx.rt.project_single_ticket(&rec),
            "nextActionHint": "Ticket 已派发给目标项目，下游回传 summary 或需裁决时框架会自动唤醒你。如当前无其他立即可处理事项，建议直接调用 turn.end(outcome=\"succeeded\", summary=\"...\") 进入 IDLE 状态以随时承接新项目，无需原地 sleep 轮询等待。"
        });
        if !advisory_warnings.is_empty() {
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("advisoryWarnings".into(), json!(advisory_warnings));
            }
        }
        ok_payload(payload)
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
    let compact = ctx.args.bool_or("compact", true);
    let limit = ctx
        .args
        .raw("limit")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(1, 200))
        .or_else(|| compact.then_some(25));
    let view = ctx
        .rt
        .project_bug_view(crate::bugs::BugViewQuery {
            project_id: target_proj,
            kind_filter: kind,
            include_closed,
            query,
            ..Default::default()
        })
        .map_err(|e| e.to_string())?;
    let total = view.items().len();
    let projected_bugs: Vec<Value> = view
        .into_parts()
        .items
        .into_iter()
        .take(limit.unwrap_or(usize::MAX))
        .map(|item| {
            let mut val = json!(item.bug);
            if let Some(obj) = val.as_object_mut() {
                if compact {
                    for (field, max_chars) in [("description", 300usize), ("resolution", 240usize)] {
                        if let Some(s) = obj.get(field).and_then(Value::as_str) {
                            if s.chars().count() > max_chars {
                                let clipped =
                                    pipeline_runtime::operators::parse_gate::truncate_chars(
                                        s, max_chars, "...",
                                    )
                                    .0;
                                obj.insert(field.into(), Value::String(clipped));
                            }
                        }
                    }
                    if let Some(arr) = obj.get_mut("evidence").and_then(Value::as_array_mut) {
                        let ev_len = arr.len();
                        if ev_len > 3 {
                            arr.drain(..ev_len - 3);
                        }
                        for entry in arr.iter_mut() {
                            if let Some(s) = entry.as_str() {
                                if s.chars().count() > 240 {
                                    *entry = Value::String(
                                        pipeline_runtime::operators::parse_gate::truncate_chars(
                                            s, 240, "...",
                                        )
                                        .0,
                                    );
                                }
                            }
                        }
                        if ev_len > 3 {
                            obj.insert("evidenceCount".into(), Value::from(ev_len));
                        }
                    }
                    if let Some(arr) = obj.get_mut("linkedTicketIds").and_then(Value::as_array_mut)
                    {
                        let t_len = arr.len();
                        if t_len > 5 {
                            arr.drain(..t_len - 5);
                            obj.insert("linkedTicketCount".into(), Value::from(t_len));
                        }
                    }
                    if let Some(arr) = obj.get_mut("notes").and_then(Value::as_array_mut) {
                        let n_len = arr.len();
                        if n_len > 3 {
                            arr.drain(..n_len - 3);
                        }
                        for entry in arr.iter_mut() {
                            if let Some(s) = entry.as_str() {
                                if s.chars().count() > 240 {
                                    *entry = Value::String(
                                        pipeline_runtime::operators::parse_gate::truncate_chars(
                                            s, 240, "...",
                                        )
                                        .0,
                                    );
                                }
                            }
                        }
                        if n_len > 3 {
                            obj.insert("notesCount".into(), Value::from(n_len));
                        }
                    }
                } else {
                    obj.insert("availableOperations".into(), json!(item.operations));
                }
            }
            val
        })
        .collect();
    ok_payload(json!({
        "projectId": target_proj,
        "query": query,
        "includeClosed": include_closed,
        "total": total,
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
        .create_bug(BugCreateChipInput {
            project_id: target_proj,
            kind: kind,
            title: title,
            description: ctx.args.str_or("description", ""),
            severity: Some(&norm_severity),
            source: ctx.args.trimmed("source"),
            tags: ctx.args.opt_str_vec("tags"),
            evidence: ctx.args.opt_str_vec("evidence"),
            created_by: ctx.holder,
        })
        .map_err(|e| e.to_string())?;

    let hint = if is_blocking_bug {
        "该 Bug 为 P0/P1 阻断级，已入账。仅当其直接阻断当前主线交付时才处理或上报裁决。"
    } else {
        "该 Bug 为非 P0/P1（不阻断主线），已入账留痕；请立即继续当前主线任务，严禁为该旁支 Bug 中断主线或另开修复子任务。"
    };
    ok_payload(json!({
        "created": true,
        "severity": norm_severity,
        "blocking": is_blocking_bug,
        "bug": project_bug_with_ops(&rec),
        "nextActionHint": hint,
    }))
}

pub(super) fn op_bug_reopen(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let bug_id = ctx.args.req_str_with("bugId", "bug.reopen 必须提供非空 bugId")?;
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
    ok_payload(json!({ "reopened": true, "bug": project_bug_with_ops(&rec) }))
}

pub(super) fn op_bug_update(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let bug_id = ctx.args.req_str_with("bugId", "bug.update 必须提供非空 bugId")?;
    let requested_status = match ctx.args.raw("status") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let Some(raw) = v.as_str().map(str::trim) else {
                return err_outcome(
                    AgentErrorCode::InvalidInput,
                    "bug.update 非法 status 参数：必须为合法状态字符串（open | in_progress | resolved | closed | reopened）。",
                );
            };
            if raw.is_empty() {
                None
            } else {
                let Some(parsed) = BugStatus::parse_loose(raw) else {
                    return err_outcome(
                        AgentErrorCode::InvalidInput,
                        &format!(
                            "bug.update 拒绝静默忽略未知 status：`{raw}`（允许值：open | in_progress | resolved | closed | reopened）。"
                        ),
                    );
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
            (
                ctx.args.str("note"),
                ctx.args.str("evidence"),
                ctx.args.str("resolution"),
            ),
            (ctx.args.trimmed("linkedTicketId"), Some(ctx.task_id)),
            ctx.holder,
        )
        .map_err(|e| e.to_string())?;
    ok_payload(json!({ "updated": true, "bug": project_bug_with_ops(&rec) }))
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
    ok_payload(json!({
        "projectId": target_proj,
        "tickets": projected_tickets,
    }))
}

pub(super) fn op_ticket_update(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let ticket_id = ctx
        .args
        .req_str_with("ticketId", "ticket.update 必须提供非空 ticketId")?;
    let requested_status = match ctx.args.raw("status") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let Some(raw) = v.as_str().map(str::trim) else {
                return err_outcome(
                    AgentErrorCode::InvalidInput,
                    "ticket.update 非法 status 参数：必须为合法状态字符串（open | triaged | in_progress | resolved | rejected）。",
                );
            };
            if raw.is_empty() {
                None
            } else {
                match serde_json::from_value::<TicketStatus>(Value::String(raw.to_ascii_lowercase()))
                {
                    Ok(st) if st != TicketStatus::Unknown => Some(st),
                    _ => {
                        return err_outcome(
                            AgentErrorCode::InvalidInput,
                            &format!(
                                "ticket.update 拒绝未知 status：`{raw}`（严禁落入 Unknown 静默回退；允许值：open | triaged | in_progress | resolved | rejected）。"
                            ),
                        );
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
    ok_payload(json!({ "updated": true, "ticket": ctx.rt.project_single_ticket(&rec) }))
}

pub(super) fn op_ticket_resolve(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    finish_ticket(ctx, false)
}

pub(super) fn op_ticket_reject(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    finish_ticket(ctx, true)
}

fn finish_ticket(ctx: &KernelToolCtx<'_>, rejected: bool) -> Result<String, String> {
    let parsed_do = match ctx.args.trimmed("deliveryOutcome") {
        Some(raw) => Some(
            ha_types::DeliveryOutcome::parse_loose(raw)
                .ok_or_else(|| err_text(AgentErrorCode::InvalidInput, &format!("非法 deliveryOutcome `{raw}`。")))?,
        ),
        None => None,
    };
    let keys: &[&str] = if rejected {
        &["summary", "reason", "resolution"]
    } else {
        &["summary", "resolution", "reason"]
    };
    let tid = ctx
        .args
        .req_str_with("ticketId", "交还 Ticket 必须提供非空 ticketId")?;
    let Some(res_text) = ctx.args.opt_str_any(keys) else {
        return err_outcome(
            AgentErrorCode::MissingRequiredSummary,
            "交还 Ticket 必须携带非空 summary / resolution 字段，严禁空摘要结案。",
        );
    };

    let mut ticket_review_receipt_id = None;
    let mut effective_parsed_do = parsed_do;
    let mut advisory_warnings: Vec<String> = Vec::new();
    if let Some(target_ticket) = ctx.rt.get_structured_ticket(tid) {
        if !rejected {
            match ctx.rt.evaluate_ticket_delivery_acceptance(
                &target_ticket,
                ha_operators::review_op::AcceptanceConsumer::TicketResolve,
                parsed_do,
            ) {
                ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict::Allow {
                    verified_receipt,
                } => {
                    if verified_receipt.is_some()
                        && effective_parsed_do != Some(ha_types::DeliveryOutcome::Rejected)
                    {
                        effective_parsed_do = Some(ha_types::DeliveryOutcome::VerifiedDelivered);
                    }
                    ticket_review_receipt_id = verified_receipt.map(|r| r.receipt_id);
                }
                ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict::Deny {
                    reason,
                    ..
                } => {
                    eprintln!(
                        "[ticket.resolve][advisory] acceptance note for {tid} (non-blocking): {reason}"
                    );
                    advisory_warnings.push(reason);
                }
            }
        }
    }

    let rec = ctx
        .rt
        .resolve_or_reject_ticket_with_outcome(tid, ctx.holder, rejected, res_text, effective_parsed_do)
        .map_err(|e| e.to_string())?;
    ctx.rt.record_dispatch_event(
        ha_operators::subjects::s5_terminal_review_plan::DispatchLogEventSpec {
            task_id: rec.linked_task_id.as_deref().unwrap_or(ctx.task_id),
            ticket_id: Some(&rec.ticket_id),
            actor_agent_key: ctx.holder,
            target_agent_key: Some(&rec.from_agent_key),
            action: if rejected { "ticket.reject" } else { "ticket.resolve" },
            status: if rejected { "rejected" } else { "resolved" },
            review_receipt_id: ticket_review_receipt_id.as_deref(),
            summary: Some(res_text),
            ..Default::default()
        },
    );
    let mut payload = json!({
        "ok": true,
        "ticket": ctx.rt.project_single_ticket(&rec),
        "reviewReceiptId": ticket_review_receipt_id,
    });
    if !advisory_warnings.is_empty() {
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("advisoryWarnings".into(), json!(advisory_warnings));
        }
    }
    ok_payload(payload)
}

