use super::{
    err_outcome, err_text, ok_payload, ok_text, BoxToolFuture, DispatchArgsExt, KernelToolCtx,
};
use crate::EffectivePermissionInput;
use ha_operators::fsm::AgentErrorCode;
use ha_types::{ApprovalChannel, TaskStage, DEFAULT_GLOBAL_PROJECT_ID};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

pub(super) fn op_scope_status(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let vis = ha_operators::fsm::lookup_scope_visibility(
        ha_types::ConsoleAgentRole::from_agent_key(ctx.holder),
    );
    let pid = if vis.can_query_foreign_project_scope {
        ctx.args.str("projectId").or(ctx.snap.project_id.as_deref())
    } else {
        ctx.snap.project_id.as_deref()
    };
    ok_text(ctx.rt.scope_status(ctx.holder, pid).to_string())
}

pub(super) fn op_policy_manage(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let actor_policy = ha_operators::fsm::lookup_role_policy_for_key(
        ctx.holder,
        ctx.snap.policy_subagent_role(),
        false,
    );
    let actor_role = actor_policy.base_role;
    let actor_pid = ctx.snap.project_id.as_deref().or_else(|| {
        let p = ha_types::project_id_from_agent_key(ctx.holder);
        (!p.is_empty()).then_some(p)
    });
    let action = ctx.args.trimmed_or("action", "inspect");
    let default_scope = if actor_policy.can_manage_global_workspace {
        "global"
    } else {
        "project"
    };
    let requested_scope = ctx.args.trimmed_or("scope", default_scope);
    let target_pid = ctx.args.trimmed("projectId").or(actor_pid);

    if action == "inspect" {
        let overrides = ctx.rt.get_runtime_policy_overrides();
        let ws_override = ctx.snap.workspace_cwd.as_deref().map(std::path::Path::new);
        let view = ctx
            .rt
            .resolve_effective_permission_view(EffectivePermissionInput {
                agent_key: Some(ctx.holder),
                project_id: target_pid,
                workspace_cwd_override: ws_override,
                subagent_role: ctx.snap.policy_subagent_role(),
                is_design_agent: ctx.snap.is_design_member(),
                write_scope: &ctx.snap.write_scope,
                approved_extra_paths: &ctx.snap.approved_extra_paths,
            });
        return ok_payload(json!({
            "ok": true,
            "actor": ctx.holder,
            "actorRole": actor_role,
            "actorProjectId": actor_pid,
            "targetProjectId": target_pid,
            "sandboxMode": view.sandbox_mode,
            "turboOutsideWorkspaceWriteAllowed": view.turbo_outside_workspace_write_allowed,
            "roleSandboxUnrestricted": view.role_sandbox_unrestricted,
            "writeScopeExtendsSandbox": view.write_scope_extends_sandbox,
            "projectWorkspaceCwd": view.primary_path,
            "projectAllowedPaths": view.registered_allowed_paths,
            "linkedGitWorktrees": view.linked_git_worktrees,
            "effectiveAllowedPaths": view.effective_allowed_paths,
            "policyTable": ha_operators::fsm::export_effective_policy_table_json(&overrides),
        }));
    }

    let plan = { use pipeline_runtime::ontology::CompositeChip; ha_operators::subjects::s1_governance::s1_policy_governance().run(&ha_operators::subjects::s1_governance::DEFAULT_S1_POLICY_GOVERNANCE_TABLE, 
        ha_types::PolicyMutationRequest::new(actor_role, actor_pid, requested_scope, target_pid, action),
    ) }?;
    let plan_pid = plan.target_project().map(|p| p.as_str());

    match plan.action() {
        ha_types::PolicyActionKind::AddAllowedPath => {
            let pid = plan_pid.ok_or("add_allowed_path 仅支持绑定到具体 projectId")?;
            let path = ctx.args.trimmed("path").ok_or("add_allowed_path 缺少非空 path 参数")?;
            let paths = ctx
                .rt
                .register_project_worktree_path(pid, path)
                .map_err(|e| e.to_string())?;
            ok_payload(json!({ "ok": true, "action": action, "projectId": pid, "allowedPaths": paths }))
        }
        ha_types::PolicyActionKind::RemoveAllowedPath => {
            let pid = plan_pid.ok_or("remove_allowed_path 仅支持绑定到具体 projectId")?;
            let path = ctx.args.trimmed("path").ok_or("remove_allowed_path 缺少非空 path 参数")?;
            let explicit_key = ha_types::default_explicit_agent_for_project(pid);
            let paths = ctx
                .rt
                .remove_agent_allowed_path(&explicit_key, path)
                .map_err(|e| e.to_string())?;
            ok_payload(json!({ "ok": true, "action": action, "projectId": pid, "allowedPaths": paths }))
        }
        ha_types::PolicyActionKind::UpdatePolicy => match plan.scope() {
            ha_types::PolicyScope::Global => {
                let mut cur = ctx.rt.get_runtime_policy_overrides();
                if let Some(p) = ctx.args.parse_strict("roleSandboxUnrestricted")? {
                    cur.role_sandbox_unrestricted = p;
                }
                if let Some(p) = ctx.args.parse_strict("roleWriteScopeExtendsSandbox")? {
                    cur.role_write_scope_extends_sandbox = p;
                }
                if let Some(p) = ctx.args.parse_strict("approvalRouteOverrides")? {
                    cur.approval_route_overrides = p;
                }
                let saved = ctx
                    .rt
                    .set_runtime_policy_overrides(cur, Some(ctx.holder))
                    .map_err(|e| e.to_string())?;
                ok_payload(json!({
                    "ok": true,
                    "scope": "global",
                    "policyTable": ha_operators::fsm::export_effective_policy_table_json(&saved),
                }))
            }
            ha_types::PolicyScope::Project(project) => {
                let pid = project.as_str();
                let cur_all = ctx.rt.get_runtime_policy_overrides();
                let mut pov = cur_all.project_overrides.get(pid).cloned().unwrap_or_default();
                if let Some(p) = ctx.args.parse_strict("roleSandboxUnrestricted")? {
                    pov.role_sandbox_unrestricted = p;
                }
                if let Some(p) = ctx.args.parse_strict("roleWriteScopeExtendsSandbox")? {
                    pov.role_write_scope_extends_sandbox = p;
                }
                if let Some(p) = ctx.args.parse_strict("approvalRouteOverrides")? {
                    pov.approval_route_overrides = p;
                }
                let saved = ctx
                    .rt
                    .set_project_policy_override(pid, pov, Some(ctx.holder))
                    .map_err(|e| e.to_string())?;
                ok_payload(json!({
                    "ok": true,
                    "scope": "project",
                    "projectId": pid,
                    "projectOverride": saved.project_overrides.get(pid),
                }))
            }
        },
    }
}

fn slice_char_window(text: &str, char_offset: usize, char_limit: usize) -> (String, usize, bool, Option<usize>) {
    let total_chars = text.chars().count();
    let start = char_offset.min(total_chars);
    let end = start.saturating_add(char_limit).min(total_chars);
    let sliced: String = text.chars().skip(start).take(end.saturating_sub(start)).collect();
    let has_more = end < total_chars;
    (sliced, total_chars, has_more, has_more.then_some(end))
}

pub(super) fn op_inbox_list(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let ids: Vec<String> = ctx
        .args
        .str_vec("ids")
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let category = ctx
        .args
        .str("category")
        .map(ha_types::InboxCategory::from_str_loose);
    let status_filter = ctx
        .args
        .trimmed("status")
        .map(|s| s.to_ascii_lowercase());
    let priority_filter = ctx
        .args
        .trimmed("priority")
        .map(|s| s.to_ascii_lowercase());
    let keyword_lower = ctx.args.trimmed("keyword").map(|s| s.to_lowercase());
    let ref_task_filter = ctx.args.trimmed("refTaskId");
    let full = ctx.args.bool_or("full", false);
    let compact = ctx.args.bool_or("compact", !full && ids.is_empty());
    let offset = ctx.args.u64_or("offset", 0) as usize;
    let limit = ctx.args.u64_or("limit", 20).clamp(1, 100) as usize;
    let char_offset = ctx.args.u64_or("charOffset", 0) as usize;
    let char_limit = ctx.args.u64_or("charLimit", 8_000).clamp(200, 11_000) as usize;

    let include_done = ctx.args.bool_or("includeDone", false)
        || !ids.is_empty()
        || ha_operators::runtime_wire_op::inbox_status_filter_includes_done(
            status_filter.as_deref(),
        );

    let mut items = ctx.rt.list_inbox_items(Some(ctx.holder), category, include_done);
    let missing_ids: Vec<String> = if !ids.is_empty() {
        let wanted: std::collections::HashSet<&str> = ids.iter().map(String::as_str).collect();
        items.retain(|it| wanted.contains(it.id.as_str()));
        let found: std::collections::HashSet<&str> = items.iter().map(|it| it.id.as_str()).collect();
        ids.iter()
            .filter(|id| !found.contains(id.as_str()))
            .cloned()
            .collect()
    } else {
        Vec::new()
    };

    if let Some(st_f) = status_filter.as_deref() {
        use ha_operators::runtime_wire_op::InboxListStatusFilter;
        let parsed_filter = ha_operators::runtime_wire_op::parse_inbox_list_status_filter(st_f);
        items.retain(|it| match parsed_filter {
            InboxListStatusFilter::Queued => it.status == ha_types::InboxItemStatus::Queued,
            InboxListStatusFilter::Claimed => it.status == ha_types::InboxItemStatus::Claimed,
            InboxListStatusFilter::Done => ha_operators::fsm::is_inbox_terminal(it.status),
            InboxListStatusFilter::Active => ha_operators::fsm::is_inbox_active(it.status),
            InboxListStatusFilter::All => true,
        });
    }
    if let Some(pr_f) = priority_filter.as_deref() {
        items.retain(|it| {
            let p_str = format!("{:?}", it.priority).to_ascii_lowercase();
            p_str == pr_f
        });
    }
    if let Some(rt_f) = ref_task_filter {
        items.retain(|it| it.ref_task_id.as_deref() == Some(rt_f));
    }
    if let Some(kw) = keyword_lower.as_deref() {
        items.retain(|it| {
            it.id.to_lowercase().contains(kw)
                || it.title.to_lowercase().contains(kw)
                || it.summary.to_lowercase().contains(kw)
                || it.source.to_lowercase().contains(kw)
                || it
                    .ref_task_id
                    .as_deref()
                    .is_some_and(|s| s.to_lowercase().contains(kw))
                || it
                    .ref_ticket_id
                    .as_deref()
                    .is_some_and(|s| s.to_lowercase().contains(kw))
        });
    }

    let total = items.len();
    let start = offset.min(total);
    let end = start.saturating_add(limit).min(total);
    let has_more = end < total;
    let page: Vec<Value> = items[start..end]
        .iter()
        .map(|it| {
            let mut val = serde_json::to_value(it).unwrap_or(Value::Null);
            if let Some(obj) = val.as_object_mut() {
                if let Some(raw_summary) = obj
                    .get("summary")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
                {
                    if compact {
                        if raw_summary.chars().count() > 280 {
                            let (clipped, _) = pipeline_runtime::operators::parse_gate::truncate_chars(
                                &raw_summary,
                                280,
                                "...",
                            );
                            obj.insert("summary".into(), Value::String(clipped));
                            obj.insert("summaryTruncated".into(), Value::Bool(true));
                        }
                    } else if raw_summary.chars().count() > char_offset.saturating_add(char_limit)
                        || char_offset > 0
                    {
                        let (sliced, total_chars, s_more, s_next) =
                            slice_char_window(&raw_summary, char_offset, char_limit);
                        obj.insert("summary".into(), Value::String(sliced));
                        obj.insert("summaryTotalChars".into(), Value::from(total_chars as u64));
                        obj.insert("summaryHasMore".into(), Value::Bool(s_more));
                        if let Some(nx) = s_next {
                            obj.insert("summaryNextCharOffset".into(), Value::from(nx as u64));
                        }
                    }
                }
            }
            val
        })
        .collect();

    ok_payload(json!({
        "ok": true,
        "agentKey": ctx.holder,
        "total": total,
        "offset": start,
        "limit": limit,
        "count": page.len(),
        "hasMore": has_more,
        "nextOffset": has_more.then_some(end),
        "compact": compact,
        "missingIds": missing_ids,
        "items": page,
    }))
}

pub(super) fn op_inbox_claim(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let ids = ctx.args.str_vec("ids");
    let claimed = ctx
        .rt
        .claim_inbox_items(Some(ctx.holder), &ids, Some(ctx.task_id))
        .map_err(|e| e.to_string())?;
    ok_payload(json!({ "ok": true, "claimedCount": claimed.len(), "claimed": claimed }))
}

pub(super) fn op_inbox_complete(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let ids = ctx.args.str_vec("ids");
    let updated = ctx
        .rt
        .complete_inbox_items(ctx.holder, &ids, ctx.args.bool_or("dismiss", false))
        .map_err(|e| e.to_string())?;
    ok_payload(json!({ "ok": true, "updatedCount": updated.len(), "items": updated }))
}

pub(super) fn op_board_read(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let pid = ctx.args.str("projectId").or(ctx.snap.project_id.as_deref());
    let mut out = ctx.rt.unified_state_snapshot(ctx.holder, pid);
    if let Some(obj) = out.as_object_mut() {
        let center_pid = pid.unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
        let root_scope = ctx.snap.parent_task_id.as_deref();
        obj.insert(
            "projectCenter".into(),
            ctx.rt
                .project_center_projection(center_pid, root_scope, Some(ctx.holder)),
        );
    }
    ok_text(out.to_string())
}

pub(super) fn op_session_list(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let pid = ctx.args.str("projectId").or(ctx.snap.project_id.as_deref());
    ok_text(
        ctx.rt
            .list_agent_sessions_summary(ctx.holder, pid)
            .to_string(),
    )
}

pub(super) fn op_checkpoint_search(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let mut tags = ctx.args.str_vec("tags");
    if let Some(tag_single) = ctx.args.trimmed("tag").filter(|s| !s.is_empty()) {
        tags.push(tag_single.to_string());
    }
    if let Some(gid) = ctx.args.trimmed("goalId").filter(|s| !s.is_empty()) {
        tags.push(ha_types::normalize_goal_short_tag(gid));
    }
    let match_all = ctx
        .args
        .trimmed("tagMatch")
        .is_some_and(|m| m.eq_ignore_ascii_case("all"));
    let sort_asc = ctx.args.str("sort") == Some("asc");
    let only_completed = ctx.args.bool_or("onlyCompleted", false);
    let include_all_milestones = ctx.args.bool_or("includeAllMilestones", false);
    let results = ctx.rt.search_checkpoints_filtered(
        Some(ctx.holder),
        &crate::checkpoint_mgmt::CheckpointSearchOptions {
            keyword: ctx.args.str("keyword"),
            tags: &tags,
            match_all,
            before: ctx.args.str("before"),
            on_date: ctx.args.str("onDate"),
            sort_asc,
            only_completed,
            include_all_milestones,
        },
    );
    ok_payload(json!({
        "count": results.len(),
        "tagsFilter": tags,
        "onlyCompleted": only_completed,
        "sort": if sort_asc { "asc" } else { "desc" },
        "checkpoints": results,
    }))
}

fn ensure_checkpoint_task_access(ctx: &KernelToolCtx<'_>, tid: &str) -> Result<(), String> {
    if tid == ctx.task_id {
        return Ok(());
    }
    let snap = load_full_task_snapshot(ctx.rt, tid)
        .ok_or_else(|| err_text(AgentErrorCode::ResourceNotFound, &format!("找不到任务：{tid}")))?;
    let caller_pid = ctx.caller_project_id();
    let visibility = ha_operators::fsm::lookup_scope_visibility(
        ha_types::ConsoleAgentRole::from_agent_key(ctx.holder),
    );
    if visibility.can_see_foreign_projects
        || ha_types::is_global_project(caller_pid)
        || ctx.rt.task_belongs_to_project(&snap, caller_pid)
    {
        return Ok(());
    }
    Err(err_text(
        AgentErrorCode::CrossProjectAccessDenied,
        &format!(
            "跨项目访问拒绝：调用者项目 {caller_pid} 无权读取或修改任务 {tid} 的 checkpoint"
        ),
    ))
}

pub(super) fn op_checkpoint_edit(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let tid = ctx.args.str_or("taskId", ctx.task_id);
    ensure_checkpoint_task_access(ctx, tid)?;
    let cid = ctx.args.str_or("checkpointId", "");
    let has_tags_arg = ctx.call.arguments.contains_key("tags")
        || ctx
            .call
            .arguments
            .get("params")
            .and_then(Value::as_object)
            .is_some_and(|p| p.contains_key("tags"));
    let raw_tags = ctx.args.str_vec("tags");
    let t = ctx
        .rt
        .edit_checkpoint_with_tags(
            tid,
            cid,
            ctx.args.str("title"),
            ctx.args.str("summary"),
            ctx.args.str("detail"),
            has_tags_arg.then_some(raw_tags.as_slice()),
        )
        .map_err(|e| e.to_string())?;
    ok_payload(json!({ "edited": true, "taskId": t.snapshot.task_id }))
}

pub(super) fn op_checkpoint_prune(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let ids = ctx.args.str_vec("checkpointIds");
    let res = ctx.rt.prune_checkpoints(
        Some(ctx.holder),
        &ids,
        ctx.args.str("keyword"),
        ctx.args.str("before"),
        ctx.args.str("onDate"),
        ctx.args.bool_or("dryRun", false),
    );
    ok_text(res.to_string())
}

fn load_full_task_snapshot(rt: &crate::KernelRuntime, tid: &str) -> Option<ha_types::TaskSnapshot> {
    let cached = rt.read_scheduler().tasks.get(tid).cloned()?;
    let needs_disk_reload = cached.checkpoints.is_empty()
        || cached.archived
        || cached.stage == Some(TaskStage::Closed)
        || cached.status.is_terminal();
    if needs_disk_reload {
        rt.store.rebuild_task_snapshot(tid).or_else(|| Some(cached.as_ref().clone()))
    } else {
        Some(cached.as_ref().clone())
    }
}

fn resolve_projected_task_bug_ids(rt: &crate::KernelRuntime, tid: &str) -> Vec<String> {
    rt.resolve_bug_ids_for_task(tid)
}

fn compact_journal_entry_data(
    data: &mut BTreeMap<String, Value>,
    max_str_chars: usize,
    max_arg_chars: usize,
) {
    data.remove("modelTiming");
    for field in [
        "output", "text", "detail", "summary", "message", "error", "command", "content",
        "stdout", "stderr",
    ] {
        if let Some(s) = data.get(field).and_then(Value::as_str) {
            if s.chars().count() > max_str_chars {
                let clipped = pipeline_runtime::operators::parse_gate::truncate_chars(
                    s,
                    max_str_chars,
                    "...",
                )
                .0;
                data.insert(field.into(), Value::String(clipped));
            }
        }
    }
    if let Some(Value::Object(arg_map)) = data.get_mut("arguments") {
        for (_, v) in arg_map.iter_mut() {
            if let Value::String(s) = v {
                if s.chars().count() > max_arg_chars {
                    *v = Value::String(
                        pipeline_runtime::operators::parse_gate::truncate_chars(
                            s,
                            max_arg_chars,
                            "...",
                        )
                        .0,
                    );
                }
            }
        }
    }
}

fn slice_chars_window(text: &str, char_offset: usize, char_limit: usize) -> (String, usize, bool, usize) {
    let total = text.chars().count();
    let start = char_offset.min(total);
    let end = start.saturating_add(char_limit).min(total);
    let slice: String = text.chars().skip(start).take(end.saturating_sub(start)).collect();
    let has_more = end < total;
    (slice, total, has_more, end)
}

fn extract_match_snippet(
    haystack: &str,
    needle_lower: &str,
    before_chars: usize,
    after_chars: usize,
) -> Option<String> {
    let lower_hay = haystack.to_lowercase();
    let byte_idx = lower_hay.find(needle_lower)?;
    let match_char_start = lower_hay[..byte_idx].chars().count();
    let match_char_len = needle_lower.chars().count();
    let chars: Vec<char> = haystack.chars().collect();
    let total = chars.len();
    let start = match_char_start.saturating_sub(before_chars).min(total);
    let end = match_char_start
        .saturating_add(match_char_len)
        .saturating_add(after_chars)
        .min(total);
    let mut out = String::new();
    if start > 0 {
        out.push_str("...");
    }
    out.extend(&chars[start..end]);
    if end < total {
        out.push_str("...");
    }
    Some(out)
}

pub(super) fn op_checkpoint_read(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let tid = ctx.args.str_or("taskId", ctx.task_id);
    ensure_checkpoint_task_access(ctx, tid)?;
    let target_cid = ctx.args.trimmed("checkpointId");
    let compact = ctx.args.bool_or("compact", true);
    let include_trace = ctx.args.bool_or("includeTrace", false);
    let keyword = ctx
        .args
        .trimmed("keyword")
        .or_else(|| ctx.args.trimmed("query"));
    let keyword_lower = keyword.map(|k| k.to_lowercase());
    let kinds: Vec<String> = ctx
        .args
        .str_vec("kinds")
        .into_iter()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let exact_seq = ctx.args.opt_u64("seq");
    let from_seq_arg = ctx.args.opt_u64("fromSeq");
    let to_seq_arg = ctx.args.opt_u64("toSeq");
    let full = ctx.args.bool_or("full", false) || !compact;
    let char_offset = ctx.args.u64_or("charOffset", 0) as usize;
    let char_limit = ctx.args.u64_or("charLimit", 8_000).clamp(200, 11_000) as usize;
    let offset_explicit = ctx.args.opt_u64("offset").is_some();
    let offset = ctx.args.u64_or("offset", 0) as usize;
    let effective_include_trace = include_trace
        || keyword.is_some()
        || !kinds.is_empty()
        || exact_seq.is_some()
        || from_seq_arg.is_some()
        || to_seq_arg.is_some();
    let limit = if compact && !full {
        ctx.args
            .alias_u64(&["traceLimit", "limit"])
            .unwrap_or(12)
            .clamp(1, 20) as usize
    } else {
        ctx.args
            .alias_u64(&["traceLimit", "limit"])
            .unwrap_or(40)
            .clamp(1, 100) as usize
    };
    let layers = ctx.rt.store.get_checkpoint_index_layers(tid);
    let snap_opt = load_full_task_snapshot(ctx.rt, tid);
    let ckpts = snap_opt
        .as_ref()
        .map(|s| s.checkpoints.clone())
        .unwrap_or_default();
    let total_ckpts = ckpts.len();

    let mut read_tags = ctx.args.str_vec("tags");
    if let Some(gid) = ctx.args.trimmed("goalId").filter(|s| !s.is_empty()) {
        read_tags.push(ha_types::normalize_goal_short_tag(gid));
    }
    let read_match_all = ctx
        .args
        .trimmed("tagMatch")
        .is_some_and(|m| m.eq_ignore_ascii_case("all"));
    let filtered_ckpts: Vec<&ha_types::CheckpointData> = match target_cid {
        Some(cid) => ckpts.iter().filter(|c| c.checkpoint_id == cid).collect(),
        None => ckpts
            .iter()
            .filter(|c| {
                ha_operators::checkpoint_op::checkpoint_matches_tag_filter(
                    &c.tags,
                    &read_tags,
                    read_match_all,
                )
            })
            .collect(),
    };
    let selected_ckpts: &[&ha_types::CheckpointData] = if compact && target_cid.is_none() {
        &filtered_ckpts[filtered_ckpts.len().saturating_sub(5)..]
    } else {
        &filtered_ckpts[..]
    };
    let projected_ckpts: Vec<Value> = selected_ckpts
        .iter()
        .map(|c| {
            let mut val = serde_json::to_value(c).unwrap_or(Value::Null);
            if let Some(obj) = val.as_object_mut() {
                if compact {
                    if let Some(fp) = obj.remove("workspaceFingerprint") {
                        if !fp.is_null() {
                            obj.insert("hasWorkspaceFingerprint".into(), Value::Bool(true));
                        }
                    }
                }
                if !full {
                    if let Some(detail) = obj.get("detail").and_then(Value::as_str) {
                        if detail.chars().count() > 600 {
                            let clipped = pipeline_runtime::operators::parse_gate::truncate_chars(
                                detail, 600, "...",
                            )
                            .0;
                            obj.insert("detail".into(), Value::String(clipped));
                        }
                    }
                    if let Some(comp) = obj.get_mut("compressed").and_then(Value::as_object_mut) {
                        for field in ["process", "summary"] {
                            if let Some(s) = comp.get(field).and_then(Value::as_str) {
                                if s.chars().count() > 600 {
                                    let clipped =
                                        pipeline_runtime::operators::parse_gate::truncate_chars(
                                            s, 600, "...",
                                        )
                                        .0;
                                    comp.insert(field.into(), Value::String(clipped));
                                }
                            }
                        }
                        if let Some(changes) =
                            comp.get_mut("fileChanges").and_then(Value::as_array_mut)
                        {
                            if changes.len() > 30 {
                                let full_len = changes.len();
                                changes.truncate(30);
                                comp.insert("fileChangesTotal".into(), Value::from(full_len));
                            }
                        }
                    }
                }
            }
            val
        })
        .collect();

    let mut resp = json!({
        "taskId": tid,
        "checkpointCount": total_ckpts,
        "indexLayers": layers,
        "checkpoints": projected_ckpts,
    });

    if full && target_cid.is_some() && !effective_include_trace {
        if let Some(first_val) = projected_ckpts.first() {
            let full_json = serde_json::to_string(first_val).unwrap_or_default();
            let total_chars = full_json.chars().count();
            if total_chars > char_limit || char_offset > 0 {
                let (slice, total, has_more_chars, next_char_offset) =
                    slice_chars_window(&full_json, char_offset, char_limit);
                if let Some(obj) = resp.as_object_mut() {
                    obj.insert(
                        "checkpoints".into(),
                        json!([{
                            "checkpointId": first_val.get("checkpointId").cloned().unwrap_or(Value::Null),
                            "title": first_val.get("title").cloned().unwrap_or(Value::Null),
                            "outcome": first_val.get("outcome").cloned().unwrap_or(Value::Null),
                        }]),
                    );
                    obj.insert("fullText".into(), Value::String(slice));
                    obj.insert("charOffset".into(), Value::from(char_offset));
                    obj.insert("charLimit".into(), Value::from(char_limit));
                    obj.insert("totalChars".into(), Value::from(total));
                    obj.insert("hasMoreChars".into(), Value::Bool(has_more_chars));
                    if has_more_chars {
                        obj.insert("nextCharOffset".into(), Value::from(next_char_offset));
                    }
                }
            }
        }
    }

    if effective_include_trace {
        let entries = ctx.rt.store.replay(&ctx.rt.store.journal_path(tid));
        if let Some(seq_target) = exact_seq {
            if let Some(obj) = resp.as_object_mut() {
                obj.insert("seq".into(), Value::from(seq_target));
            }
            let paired_result_seq = entries
                .iter()
                .find(|e| e.seq == seq_target && e.kind == "tool.call")
                .and_then(|e| {
                    e.data
                        .get("callId")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
                .and_then(|cid| {
                    entries
                        .iter()
                        .find(|e| {
                            e.seq > seq_target
                                && e.kind == "tool.result"
                                && e.data
                                    .get("callId")
                                    .and_then(Value::as_str)
                                    .map(str::trim)
                                    == Some(cid)
                        })
                        .map(|e| e.seq)
                });
            match entries.into_iter().find(|e| e.seq == seq_target) {
                None => {
                    if let Some(obj) = resp.as_object_mut() {
                        obj.insert("traceFound".into(), Value::Bool(false));
                        obj.insert("traceEntry".into(), Value::Null);
                        obj.insert("traceEntries".into(), Value::Array(Vec::new()));
                    }
                }
                Some(entry) => {
                    let full_entry = json!({
                        "seq": entry.seq,
                        "ts": entry.ts,
                        "kind": entry.kind,
                        "data": entry.data,
                    });
                    let serialized = serde_json::to_string(&full_entry).unwrap_or_default();
                    let total_chars = serialized.chars().count();
                    if let Some(obj) = resp.as_object_mut() {
                        obj.insert("traceFound".into(), Value::Bool(true));
                        if let Some(rseq) = paired_result_seq {
                            obj.insert("pairedResultSeq".into(), Value::from(rseq));
                        }
                        obj.insert("totalChars".into(), Value::from(total_chars));
                        if total_chars <= char_limit && char_offset == 0 {
                            obj.insert("hasMoreChars".into(), Value::Bool(false));
                            obj.insert("traceEntry".into(), full_entry.clone());
                            obj.insert("traceEntries".into(), Value::Array(vec![full_entry]));
                        } else {
                            let (slice, total, has_more_chars, next_char_offset) =
                                slice_chars_window(&serialized, char_offset, char_limit);
                            obj.insert("ts".into(), Value::String(entry.ts));
                            obj.insert("kind".into(), Value::String(entry.kind));
                            obj.insert("charOffset".into(), Value::from(char_offset));
                            obj.insert("charLimit".into(), Value::from(char_limit));
                            obj.insert("totalChars".into(), Value::from(total));
                            obj.insert("hasMoreChars".into(), Value::Bool(has_more_chars));
                            if has_more_chars {
                                obj.insert("nextCharOffset".into(), Value::from(next_char_offset));
                            }
                            obj.insert("traceEntryText".into(), Value::String(slice));
                        }
                    }
                }
            }
            return ok_payload(resp);
        }

        let search_entire_journal = keyword.is_some()
            && target_cid.is_none()
            && from_seq_arg.is_none()
            && to_seq_arg.is_none();
        let selected = if search_entire_journal {
            None
        } else {
            target_cid
                .and_then(|cid| ckpts.iter().find(|c| c.checkpoint_id == cid))
                .or_else(|| {
                    snap_opt
                        .as_ref()
                        .and_then(|s| s.active_checkpoint_id.as_deref())
                        .and_then(|aid| ckpts.iter().find(|c| c.checkpoint_id == aid))
                })
                .or_else(|| ckpts.last())
        };
        let (base_from, base_to) = if search_entire_journal {
            (1, None)
        } else {
            selected
                .map(|c| ha_operators::context_op::resolve_checkpoint_trace_seq_bounds(c, &entries))
                .unwrap_or((1, None))
        };
        let from_seq = from_seq_arg.unwrap_or(base_from);
        let to_seq = to_seq_arg.or(base_to);

        let filtered: Vec<Value> = entries
            .into_iter()
            .filter(|e| e.seq >= from_seq && to_seq.is_none_or(|hi| e.seq <= hi))
            .filter(|e| {
                kinds.is_empty() || kinds.iter().any(|k| k == &e.kind.to_lowercase())
            })
            .filter_map(|e| {
                let raw_data_json = keyword_lower
                    .as_deref()
                    .map(|_| serde_json::to_string(&e.data).unwrap_or_default());
                let match_snippet = if let Some(needle) = keyword_lower.as_deref() {
                    let hay = raw_data_json.as_deref().unwrap_or("");
                    let in_kind = e.kind.to_lowercase().contains(needle);
                    let snippet = extract_match_snippet(hay, needle, 180, 260);
                    if !in_kind && snippet.is_none() {
                        return None;
                    }
                    snippet
                } else {
                    None
                };
                let mut data = e.data;
                if !full {
                    if keyword.is_some() {
                        compact_journal_entry_data(&mut data, 320, 200);
                    } else if compact {
                        compact_journal_entry_data(&mut data, 400, 240);
                    }
                }
                let mut item = json!({
                    "seq": e.seq,
                    "ts": e.ts,
                    "kind": e.kind,
                    "data": data,
                });
                if !full {
                    if let Some(snippet) = match_snippet {
                        if let Some(item_obj) = item.as_object_mut() {
                            item_obj.insert("matchSnippet".into(), Value::String(snippet));
                        }
                    }
                }
                Some(item)
            })
            .collect();
        let total = filtered.len();
        let raw_page: Vec<Value> = if !offset_explicit && keyword.is_none() && total > limit {
            filtered.into_iter().skip(total - limit).collect()
        } else {
            filtered.into_iter().skip(offset).take(limit).collect()
        };
        let char_budget: usize = if full { 10_000 } else { 5_500 };
        let page: Vec<Value> = {
            let mut used_chars = 0usize;
            let mut kept = Vec::new();
            if !offset_explicit && keyword.is_none() {
                for val in raw_page.into_iter().rev() {
                    let item_chars = serde_json::to_string(&val)
                        .map(|s| s.chars().count())
                        .unwrap_or(0);
                    if !kept.is_empty() && used_chars.saturating_add(item_chars) > char_budget {
                        break;
                    }
                    used_chars = used_chars.saturating_add(item_chars);
                    kept.push(val);
                }
                kept.reverse();
            } else {
                for val in raw_page {
                    let item_chars = serde_json::to_string(&val)
                        .map(|s| s.chars().count())
                        .unwrap_or(0);
                    if !kept.is_empty() && used_chars.saturating_add(item_chars) > char_budget {
                        break;
                    }
                    used_chars = used_chars.saturating_add(item_chars);
                    kept.push(val);
                }
            }
            kept
        };
        let trace_truncated = page.len() < total;
        let has_more = if !offset_explicit && keyword.is_none() {
            total > page.len()
        } else {
            offset.saturating_add(page.len()) < total
        };
        if let Some(obj) = resp.as_object_mut() {
            obj.insert(
                "traceCheckpointId".into(),
                selected
                    .map(|c| Value::from(c.checkpoint_id.as_str()))
                    .unwrap_or(Value::Null),
            );
            obj.insert("traceFromSeq".into(), Value::from(from_seq));
            obj.insert(
                "traceToSeq".into(),
                to_seq.map(Value::from).unwrap_or(Value::Null),
            );
            if let Some(kw) = keyword {
                obj.insert("keyword".into(), Value::String(kw.to_string()));
            }
            if !kinds.is_empty() {
                obj.insert("kinds".into(), json!(kinds));
            }
            obj.insert("traceTotal".into(), Value::from(total));
            obj.insert("totalTraceEntries".into(), Value::from(total));
            obj.insert("traceTruncated".into(), Value::Bool(trace_truncated));
            obj.insert("traceHasMore".into(), Value::Bool(has_more));
            if has_more && (offset_explicit || keyword.is_some()) {
                obj.insert(
                    "nextOffset".into(),
                    Value::from(offset.saturating_add(page.len())),
                );
            }
            obj.insert("traceEntries".into(), Value::Array(page));
        }
    }

    ok_payload(resp)
}

fn collect_live_branch_child_ids(
    st: &crate::TaskSchedulerState,
    parent_task_id: &str,
    parent_branch_epoch: u64,
) -> Vec<String> {
    let mut ids: Vec<String> = st
        .tasks
        .values()
        .filter(|child| {
            !child.archived
                && child.parent_task_id.as_deref() == Some(parent_task_id)
                && child.stage != Some(TaskStage::Closed)
                && !crate::KernelRuntime::effective_task_status_in_state(st, child).is_terminal()
                && child
                    .parent_branch_epoch
                    .is_none_or(|ep| ep == parent_branch_epoch)
        })
        .map(|c| c.task_id.clone())
        .collect();
    ids.sort();
    ids
}

fn resolve_task_cwd_path(rt: &crate::KernelRuntime, snap: &ha_types::TaskSnapshot) -> Option<std::path::PathBuf> {
    snap.workspace_cwd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| {
            snap.project_id
                .as_deref()
                .and_then(|pid| rt.find_project_cwd(pid))
                .map(std::path::PathBuf::from)
        })
}

pub(super) fn op_checkpoint_tree(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    if !ha_operators::checkpoint_tree_op::is_checkpoint_cursor_op_enabled(
        ha_operators::checkpoint_tree_op::CheckpointCursorState::Active,
        ha_operators::checkpoint_tree_op::CheckpointCursorOp::InspectTree,
    ) {
        return Err("CheckpointCursor transition forbids InspectTree".into());
    }
    let tid = ctx.args.str_or("taskId", ctx.task_id);
    ensure_checkpoint_task_access(ctx, tid)?;
    let snap = load_full_task_snapshot(ctx.rt, tid)
        .ok_or_else(|| format!("找不到任务：{tid}"))?;
    let lineage = ha_operators::checkpoint_tree_op::resolve_active_checkpoint_lineage(
        &snap.checkpoints,
        snap.active_checkpoint_id.as_deref(),
    );
    let last_boundary_seq = lineage
        .active_spine
        .last()
        .and_then(|c| c.journal_to_seq)
        .unwrap_or(0);
    let entries = ctx.rt.store.replay(&ctx.rt.store.journal_path(tid));
    let unsaved_steps_count = entries.iter().filter(|e| e.seq > last_boundary_seq).count();

    let (live_branch_children, loads_used) = {
        let st = ctx.rt.read_scheduler();
        (
            collect_live_branch_child_ids(&st, tid, snap.branch_epoch),
            st.checkpoint_loads_by_task.get(tid).copied().unwrap_or(0),
        )
    };
    let remaining_loads =
        ha_operators::checkpoint_tree_op::MAX_CHECKPOINT_LOADS_PER_TURN.saturating_sub(loads_used);

    let active_spine_json: Vec<Value> = lineage
        .active_spine
        .iter()
        .map(|c| {
            let anchored_abandoned = lineage
                .abandoned_by_anchor
                .get(&c.checkpoint_id)
                .map(|nodes| {
                    nodes
                        .iter()
                        .map(|ab| {
                            json!({
                                "checkpointId": ab.checkpoint_id,
                                "title": ab.title,
                                "tags": ab.tags,
                                "reason": ab.abandoned_reason.as_deref().unwrap_or(&ab.detail),
                                "lessonLearned": ab.abandoned_lesson.as_deref().unwrap_or(&ab.summary),
                                "journalFromSeq": ab.journal_from_seq,
                                "journalToSeq": ab.journal_to_seq,
                            })
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            json!({
                "checkpointId": c.checkpoint_id,
                "parentCheckpointId": c.parent_checkpoint_id,
                "kind": c.kind,
                "title": c.title,
                "summary": c.summary,
                "tags": c.tags,
                "isCurrentActive": lineage.active_checkpoint_id == Some(c.checkpoint_id.as_str()),
                "hasWorkspaceFingerprint": c.workspace_fingerprint.is_some(),
                "journalFromSeq": c.journal_from_seq,
                "journalToSeq": c.journal_to_seq,
                "createdAt": c.created_at,
                "abandonedBranchesHere": anchored_abandoned,
            })
        })
        .collect();
    let abandoned_branches =
        ha_operators::checkpoint_tree_op::project_abandoned_branches_json(&snap.checkpoints);

    ok_payload(json!({
        "taskId": tid,
        "activeCheckpointId": lineage.active_checkpoint_id,
        "branchEpoch": snap.branch_epoch,
        "unsavedStepsCount": unsaved_steps_count,
        "liveBranchChildren": live_branch_children,
        "remainingLoadsThisTurn": remaining_loads,
        "activeSpine": active_spine_json,
        "abandonedBranches": abandoned_branches,
    }))
}

pub(super) fn op_checkpoint_save(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    if !ha_operators::checkpoint_tree_op::is_checkpoint_cursor_op_enabled(
        ha_operators::checkpoint_tree_op::CheckpointCursorState::Active,
        ha_operators::checkpoint_tree_op::CheckpointCursorOp::Save,
    ) {
        return Err("CheckpointCursor transition forbids Save".into());
    }
    let snap = load_full_task_snapshot(ctx.rt, ctx.task_id)
        .ok_or_else(|| format!("找不到当前任务：{}", ctx.task_id))?;
    if snap.stage == Some(TaskStage::Closed) || snap.status.is_terminal() {
        return Err(format!(
            "任务 {} 已处于终态，不能再执行 checkpoint.save。",
            ctx.task_id
        ));
    }

    let entries = ctx.rt.store.replay(&ctx.rt.store.journal_path(ctx.task_id));
    let ckpt_bound = snap
        .checkpoints
        .iter()
        .filter(|c| c.branch_status == ha_types::CheckpointBranchStatus::Active)
        .filter_map(|c| c.journal_to_seq)
        .max()
        .unwrap_or(0);
    let journal_bound = entries
        .iter()
        .filter(|e| e.kind == "checkpoint" || e.kind == "checkpoint.branched")
        .map(|e| e.seq)
        .max()
        .unwrap_or(0);
    let prev_boundary_seq = ckpt_bound.max(journal_bound);
    let max_seq = entries.last().map(|e| e.seq).unwrap_or(0);
    let journal_from_seq = prev_boundary_seq.saturating_add(1).min(max_seq.max(1));
    let journal_to_seq = max_seq.max(journal_from_seq);
    let span_tool_calls = entries
        .iter()
        .filter(|e| e.seq >= journal_from_seq && e.seq <= journal_to_seq && e.kind == "tool.call")
        .count();

    let compact_flag = ctx.call.arguments.get("compact").and_then(Value::as_bool);
    let explicit_archive_only = compact_flag == Some(false);
    let explicit_compact = compact_flag == Some(true);
    let summary_arg = ctx.args.trimmed("summary").filter(|s| !s.is_empty());
    let conclusion_arg = ctx.args.trimmed("conclusion").filter(|s| !s.is_empty());
    let detail_arg = ctx.args.trimmed("detail").filter(|s| !s.is_empty());
    let effective_tier2 = summary_arg.or(conclusion_arg);
    let has_structured_payload = ctx.args.trimmed("title").is_some_and(|s| !s.is_empty())
        && effective_tier2.is_some();
    let mut verified_facts = ctx.args.str_vec("verifiedFacts");
    let conc_chars = detail_arg
        .or(conclusion_arg)
        .or(summary_arg)
        .map_or(0, |s| s.chars().count());
    if !verified_facts.iter().any(|f| !f.trim().is_empty())
        && has_structured_payload
        && ((span_tool_calls < 5 && conc_chars >= 20) || conc_chars >= 80)
    {
        if let Some(conc) = conclusion_arg.or(summary_arg).filter(|s| !s.is_empty()) {
            verified_facts.push(conc.to_string());
        }
    }
    let has_verified_facts = verified_facts.iter().any(|f| !f.trim().is_empty());
    let artifacts = ctx.args.str_vec("artifacts");
    let has_explicit_artifacts = artifacts.iter().any(|a| !a.trim().is_empty());
    let next_goal = ctx.args.trimmed("nextGoal").map(ToString::to_string);
    let raw_tags = ctx.args.str_vec("tags");
    let explicit_goal_id = ctx.args.trimmed("goalId").filter(|s| !s.is_empty());
    let ctx_tunables = ctx.rt.bedrock_tunables().context;
    let explicit_keep_recent_steps = ctx
        .args
        .opt_u64("keepRecentSteps")
        .map(|n| (n as usize).min(ctx_tunables.agent_save_keep_recent_steps));
    let human_input_count = entries
        .iter()
        .filter(|e| {
            e.kind == "task.input"
                && (e.data.get("isHumanOrigin").and_then(Value::as_bool) == Some(true)
                    || ha_operators::runtime_wire_op::is_checkpoint_human_input_source(
                        e.data.get("source").and_then(Value::as_str),
                    ))
        })
        .count();
    let has_steering_followup_input = entries.iter().any(|e| {
        e.kind == "task.input"
            && ha_operators::runtime_wire_op::is_checkpoint_steering_followup_source(
                e.data.get("source").and_then(Value::as_str),
            )
    });
    let bypass_low_watermark = explicit_keep_recent_steps.is_some()
        || snap.turn_count > 1
        || human_input_count >= 2
        || has_steering_followup_input
        || (!snap.checkpoints.is_empty() && human_input_count >= 1);
    let latest_tokens = ctx
        .rt
        .latest_task_usage_input_tokens(ctx.task_id, ctx.holder)
        .map(|v| v as usize)
        .or_else(|| {
            ctx.pre_save_messages.and_then(|msgs| {
                ha_operators::wasm_chips::budget::estimate_messages_tokens_wasm(0, msgs, None).ok()
            })
        })
        .unwrap_or(0);
    let below_min_compact_watermark = !bypass_low_watermark
        && latest_tokens < ctx_tunables.agent_save_min_compact_tokens
        && span_tool_calls < ctx_tunables.agent_save_min_compact_span_steps;
    let mode = ha_operators::checkpoint_op::resolve_agent_save_execution_mode_with_facts(
        ctx.in_live_turn_loop,
        explicit_archive_only,
        explicit_compact,
        has_structured_payload,
        has_verified_facts,
        below_min_compact_watermark,
    );
    let gated_by_low_watermark = ctx.in_live_turn_loop
        && !explicit_archive_only
        && !explicit_compact
        && has_structured_payload
        && below_min_compact_watermark;

    if mode == ha_operators::checkpoint_op::AgentSaveExecutionMode::AtomicLlmSummarizeAndCompact {
        let mut hint_facts = verified_facts;
        if let Some(conc) = ctx.args.trimmed("conclusion").filter(|s| !s.is_empty()) {
            if hint_facts.is_empty() {
                hint_facts.push(conc.to_string());
            }
        }
        let reason = ctx
            .args
            .trimmed("reason")
            .or_else(|| ctx.args.trimmed("conclusion"))
            .map(ToString::to_string);
        let title_hint = ctx.args.trimmed("title").map(ToString::to_string);
        drop(ctx.rt.arm_pending_atomic_checkpoint_save(
            ctx.task_id,
            crate::PendingAtomicCheckpointSave {
                reason,
                title_hint,
                goal_id: explicit_goal_id.map(ToString::to_string),
                tags: raw_tags,
                next_goal_hint: next_goal,
                hint_facts,
                hint_artifacts: artifacts,
                defer_on_steering: true,
                from_goal_update: false,
            },
        ));
        return Ok(serde_json::to_string(&json!({
            "ok": true,
            "saved": false,
            "atomicCompactionScheduled": true,
            "mode": "atomic_llm_summarize_and_compact",
            "liveContextResetScheduled": true,
            "message": "已触发原子总结压缩：下一跳将自动生成结构化 Checkpoint 并重建精简上下文后继续推理。",
        }))
        .unwrap_or_default());
    }

    let title_raw = ctx.args.trimmed("title").ok_or("checkpoint.save 需要非空 title")?;
    let tier2_summary = effective_tier2
        .ok_or("checkpoint.save 需要非空 summary 或 conclusion")?;
    let tier3_result = detail_arg.or(conclusion_arg).unwrap_or(tier2_summary);
    let title: String = title_raw.replace('\n', " ").trim().chars().take(50).collect();

    let save_advisory = if ha_operators::fsm::evaluate_checkpoint_save_advisory(
        span_tool_calls,
        has_verified_facts,
        tier3_result.chars().count(),
    ) == ha_operators::fsm::CheckpointSaveAdvisoryAction::AcceptWithEnrichAdvisory
    {
        Some(format!(
            "建议下次补充 verifiedFacts（已核验文件路径、符号、命令与实测结果）与 artifacts：本段已执行 {span_tool_calls} 次工具调用（本次已按无阻断原则正常保存）。"
        ))
    } else {
        None
    };

    let lineage = ha_operators::checkpoint_tree_op::resolve_active_checkpoint_lineage(
        &snap.checkpoints,
        snap.active_checkpoint_id.as_deref(),
    );
    let (merged_facts, merged_artifacts) =
        ha_operators::checkpoint_op::synthesize_checkpoint_state_facts_and_artifacts_with_tunables(
            &lineage.active_spine,
            &verified_facts,
            has_verified_facts,
            &artifacts,
            has_explicit_artifacts,
            &ctx_tunables,
        );
    let (child_file_changes, extra_changed_paths, child_lookups) =
        ctx.rt.collect_subtree_checkpoint_evidence(ctx.task_id, &snap);
    let mut combined_changes = Vec::with_capacity(ctx.turn_file_changes.len() + child_file_changes.len());
    combined_changes.extend_from_slice(ctx.turn_file_changes);
    combined_changes.extend(child_file_changes);
    let merged_file_changes = ha_operators::checkpoint_op::merge_changed_file_paths_into_records(
        ha_operators::checkpoint_op::merge_checkpoint_file_changes_from_spine(
            &lineage.active_spine,
            &combined_changes,
        ),
        &extra_changed_paths,
    );
    let span_lookups =
        ha_operators::checkpoint_op::extract_lookup_history_from_journal_with_tunables(
            &entries,
            journal_from_seq,
            journal_to_seq,
            &ctx_tunables,
        );
    let mut combined_lookups = Vec::with_capacity(child_lookups.len() + span_lookups.len());
    combined_lookups.extend(child_lookups);
    combined_lookups.extend(span_lookups);
    let merged_lookups =
        ha_operators::checkpoint_op::merge_checkpoint_lookup_history_from_spine_with_tunables(
            &lineage.active_spine,
            &combined_lookups,
            &ctx_tunables,
        );

    let fp = resolve_task_cwd_path(ctx.rt, &snap)
        .map(|cwd| ctx.rt.capture_workspace_fingerprint(&cwd));
    let dirty_count = fp.as_ref().map(|f| f.dirty_files.len()).unwrap_or(0);

    let main_proj = crate::turn_loop::context::project_shared_main_session_directive(
        &snap, &entries, false,
    );
    let active_root_goal = ha_operators::goal_patch_op::resolve_active_round_root_goal(
        &snap.directive,
        &entries,
        main_proj.last_close_seq,
    );
    let latest_user_goal = entries.iter().rev().find_map(|entry| {
        if entry.kind != "task.input" {
            return None;
        }
        if let Some(cs) = main_proj.last_close_seq {
            if entry.seq <= cs {
                return None;
            }
        }
        let spec = ha_operators::subjects::s5_turn_context_plan::task_input_spec(entry).ok()?;
        if !spec.updates_active_goal_anchor {
            return None;
        }
        let text =
            ha_operators::subjects::s5_turn_context_plan::context_op::history::extract_clean_human_input_text(entry)
                .trim();
        (!text.is_empty()).then_some(text)
    });
    let live_slice = ctx.pre_save_messages.unwrap_or(&[]);
    let max_steps = explicit_keep_recent_steps.unwrap_or_else(|| {
        ctx.rt
            .config
            .compact_keep_recent_steps
            .min(ctx_tunables.agent_save_keep_recent_steps)
    });
    let max_tail_tokens = (ctx.rt.config.context_window_tokens / 4)
        .max(4_096)
        .min(ctx_tunables.agent_save_max_retained_tail_tokens);
    let root_for_tail = if !active_root_goal.is_empty() {
        active_root_goal.as_str()
    } else {
        snap.directive.as_str()
    };
    let tail_spec = ha_operators::checkpoint_op::RetainedTailSliceSpec {
        messages: live_slice,
        frozen_len: 0,
        completed_end: live_slice.len(),
        max_steps,
        max_tail_tokens,
        latest_user_goal,
        base_directive: root_for_tail,
    };
    let retained = if ctx.in_live_turn_loop {
        ha_operators::checkpoint_op::slice_atomic_save_retained_tail_with_tunables(
            tail_spec,
            &ctx_tunables,
        )
    } else {
        ha_operators::checkpoint_op::slice_agent_save_retained_tail_with_tunables(
            tail_spec,
            &ctx_tunables,
        )
    };
    let recovery = if retained.messages.is_empty() {
        None
    } else {
        Some(
            ctx.rt
                .store
                .persist_checkpoint_tail(ctx.task_id, retained.retained_steps, &retained.messages)
                .map_err(|e| format!("保存保留轮次失败：{e}"))?,
        )
    };

    let mut prepared = ha_operators::checkpoint_op::prepare_checkpoint(
        ha_operators::checkpoint_op::CommitCheckpointInput {
            outcome: "continued".into(),
            summary: tier2_summary.to_string(),
            turn_count: snap.turn_count,
            compressed: Some(ha_types::CompressedCheckpoint {
                summary: tier2_summary.to_string(),
                purpose: Some(title.clone()),
                process: next_goal,
                result: Some(tier3_result.to_string()),
                key_facts: merged_facts,
                artifacts: merged_artifacts,
                file_changes: merged_file_changes,
            }),
            recovery_state: recovery.clone(),
        },
    );
    prepared.set_title(title);
    prepared.set_tree_metadata(
        snap.active_checkpoint_id.clone(),
        ha_types::CheckpointKind::AgentSave,
        Some(journal_from_seq),
        Some(journal_to_seq),
        fp,
    );
    if mode != ha_operators::checkpoint_op::AgentSaveExecutionMode::DirectArchiveOnly {
        prepared.set_compaction_status(ha_types::CheckpointCompactionStatus::Compacted);
    }
    prepared.set_lookup_history(merged_lookups);
    prepared.attach_task_target_spec_from_snapshot(&snap, &entries);
    let detail_limit = ctx_tunables.checkpoint_detail_inline_chars;
    let raw_full_detail = detail_arg
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            ha_operators::checkpoint_op::derive_checkpoint_detail_uncapped_with_tunables(
                &prepared.data().summary,
                prepared.data().compressed.as_ref(),
                &prepared.data().lookup_history,
                &prepared.data().checkpoint_id,
                prepared.data().journal_from_seq,
                prepared.data().journal_to_seq,
                &ctx_tunables,
            )
        });
    let spec_suffix = prepared
        .data()
        .detail
        .rfind("<task-target-spec")
        .map(|pos| prepared.data().detail[pos..].trim().to_string())
        .filter(|spec| !spec.is_empty() && !raw_full_detail.contains("<task-target-spec"));
    let inline_limit = spec_suffix.as_deref().map_or(detail_limit, |spec| {
        detail_limit.saturating_sub(spec.chars().count().saturating_add(2))
    });
    let blob_path = if ha_operators::fsm::evaluate_lossless_blob_spill_policy(
        raw_full_detail.chars().count().saturating_add(
            spec_suffix.as_deref().map_or(0, |spec| spec.chars().count().saturating_add(2)),
        ),
        detail_limit,
    ) == ha_operators::fsm::LosslessBlobSpillAction::SpillLosslessBlobAndPreview
    {
        let blob_name = format!("ckpt-{}-detail.md", prepared.data().checkpoint_id);
        match ctx.rt.store.persist_task_blob(ctx.task_id, &blob_name, &raw_full_detail) {
            Ok(p) => Some(p.display().to_string()),
            Err(err) => {
                eprintln!(
                    "[checkpoint.save] lossless detail blob write failed for {}: {err}",
                    ctx.task_id
                );
                None
            }
        }
    } else {
        None
    };
    let mut bounded = ha_operators::checkpoint_op::apply_lossless_detail_bound(
        &raw_full_detail,
        inline_limit,
        blob_path.as_deref(),
    );
    if let Some(spec) = spec_suffix {
        if !bounded.is_empty() {
            bounded.push_str("\n\n");
        }
        bounded.push_str(&spec);
    }
    prepared.set_detail(bounded);
    let enriched_tags = ha_operators::checkpoint_op::enrich_checkpoint_tags(
        &raw_tags,
        explicit_goal_id,
        Some(&snap),
    );
    prepared.set_tags(enriched_tags);
    let saved_ckpt = match prepared.commit(&ctx.rt.store, ctx.task_id, None) {
        Ok(ckpt) => ckpt,
        Err(err) => {
            if let Some(ref rec) = recovery {
                if let Err(cleanup) = ctx.rt.store.discard_checkpoint_tail(ctx.task_id, rec) {
                    return Err(format!("写入 Checkpoint 失败：{err}，清理保留轮次失败：{cleanup}"));
                }
            }
            return Err(err.to_string());
        }
    };

    let should_reset_live = matches!(
        mode,
        ha_operators::checkpoint_op::AgentSaveExecutionMode::DirectSaveAndReset
    );

    if let Some(rebuilt) = ctx.rt.store.rebuild_task_snapshot(ctx.task_id) {
        let mut st = ctx.rt.write_scheduler();
        st.tasks.insert(ctx.task_id.to_string(), Arc::new(rebuilt));
        if should_reset_live {
            st.pending_context_resets.insert(
                ctx.task_id.to_string(),
                crate::PendingContextReset {
                    reason: "checkpoint.save",
                    target_checkpoint_id: saved_ckpt.checkpoint_id.clone(),
                    reminder_message: None,
                },
            );
        }
    }
    if should_reset_live {
        ctx.rt.clear_live_turn_context(ctx.task_id);
        ctx.rt.clear_latest_task_usage_input_tokens(ctx.task_id);
    }
    ctx.rt.broadcast_update(
        "task.updated",
        json!({
            "taskId": ctx.task_id,
            "checkpointSaved": saved_ckpt.checkpoint_id,
        }),
    );

    let saved_facts_count = saved_ckpt
        .compressed
        .as_ref()
        .map(|c| c.key_facts.len())
        .unwrap_or(0);
    let saved_artifacts_count = saved_ckpt
        .compressed
        .as_ref()
        .map(|c| c.artifacts.len())
        .unwrap_or(0);
    let saved_lookup_count = saved_ckpt.lookup_history.len();
    let saved_detail_chars = saved_ckpt.detail.chars().count();
    let cid = &saved_ckpt.checkpoint_id;

    ok_payload(json!({
        "saved": true,
        "checkpointId": saved_ckpt.checkpoint_id,
        "tags": saved_ckpt.tags,
        "parentCheckpointId": saved_ckpt.parent_checkpoint_id,
        "journalFromSeq": journal_from_seq,
        "journalToSeq": journal_to_seq,
        "workspaceDirtyFilesCount": dirty_count,
        "verifiedFactsCount": saved_facts_count,
        "artifactsCount": saved_artifacts_count,
        "lookupHistoryCount": saved_lookup_count,
        "detailChars": saved_detail_chars,
        "queryCommands": {
            "detail": format!("checkpoint.read(checkpointId=\"{cid}\", full=true)"),
            "trace": format!("checkpoint.read(checkpointId=\"{cid}\", includeTrace=true, keyword=\"...\")"),
            "bySeq": "checkpoint.read(seq=<seq>, full=true)",
            "crossTask": "checkpoint.search(query=\"...\", taskId=\"task-...\")",
        },
        "advisory": save_advisory,
        "liveContextResetScheduled": should_reset_live,
        "belowCompactWatermark": gated_by_low_watermark,
        "retainedSteps": retained.retained_steps,
        "retainedMessagesCount": retained.messages.len(),
        "goalAnchorPreserved": retained.goal_anchor_preserved,
    }))
}

pub(super) fn op_checkpoint_load(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        if !ha_operators::checkpoint_tree_op::is_checkpoint_cursor_op_enabled(
            ha_operators::checkpoint_tree_op::CheckpointCursorState::Active,
            ha_operators::checkpoint_tree_op::CheckpointCursorOp::AdmitLoad,
        ) {
            return Err("CheckpointCursor transition forbids AdmitLoad".into());
        }
        let target_id = ctx
            .args
            .trimmed("checkpointId")
            .ok_or("checkpoint.load 需要 checkpointId")?
            .to_string();
        let reason = ctx
            .args
            .trimmed("reason")
            .unwrap_or("")
            .to_string();
        let lesson = ctx
            .args
            .trimmed("lessonLearned")
            .unwrap_or("")
            .to_string();
        let reclaim_children = ctx.args.bool_or("reclaimChildren", false);

        let snap = load_full_task_snapshot(ctx.rt, ctx.task_id)
            .ok_or_else(|| format!("找不到当前任务：{}", ctx.task_id))?;

        let (loads_used, live_children) = {
            let st = ctx.rt.read_scheduler();
            (
                st.checkpoint_loads_by_task
                    .get(ctx.task_id)
                    .copied()
                    .unwrap_or(0),
                collect_live_branch_child_ids(&st, ctx.task_id, snap.branch_epoch),
            )
        };
        let target_ckpt = snap
            .checkpoints
            .iter()
            .find(|c| c.checkpoint_id == target_id);
        let verdict = {
            use ha_operators::checkpoint_tree_op::{
                evaluate_checkpoint_load_verdict, CheckpointLoadAdmissionRequest,
                MAX_CHECKPOINT_LOADS_PER_TURN,
            };
            evaluate_checkpoint_load_verdict(CheckpointLoadAdmissionRequest {
                        task_is_closed: snap.stage == Some(TaskStage::Closed)
                            || snap.status.is_terminal(),
                        target_exists: target_ckpt.is_some(),
                        target_is_active: target_ckpt.is_some_and(|c| {
                            c.branch_status == ha_types::CheckpointBranchStatus::Active
                                && c.outcome != "rollback"
                        }),
                        has_reason: !reason.trim().is_empty(),
                        has_lesson: !lesson.trim().is_empty(),
                        loads_under_cap: loads_used < MAX_CHECKPOINT_LOADS_PER_TURN,
                        has_live_children: !live_children.is_empty(),
                        reclaim_children,
                    })?
        };

        use ha_operators::checkpoint_tree_op::CheckpointLoadVerdict;
        match verdict {
            CheckpointLoadVerdict::DenyTaskClosed => {
                return Err(format!("任务 {} 已终态关闭，不能回退分支。", ctx.task_id));
            }
            CheckpointLoadVerdict::DenyMissingReasonOrLesson => {
                return Err(
                    "checkpoint.load 必须提供非空 reason 与 lessonLearned，明确写明旧路径为何错误及已验证教训。"
                        .into(),
                );
            }
            CheckpointLoadVerdict::DenyLoadCapExceeded => {
                return Err(format!(
                    "本轮 checkpoint.load 次数已达上限（{} 次），请先收敛思路或向调用方反馈。",
                    ha_operators::checkpoint_tree_op::MAX_CHECKPOINT_LOADS_PER_TURN
                ));
            }
            CheckpointLoadVerdict::DenyTargetMissing => {
                return Err(format!(
                    "目标存档点 `{target_id}` 不存在，请先调用 `checkpoint.tree` 确认可用节点。"
                ));
            }
            CheckpointLoadVerdict::DenyTargetAbandoned => {
                return Err(format!(
                    "目标存档点 `{target_id}` 已处于废弃分支（Abandoned），请从 Active 主线节点回退。"
                ));
            }
            CheckpointLoadVerdict::DenyLiveChildrenRequireReclaimConfirm => {
                return Err(format!(
                    "当前分支仍有 {} 个在途子任务（{}）。请显式传入 `reclaimChildren: true` 停机并围栏这些旧分支子任务后再回退。",
                    live_children.len(),
                    live_children.join(", ")
                ));
            }
            CheckpointLoadVerdict::AdmitDirect
            | CheckpointLoadVerdict::AdmitReclaimChildrenFirst => {}
        }

        // Unconditionally cancel own running/undelivered ManagedExecJob & PendingTimer first.
        let (own_exec_txs, exec_changed, removed_timer) = {
            let mut st = ctx.rt.write_exec_pool();
            let (txs, changed) = crate::KernelRuntime::cancel_managed_exec_for_task_in_state(
                &mut st,
                ctx.task_id,
                "本任务执行 checkpoint.load 回退分支，自动取消旧分支后台命令",
            );
            let timer_removed =
                crate::KernelRuntime::cancel_timers_for_task_in_state(&mut st, ctx.task_id);
            (txs, changed, timer_removed)
        };
        let cancelled_exec_jobs = own_exec_txs.len();
        for tx in own_exec_txs {
            if let Err(err) = tx.send(true) {
                eprintln!("[checkpoint.load] notify exec abort failed: {err}");
            }
        }
        if exec_changed {
            ctx.rt.save_managed_exec_jobs();
        }
        if removed_timer {
            ctx.rt.save_pending_timers();
        }

        // Reclaim live branch children (and their live descendants) when confirmed.
        let mut reclaimed_children = Vec::new();
        if verdict == CheckpointLoadVerdict::AdmitReclaimChildrenFirst && !live_children.is_empty()
        {
            let mut stop_ids = ctx.rt.collect_live_descendants(&live_children);
            for cid in &live_children {
                if !stop_ids.contains(cid) {
                    stop_ids.push(cid.clone());
                }
            }
            ctx.rt
                .stop_task_set_internal(
                    &stop_ids,
                    "父任务 checkpoint.load 回退分支，自动停机旧分支子任务",
                    true,
                    true,
                )
                .await
                .map_err(|e| format!("停机旧分支子任务失败：{e}"))?;
            reclaimed_children = stop_ids;
        }

        let target_ckpt = target_ckpt.expect("verified target exists");
        let from_ckpt_id = snap.active_checkpoint_id.clone();
        let abandoned_ids = ha_operators::checkpoint_tree_op::collect_branch_suffix_to_abandon(
            &snap.checkpoints,
            snap.active_checkpoint_id.as_deref(),
            &target_id,
        );

        let entries = ctx.rt.store.replay(&ctx.rt.store.journal_path(ctx.task_id));
        let ckpt_bound = snap
            .checkpoints
            .iter()
            .filter(|c| c.branch_status == ha_types::CheckpointBranchStatus::Active)
            .filter_map(|c| c.journal_to_seq)
            .max()
            .unwrap_or(0);
        let journal_bound = entries
            .iter()
            .filter(|e| e.kind == "checkpoint" || e.kind == "checkpoint.branched")
            .map(|e| e.seq)
            .max()
            .unwrap_or(0);
        let last_boundary_seq = ckpt_bound.max(journal_bound);
        let max_seq = entries.last().map(|e| e.seq).unwrap_or(0);

        let mut branched_data = std::collections::BTreeMap::new();
        branched_data.insert("targetCheckpointId".into(), Value::String(target_id.clone()));
        if let Some(ref fid) = from_ckpt_id {
            branched_data.insert("fromCheckpointId".into(), Value::String(fid.clone()));
        }
        branched_data.insert(
            "abandonedIds".into(),
            Value::Array(abandoned_ids.iter().cloned().map(Value::String).collect()),
        );
        branched_data.insert("reason".into(), Value::String(reason.clone()));
        branched_data.insert("lessonLearned".into(), Value::String(lesson.clone()));
        if !reclaimed_children.is_empty() {
            branched_data.insert(
                "reclaimedChildren".into(),
                Value::Array(
                    reclaimed_children
                        .iter()
                        .cloned()
                        .map(Value::String)
                        .collect(),
                ),
            );
        }
        branched_data.insert("cancelledExecJobs".into(), Value::from(cancelled_exec_jobs));

        let mut synthetic_abandoned_id: Option<String> = None;
        let mut abandoned_seq_range: Option<(u64, u64)> = None;
        if abandoned_ids.is_empty() && max_seq > last_boundary_seq {
            let tail_from = last_boundary_seq.saturating_add(1);
            let branch_cid = format!("ckpt-abandoned-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
            branched_data.insert(
                "abandonedBranchCheckpointId".into(),
                Value::String(branch_cid.clone()),
            );
            branched_data.insert("abandonedTailFromSeq".into(), Value::from(tail_from));
            branched_data.insert("abandonedTailToSeq".into(), Value::from(max_seq));
            synthetic_abandoned_id = Some(branch_cid);
            abandoned_seq_range = Some((tail_from, max_seq));
        } else if let Some(first_abandoned_id) = abandoned_ids.first() {
            if let Some(ab_node) = snap
                .checkpoints
                .iter()
                .find(|c| &c.checkpoint_id == first_abandoned_id)
            {
                synthetic_abandoned_id = Some(ab_node.checkpoint_id.clone());
                if let (Some(a), Some(b)) = (ab_node.journal_from_seq, ab_node.journal_to_seq) {
                    abandoned_seq_range = Some((a, b));
                }
            }
        }

        let diff = match resolve_task_cwd_path(ctx.rt, &snap) {
            Some(cwd) => {
                let current_fp = ctx.rt.capture_workspace_fingerprint(&cwd);
                let numstat = ctx.rt.git_diff_numstat_between(
                    &cwd,
                    target_ckpt
                        .workspace_fingerprint
                        .as_ref()
                        .and_then(|fp| fp.git_head.as_deref()),
                );
                ha_operators::checkpoint_tree_op::diff_workspace_fingerprints(
                    target_ckpt.workspace_fingerprint.as_ref(),
                    &current_fp,
                    &snap.write_scope,
                    numstat,
                )
            }
            None => ha_operators::checkpoint_tree_op::WorkspaceFingerprintDiff::default(),
        };

        ctx.rt
            .store
            .append(
                &ctx.rt.store.journal_path(ctx.task_id),
                "checkpoint.branched",
                branched_data,
            )
            .map_err(|e| e.to_string())?;
        if let Some(pid) = snap.project_id.as_deref() {
            ctx.rt.revoke_project_learned_permissions_one_strike(
                pid,
                "checkpoint_rollback",
                Some(ctx.task_id),
            );
        }

        let rebuilt = ctx
            .rt
            .store
            .rebuild_task_snapshot(ctx.task_id)
            .ok_or_else(|| format!("重建任务 {} 快照失败", ctx.task_id))?;
        let new_branch_epoch = rebuilt.branch_epoch;
        let lineage = ha_operators::checkpoint_tree_op::resolve_active_checkpoint_lineage(
            &rebuilt.checkpoints,
            rebuilt.active_checkpoint_id.as_deref(),
        );
        let mut abandoned_notes: Vec<&ha_types::CheckpointData> = lineage
            .abandoned_by_anchor
            .get(&target_id)
            .cloned()
            .unwrap_or_default();
        if let Some(ref synth_id) = synthetic_abandoned_id {
            if !abandoned_notes.iter().any(|c| &c.checkpoint_id == synth_id) {
                if let Some(node) = rebuilt
                    .checkpoints
                    .iter()
                    .find(|c| &c.checkpoint_id == synth_id)
                {
                    abandoned_notes.push(node);
                }
            }
        }
        let reminder = ha_operators::checkpoint_tree_op::format_checkpoint_load_reminder(
            (from_ckpt_id.as_deref(), &target_id),
            (&reason, &lesson),
            (&reclaimed_children, cancelled_exec_jobs),
            (
                synthetic_abandoned_id.as_deref(),
                abandoned_seq_range,
                &abandoned_notes,
            ),
            &diff,
        );

        {
            let mut st = ctx.rt.write_scheduler();
            st.tasks.insert(ctx.task_id.to_string(), Arc::new(rebuilt));
            let used = st
                .checkpoint_loads_by_task
                .entry(ctx.task_id.to_string())
                .or_insert(0);
            *used = used.saturating_add(1);
            st.pending_context_resets.insert(
                ctx.task_id.to_string(),
                crate::PendingContextReset {
                    reason: "checkpoint.load",
                    target_checkpoint_id: target_id.clone(),
                    reminder_message: Some(reminder),
                },
            );
        }
        ctx.rt.clear_live_turn_context(ctx.task_id);
        ctx.rt.broadcast_update(
            "task.updated",
            json!({
                "taskId": ctx.task_id,
                "checkpointBranchedTo": target_id,
                "branchEpoch": new_branch_epoch,
            }),
        );

        ok_payload(json!({
            "loaded": true,
            "targetCheckpointId": target_id,
            "branchEpoch": new_branch_epoch,
            "abandonedCheckpointIds": abandoned_ids,
            "abandonedBranchId": synthetic_abandoned_id,
            "reclaimedChildren": reclaimed_children,
            "cancelledExecJobs": cancelled_exec_jobs,
            "workspaceDiff": diff,
            "liveContextResetScheduled": true,
        }))
    })
}

fn classify_swarm_role_label(snap: &ha_types::TaskSnapshot) -> &'static str {
    let console_role = snap
        .agent_key
        .as_deref()
        .map(ha_types::ConsoleAgentRole::from_agent_key)
        .unwrap_or(ha_types::ConsoleAgentRole::Implicit);
    ha_operators::runtime_policy_tables::resolve_swarm_role_display_label(
        console_role,
        snap.policy_subagent_role(),
    )
}

fn compute_task_available_ops(
    rt: &crate::KernelRuntime,
    snap: &ha_types::TaskSnapshot,
    actor: &str,
    actor_subagent_role: Option<ha_types::SubagentRole>,
) -> Vec<ha_operators::fsm::EnabledOp<ha_operators::fsm::TaskOp>> {
    let engineering_delivery_blocked_reason = rt.delivery_blocked_reason(snap);
    let (eff_status, is_paused, has_live_children) = {
        let sched = rt.read_scheduler();
        let eff_status = crate::KernelRuntime::effective_task_status_in_state(&sched, snap);
        let is_paused = crate::KernelRuntime::is_task_inference_paused_in_state(&sched, snap);
        let has_live_children = sched.tasks.values().any(|child| {
            !child.archived
                && child.parent_task_id.as_deref() == Some(snap.task_id.as_str())
                && child.stage != Some(TaskStage::Closed)
                && !crate::KernelRuntime::effective_task_status_in_state(&sched, child).is_terminal()
        });
        (eff_status, is_paused, has_live_children)
    };
    let eff_snap = ha_types::TaskSnapshot {
        status: eff_status,
        ..snap.clone()
    };
    let has_pending_exec = rt.has_pending_managed_exec(&snap.task_id);
    let holder_policy = ha_operators::fsm::lookup_role_policy_for_key(actor, actor_subagent_role, false);
    ha_operators::subjects::s11_runtime_projection_plan::compute_enabled_task_ops_pure(
        &eff_snap,
        is_paused,
        true,
        has_live_children,
        false,
        has_pending_exec,
        Some(holder_policy.base_role),
        Some(ApprovalChannel::Agent),
        engineering_delivery_blocked_reason,
    )
}

fn compact_checkpoint_json(ckpt: &Option<ha_types::CheckpointData>) -> Value {
    let Some(c) = ckpt else {
        return Value::Null;
    };
    let summary = pipeline_runtime::operators::parse_gate::truncate_chars(&c.summary, 240, "...").0;
    json!({
        "checkpointId": c.checkpoint_id,
        "outcome": c.outcome,
        "turnCount": c.turn_count,
        "compactionStatus": c.compaction_status,
        "summary": summary,
        "createdAt": c.created_at,
    })
}

fn compact_ticket_json(t: &ha_types::TicketRecord) -> Value {
    let title = pipeline_runtime::operators::parse_gate::truncate_chars(&t.title, 60, "...").0;
    json!({
        "ticketId": t.ticket_id,
        "title": title,
        "status": t.status,
        "kind": t.kind,
        "assigneeAgentKey": t.assignee_agent_key,
        "linkedTaskId": t.linked_task_id,
        "updatedAt": t.updated_at,
    })
}

fn compact_bug_json(b: &ha_types::BugRecord) -> Value {
    let title = pipeline_runtime::operators::parse_gate::truncate_chars(&b.title, 60, "...").0;
    let linked_len = b.linked_ticket_ids.len();
    let mut val = json!({
        "bugId": b.bug_id,
        "title": title,
        "status": b.status,
        "severity": b.severity,
        "updatedAt": b.updated_at,
    });
    if linked_len > 0 {
        let tail = &b.linked_ticket_ids[linked_len.saturating_sub(5)..];
        if let Some(obj) = val.as_object_mut() {
            obj.insert("linkedTicketIds".into(), Value::from(tail));
            if linked_len > 5 {
                obj.insert("linkedTicketCount".into(), Value::from(linked_len));
            }
        }
    }
    val
}

pub(super) fn op_swarm_list(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let vis = ha_operators::fsm::lookup_scope_visibility(
        ha_types::ConsoleAgentRole::from_agent_key(ctx.holder),
    );
    let pid = if vis.can_query_foreign_project_scope {
        ctx.args
            .trimmed("projectId")
            .or(ctx.snap.project_id.as_deref())
    } else {
        ctx.snap.project_id.as_deref()
    };
    let only_subagents = ctx.args.bool_or("onlySubagents", false);
    let include_tickets = ctx.args.bool_or("includeTickets", true);
    let include_history = ctx.args.bool_or("includeHistory", false);
    let compact = ctx.args.bool_or("compact", true);
    let limit = if compact {
        ctx.args.u64_or("limit", 15).clamp(1, 25) as usize
    } else {
        ctx.args.u64_or("limit", 40).clamp(1, 200) as usize
    };

    let (subagent_total, raw_subagents, live_task_ids): (
        usize,
        Vec<(String, Value)>,
        HashSet<String>,
    ) = {
        let st = ctx.rt.read_scheduler();
        let live_ids: HashSet<String> = st
            .tasks
            .values()
            .filter(|t| {
                !t.archived
                    && t.stage != Some(TaskStage::Closed)
                    && crate::KernelRuntime::effective_task_status_in_state(&st, t).is_in_flight()
            })
            .map(|t| t.task_id.clone())
            .collect();

        let caller_is_shared_main = crate::KernelRuntime::is_shared_main_session_task(ctx.snap);
        let caller_proj = ctx
            .snap
            .project_id
            .as_deref()
            .map(ha_types::canonical_project_id);
        let mut matched: Vec<ha_types::TaskSnapshot> = st
            .tasks
            .values()
            .filter(|c| {
                !c.archived
                    && (c.parent_task_id.as_deref() == Some(ctx.task_id)
                        || (caller_is_shared_main
                            && c.task_id != ctx.task_id
                            && c.parent_task_id.is_none()
                            && c.task_category.is_standard()
                            && c.creator_id.as_deref() == Some(ctx.holder)
                            && c.project_id
                                .as_deref()
                                .map(ha_types::canonical_project_id)
                                == caller_proj))
            })
            .map(|v| v.as_ref().clone())
            .collect();
        drop(st);
        // Deterministic ordering: updated_at DESC, task_id ASC tie-breaker
        matched.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.task_id.cmp(&b.task_id))
        });

        let subagent_total = matched.len();
        let items = matched
            .iter()
            .take(limit)
            .map(|c| {
                let st = ctx.rt.read_scheduler();
                let eff_status = crate::KernelRuntime::effective_task_status_in_state(&st, c);
                let is_actively_running = st.active.contains(&c.task_id);
                let is_queued = st.queue.iter().any(|q| q == &c.task_id);
                drop(st);
                let blocked_reason = c
                    .pending_approval
                    .as_ref()
                    .map(|p| p.reason.as_str())
                    .or_else(|| c.error.as_ref().map(|e| e.message.as_str()))
                    .or(c.waiting_question.as_deref());
                let item = if compact {
                    let title = pipeline_runtime::operators::parse_gate::truncate_chars(
                        &c.title, 60, "...",
                    )
                    .0;
                    let mut v = json!({
                        "taskId": c.task_id,
                        "title": title,
                        "swarmRole": classify_swarm_role_label(c),
                        "status": eff_status,
                        "updatedAt": c.updated_at,
                    });
                    if let Some(obj) = v.as_object_mut() {
                        if let Some(st_val) = c.stage {
                            obj.insert(
                                "stage".into(),
                                serde_json::to_value(st_val).unwrap_or(Value::Null),
                            );
                        }
                        if is_actively_running {
                            obj.insert("isActivelyRunning".into(), Value::Bool(true));
                        }
                        if is_queued {
                            obj.insert("isQueued".into(), Value::Bool(true));
                        }
                        if let Some(ref sr) = c.subagent_role {
                            obj.insert(
                                "subagentRole".into(),
                                serde_json::to_value(sr).unwrap_or(Value::Null),
                            );
                        }
                        if let Some(ref tid_ref) = c.ticket_id {
                            obj.insert("ticketId".into(), Value::from(tid_ref.as_str()));
                        }
                        if let Some(br) = blocked_reason {
                            let clipped = pipeline_runtime::operators::parse_gate::truncate_chars(
                                br, 100, "...",
                            )
                            .0;
                            obj.insert("blockedReason".into(), Value::String(clipped));
                        }
                        if let Some(ref ck) = c.checkpoint {
                            let summary = pipeline_runtime::operators::parse_gate::truncate_chars(
                                &ck.summary,
                                48,
                                "...",
                            )
                            .0;
                            obj.insert(
                                "checkpoint".into(),
                                json!({
                                    "outcome": ck.outcome,
                                    "summary": summary,
                                }),
                            );
                        }
                    }
                    v
                } else {
                    let ops = compute_task_available_ops(
                        ctx.rt,
                        c,
                        ctx.holder,
                        ctx.snap.policy_subagent_role(),
                    );
                    json!({
                        "taskId": c.task_id,
                        "title": c.title,
                        "swarmRole": classify_swarm_role_label(c),
                        "subagentRole": c.subagent_role,
                        "interactiveMode": c.interactive_mode,
                        "taskKind": c.task_kind,
                        "agentKey": c.agent_key,
                        "ticketId": c.ticket_id,
                        "status": eff_status,
                        "persistedStatus": c.status,
                        "stage": c.stage,
                        "boardLane": ha_operators::fsm::classify_board_lane(c),
                        "isActivelyRunning": is_actively_running,
                        "isQueued": is_queued,
                        "blockedReason": blocked_reason,
                        "checkpoint": serde_json::to_value(&c.checkpoint).unwrap_or(Value::Null),
                        "availableOperations": serde_json::to_value(&ops).unwrap_or(Value::Null),
                        "updatedAt": c.updated_at,
                    })
                };
                (c.task_id.clone(), item)
            })
            .collect();
        (subagent_total, items, live_ids)
    };

    let subagents: Vec<Value> = raw_subagents
        .into_iter()
        .map(|(tid, mut v)| {
            let bug_ids = resolve_projected_task_bug_ids(ctx.rt, &tid);
            if !compact || !bug_ids.is_empty() {
                if let Some(obj) = v.as_object_mut() {
                    obj.insert("bugIds".into(), Value::from(bug_ids));
                }
            }
            v
        })
        .collect();

    let mut scope = ctx.rt.scope_status(ctx.holder, pid);
    if compact {
        if let Some(sc_obj) = scope.as_object_mut() {
            sc_obj.remove("tasks");
        }
    }
    let mut out = json!({
        "ok": true,
        "projectId": pid,
        "parentTaskId": ctx.task_id,
        "subagentCount": subagents.len(),
        "subagentTotal": subagent_total,
        "subagents": subagents,
        "swarmSlots": ctx.rt.compute_project_swarm_slots_json(pid.unwrap_or(DEFAULT_GLOBAL_PROJECT_ID)),
        "scope": scope,
    });
    if let Some(obj) = out.as_object_mut() {
        if !only_subagents && !compact {
            obj.insert(
                "board".into(),
                ctx.rt.unified_state_snapshot(ctx.holder, pid),
            );
            let center_pid = pid.unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
            let root_scope = ctx.snap.parent_task_id.as_deref();
            obj.insert(
                "projectCenter".into(),
                ctx.rt
                    .project_center_projection(center_pid, root_scope, Some(ctx.holder)),
            );
        }
        if include_tickets {
            let mut raw_tickets = ctx.rt.list_structured_tickets(pid);
            let raw_tickets_len = raw_tickets.len();
            let ticket_cap = if compact { limit.min(8) } else { limit };
            raw_tickets.sort_by(|a, b| {
                b.updated_at
                    .cmp(&a.updated_at)
                    .then_with(|| a.ticket_id.cmp(&b.ticket_id))
            });
            let tickets: Vec<Value> = raw_tickets
                .into_iter()
                .take(ticket_cap)
                .map(|t| {
                    if compact {
                        compact_ticket_json(&t)
                    } else {
                        ctx.rt.project_ticket_with_ops(&t, &live_task_ids)
                    }
                })
                .collect();

            let bug_cap = if compact { limit.min(10) } else { limit };
            let mut open_bug_total = 0usize;
            let bugs: Vec<Value> = ctx
                .rt
                .project_bug_view(crate::bugs::BugViewQuery {
                    project_id: pid,
                    limit: Some(bug_cap),
                    ..Default::default()
                })
                .map(|view| {
                    open_bug_total = view.total_matched();
                    view.into_parts()
                        .items
                        .into_iter()
                        .map(|item| {
                            if compact {
                                compact_bug_json(&item.bug)
                            } else {
                                let mut bv =
                                    serde_json::to_value(&item.bug).unwrap_or(Value::Null);
                                if let Some(bobj) = bv.as_object_mut() {
                                    bobj.insert(
                                        "availableOperations".into(),
                                        serde_json::to_value(&item.operations)
                                            .unwrap_or(Value::Null),
                                    );
                                }
                                bv
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            if compact && raw_tickets_len > tickets.len() {
                obj.insert("ticketTotal".into(), Value::from(raw_tickets_len));
            }
            if compact && open_bug_total > bugs.len() {
                obj.insert("openBugTotal".into(), Value::from(open_bug_total));
            }
            obj.insert("tickets".into(), Value::Array(tickets));
            obj.insert("openBugs".into(), Value::Array(bugs));
        }
        if include_history {
            let mut sessions_val = ctx.rt.list_agent_sessions_summary(ctx.holder, pid);
            if compact {
                if let Some(sobj) = sessions_val.as_object_mut() {
                    if let Some(tasks_val) = sobj.remove("tasks") {
                        if let Some(arr) = tasks_val.as_array() {
                            if !arr.is_empty() {
                                sobj.insert("taskTotal".into(), Value::from(arr.len()));
                            }
                        }
                    }
                    let session_cap = limit.min(10);
                    let mut full_sessions = 0usize;
                    if let Some(sess_arr) = sobj.get_mut("sessions").and_then(Value::as_array_mut) {
                        full_sessions = sess_arr.len();
                        sess_arr.truncate(session_cap);
                        for s_item in sess_arr.iter_mut() {
                            if let Some(s_obj) = s_item.as_object_mut() {
                                if let Some(t) = s_obj.get("title").and_then(Value::as_str) {
                                    if t.chars().count() > 60 {
                                        let clipped =
                                            pipeline_runtime::operators::parse_gate::truncate_chars(
                                                t, 60, "...",
                                            )
                                            .0;
                                        s_obj.insert("title".into(), Value::String(clipped));
                                    }
                                }
                            }
                        }
                    }
                    if full_sessions > session_cap {
                        sobj.insert("sessionTotal".into(), Value::from(full_sessions));
                    }
                    let mut full_errors = 0usize;
                    if let Some(err_arr) = sobj.get_mut("errorSlots").and_then(Value::as_array_mut)
                    {
                        full_errors = err_arr.len();
                        err_arr.truncate(5);
                    }
                    if full_errors > 5 {
                        sobj.insert("errorSlotTotal".into(), Value::from(full_errors));
                    }
                }
            }
            obj.insert("sessions".into(), sessions_val);
        }
    }
    ok_payload(out)
}

pub(super) fn op_swarm_read(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let explicit_task_id = ctx.args.trimmed("taskId");
    let ticket_id_arg = ctx.args.trimmed("ticketId");
    let ckpt_filter = ctx.args.opt_str_any(&["checkpointId", "indexId"]);
    let compact = ctx.args.bool_or("compact", true);
    let include_transcript = ctx.args.bool_or("includeTranscript", !compact);
    let keyword = ctx
        .args
        .trimmed("keyword")
        .or_else(|| ctx.args.trimmed("query"));
    let keyword_lower = keyword.map(|k| k.to_lowercase());
    let kinds: Vec<String> = ctx
        .args
        .str_vec("kinds")
        .into_iter()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let exact_seq = ctx.args.opt_u64("seq");
    let from_seq_arg = ctx.args.opt_u64("fromSeq");
    let to_seq_arg = ctx.args.opt_u64("toSeq");
    let full = ctx.args.bool_or("full", false) || !compact;
    let char_offset = ctx.args.u64_or("charOffset", 0) as usize;
    let char_limit = ctx.args.u64_or("charLimit", 8_000).clamp(200, 11_000) as usize;
    let journal_query_requested = keyword.is_some()
        || !kinds.is_empty()
        || exact_seq.is_some()
        || from_seq_arg.is_some()
        || to_seq_arg.is_some();

    if explicit_task_id.is_none() {
        if let Some(tkt_id) = ticket_id_arg {
            let ticket = ctx.rt.get_structured_ticket(tkt_id).ok_or_else(|| {
                let msg = if tkt_id.starts_with("BUG-") || tkt_id.starts_with("bug-") {
                    format!(
                        "unknown ticket: {tkt_id}（该 ID 为缺陷编号而非工单，请改用 bug.read(bugId=\"{tkt_id}\") 或 bug.search 查看缺陷，勿再传给 swarm.read(ticketId=...)）"
                    )
                } else {
                    format!(
                        "unknown ticket: {tkt_id}（该 ticketId 不存在，请勿重复重试此 ID；请先调用 ledger.op(action=\"ticket_list\") 查看真实工单列表）"
                    )
                };
                err_text(AgentErrorCode::ResourceNotFound, &msg)
            })?;
            let linked_task = ticket
                .linked_task_id
                .as_deref()
                .and_then(|ltid| ctx.rt.get_task_full(ltid));
            return ok_payload(json!({
                "ok": true,
                "ticket": if compact {
                    compact_ticket_json(&ticket)
                } else {
                    ctx.rt.project_single_ticket(&ticket)
                },
                "linkedTask": linked_task,
            }));
        }
    }

    let tid = explicit_task_id.unwrap_or(ctx.task_id);
    let inspect_raw = super::task_mutate::op_task_inspect(ctx)?;
    let mut inspect_val: Value =
        serde_json::from_str(&inspect_raw).unwrap_or_else(|_| Value::Object(serde_json::Map::new()));
    let full_snap_opt = load_full_task_snapshot(ctx.rt, tid);
    let layers = ctx.rt.store.get_checkpoint_index_layers(tid);
    let mut ckpts = full_snap_opt
        .as_ref()
        .map(|s| s.checkpoints.clone())
        .unwrap_or_default();
    if let Some(cid) = ckpt_filter {
        ckpts.retain(|c| c.checkpoint_id == cid);
    }
    let linked_ticket = ticket_id_arg
        .or_else(|| full_snap_opt.as_ref().and_then(|s| s.ticket_id.as_deref()))
        .and_then(|btid| ctx.rt.get_structured_ticket(btid));

    let (eff_status_opt, avail_ops_opt, total_children, sorted_children): (
        Option<ha_types::TaskStatus>,
        Option<Vec<ha_operators::fsm::EnabledOp<ha_operators::fsm::TaskOp>>>,
        usize,
        Vec<Value>,
    ) = {
        let (es, ao) = if let Some(ref s) = full_snap_opt {
            let status =
                crate::KernelRuntime::effective_task_status_in_state(&ctx.rt.read_scheduler(), s);
            (
                Some(status),
                Some(compute_task_available_ops(ctx.rt, s, ctx.holder, ctx.snap.policy_subagent_role())),
            )
        } else {
            (None, None)
        };
        let mut kids: Vec<ha_types::TaskSnapshot> = ctx
            .rt
            .read_scheduler()
            .tasks
            .values()
            .filter(|c| !c.archived && c.parent_task_id.as_deref() == Some(tid))
            .map(|v| v.as_ref().clone())
            .collect();
        kids.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.task_id.cmp(&b.task_id))
        });
        let total_kids = kids.len();
        let sched = ctx.rt.read_scheduler();
        let kids_with_status: Vec<(ha_types::TaskSnapshot, ha_types::TaskStatus)> = kids
            .into_iter()
            .map(|c| {
                let k_eff = crate::KernelRuntime::effective_task_status_in_state(&sched, &c);
                (c, k_eff)
            })
            .collect();
        drop(sched);
        let selected_kids: Vec<(ha_types::TaskSnapshot, ha_types::TaskStatus)> = if compact {
            let mut terminal_kept = 0usize;
            kids_with_status
                .into_iter()
                .filter(|(_, k_eff)| {
                    if !k_eff.is_terminal() {
                        true
                    } else if terminal_kept < 8 {
                        terminal_kept += 1;
                        true
                    } else {
                        false
                    }
                })
                .collect()
        } else {
            kids_with_status
        };
        let kid_vals = selected_kids
            .iter()
            .map(|(c, k_eff)| {
                let mut item = if compact {
                    let title = pipeline_runtime::operators::parse_gate::truncate_chars(
                        &c.title, 60, "...",
                    )
                    .0;
                    let mut v = json!({
                        "taskId": c.task_id,
                        "title": title,
                        "swarmRole": classify_swarm_role_label(c),
                        "status": k_eff,
                        "updatedAt": c.updated_at,
                    });
                    if let Some(kobj) = v.as_object_mut() {
                        if let Some(ref sr) = c.subagent_role {
                            kobj.insert(
                                "subagentRole".into(),
                                serde_json::to_value(sr).unwrap_or(Value::Null),
                            );
                        }
                        if let Some(st_val) = c.stage {
                            kobj.insert(
                                "stage".into(),
                                serde_json::to_value(st_val).unwrap_or(Value::Null),
                            );
                        }
                        if let Some(ref ck) = c.checkpoint {
                            let summary = pipeline_runtime::operators::parse_gate::truncate_chars(
                                &ck.summary,
                                48,
                                "...",
                            )
                            .0;
                            kobj.insert(
                                "checkpoint".into(),
                                json!({
                                    "outcome": ck.outcome,
                                    "summary": summary,
                                }),
                            );
                        }
                    }
                    v
                } else {
                    let k_ops = compute_task_available_ops(
                        ctx.rt,
                        c,
                        ctx.holder,
                        ctx.snap.policy_subagent_role(),
                    );
                    json!({
                        "taskId": c.task_id,
                        "title": c.title,
                        "swarmRole": classify_swarm_role_label(c),
                        "subagentRole": c.subagent_role,
                        "interactiveMode": c.interactive_mode,
                        "status": k_eff,
                        "stage": c.stage,
                        "boardLane": ha_operators::fsm::classify_board_lane(c),
                        "checkpoint": serde_json::to_value(&c.checkpoint).unwrap_or(Value::Null),
                        "availableOperations": serde_json::to_value(&k_ops).unwrap_or(Value::Null),
                        "updatedAt": c.updated_at,
                    })
                };
                if let Some(obj) = item.as_object_mut() {
                    if compact {
                        obj.remove("interactiveMode");
                        obj.remove("boardLane");
                    }
                }
                item
            })
            .collect();
        (es, ao, total_kids, kid_vals)
    };

    if let Some(obj) = inspect_val.as_object_mut() {
        if compact {
            obj.remove("accountedDeliverySources");
            obj.remove("availableOperations");
            obj.remove("checkpoints");
            if let Some(consumed) = obj.remove("consumedDeliveryIds") {
                if let Some(arr) = consumed.as_array() {
                    if !arr.is_empty() {
                        obj.insert("consumedDeliveryCount".into(), Value::from(arr.len()));
                    }
                }
            }
            obj.remove("proseUpdates");
            if let Some(changed) = obj.get_mut("changedFiles").and_then(Value::as_array_mut) {
                if changed.len() > 30 {
                    let full_len = changed.len();
                    changed.truncate(30);
                    obj.insert("changedFilesTotal".into(), Value::from(full_len));
                }
            }
            if let Some(live_obs) = obj.get_mut("liveObservation").and_then(Value::as_object_mut) {
                live_obs.remove("children");
                live_obs.insert("childrenTotal".into(), Value::from(total_children));
            }
            obj.insert("childrenTotal".into(), Value::from(total_children));
            if !full {
                if let Some(dir_str) = obj.get("directive").and_then(Value::as_str) {
                    if dir_str.chars().count() > 1000 {
                        let truncated =
                            pipeline_runtime::operators::parse_gate::truncate_chars(dir_str, 1000, "...").0;
                        obj.insert("directive".into(), Value::String(truncated));
                    }
                }
                if let Some(out_str) = obj.get("output").and_then(Value::as_str) {
                    if out_str.chars().count() > 1000 {
                        let truncated =
                            pipeline_runtime::operators::parse_gate::truncate_chars(out_str, 1000, "...").0;
                        obj.insert("output".into(), Value::String(truncated));
                    }
                }
            }
        }
        if let Some(ref s) = full_snap_opt {
            obj.insert("swarmRole".into(), Value::from(classify_swarm_role_label(s)));
            if compact {
                obj.insert("checkpoint".into(), compact_checkpoint_json(&s.checkpoint));
            } else if obj.get("checkpoint").is_none() || obj.get("checkpoint") == Some(&Value::Null) {
                obj.insert(
                    "checkpoint".into(),
                    serde_json::to_value(&s.checkpoint).unwrap_or(Value::Null),
                );
            }
        }
        if let Some(es) = eff_status_opt {
            obj.insert("status".into(), serde_json::to_value(es).unwrap_or(Value::Null));
        }
        if !compact {
            if let Some(ops) = avail_ops_opt {
                obj.insert(
                    "availableOperations".into(),
                    serde_json::to_value(ops).unwrap_or(Value::Null),
                );
            }
        }
        obj.insert(
            "bugIds".into(),
            Value::from(resolve_projected_task_bug_ids(ctx.rt, tid)),
        );
        obj.insert("children".into(), Value::Array(sorted_children));
        if !compact || ckpt_filter.is_some() {
            obj.insert(
                "indexLayers".into(),
                serde_json::to_value(layers).unwrap_or(Value::Null),
            );
            obj.insert(
                "checkpoints".into(),
                serde_json::to_value(ckpts).unwrap_or(Value::Null),
            );
        } else {
            obj.insert("checkpointCount".into(), Value::from(ckpts.len()));
        }
        if let Some(tkt) = linked_ticket {
            obj.insert(
                "ticket".into(),
                if compact {
                    compact_ticket_json(&tkt)
                } else {
                    ctx.rt.project_single_ticket(&tkt)
                },
            );
        }
        if include_transcript {
            let transcript_limit = if compact {
                ctx.args
                    .opt_u64("transcriptLimit")
                    .unwrap_or(12)
                    .clamp(1, 20) as usize
            } else {
                ctx.args
                    .opt_u64("transcriptLimit")
                    .unwrap_or(20)
                    .clamp(1, 40) as usize
            };
            let matched_entries: Vec<_> = ctx
                .rt
                .read_task_journal_tail(tid, 80)
                .into_iter()
                .filter(|e| {
                    ha_operators::runtime_wire_op::is_swarm_read_transcript_journal_kind(
                        e.kind.as_str(),
                    )
                })
                .collect();
            let total_matched = matched_entries.len();
            let recent: Vec<_> = matched_entries
                .into_iter()
                .rev()
                .take(transcript_limit)
                .collect();
            let transcript: Vec<Value> = if compact {
                let base_chars = serde_json::to_string_pretty(&*obj)
                    .map(|s| s.chars().count())
                    .unwrap_or(0);
                let transcript_budget = 10_600usize.saturating_sub(base_chars).min(3_000);
                let (data_str_limit, data_sum_limit) = if transcript_budget < 1_500 {
                    (200, 120)
                } else {
                    (300, 180)
                };
                let mut used_chars = 0usize;
                let mut kept = Vec::new();
                for e in recent {
                    let mut data = e.data;
                    compact_journal_entry_data(&mut data, data_str_limit, data_sum_limit);
                    data.remove("compressed");
                    let val = json!({
                        "seq": e.seq,
                        "ts": e.ts,
                        "kind": e.kind,
                        "data": data,
                    });
                    let item_chars = serde_json::to_string_pretty(&val)
                        .map(|s| s.chars().count() + s.lines().count() * 4 + 2)
                        .unwrap_or(0);
                    let exceeds_budget = used_chars.saturating_add(item_chars) > transcript_budget;
                    let can_keep_first =
                        kept.is_empty() && base_chars.saturating_add(item_chars) <= 11_400;
                    if exceeds_budget && !can_keep_first {
                        break;
                    }
                    used_chars = used_chars.saturating_add(item_chars);
                    kept.push(val);
                }
                kept.reverse();
                kept
            } else {
                recent
                    .into_iter()
                    .rev()
                    .map(|e| {
                        json!({
                            "seq": e.seq,
                            "ts": e.ts,
                            "kind": e.kind,
                            "data": e.data,
                        })
                    })
                    .collect()
            };
            if compact && transcript.len() < total_matched {
                obj.insert("transcriptTruncated".into(), Value::Bool(true));
                obj.insert("transcriptTotal".into(), Value::from(total_matched));
            }
            obj.insert("recentTranscript".into(), Value::Array(transcript));
        }
        if journal_query_requested {
            let entries = ctx.rt.store.replay(&ctx.rt.store.journal_path(tid));
            if let Some(seq_target) = exact_seq {
                obj.insert("seq".into(), Value::from(seq_target));
                match entries.into_iter().find(|e| e.seq == seq_target) {
                    None => {
                        obj.insert("journalFound".into(), Value::Bool(false));
                        obj.insert("journalEntry".into(), Value::Null);
                        obj.insert("journalEntries".into(), Value::Array(Vec::new()));
                    }
                    Some(entry) => {
                        let full_entry = json!({
                            "seq": entry.seq,
                            "ts": entry.ts,
                            "kind": entry.kind,
                            "data": entry.data,
                        });
                        let serialized = serde_json::to_string(&full_entry).unwrap_or_default();
                        let total_chars = serialized.chars().count();
                        obj.insert("journalFound".into(), Value::Bool(true));
                        obj.insert("totalChars".into(), Value::from(total_chars));
                        if total_chars <= char_limit && char_offset == 0 {
                            obj.insert("hasMoreChars".into(), Value::Bool(false));
                            obj.insert("journalEntry".into(), full_entry.clone());
                            obj.insert("journalEntries".into(), Value::Array(vec![full_entry]));
                        } else {
                            let (slice, total, has_more_chars, next_char_offset) =
                                slice_chars_window(&serialized, char_offset, char_limit);
                            obj.insert("ts".into(), Value::String(entry.ts));
                            obj.insert("kind".into(), Value::String(entry.kind));
                            obj.insert("charOffset".into(), Value::from(char_offset));
                            obj.insert("charLimit".into(), Value::from(char_limit));
                            obj.insert("totalChars".into(), Value::from(total));
                            obj.insert("hasMoreChars".into(), Value::Bool(has_more_chars));
                            if has_more_chars {
                                obj.insert("nextCharOffset".into(), Value::from(next_char_offset));
                            }
                            obj.insert("journalEntryText".into(), Value::String(slice));
                        }
                    }
                }
            } else {
                let offset_explicit = ctx.args.opt_u64("offset").is_some();
                let j_offset = ctx.args.u64_or("offset", 0) as usize;
                let j_limit = ctx
                    .args
                    .alias_u64(&["transcriptLimit", "limit"])
                    .unwrap_or(if full { 40 } else { 12 })
                    .clamp(1, if full { 100 } else { 20 }) as usize;
                let from_seq = from_seq_arg.unwrap_or(1);
                let to_seq = to_seq_arg;
                let filtered: Vec<Value> = entries
                    .into_iter()
                    .filter(|e| e.seq >= from_seq && to_seq.is_none_or(|hi| e.seq <= hi))
                    .filter(|e| {
                        kinds.is_empty() || kinds.iter().any(|k| k == &e.kind.to_lowercase())
                    })
                    .filter_map(|e| {
                        let raw_data_json = keyword_lower
                            .as_deref()
                            .map(|_| serde_json::to_string(&e.data).unwrap_or_default());
                        let match_snippet = if let Some(needle) = keyword_lower.as_deref() {
                            let hay = raw_data_json.as_deref().unwrap_or("");
                            let in_kind = e.kind.to_lowercase().contains(needle);
                            let snippet = extract_match_snippet(hay, needle, 180, 260);
                            if !in_kind && snippet.is_none() {
                                return None;
                            }
                            snippet
                        } else {
                            None
                        };
                        let mut data = e.data;
                        if !full {
                            compact_journal_entry_data(&mut data, 320, 200);
                        }
                        let mut item = json!({
                            "seq": e.seq,
                            "ts": e.ts,
                            "kind": e.kind,
                            "data": data,
                        });
                        if !full {
                            if let Some(snippet) = match_snippet {
                                if let Some(item_obj) = item.as_object_mut() {
                                    item_obj.insert("matchSnippet".into(), Value::String(snippet));
                                }
                            }
                        }
                        Some(item)
                    })
                    .collect();
                let total = filtered.len();
                let raw_page: Vec<Value> =
                    if !offset_explicit && keyword.is_none() && total > j_limit {
                        filtered.into_iter().skip(total - j_limit).collect()
                    } else {
                        filtered.into_iter().skip(j_offset).take(j_limit).collect()
                    };
                let char_budget: usize = if full { 10_000 } else { 5_500 };
                let page: Vec<Value> = {
                    let mut used_chars = 0usize;
                    let mut kept = Vec::new();
                    if !offset_explicit && keyword.is_none() {
                        for val in raw_page.into_iter().rev() {
                            let item_chars = serde_json::to_string(&val)
                                .map(|s| s.chars().count())
                                .unwrap_or(0);
                            if !kept.is_empty()
                                && used_chars.saturating_add(item_chars) > char_budget
                            {
                                break;
                            }
                            used_chars = used_chars.saturating_add(item_chars);
                            kept.push(val);
                        }
                        kept.reverse();
                    } else {
                        for val in raw_page {
                            let item_chars = serde_json::to_string(&val)
                                .map(|s| s.chars().count())
                                .unwrap_or(0);
                            if !kept.is_empty()
                                && used_chars.saturating_add(item_chars) > char_budget
                            {
                                break;
                            }
                            used_chars = used_chars.saturating_add(item_chars);
                            kept.push(val);
                        }
                    }
                    kept
                };
                let has_more = if !offset_explicit && keyword.is_none() {
                    total > page.len()
                } else {
                    j_offset.saturating_add(page.len()) < total
                };
                if let Some(kw) = keyword {
                    obj.insert("keyword".into(), Value::String(kw.to_string()));
                }
                if !kinds.is_empty() {
                    obj.insert("kinds".into(), json!(kinds));
                }
                obj.insert("journalTotal".into(), Value::from(total));
                obj.insert("journalHasMore".into(), Value::Bool(has_more));
                if has_more && (offset_explicit || keyword.is_some()) {
                    obj.insert(
                        "journalNextOffset".into(),
                        Value::from(j_offset.saturating_add(page.len())),
                    );
                }
                obj.insert("journalEntries".into(), Value::Array(page));
            }
        }
    }
    ok_payload(inspect_val)
}

pub(super) fn op_workspace_create(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let can_manage_global_workspace =
            ha_operators::fsm::lookup_role_policy_for_key(
                ctx.holder,
                ctx.snap.policy_subagent_role(),
                false,
            )
            .can_manage_global_workspace;
        let raw_cwd = ctx.args.opt_str_any(&["cwd", "rootPath"]).unwrap_or("");
        let name = ctx.args.trimmed_or("name", "");
        let project_name = ctx.args.trimmed("projectName").map(String::from);
        let create_if_missing = ctx.args.bool_or("createIfMissing", false);
        let machine_id = ctx
            .args
            .trimmed("machineId")
            .filter(|s| *s != "local")
            .map(String::from);
        let machine_name = ctx.args.trimmed("machineName").map(String::from);

        let (is_inside_data_root, path_exists, path_is_dir) =
            if can_manage_global_workspace && machine_id.is_none() && !raw_cwd.is_empty() {
                let p = std::path::Path::new(raw_cwd);
                (
                    ctx.rt.is_inside_runtime_data_root(raw_cwd),
                    p.exists(),
                    p.is_dir(),
                )
            } else {
                (false, false, false)
            };

        let admitted = { use pipeline_runtime::ontology::CompositeChip; ha_operators::subjects::s1_governance::s1_workspace_create().run(&ha_operators::subjects::s1_governance::DEFAULT_S1_WORKSPACE_CREATE_POLICY_TABLE, 
            ha_types::WorkspaceCreateRequest {
                can_manage_global_workspace,
                ceo_agent_key: ha_types::DEFAULT_CEO_AGENT_KEY.to_string(),
                raw_cwd: raw_cwd.to_string(),
                name: name.to_string(),
                project_name: project_name.map(Box::new),
                create_if_missing,
                machine_id: machine_id.map(Box::new),
                machine_name: machine_name.map(Box::new),
                is_inside_data_root,
                data_root_display: ctx.rt.config.data_root.display().to_string(),
                path_exists,
                path_is_dir,
            },
        ) }?;

        if admitted.need_mkdir_local() {
            ha_types::atomic_fs::ensure_dir(std::path::Path::new(admitted.raw_cwd())).map_err(|e| {
                err_text(
                    AgentErrorCode::OperationFailed,
                    &format!("创建本地目录失败（{}）：{e}", admitted.raw_cwd()),
                )
            })?;
        }

        let existing = ctx
            .rt
            .read_workspaces()
            .workspaces
            .workspaces
            .iter()
            .find(|w| w.cwd.trim() == admitted.raw_cwd() && w.machine_id.as_deref() == admitted.machine_id())
            .cloned();

        let (ws, already_exists) = if let Some(ws) = existing {
            (ws, true)
        } else {
            let mut ws = ctx.rt.create_workspace_with_machine(
                admitted.name(),
                admitted.raw_cwd(),
                admitted.machine_id().map(ToString::to_string),
                admitted.machine_name().map(ToString::to_string),
            );
            if let (Some(pname), Some(first_proj)) =
                (admitted.project_name(), ws.projects.first())
            {
                if let Ok(updated_proj) = ctx.rt.update_project(&first_proj.id, Some(pname), None) {
                    if let Some(p0) = ws.projects.first_mut() {
                        *p0 = updated_proj;
                    }
                }
            }
            let proj_id = ws.projects.first().map(|p| p.id.clone());
            let explicit_key = proj_id
                .as_deref()
                .map(|pid| ha_types::agent_key_for_project(pid, ha_types::ConsoleAgentRole::Explicit));
            ctx.rt.broadcast_update(
                "workspaces.updated",
                json!({ "workspaceId": ws.id, "machineId": ws.machine_id }),
            );
            ctx.rt.record_dispatch_event(
                ha_operators::subjects::s5_terminal_review_plan::DispatchLogEventSpec {
                    task_id: ctx.task_id,
                    actor_agent_key: ctx.holder,
                    target_agent_key: explicit_key.as_deref(),
                    action: "workspace.create",
                    status: "created",
                    summary: Some(&format!("{} ({})", ws.name, ws.cwd)),
                    ..Default::default()
                },
            );
            (ws, false)
        };

        let remote_sync = match ws.machine_id.as_deref() {
            Some(rid) => Some(
                ctx.rt
                    .sync_workspace_to_remote_node(rid, &ws, admitted.create_if_missing())
                    .await,
            ),
            None => None,
        };
        let proj_id = ws.projects.first().map(|p| p.id.clone());
        let explicit_key = proj_id
            .as_deref()
            .map(|pid| ha_types::agent_key_for_project(pid, ha_types::ConsoleAgentRole::Explicit));
        ok_payload(json!({
            "ok": true,
            "alreadyExists": already_exists,
            "workspace": ws,
            "projectId": proj_id,
            "explicitAgentKey": explicit_key,
            "remoteSync": remote_sync,
        }))
    })
}

pub(super) fn op_memory_commit_default(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let caller_pid = ctx.caller_project_id();
    let pid = ctx
        .args
        .str("projectId")
        .or(ctx.snap.project_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(caller_pid);
    let title = ctx.args.str("title").unwrap_or(&ctx.snap.title);
    let content = ctx.args.str_or("content", "");
    ctx.rt.record_checkpoint_to_stream_memory(
        pid,
        ctx.task_id,
        &format!("mem-stream-{}", ctx.task_id),
        title,
        content,
    );
    ok_payload(json!({ "committed": true, "projectId": pid, "layer": "stream" }))
}

pub(super) fn op_memory_propose_approval(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let scope = match ha_operators::runtime_wire_op::parse_memory_propose_scope_wire(
        ctx.args.str_or("scope", "project_memory"),
    ) {
        ha_operators::runtime_wire_op::MemoryProposeScopeWire::Target(s) => s,
        ha_operators::runtime_wire_op::MemoryProposeScopeWire::RetiredErpSkill => {
            return Err(
                "scope=\"erp_skill\" 已退役，请改用 hot_override 或源码 PR 演进 Skill；memory.propose_approval 仅支持 user_preference / global_memory / project_memory。"
                    .to_string(),
            );
        }
    };
    let pid = ctx.args.str("projectId").or(ctx.snap.project_id.as_deref());
    let title = ctx.args.str_or("title", "语义与记忆待审提案");
    let content = ctx.args.str_or("content", "");
    let full_content = match ctx.args.str("conflict") {
        Some(c) => format!("{content}\n[冲突说明] {c}"),
        None => content.to_string(),
    };
    let entry = ctx.rt.propose_memory_for_approval(
        scope,
        pid,
        Some(ctx.task_id),
        title,
        &full_content,
    )?;
    let ceo_review = ctx
        .rt
        .request_memory_independent_review(&entry.id, true)
        .ok()
        .flatten();
    ok_payload(json!({
        "proposed": true,
        "entry": entry,
        "ceoDelegatedReview": ceo_review,
    }))
}

pub(super) fn op_user_habits_read(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    use ha_operators::runtime_wire_op::{parse_user_habits_target_wire, UserHabitsTargetKind};
    let target = ctx.args.trimmed_or("target", "user");
    let (path, content) = match parse_user_habits_target_wire(target) {
        Some(UserHabitsTargetKind::User) => ctx.rt.read_user_habits_md(),
        Some(UserHabitsTargetKind::Memory) => ctx.rt.read_core_memory_md(),
        None => {
            return Err(format!(
                "user.habits_read 不支持的 target={target:?}（仅支持 user 或 memory）"
            ));
        }
    };
    ok_payload(json!({
        "ok": true,
        "target": if target.is_empty() { "user" } else { target },
        "path": path.display().to_string(),
        "content": content,
    }))
}

pub(super) fn op_user_habits_save(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    use ha_operators::runtime_wire_op::{parse_user_habits_target_wire, UserHabitsTargetKind};
    ha_operators::fsm::evaluate_habits_save_scope_for_holder(ctx.holder)?;
    let target = ctx.args.trimmed_or("target", "user");
    let mode = ctx.args.trimmed_or("mode", "append");
    let section = ctx.args.trimmed("section");
    let rule_key = ctx.args.trimmed("ruleKey");
    let user_quote = ctx.args.trimmed("userQuote");
    let content = ctx
        .args
        .trimmed("content")
        .ok_or_else(|| "user.habits_save 缺少必填参数 content".to_string())?;
    let path = match parse_user_habits_target_wire(target) {
        Some(UserHabitsTargetKind::User) => {
            ctx.rt
                .update_user_habits_md_keyed(mode, section, rule_key, user_quote, content)?
        }
        Some(UserHabitsTargetKind::Memory) => {
            ctx.rt
                .update_core_memory_md_keyed(mode, section, rule_key, user_quote, content)?
        }
        None => {
            return Err(format!(
                "user.habits_save 不支持的 target={target:?}（仅支持 user 或 memory）"
            ));
        }
    };
    ok_payload(json!({
        "ok": true,
        "saved": true,
        "target": if target.is_empty() { "user" } else { target },
        "mode": mode,
        "section": section,
        "ruleKey": rule_key,
        "path": path.display().to_string(),
    }))
}

pub(super) fn op_swarm_post(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let text = ctx
        .args
        .trimmed("text")
        .ok_or_else(|| "text 不能为空".to_string())?;
    let kind = ctx.args.trimmed("kind").unwrap_or("progress");
    let mentions = ctx.args.str_vec("mentions");
    let root_id = ctx.rt.resolve_swarm_root_task_id(ctx.task_id);
    let from_role = if ctx.task_id == root_id {
        "leader"
    } else {
        classify_swarm_role_label(ctx.snap)
    };
    let out = ctx
        .rt
        .post_swarm_board_message(
            &root_id,
            (Some(ctx.task_id), &ctx.snap.title, from_role),
            (kind, text),
            &mentions,
        )
        .map_err(|e| e.to_string())?;
    ok_payload(out)
}

pub(super) fn op_swarm_board(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let since = ctx.args.opt_u64("since");
    let seqs: Option<Vec<u64>> = ctx
        .args
        .raw("seqs")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_u64).collect());
    let limit = ctx.args.u64_or("limit", 20).clamp(1, 50) as usize;
    let include_roster = ctx.args.bool_or("includeRoster", false);
    let kind_filter = ctx.args.trimmed("kind");
    let from_tid_raw = ctx
        .args
        .trimmed("fromTaskId")
        .or_else(|| ctx.args.trimmed("taskId"));
    let from_tid_filter = from_tid_raw.map(|raw| {
        if raw.eq_ignore_ascii_case("self") {
            ctx.task_id
        } else {
            raw
        }
    });
    let keyword = ctx
        .args
        .trimmed("keyword")
        .or_else(|| ctx.args.trimmed("query"));
    let keyword_lower = keyword.map(|k| k.to_lowercase());
    let fetch_limit = if keyword.is_some() && since.is_none() && seqs.is_none() {
        200usize
    } else {
        limit
    };
    let root_id = ctx.rt.resolve_swarm_root_task_id(ctx.task_id);
    let board_project = ctx
        .args
        .trimmed("scope")
        .filter(|s| s.eq_ignore_ascii_case("global"))
        .map(|_| ha_types::DEFAULT_GLOBAL_PROJECT_ID)
        .or_else(|| ctx.snap.project_id.as_deref().filter(|s| !s.trim().is_empty()))
        .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID);
    let board_filter = ctx.args.trimmed("filter");
    let mut out = ctx.rt.read_scoped_board_filtered(crate::swarm_board::ScopedBoardQuery {
        project_id: board_project,
        root_task_id: (!root_id.is_empty()).then_some(root_id.as_str()),
        since,
        seqs: seqs.as_deref(),
        limit: fetch_limit,
        include_roster,
        kind_filter,
        from_task_id_filter: from_tid_filter,
        board_filter,
        viewer_mentions: None,
    });
    if let Some(obj) = out.as_object_mut() {
        if let Some(Value::Array(shots)) = obj.get_mut("screenshots") {
            if let Some(exact) = seqs.as_deref().filter(|s| !s.is_empty()) {
                shots.retain(|shot| {
                    shot.get("seq")
                        .and_then(Value::as_u64)
                        .is_some_and(|seq| exact.contains(&seq))
                });
            } else if shots.len() > 10 {
                let drop_count = shots.len() - 10;
                shots.drain(..drop_count);
            }
        }
        if let Some(Value::Array(roster)) = obj.get_mut("roster") {
            roster.truncate(25);
            for member in roster.iter_mut() {
                if let Some(m_obj) = member.as_object_mut() {
                    if let Some(title) = m_obj.get("title").and_then(Value::as_str) {
                        let clipped = pipeline_runtime::operators::parse_gate::truncate_chars(
                            title, 80, "...",
                        )
                        .0;
                        m_obj.insert("title".into(), Value::String(clipped));
                    }
                    if let Some(parked) = m_obj.get("parkedOn").and_then(Value::as_str) {
                        let clipped = pipeline_runtime::operators::parse_gate::truncate_chars(
                            parked, 160, "...",
                        )
                        .0;
                        m_obj.insert("parkedOn".into(), Value::String(clipped));
                    }
                    if let Some(note_obj) = m_obj.get_mut("latestNote").and_then(Value::as_object_mut) {
                        if let Some(ntxt) = note_obj.get("text").and_then(Value::as_str) {
                            let clipped = pipeline_runtime::operators::parse_gate::truncate_chars(
                                ntxt, 240, "...",
                            )
                            .0;
                            note_obj.insert("text".into(), Value::String(clipped));
                        }
                    }
                }
            }
        }
        if let Some(notes_map) = obj.get_mut("latestNotesByTask").and_then(Value::as_object_mut) {
            for note_val in notes_map.values_mut() {
                if let Some(note_obj) = note_val.as_object_mut() {
                    if let Some(ntxt) = note_obj.get("text").and_then(Value::as_str) {
                        let clipped = pipeline_runtime::operators::parse_gate::truncate_chars(
                            ntxt, 240, "...",
                        )
                        .0;
                        note_obj.insert("text".into(), Value::String(clipped));
                    }
                }
            }
        }
        let raw_messages = match obj.remove("messages") {
            Some(Value::Array(arr)) => arr,
            _ => Vec::new(),
        };
        let (raw_messages, matched_total) = if let Some(needle) = keyword_lower.as_deref() {
            let mut hits: Vec<Value> = raw_messages
                .into_iter()
                .filter_map(|mut msg| {
                    let text_str = msg.get("text").and_then(Value::as_str).unwrap_or("");
                    let from_str = msg.get("from").and_then(Value::as_str).unwrap_or("");
                    let kind_str = msg.get("kind").and_then(Value::as_str).unwrap_or("");
                    let sender_str = msg.get("sender").and_then(Value::as_str).unwrap_or("");
                    let matches = text_str.to_lowercase().contains(needle)
                        || from_str.to_lowercase().contains(needle)
                        || kind_str.to_lowercase().contains(needle)
                        || sender_str.to_lowercase().contains(needle);
                    if !matches {
                        return None;
                    }
                    if text_str.chars().count() > 360 {
                        if let Some(snippet) = extract_match_snippet(text_str, needle, 140, 220) {
                            if let Some(m_obj) = msg.as_object_mut() {
                                m_obj.insert("matchSnippet".into(), Value::String(snippet));
                            }
                        }
                    }
                    Some(msg)
                })
                .collect();
            let total = hits.len();
            if hits.len() > limit {
                let start = hits.len() - limit;
                hits.drain(..start);
            }
            (hits, Some(total))
        } else {
            (raw_messages, None)
        };
        if let Some(kw) = keyword {
            obj.insert("keyword".into(), Value::String(kw.to_string()));
        }
        if let Some(total) = matched_total {
            obj.insert("matchedTotal".into(), Value::from(total));
        }
        let orig_len = raw_messages.len();
        obj.insert("messages".into(), Value::Array(Vec::new()));
        let base_chars = serde_json::to_string_pretty(&*obj)
            .map(|s| s.chars().count())
            .unwrap_or(0);
        // Reserve ~64 chars for optional `truncated` + `returnedMessages` fields.
        let msg_budget = 10_900usize.saturating_sub(base_chars).saturating_sub(64);
        let mut clipped_messages: Vec<Value> = raw_messages
            .into_iter()
            .map(|mut msg| {
                if let Some(m_obj) = msg.as_object_mut() {
                    if let Some(text) = m_obj.get("text").and_then(Value::as_str) {
                        let clipped = pipeline_runtime::operators::parse_gate::truncate_chars(
                            text, 2_000, "...",
                        )
                        .0;
                        m_obj.insert("text".into(), Value::String(clipped));
                    }
                }
                msg
            })
            .collect();

        let keep_newest = since.is_none();
        if keep_newest {
            clipped_messages.reverse();
        }
        let mut used_chars = 0usize;
        let mut kept: Vec<Value> = Vec::new();
        for mut msg in clipped_messages {
            let item_chars = serde_json::to_string_pretty(&msg)
                .map(|s| s.chars().count() + s.lines().count() * 4 + 2)
                .unwrap_or(0);
            if !kept.is_empty() && used_chars.saturating_add(item_chars) > msg_budget {
                break;
            }
            if kept.is_empty() && item_chars > msg_budget {
                if let Some(m_obj) = msg.as_object_mut() {
                    if let Some(text) = m_obj.get("text").and_then(Value::as_str) {
                        let excess = item_chars.saturating_sub(msg_budget);
                        let max_text = text.chars().count().saturating_sub(excess + 16).max(64);
                        let clipped = pipeline_runtime::operators::parse_gate::truncate_chars(
                            text, max_text, "...",
                        )
                        .0;
                        m_obj.insert("text".into(), Value::String(clipped));
                    }
                }
            }
            let final_chars = serde_json::to_string_pretty(&msg)
                .map(|s| s.chars().count() + s.lines().count() * 4 + 2)
                .unwrap_or(0);
            used_chars = used_chars.saturating_add(final_chars);
            kept.push(msg);
        }
        if keep_newest {
            kept.reverse();
        }
        let was_truncated = kept.len() < orig_len;
        if was_truncated {
            obj.insert("truncated".into(), Value::Bool(true));
            obj.insert("returnedMessages".into(), Value::from(kept.len()));
        }
        obj.insert("messages".into(), Value::Array(kept));
    }
    ok_payload(out)
}

pub(super) fn op_swarm_model(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let target_tid = ctx
        .args
        .trimmed("taskId")
        .ok_or_else(|| "taskId 不能为空".to_string())?;
    let target = ctx
        .rt
        .get_task(target_tid)
        .ok_or_else(|| format!("未找到目标任务 {target_tid}"))?;
    let caller_proj = ctx.caller_project_id();
    let scope_verdict = ha_operators::fsm::evaluate_cross_project_task_scope(
        ha_types::is_global_project(caller_proj),
        ctx.rt.task_belongs_to_project(&target.snapshot, caller_proj),
    );
    if scope_verdict == ha_operators::fsm::CrossProjectTaskScopeVerdict::DenyCrossProject {
        return err_outcome(
            AgentErrorCode::CrossProjectAccessDenied,
            "跨项目封装红线：禁止切换其他项目任务的模型配置",
        );
    }
    let provider_id = ctx.args.trimmed("providerId");
    let model = ctx.args.opt_str_any(&["model", "modelOverride"]);
    let reason = ctx.args.trimmed("reason");
    let resume = ctx.args.bool_or("resume", false);
    let out = ctx
        .rt
        .switch_task_model(target_tid, ctx.holder, provider_id, model, reason, resume)
        .map_err(|e| e.to_string())?;
    ok_payload(out)
}

pub(super) fn op_tool_help(_ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    ok_payload(serde_json::json!({
        "ok": false,
        "retired": true,
        "message": "tool.help indirection is retired in tool-schema-v2; call universal direct primitives directly (`read_file`, `write_file`, `edit_file`, `code.op`, `exec.op`, `swarm.spawn`, `swarm.send`, `swarm.stop`, `task.close`, `task.op`, `user.reply`, `user.present`, `ask.user`, `turn.end`, `checkpoint.op`, `escalate.op`, `ledger.op`, `schedule.op`, `mcp.call`, `qqbot.send`).",
    }))
}

pub(super) fn op_tool_call_fallback(_ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    Err("tool.call must be unwrapped before kernel dispatch".to_string())
}


fn opt_json_str_array(args: &BTreeMap<String, Value>, key: &str) -> Option<Vec<String>> {
    args.get(key).and_then(Value::as_array).map(|arr| {
        arr.iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect()
    })
}

pub(super) fn op_charter_read(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let default_scope = if ha_types::is_global_project(ctx.caller_project_id()) {
        "directory"
    } else {
        "project"
    };
    use ha_operators::runtime_wire_op::{parse_charter_read_scope_wire, CharterReadScopeWire};
    let scope = ctx.args.trimmed_or("scope", default_scope);
    match parse_charter_read_scope_wire(scope) {
        Some(CharterReadScopeWire::Base) => {
            let (path, content) = ctx.rt.ensure_or_read_base_charter_md();
            ok_payload(json!({
                "ok": true,
                "scope": "base",
                "path": path.display().to_string(),
                "content": content,
            }))
        }
        Some(CharterReadScopeWire::Directory) => {
            let (base_path, _) = ctx.rt.ensure_or_read_base_charter_md();
            let cards = ctx.rt.collect_all_project_charter_cards();
            ok_payload(json!({
                "ok": true,
                "scope": "directory",
                "baseCharterPath": base_path.display().to_string(),
                "projectCount": cards.len(),
                "projects": cards,
            }))
        }
        Some(CharterReadScopeWire::Project) => {
            let target_pid = ctx
                .args
                .trimmed("projectId")
                .unwrap_or_else(|| ctx.caller_project_id());
            if ha_types::is_global_project(target_pid) {
                let cards = ctx.rt.collect_all_project_charter_cards();
                return ok_payload(json!({
                    "ok": true,
                    "scope": "directory",
                    "projectCount": cards.len(),
                    "projects": cards,
                }));
            }
            let (path, doc) = ctx
                .rt
                .ensure_or_load_project_charter(target_pid)
                .ok_or_else(|| format!("未找到项目 `{target_pid}` 的工作区或协作宪章"))?;
            ok_payload(json!({
                "ok": true,
                "scope": "project",
                "projectId": doc.card.project_id,
                "path": path.display().to_string(),
                "card": doc.card,
                "body": doc.body_l2,
            }))
        }
        None => err_outcome(
            AgentErrorCode::InvalidInput,
            &format!("charter.read 不支持的 scope `{scope}`（仅支持 project / directory / base）"),
        ),
    }
}

pub(super) fn op_charter_update(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    use ha_operators::charter_op::{
        evaluate_charter_mutation_auth, CharterMutationAuthFacts, CharterPatchInput,
        CharterStatus, CrossProjectSyncMode, DeliveryStopPolicy,
    };

    let reason = ctx
        .args
        .req_str_with("reason", "charter.update 缺少必填参数 reason（请说明宪章演进原因）")?;
    let is_subagent = ctx.snap.subagent_role.is_some();
    let caller_pid = ctx.caller_project_id();
    let scope = ctx.args.trimmed_or("scope", "project");
    let target_is_base = scope.eq_ignore_ascii_case("base");
    let target_pid = ctx.args.trimmed("projectId").unwrap_or(caller_pid);
    let targets_own_project = !ha_types::is_global_project(caller_pid)
        && ha_types::canonical_project_id(caller_pid)
            == ha_types::canonical_project_id(target_pid);
    let mutation_kind = ctx.args.trimmed_or("mutationKind", "refine_or_sync");
    let human_approved = ctx
        .call
        .arguments
        .get("humanApproved")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let weakens_redline_unapproved =
        mutation_kind.eq_ignore_ascii_case("weaken_redline") && !human_approved;

    let charter_cap = ha_operators::fsm::lookup_tool_capability_for_key(
        ctx.holder,
        ctx.snap.policy_subagent_role(),
        ctx.snap.is_design_member(),
        !ctx.snap.write_scope.is_empty(),
    );
    let verdict = evaluate_charter_mutation_auth(CharterMutationAuthFacts {
        is_subagent,
        actor_is_ceo: charter_cap.charter_is_ceo,
        actor_is_explicit: charter_cap.charter_is_project_manager,
        target_is_base,
        targets_own_project,
        weakens_redline_unapproved,
    });
    if let Some(denial) = verdict.denial_reason() {
        return err_outcome(AgentErrorCode::CrossProjectAccessDenied, denial);
    }

    if target_is_base {
        let body = ctx.args.req_str_with(
            "body",
            "charter.update(scope=\"base\") 缺少必填参数 body（L1 全局基础宪章全文）",
        )?;
        let path = ctx
            .rt
            .update_base_charter_md(body)
            .map_err(|msg| err_text(AgentErrorCode::OperationFailed, &msg))?;
        return ok_payload(json!({
            "ok": true,
            "scope": "base",
            "updatedBy": ctx.holder,
            "reason": reason,
            "path": path.display().to_string(),
        }));
    }

    if !scope.eq_ignore_ascii_case("project") && !scope.is_empty() {
        return err_outcome(
            AgentErrorCode::InvalidInput,
            &format!("charter.update 不支持的 scope `{scope}`（仅支持 project 或 base）"),
        );
    }
    if ha_types::is_global_project(target_pid) {
        return err_outcome(
            AgentErrorCode::InvalidInput,
            "charter.update(scope=\"project\") 必须指定具体项目 projectId（若修改全局母法请传 scope=\"base\"）",
        );
    }

    let charter_status = match ctx.args.trimmed("charterStatus") {
        Some(raw) => Some(CharterStatus::parse_str(raw).ok_or_else(|| {
            err_text(
                AgentErrorCode::InvalidInput,
                &format!("非法 charterStatus `{raw}`（支持 template_default / customized / muted）"),
            )
        })?),
        None => None,
    };
    let cross_project_sync = match ctx.args.trimmed("crossProjectSync") {
        Some(raw) => Some(CrossProjectSyncMode::parse_str(raw).ok_or_else(|| {
            err_text(
                AgentErrorCode::InvalidInput,
                &format!("非法 crossProjectSync `{raw}`（支持 manual_confirm / auto_ticket_and_regression）"),
            )
        })?),
        None => None,
    };
    let delivery_stop = match ctx.args.trimmed("deliveryStop") {
        Some(raw) => Some(DeliveryStopPolicy::parse_str(raw).ok_or_else(|| {
            err_text(
                AgentErrorCode::InvalidInput,
                &format!("非法 deliveryStop `{raw}`（支持 candidate_branch_or_pr / auto_close_when_gates_green）"),
            )
        })?),
        None => None,
    };
    let record_explore_prompt = ctx
        .call
        .arguments
        .get("recordExplorePrompt")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let now_ms = chrono::Utc::now().timestamp_millis();

    let patch = CharterPatchInput {
        charter_status,
        summary: ctx.args.trimmed("summary").map(ToString::to_string),
        non_goals: opt_json_str_array(&ctx.call.arguments, "nonGoals"),
        exports: opt_json_str_array(&ctx.call.arguments, "exports"),
        upstreams: opt_json_str_array(&ctx.call.arguments, "upstreams"),
        downstreams: opt_json_str_array(&ctx.call.arguments, "downstreams"),
        inbound_gate: ctx.args.trimmed("inboundGate").map(ToString::to_string),
        auto_discover_bugs: ctx
            .call
            .arguments
            .get("autoDiscoverBugs")
            .and_then(Value::as_bool),
        auto_heal_bugs: ctx
            .call
            .arguments
            .get("autoHealBugs")
            .and_then(Value::as_bool),
        cross_project_sync,
        delivery_stop,
        body_l2: ctx.args.trimmed("body").map(ToString::to_string),
        stamp_explore_prompt_at_ms: record_explore_prompt.then_some(now_ms),
        updated_by: Some(ctx.holder.to_string()),
    };

    let enabling_auto_discover = patch.auto_discover_bugs == Some(true);
    let enabling_auto_heal = patch.auto_heal_bugs == Some(true);
    let (path, updated_doc) = ctx
        .rt
        .apply_project_charter_update(target_pid, patch)
        .map_err(|msg| err_text(AgentErrorCode::OperationFailed, &msg))?;
    if enabling_auto_heal {
        ctx.rt
            .clear_auto_dispatch_cooldown(&updated_doc.card.project_id);
    }
    if (enabling_auto_discover || enabling_auto_heal)
        && tokio::runtime::Handle::try_current().is_ok()
    {
        let rt_bg = std::sync::Arc::clone(ctx.rt);
        tokio::spawn(async move {
            if let Err(err) =
                tokio::task::spawn_blocking(move || rt_bg.evaluate_project_automations()).await
            {
                eprintln!("[ha-runtime][charter] evaluate_project_automations join error: {err}");
            }
        });
    }

    ok_payload(json!({
        "ok": true,
        "scope": "project",
        "projectId": updated_doc.card.project_id,
        "updatedBy": ctx.holder,
        "reason": reason,
        "path": path.display().to_string(),
        "card": updated_doc.card,
    }))
}
