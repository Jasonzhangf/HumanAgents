use super::*;


// ---------------------------------------------------------------------------
// 6. S4_DEAD_UPSTREAM_CLEANUP_HANDOFF:
//    EvaluateDeadUpstreamCleanupGate -> BuildDeadUpstreamCleanupTask -> AdmittedDeadUpstreamCleanupHandoff
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvaluatedDeadUpstreamCleanupGate {
    pub audit_task_id: String,
    pub action: DeadUpstreamCleanupHandoffAction,
    pub project_id: String,
    pub scope_ids: Vec<String>,
}

fn evaluate_dead_upstream_cleanup_gate(
    ctx: &DeadUpstreamCleanupHandoffContext<'_>,
    req: DeadUpstreamCleanupHandoffRequest,
) -> Result<EvaluatedDeadUpstreamCleanupGate, String> {
    let tasks = ctx.tasks;
    let audit_snap = match tasks.get(&req.audit_task_id) {
        Some(s) => s,
        None => {
            return Ok(EvaluatedDeadUpstreamCleanupGate {
                audit_task_id: req.audit_task_id,
                action: DeadUpstreamCleanupHandoffAction::SkipNotEligible,
                project_id: String::new(),
                scope_ids: Vec::new(),
            });
        }
    };
    let audit_succeeded =
        crate::shared_chips::shared_task_lifecycle_flags(audit_snap.status).is_closed_success;
    let dead_purpose = audit_snap
        .dispatch_purpose
        .as_ref()
        .filter(|dp| dp.kind == DispatchPurposeKind::DeadUpstreamAudit);
    let pid = dead_purpose
        .and_then(|dp| dp.target_id.as_deref())
        .or(audit_snap.project_id.as_deref())
        .map(|p| canonical_project_id(p).to_string())
        .unwrap_or_default();
    let is_dead_upstream_audit_purpose = dead_purpose.is_some() && !pid.is_empty();
    let already_handed_off = find_cleanup_task_for_dead_audit(tasks, &audit_snap.task_id).is_some();
    let action = evaluate_dead_upstream_cleanup_handoff(DeadUpstreamCleanupHandoffFacts {
        audit_succeeded,
        is_dead_upstream_audit_purpose,
        already_handed_off,
        is_global_project: !pid.is_empty() && is_global_project(&pid),
    })?;
    Ok(EvaluatedDeadUpstreamCleanupGate {
        audit_task_id: audit_snap.task_id.clone(),
        action,
        project_id: pid,
        scope_ids: dead_purpose.map(|dp| dp.scope_ids.clone()).unwrap_or_default(),
    })
}

fn build_dead_upstream_cleanup_task(
    ctx: &DeadUpstreamCleanupHandoffContext<'_>,
    gate: EvaluatedDeadUpstreamCleanupGate,
) -> Result<AdmittedDeadUpstreamCleanupHandoff, String> {
    let tasks = ctx.tasks;
    let target_agent_key = match gate.action {
        DeadUpstreamCleanupHandoffAction::SkipNotEligible => {
            return Ok(AdmittedDeadUpstreamCleanupHandoff::Skip {
                reason: "not_eligible_dead_upstream_audit",
            });
        }
        DeadUpstreamCleanupHandoffAction::SkipAlreadyHandedOff => {
            return Ok(AdmittedDeadUpstreamCleanupHandoff::Skip {
                reason: "already_handed_off",
            });
        }
        DeadUpstreamCleanupHandoffAction::HandoffToGlobalCeo => DEFAULT_CEO_AGENT_KEY.to_string(),
        DeadUpstreamCleanupHandoffAction::HandoffToProjectExplicit => {
            default_explicit_agent_for_project(&gate.project_id)
        }
    };

    let audit_snap = tasks
        .get(&gate.audit_task_id)
        .ok_or_else(|| format!("audit task disappeared: {}", gate.audit_task_id))?;
    let report = {
        let text = summarize_dead_upstream_task_text(audit_snap, true, 4_000);
        if text.is_empty() {
            "（审计任务未生成正文报告，请查看审计任务详情后决定清理）".to_string()
        } else {
            text
        }
    };
    let delivery_event_id = format_dead_upstream_cleanup_event_id(&gate.audit_task_id);
    let targets = gate.scope_ids.join(", ");
    let directive = ctx
        .cleanup_prompt_template
        .replace("{{audit_task_id}}", &gate.audit_task_id)
        .replace("{{target_ids}}", &targets)
        .replace("{{project_id}}", &gate.project_id)
        .replace("{{audit_report}}", &report);
    let title = format!(
        "[死上游清理执行] 按审计 {} 关闭已确认过时节点",
        gate.audit_task_id
    );

    Ok(AdmittedDeadUpstreamCleanupHandoff::DispatchCleanup(
        Box::new(DeadUpstreamCleanupPlan {
            project_id: gate.project_id.clone(),
            target_agent_key,
            title,
            directive,
            delivery_event_id,
            dispatch_purpose: DispatchPurpose {
                kind: DispatchPurposeKind::DeadUpstreamCleanup,
                source_task_id: Some(gate.audit_task_id.clone()),
                target_id: Some(gate.project_id),
                scope_ids: gate.scope_ids,
            },
            audit_task_id: gate.audit_task_id,
        }),
    ))
}

/// Authoritative S4 compile-time-typed Stage-2 dead-upstream cleanup handoff chip.
#[compile_chips(typed)]
pub fn s4_dead_upstream_cleanup_handoff<'a>(
) -> impl CompositeChip<DeadUpstreamCleanupHandoffContext<'a>, DeadUpstreamCleanupHandoffRequest, AdmittedDeadUpstreamCleanupHandoff, > {
    StaticChain::bind_chips(
        "S4DeadUpstreamCleanupHandoff",
        "dead_upstream_cleanup_handoff_request",
        "admitted_dead_upstream_cleanup_handoff",
        [
            Chip::new(
                "EvaluateDeadUpstreamCleanupGate",
                "dead_upstream_cleanup_handoff_request",
                "evaluated_dead_upstream_cleanup_gate",
                Effect::Pure,
                evaluate_dead_upstream_cleanup_gate,
            ),
            Chip::new(
                "BuildDeadUpstreamCleanupTask",
                "evaluated_dead_upstream_cleanup_gate",
                "admitted_dead_upstream_cleanup_handoff",
                Effect::Pure,
                build_dead_upstream_cleanup_task,
            ),
        ],
    )
}
