//! Dispatch handlers for unified dynamic plugin RSI tools (`plugin.*`).
//!
//! Strictly gated to `TechMaster`, `SubTechMaster`, and `CEO` roles. Agent calls to
//! `plugin.promote` ALWAYS pass `human_confirmed = false` so `High`/`Kernel` plugins can only
//! be approved through the authenticated `human_ui_only` HTTP governance route.

use super::{err_text, ok_payload, DispatchArgsExt, KernelToolCtx};
use crate::plugin_host::PromotePluginOutcome;
use crate::tech_master_evolution::is_tech_master_role;
use ha_operators::fsm::AgentErrorCode;
use ha_types::{ConsoleAgentRole, PluginManifest};
use serde_json::{json, Value};

fn require_plugin_rsi_caller(ctx: &KernelToolCtx<'_>) -> Result<(), String> {
    let role = ConsoleAgentRole::from_agent_key(ctx.holder);
    if !is_tech_master_role(role, ctx.snap.policy_subagent_role()) && role != ConsoleAgentRole::Ceo {
        return Err(err_text(
            AgentErrorCode::RoleToolNotAllowed,
            "plugin.* RSI tools are restricted to TechMaster, SubTechMaster, and CEO roles",
        ));
    }
    Ok(())
}

pub(crate) fn op_plugin_inspect(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    require_plugin_rsi_caller(ctx)?;
    let plugin_id = ctx.args.opt_trimmed("pluginId");
    let limit = ctx.args.opt_usize("limit").unwrap_or(20).clamp(1, 200);
    let mut status = ctx
        .rt
        .plugin_host
        .status_json()
        .map_err(|e| err_text(AgentErrorCode::OperationFailed, &e))?;
    let receipts = ctx
        .rt
        .plugin_host
        .list_rehearsal_receipts(plugin_id, limit)
        .map_err(|e| err_text(AgentErrorCode::OperationFailed, &e))?;
    if let Some(pid) = plugin_id {
        let entry = ctx
            .rt
            .plugin_host
            .registry
            .get_entry(pid)
            .map_err(|e| err_text(AgentErrorCode::OperationFailed, &e))?;
        return ok_payload(json!({
            "ok": true,
            "pluginId": pid,
            "entry": entry,
            "runningSidecars": status.get("runningSidecars").cloned().unwrap_or(json!([])),
            "rehearsalRoutes": status.get("rehearsalRoutes").cloned().unwrap_or(json!({})),
            "receipts": receipts,
        }));
    }
    if let Some(obj) = status.as_object_mut() {
        obj.insert("receipts".to_string(), json!(receipts));
    }
    ok_payload(status)
}

pub(crate) fn op_plugin_stage(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    require_plugin_rsi_caller(ctx)?;
    let manifest_val = ctx.args.0.get("manifest").ok_or_else(|| {
        err_text(AgentErrorCode::InvalidInput, "missing required `manifest` object")
    })?;
    let manifest: PluginManifest = serde_json::from_value(manifest_val.clone()).map_err(|e| {
        err_text(
            AgentErrorCode::InvalidInput,
            &format!("invalid `manifest` payload: {e}"),
        )
    })?;

    let mut owned_files: Vec<(String, Vec<u8>)> = Vec::new();
    if let Some(bundle_val) = ctx.args.0.get("bundleFiles") {
        if !bundle_val.is_null() {
            let Some(obj) = bundle_val.as_object() else {
                return Err(err_text(
                    AgentErrorCode::InvalidInput,
                    "parameter `bundleFiles` must be a string-to-string object",
                ));
            };
            for (rel_path, content_val) in obj {
                let Some(content) = content_val.as_str() else {
                    return Err(err_text(
                        AgentErrorCode::InvalidInput,
                        &format!("parameter `bundleFiles.{rel_path}` must be a string"),
                    ));
                };
                owned_files.push((rel_path.clone(), content.as_bytes().to_vec()));
            }
        }
    }
    let file_refs: Vec<(&str, &[u8])> = owned_files
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_slice()))
        .collect();
    let files_opt = (!file_refs.is_empty()).then_some(file_refs.as_slice());

    let entry = ctx
        .rt
        .plugin_host
        .registry
        .stage_plugin_bundle(&manifest, files_opt)
        .map_err(|e| err_text(AgentErrorCode::InvalidInput, &e))?;
    ok_payload(json!({
        "ok": true,
        "entry": entry,
    }))
}

pub(crate) async fn op_plugin_rehearse(ctx: KernelToolCtx<'_>) -> Result<String, String> {
    require_plugin_rsi_caller(&ctx)?;
    let action = ctx.args.req_str_with("action", "missing required `action`")?;
    let plugin_id = ctx
        .args
        .req_str_with("pluginId", "missing required `pluginId`")?;
    let version = ctx
        .args
        .req_str_with("version", "missing required `version`")?;

    match action {
        "begin" => {
            let smoke_directive = ctx.args.opt_trimmed("smokeDirective");
            let session = ctx
                .rt
                .plugin_host
                .begin_rehearsal(plugin_id, version, smoke_directive)
                .await
                .map_err(|e| err_text(AgentErrorCode::OperationFailed, &e))?;
            ok_payload(json!({
                "ok": true,
                "action": "begin",
                "session": session,
            }))
        }
        "complete" => {
            let e2e_task_id = ctx
                .args
                .req_str_with("e2eTaskId", "action='complete' requires `e2eTaskId`")?;
            let e2e_task_passed = ctx
                .args
                .0
                .get("e2eTaskPassed")
                .and_then(Value::as_bool)
                .ok_or_else(|| {
                    err_text(
                        AgentErrorCode::InvalidInput,
                        "action='complete' requires boolean `e2eTaskPassed`",
                    )
                })?;
            let error_count = ctx.args.opt_u64("errorCount").unwrap_or(0) as u32;
            let latency_p95_ms = ctx.args.opt_u64("latencyP95Ms").unwrap_or(0);
            let summary = ctx.args.opt_trimmed("summary").unwrap_or("");
            let outcome = ctx
                .rt
                .plugin_host
                .complete_rehearsal(
                    plugin_id,
                    version,
                    e2e_task_id,
                    e2e_task_passed,
                    error_count,
                    latency_p95_ms,
                    summary,
                )
                .await
                .map_err(|e| err_text(AgentErrorCode::OperationFailed, &e))?;
            ok_payload(json!({
                "ok": outcome.passed,
                "action": "complete",
                "outcome": outcome,
            }))
        }
        other => Err(err_text(
            AgentErrorCode::InvalidInput,
            &format!("unsupported plugin.rehearse action: '{other}'"),
        )),
    }
}

pub(crate) async fn op_plugin_promote(ctx: KernelToolCtx<'_>) -> Result<String, String> {
    require_plugin_rsi_caller(&ctx)?;
    let plugin_id = ctx
        .args
        .req_str_with("pluginId", "missing required `pluginId`")?;
    let version = ctx
        .args
        .req_str_with("version", "missing required `version`")?;
    // Kernel tool callers are agents and must NEVER self-grant human confirmation.
    match ctx
        .rt
        .plugin_host
        .promote_plugin(plugin_id, version, false)
        .await
        .map_err(|e| err_text(AgentErrorCode::OperationFailed, &e))?
    {
        PromotePluginOutcome::PromotedToDraining {
            entry,
            previous_active,
        } => ok_payload(json!({
            "ok": true,
            "decision": "promoted",
            "previousActive": previous_active,
            "entry": entry,
        })),
        PromotePluginOutcome::RequiresHumanApproval { entry, reason } => ok_payload(json!({
            "ok": false,
            "decision": "requires_human_approval",
            "reason": reason,
            "entry": entry,
        })),
        PromotePluginOutcome::RejectedMissingRehearsal { reason } => Err(err_text(
            AgentErrorCode::OperationFailed,
            &reason,
        )),
    }
}

pub(crate) async fn op_plugin_rollback(ctx: KernelToolCtx<'_>) -> Result<String, String> {
    require_plugin_rsi_caller(&ctx)?;
    let plugin_id = ctx
        .args
        .req_str_with("pluginId", "missing required `pluginId`")?;
    let reason = ctx
        .args
        .opt_trimmed("reason")
        .unwrap_or("manual plugin rollback");
    let entry = ctx
        .rt
        .plugin_host
        .rollback_plugin(plugin_id, reason)
        .await
        .map_err(|e| err_text(AgentErrorCode::OperationFailed, &e))?;
    ok_payload(json!({
        "ok": true,
        "reason": reason,
        "entry": entry,
    }))
}
