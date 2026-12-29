//! Dispatch handlers for TechMaster-exclusive self-evolution tools.

use super::{err_text, ok_payload, DispatchArgsExt, KernelToolCtx};
use crate::tech_master_evolution::TechMasterStageInput;
use chrono::Utc;
use ha_operators::fsm::AgentErrorCode;
use ha_operators::tool_action_tables::{
    resolve_tech_master_evolution_inspect_action,
    resolve_tech_master_evolution_transition_action, TechMasterEvolutionInspectAction,
    TechMasterEvolutionTransitionAction,
};
use serde_json::Value;
use std::collections::BTreeMap;

fn require_tech_master_caller(ctx: &KernelToolCtx<'_>) -> Result<(), String> {
    let cap = ha_operators::fsm::lookup_tool_capability_for_key(
        ctx.holder,
        ctx.snap.policy_subagent_role(),
        ctx.snap.is_design_member(),
        !ctx.snap.write_scope.is_empty(),
    );
    if !cap.tech_master_evolution {
        return Err(err_text(
            AgentErrorCode::RoleToolNotAllowed,
            "tech_master.evolution_* tools are strictly isolated to TechMaster roles",
        ));
    }
    Ok(())
}

fn opt_str_map(ctx: &KernelToolCtx<'_>, key: &str) -> Result<Option<BTreeMap<String, String>>, String> {
    let Some(val) = ctx.args.0.get(key) else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let Some(obj) = val.as_object() else {
        return Err(err_text(
            AgentErrorCode::InvalidInput,
            &format!("parameter `{key}` must be a string-to-string object"),
        ));
    };
    let mut map = BTreeMap::new();
    for (k, v) in obj {
        let Some(s) = v.as_str() else {
            return Err(err_text(
                AgentErrorCode::InvalidInput,
                &format!("parameter `{key}.{k}` must be a string"),
            ));
        };
        map.insert(k.clone(), s.to_string());
    }
    Ok(Some(map))
}

pub(crate) fn op_tech_master_evolution_inspect(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    require_tech_master_caller(ctx)?;
    let action = ctx.args.req_str_with("action", "missing required `action`")?;
    let route = resolve_tech_master_evolution_inspect_action(action)
        .map_err(|e| err_text(AgentErrorCode::InvalidInput, &e))?;
    let limit = ctx.args.opt_usize("limit").unwrap_or(50);
    match route {
        TechMasterEvolutionInspectAction::Status => {
            let out = ctx
                .rt
                .tech_master_evolution_status_json(Utc::now())
                .map_err(|e| err_text(AgentErrorCode::OperationFailed, &e))?;
            ok_payload(out)
        }
        TechMasterEvolutionInspectAction::History => {
            let out = ctx
                .rt
                .tech_master_evolution_history_json(limit)
                .map_err(|e| err_text(AgentErrorCode::OperationFailed, &e))?;
            ok_payload(out)
        }
        TechMasterEvolutionInspectAction::Diff => {
            let from_ver = ctx.args.opt_trimmed("fromVersion").unwrap_or("base");
            let to_ver = ctx
                .args
                .opt_trimmed("toVersion")
                .or_else(|| ctx.args.opt_trimmed("version"))
                .ok_or_else(|| {
                    err_text(
                        AgentErrorCode::InvalidInput,
                        "action='diff' requires `toVersion` (or `version`)",
                    )
                })?;
            let out = ctx
                .rt
                .diff_tech_master_versions(from_ver, to_ver)
                .map_err(|e| err_text(AgentErrorCode::OperationFailed, &e))?;
            ok_payload(out)
        }
        TechMasterEvolutionInspectAction::Traces => {
            let version = ctx.args.opt_trimmed("version");
            let only_failures = ctx
                .args
                .0
                .get("onlyFailures")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let since_hours = ctx.args.opt_u64("sinceHours");
            let out = ctx
                .rt
                .inspect_tech_master_evolution_traces(version, only_failures, since_hours, limit);
            ok_payload(out)
        }
        TechMasterEvolutionInspectAction::Retrospectives => {
            let out = ctx
                .rt
                .list_tech_master_retrospectives(limit)
                .map_err(|e| err_text(AgentErrorCode::OperationFailed, &e))?;
            ok_payload(out)
        }
    }
}

pub(crate) fn op_tech_master_evolution_stage(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    require_tech_master_caller(ctx)?;
    let reason = ctx
        .args
        .req_str_with("reason", "missing required `reason`")?
        .to_string();
    let system_prompt_overlay = ctx.args.0.get("systemPromptOverlay").and_then(Value::as_str).map(str::to_string);
    let role_prompt_overlay = ctx.args.0.get("rolePromptOverlay").and_then(Value::as_str).map(str::to_string);
    let skills = opt_str_map(ctx, "skills")?;
    let tests = opt_str_map(ctx, "tests")?;
    let allow_test_removal_reason = ctx
        .args
        .opt_trimmed("allowTestRemovalReason")
        .map(str::to_string);

    let out = ctx
        .rt
        .stage_tech_master_evolution(TechMasterStageInput {
            reason,
            system_prompt_overlay,
            role_prompt_overlay,
            skills,
            tests,
            allow_test_removal_reason,
        })
        .map_err(|e| err_text(AgentErrorCode::InvalidInput, &e))?;
    ok_payload(out)
}

pub(crate) fn op_tech_master_evolution_transition(
    ctx: &KernelToolCtx<'_>,
) -> Result<String, String> {
    require_tech_master_caller(ctx)?;
    let action = ctx.args.req_str_with("action", "missing required `action`")?;
    let route = resolve_tech_master_evolution_transition_action(action)
        .map_err(|e| err_text(AgentErrorCode::InvalidInput, &e))?;
    match route {
        TechMasterEvolutionTransitionAction::Promote => {
            let version = ctx
                .args
                .req_str_with("version", "action='promote' requires `version`")?;
            let out = ctx
                .rt
                .promote_tech_master_evolution(version, Utc::now())
                .map_err(|e| err_text(AgentErrorCode::OperationFailed, &e))?;
            ok_payload(out)
        }
        TechMasterEvolutionTransitionAction::Confirm => {
            let version = ctx.args.opt_trimmed("version");
            let summary = ctx.args.opt_trimmed("summary");
            let evidence = ctx
                .args
                .req_str_with("evidence", "action='confirm' requires `evidence`")?;
            let out = ctx
                .rt
                .confirm_tech_master_evolution(version, summary, evidence, Utc::now())
                .map_err(|e| err_text(AgentErrorCode::OperationFailed, &e))?;
            ok_payload(out)
        }
        TechMasterEvolutionTransitionAction::Rollback => {
            let target_version = ctx.args.opt_trimmed("targetVersion");
            let reason = ctx
                .args
                .opt_trimmed("reason")
                .or_else(|| ctx.args.opt_trimmed("summary"))
                .ok_or_else(|| {
                    err_text(
                        AgentErrorCode::InvalidInput,
                        "action='rollback' requires `reason`",
                    )
                })?;
            let out = ctx
                .rt
                .rollback_tech_master_evolution(target_version, reason, Utc::now())
                .map_err(|e| err_text(AgentErrorCode::OperationFailed, &e))?;
            ok_payload(out)
        }
    }
}

pub(crate) fn op_tech_master_evolution_retrospective(
    ctx: &KernelToolCtx<'_>,
) -> Result<String, String> {
    require_tech_master_caller(ctx)?;
    let summary = ctx.args.req_str_with("summary", "missing required `summary`")?;
    let findings = ctx.args.opt_trimmed("findings");
    let actions_taken = ctx.args.opt_trimmed("actionsTaken");
    let date = ctx.args.opt_trimmed("date");
    let out = ctx
        .rt
        .record_tech_master_retrospective(date, summary, findings, actions_taken, Utc::now())
        .map_err(|e| err_text(AgentErrorCode::OperationFailed, &e))?;
    ok_payload(out)
}

pub(crate) fn op_tech_master_override_manage(
    ctx: &KernelToolCtx<'_>,
) -> Result<String, String> {
    require_tech_master_caller(ctx)?;
    let id = ctx.args.opt_trimmed("id").unwrap_or("global");
    if let Some(kind) = ctx
        .args
        .opt_trimmed("kind")
        .and_then(ha_operators::fsm::HotOverrideKind::parse)
    {
        ha_operators::fsm::evaluate_tech_master_override_target_scope(kind, id)
            .map_err(|e| err_text(AgentErrorCode::InvalidInput, &e))?;
    }
    let body = serde_json::to_value(&ctx.args.0).unwrap_or(Value::Null);
    let out = ctx
        .rt
        .manage_hot_override_json_with_caller(id, &body, Some(ctx.task_id))
        .map_err(|e| err_text(AgentErrorCode::InvalidInput, &e))?;
    ok_payload(out)
}

pub(crate) fn op_tech_master_override_telemetry(
    ctx: &KernelToolCtx<'_>,
) -> Result<String, String> {
    require_tech_master_caller(ctx)?;
    let action = ctx.args.req_str_with("action", "missing required `action`")?;
    let kind = ctx
        .args
        .opt_trimmed("kind")
        .and_then(ha_operators::fsm::HotOverrideKind::parse);
    let id = ctx.args.opt_trimmed("id");
    let task_id = ctx.args.opt_trimmed("taskId");
    let since_hours = ctx.args.opt_u64("sinceHours").unwrap_or(24);
    let only_failures = ctx
        .args
        .0
        .get("onlyFailures")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let limit = ctx.args.opt_usize("limit").unwrap_or(50);
    let out = if action == "dry_run_report" {
        let tid = task_id.ok_or_else(|| {
            err_text(
                AgentErrorCode::InvalidInput,
                "action='dry_run_report' requires `taskId`",
            )
        })?;
        ctx.rt
            .dry_run_report_json(tid)
            .map_err(|e| err_text(AgentErrorCode::OperationFailed, &e))?
    } else {
        ctx.rt
            .query_override_telemetry_json(action, kind, id, since_hours, only_failures, limit)
            .map_err(|e| err_text(AgentErrorCode::OperationFailed, &e))?
    };
    ok_payload(out)
}
