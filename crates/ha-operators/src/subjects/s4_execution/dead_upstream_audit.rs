use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use pipeline_runtime::ontology::Effect;
use std::sync::Arc;
// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::{cmp, logic, mux};

// ---------------------------------------------------------------------------
// 5. S4_DEAD_UPSTREAM_AUDIT_DISPATCH:
//    ResolveDeadUpstreamAuditScope -> PlanDeadUpstreamAuditDispatch -> AdmittedDeadUpstreamAuditDispatch
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedDeadUpstreamAuditScopeBody {
    pub project_id: String,
    pub focus: Option<String>,
    pub existing_audit_task_id: Option<String>,
    pub existing_covered_ids: Vec<String>,
    pub audited_task_ids: Vec<String>,
    pub dead_upstream_ids: Vec<String>,
    pub downstream_lines: Vec<String>,
    pub upstream_lines: Vec<String>,
}

/// Boxed intermediate port between `ResolveDeadUpstreamAuditScope` and `PlanDeadUpstreamAuditDispatch` (`<= 128B`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedDeadUpstreamAuditScope(pub Box<ResolvedDeadUpstreamAuditScopeBody>);

fn resolve_dead_upstream_audit_scope(
    ctx: &DeadUpstreamAuditDispatchContext<'_>,
    req: DeadUpstreamAuditDispatchRequest,
) -> Result<ResolvedDeadUpstreamAuditScope, String> {
    let tasks = ctx.tasks;
    let pid = canonical_project_id(&req.project_id).trim().to_string();
    let Some(()) = logic::not(pid.is_empty()).then_some(()) else {
        return Err("projectId 不能为空".into());
    };
    let requested_filter: HashSet<String> = req
        .requested_task_ids
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let mut scanned_count = 0usize;
    let mut matched: Vec<(&Arc<TaskSnapshot>, Vec<String>, Option<String>, Option<String>)> = tasks
        .values()
        .filter(|t| {
            !t.archived
                && !t.is_design_member()
                && !t.is_memory_background()
                && !t.is_system_wakeup_or_diagnostic()
                && shared_task_in_project_scope(t, &pid)
        })
        .inspect(|_| {
            scanned_count += 1;
        })
        .filter_map(|snap| {
            let requested = logic::or(
                requested_filter.is_empty(),
                requested_filter.contains(&snap.task_id),
            );
            let eval = evaluate_task_upstream_deps_shared(snap, tasks, false, false);
            logic::and(requested, eval.dead_producer).then(|| {
                (
                    snap,
                    eval.dead_dep_ids,
                    eval.waiting_reason,
                    eval.recovery_owner,
                )
            })
        })
        .collect();
    matched.sort_by(|a, b| a.0.task_id.cmp(&b.0.task_id));

    let Some(()) = logic::not(matched.is_empty()).then_some(()) else {
        return Err(format!(
            "项目 `{pid}` 当前不存在需要审计的死上游阻塞任务（已扫描 {scanned_count} 个项目任务）。",
        ));
    };

    let audited_task_ids: Vec<String> = matched
        .iter()
        .map(|(s, _, _, _)| s.task_id.clone())
        .collect();
    let mut dead_upstream_ids: Vec<String> = matched
        .iter()
        .flat_map(|(_, deps, _, _)| deps.iter().cloned())
        .collect();
    dead_upstream_ids.sort();
    dead_upstream_ids.dedup();

    let existing_audit = tasks
        .values()
        .filter(|t| {
            !t.archived
                && t.stage != Some(TaskStage::Closed)
                && crate::shared_chips::shared_task_lifecycle_flags(t.status).is_live
                && !t.is_design_member()
                && !t.is_memory_background()
                && !t.is_system_wakeup_or_diagnostic()
                && shared_task_in_project_scope(t, &pid)
        })
        .find_map(|t| {
            let dp = t.dispatch_purpose.as_ref()?;
            let covers_audited = audited_task_ids
                .iter()
                .all(|id| dp.scope_ids.iter().any(|c| c == id));
            logic::and3(
                cmp::eq(dp.kind, DispatchPurposeKind::DeadUpstreamAudit),
                cmp::eq(dp.target_id.as_deref(), Some(pid.as_str())),
                covers_audited,
            )
            .then(|| (t.task_id.clone(), dp.scope_ids.clone()))
        });

    let Some((existing_id, covered)) = existing_audit else {
        let downstream_lines: Vec<String> = matched
            .iter()
            .map(|(s, dead_deps, waiting_reason, recovery_owner)| {
                let err_info = s
                    .error
                    .as_ref()
                    .map(|e| format!("{}: {}", e.code, e.message))
                    .unwrap_or_else(|| "无错误记录".into());
                let bugs = mux::mux2_owned(
                    s.bug_ids.is_empty(),
                    "无".to_string(),
                    s.bug_ids.join(", "),
                );
                format!(
                    "- **{}**（`{}`）\n  - 状态：`{:?}` / stage=`{:?}` · parent=`{}` · ticket=`{}` · bugIds=`{}`\n  - 死上游依赖：`{}` · 原因：`{}` · 恢复责任人：`{}`\n  - 错误：`{}`",
                    s.title,
                    s.task_id,
                    s.status,
                    s.stage,
                    s.parent_task_id.as_deref().unwrap_or("无"),
                    s.ticket_id.as_deref().unwrap_or("无"),
                    bugs,
                    dead_deps.join(", "),
                    waiting_reason.as_deref().unwrap_or("上游依赖失效"),
                    recovery_owner.as_deref().unwrap_or("未指定"),
                    err_info,
                )
            })
            .collect();

        let upstream_lines: Vec<String> = dead_upstream_ids
            .iter()
            .map(|uid| {
                let Some(u) = tasks.get(uid) else {
                    return format!("- `{uid}`（任务记录缺失，已被移除或未持久化）");
                };
                let err_info = u
                    .error
                    .as_ref()
                    .map(|e| format!("{}: {}", e.code, e.message))
                    .unwrap_or_else(|| "无错误记录".into());
                let summary = summarize_dead_upstream_task_text(u, false, 200);
                let tail = mux::mux2_owned(summary.is_empty(), "无摘要".to_string(), summary);
                format!(
                    "- **{}**（`{}`）\n  - 状态：`{:?}` / stage=`{:?}` · owner=`{}` · parent=`{}`\n  - 错误：`{}` · 摘要：{}",
                    u.title,
                    u.task_id,
                    u.status,
                    u.stage,
                    u.agent_key
                        .as_deref()
                        .or(u.current_owner.as_deref())
                        .unwrap_or("无"),
                    u.parent_task_id.as_deref().unwrap_or("无"),
                    err_info,
                    tail,
                )
            })
            .collect();

        return Ok(ResolvedDeadUpstreamAuditScope(Box::new(
            ResolvedDeadUpstreamAuditScopeBody {
                project_id: pid,
                focus: req.focus,
                existing_audit_task_id: None,
                existing_covered_ids: Vec::new(),
                audited_task_ids,
                dead_upstream_ids,
                downstream_lines,
                upstream_lines,
            },
        )));
    };

    Ok(ResolvedDeadUpstreamAuditScope(Box::new(
        ResolvedDeadUpstreamAuditScopeBody {
            project_id: pid,
            focus: req.focus,
            existing_audit_task_id: Some(existing_id),
            existing_covered_ids: covered,
            audited_task_ids,
            dead_upstream_ids,
            downstream_lines: Vec::new(),
            upstream_lines: Vec::new(),
        },
    )))
}

fn plan_dead_upstream_audit_dispatch(
    ctx: &DeadUpstreamAuditDispatchContext<'_>,
    scope_box: ResolvedDeadUpstreamAuditScope,
) -> Result<AdmittedDeadUpstreamAuditDispatch, String> {
    let scope = *scope_box.0;
    let tasks = ctx.tasks;
    let Some(existing_id) = scope.existing_audit_task_id.clone() else {
        return plan_fresh_dead_upstream_audit_dispatch(ctx, scope);
    };
    let existing_snap = tasks
        .get(&existing_id)
        .ok_or_else(|| format!("unknown audit task {existing_id}"))?;
    let cleanup_snap = find_cleanup_task_for_dead_audit(tasks, &existing_snap.task_id);
    let covered = mux::mux2_owned(
        scope.existing_covered_ids.is_empty(),
        scope.audited_task_ids.clone(),
        scope.existing_covered_ids,
    );
    let projection =
        project_dead_upstream_audit_entry(existing_snap, cleanup_snap, ctx.active_ids, &covered)?;
    Ok(AdmittedDeadUpstreamAuditDispatch::ReuseExisting(Box::new(
        ReusedDeadUpstreamAuditPlan {
            existing_task_id: existing_id,
            audited_task_ids: scope.audited_task_ids,
            dead_upstream_ids: scope.dead_upstream_ids,
            projection,
        },
    )))
}

fn plan_fresh_dead_upstream_audit_dispatch(
    ctx: &DeadUpstreamAuditDispatchContext<'_>,
    scope: ResolvedDeadUpstreamAuditScopeBody,
) -> Result<AdmittedDeadUpstreamAuditDispatch, String> {
    let tasks = ctx.tasks;
    let auditor_key = agent_key_for_project(&scope.project_id, ConsoleAgentRole::Auditor);
    let single_title = (scope.audited_task_ids.len() == 1).then(|| {
        let single = tasks
            .get(&scope.audited_task_ids[0])
            .map(|s| s.title.as_str())
            .unwrap_or(scope.audited_task_ids[0].as_str());
        format!("[深度审计 · 死上游] {single}")
    });
    let title = single_title.unwrap_or_else(|| {
        format!(
            "[深度审计 · 死上游] 审计与清理 {} 个阻塞节点",
            scope.audited_task_ids.len()
        )
    });
    let focus_block = scope
        .focus
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|f| format!("\n\n## 补充审计要求\n{f}"))
        .unwrap_or_default();
    let directive = ctx
        .audit_prompt_template
        .replace("{{auditor_key}}", &auditor_key)
        .replace("{{project_id}}", &scope.project_id)
        .replace(
            "{{downstream_count}}",
            &scope.audited_task_ids.len().to_string(),
        )
        .replace("{{downstream_lines}}", &scope.downstream_lines.join("\n"))
        .replace(
            "{{upstream_count}}",
            &scope.dead_upstream_ids.len().to_string(),
        )
        .replace("{{upstream_lines}}", &scope.upstream_lines.join("\n"))
        .replace("{{focus_block}}", &focus_block);

    Ok(AdmittedDeadUpstreamAuditDispatch::SpawnAudit(Box::new(
        SpawnDeadUpstreamAuditPlan {
            project_id: scope.project_id.clone(),
            auditor_key,
            title,
            directive,
            dispatch_purpose: DispatchPurpose {
                kind: DispatchPurposeKind::DeadUpstreamAudit,
                source_task_id: None,
                target_id: Some(scope.project_id),
                scope_ids: scope.audited_task_ids.clone(),
                memory_review_trigger: None,
                reconcile_scope: None,
            },
            audited_task_ids: scope.audited_task_ids,
            dead_upstream_ids: scope.dead_upstream_ids,
        },
    )))
}

pub const CHIP_CHAIN_S4_DEAD_UPSTREAM_AUDIT_DISPATCH: ChipChainSpec<2> = ChipChainSpec::new(
    "S4DeadUpstreamAuditDispatch",
    "dead_upstream_audit_dispatch_request",
    "admitted_dead_upstream_audit_dispatch",
    [
        ChipStepSpec::new("ResolveDeadUpstreamAuditScope", "dead_upstream_audit_dispatch_request", "resolved_dead_upstream_audit_scope", Effect::Pure),
        ChipStepSpec::new("PlanDeadUpstreamAuditDispatch", "resolved_dead_upstream_audit_scope", "admitted_dead_upstream_audit_dispatch", Effect::Pure),
    ],
);

/// Authoritative S4 compile-time-typed dead-upstream read-only audit dispatch chip.

pub fn s4_dead_upstream_audit_dispatch<'a>(
) -> impl CompositeChip<DeadUpstreamAuditDispatchContext<'a>, DeadUpstreamAuditDispatchRequest, AdmittedDeadUpstreamAuditDispatch> {
    Chain2::new(
        &CHIP_CHAIN_S4_DEAD_UPSTREAM_AUDIT_DISPATCH,
        resolve_dead_upstream_audit_scope,
        plan_dead_upstream_audit_dispatch,
    )
}
