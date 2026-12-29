//! Dispatch handlers for unified dynamic plugin RSI tools (`plugin.*`).
//!
//! Strictly gated to `TechMaster`, `SubTechMaster`, and `CEO` roles. Agent calls to
//! `plugin.promote` ALWAYS pass `human_confirmed = false` so `High`/`Kernel` plugins can only
//! be approved through the authenticated `human_ui_only` HTTP governance route.

use super::{err_text, ok_payload, DispatchArgsExt, KernelToolCtx};
use crate::plugin_host::{
    rehearsal::{compute_p95_ms, RehearsalOutcome, RehearsalSession},
    rehearsal_project_id, PromotePluginOutcome,
};
use ha_operators::fsm::lookup_tool_capability_for_key;
use crate::{CreateTrustLevel, KernelRuntime};
use ha_operators::fsm::AgentErrorCode;
use ha_operators::task_ops::TaskCreateInput;
use ha_types::{PluginManifest, TaskStatus};
use serde_json::{json, Value};

use std::sync::Arc;

impl KernelRuntime {
    /// Begins an isolated plugin rehearsal session and optionally spawns a kernel-tracked
    /// sub-agent task bound to `rehearsal:<pluginId>:<version>`.
    pub async fn begin_plugin_rehearsal_with_task(
        self: &Arc<Self>,
        plugin_id: &str,
        version: &str,
        smoke_directive: Option<&str>,
        spawn_subagent: bool,
    ) -> Result<RehearsalSession, String> {
        let mut session = self
            .plugin_host
            .begin_rehearsal(plugin_id, version, smoke_directive)
            .await?;
        if spawn_subagent {
            let directive = session.smoke_directive.clone().unwrap_or_else(|| {
                format!(
                    "Run an isolated rehearsal smoke verification for plugin `{plugin_id}` version `{version}` in project `{}` and yield via turn.end.",
                    session.rehearsal_project_id
                )
            });
            let owner_key = format!("{}:explicit", session.rehearsal_project_id);
            let created = self
                .create_task(
                    TaskCreateInput {
                        title: format!("Plugin Rehearsal {plugin_id}@{version}"),
                        directive,
                        project_id: Some(session.rehearsal_project_id.clone()),
                        workspace_cwd: Some(session.workspace_dir.clone()),
                        initial_owner: Some(owner_key.clone()),
                        agent_key: Some(owner_key),
                        ..Default::default()
                    },
                    true,
                    CreateTrustLevel::Internal,
                )
                .map_err(|e| format!("failed to spawn isolated rehearsal task: {e}"))?;
            let tid = created.snapshot.task_id;
            self.plugin_host
                .attach_rehearsal_task_id(plugin_id, version, &tid);
            session.rehearsal_task_id = Some(tid);
        }
        Ok(session)
    }

    /// Completes a plugin rehearsal session strictly from kernel-authoritative WAL task state
    /// and `PluginHost` runtime call/crash/latency metrics — never trusting caller self-grading.
    pub async fn complete_plugin_rehearsal_verified(
        &self,
        plugin_id: &str,
        version: &str,
        requested_task_id: Option<&str>,
        summary: &str,
    ) -> Result<RehearsalOutcome, String> {
        let expected_project = rehearsal_project_id(plugin_id, version);
        let metrics = self
            .plugin_host
            .rehearsal_metrics_snapshot(plugin_id, version);
        let bound_task_id = metrics
            .as_ref()
            .and_then(|m| m.rehearsal_task_id.as_deref())
            .map(str::to_string);
        let requested_clean = requested_task_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        if let (Some(bound), Some(req)) = (bound_task_id.as_deref(), requested_clean.as_deref()) {
            if bound != req {
                return Err(format!(
                    "e2eTaskId mismatch: caller supplied '{req}' but kernel bound rehearsal task '{bound}'"
                ));
            }
        }

        let effective_task_id = bound_task_id
            .or(requested_clean)
            .ok_or_else(|| "no rehearsal task bound; supply `e2eTaskId` or begin with `spawnSubagent=true`".to_string())?;

        let snap_opt = self
            .get_task(&effective_task_id)
            .map(|p| p.snapshot)
            .or_else(|| self.store.rebuild_task_snapshot(&effective_task_id));
        let e2e_task_passed = snap_opt.as_ref().is_some_and(|s| {
            s.project_id.as_deref() == Some(expected_project.as_str())
                && s.status == TaskStatus::Succeeded
        });

        let recorded_errors = metrics.as_ref().map_or(0, |m| m.error_count);
        let latency_p95_ms = metrics.as_ref().map_or(0, |m| {
            compute_p95_ms(&m.latency_samples_ms, m.health_latency_ms)
        });
        let authoritative_errors = recorded_errors.saturating_add(u32::from(!e2e_task_passed));
        let effective_summary = if !summary.trim().is_empty() {
            summary.to_string()
        } else {
            match snap_opt.as_ref() {
                None => format!("rehearsal task '{effective_task_id}' not found in WAL"),
                Some(s) if s.project_id.as_deref() != Some(expected_project.as_str()) => format!(
                    "rehearsal task '{effective_task_id}' belongs to wrong project {:?}",
                    s.project_id
                ),
                Some(s) => format!(
                    "kernel-verified rehearsal task '{effective_task_id}' status={:?}",
                    s.status
                ),
            }
        };

        self.plugin_host
            .complete_rehearsal(crate::plugin_host::CompleteRehearsalInput {
                plugin_id,
                version,
                e2e_task_id: &effective_task_id,
                e2e_task_passed,
                error_count: authoritative_errors,
                latency_p95_ms,
                summary: &effective_summary,
            })
            .await
    }
}

fn require_plugin_rsi_caller(ctx: &KernelToolCtx<'_>) -> Result<(), String> {
    let cap = lookup_tool_capability_for_key(
        ctx.holder,
        ctx.snap.policy_subagent_role(),
        ctx.snap.is_design_member(),
        !ctx.snap.write_scope.is_empty(),
    );
    if !cap.plugin_rsi_read {
        return Err(err_text(
            AgentErrorCode::RoleToolNotAllowed,
            "plugin.* RSI tools are restricted to TechMaster, SubTechMaster, and CEO roles",
        ));
    }
    Ok(())
}

/// Fail-Closed write gate: mutating `plugin.*` calls and `upgrade.triage` / `upgrade.inbox_list`
/// are restricted strictly to `<self_source_project>:tech_master` or `<self_source_project>:explicit`
/// running in `InteractiveMode::TechMaster` via `UPGRADE_AUTHORITY_DECISION_TABLE`.
fn is_self_source_tech_master_ctx(ctx: &KernelToolCtx<'_>) -> bool {
    if ctx.snap.subagent_role.is_some() {
        return false;
    }
    let Some(expected) = ctx.rt.self_source_tech_master_agent_key() else {
        return false;
    };
    let caller = ctx.holder.trim();
    if caller == expected {
        return true;
    }
    expected
        .strip_suffix(":tech_master")
        .is_some_and(|pid| caller == format!("{pid}:explicit") && ctx.snap.is_tech_master_mode())
}

fn ensure_self_source_tech_master_ctx(ctx: &KernelToolCtx<'_>) -> Result<(), String> {
    let is_self_source_tm = is_self_source_tech_master_ctx(ctx);
    let verdict = ha_operators::fsm::evaluate_upgrade_authority(is_self_source_tm, false);
    if !verdict.plugin_write {
        if ctx.snap.subagent_role.is_some() {
            return Err(err_text(
                AgentErrorCode::RoleToolNotAllowed,
                &format!(
                    "UPGRADE_AUTHORITY_DENIED: subagent role {:?} cannot exercise self-source TechMaster upgrade authority",
                    ctx.snap.subagent_role
                ),
            ));
        }
        let expected = ctx.rt.self_source_tech_master_agent_key();
        return Err(err_text(
            AgentErrorCode::RoleToolNotAllowed,
            &format!(
                "UPGRADE_AUTHORITY_DENIED: caller '{}' is not the exclusive self-source TechMaster ({expected:?})",
                ctx.holder
            ),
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
    ensure_self_source_tech_master_ctx(ctx)?;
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
    ensure_self_source_tech_master_ctx(&ctx)?;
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
            let spawn_subagent = ctx
                .args
                .0
                .get("spawnSubagent")
                .and_then(Value::as_bool)
                .unwrap_or_else(|| smoke_directive.is_some());
            let session = ctx
                .rt
                .begin_plugin_rehearsal_with_task(
                    plugin_id,
                    version,
                    smoke_directive,
                    spawn_subagent,
                )
                .await
                .map_err(|e| err_text(AgentErrorCode::OperationFailed, &e))?;
            ok_payload(json!({
                "ok": true,
                "action": "begin",
                "session": session,
            }))
        }
        "complete" => {
            let e2e_task_id = ctx.args.opt_trimmed("e2eTaskId");
            let summary = ctx.args.opt_trimmed("summary").unwrap_or("");
            let outcome = ctx
                .rt
                .complete_plugin_rehearsal_verified(plugin_id, version, e2e_task_id, summary)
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

fn resolve_gate1_auto_promote_opt_in(
    rt: &crate::KernelRuntime,
    request_id: Option<&str>,
    plugin_id: &str,
) -> Result<bool, String> {
    let Some(rid) = request_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(false);
    };
    let rec = rt
        .upgrade_inbox
        .get_request(rid)
        .map_err(|e| err_text(AgentErrorCode::OperationFailed, &e))?
        .ok_or_else(|| {
            err_text(
                AgentErrorCode::InvalidInput,
                &format!("UPGRADE_REQUEST_NOT_FOUND: requestId='{rid}' not found"),
            )
        })?;
    if !rec.target_plugin.trim().eq_ignore_ascii_case(plugin_id.trim()) {
        return Err(err_text(
            AgentErrorCode::RoleToolNotAllowed,
            &format!(
                "UPGRADE_TARGET_MISMATCH: requestId='{rid}' is scoped to targetPlugin='{}', cannot authorize pluginId='{plugin_id}'",
                rec.target_plugin
            ),
        ));
    }
    let active_approved = matches!(
        rec.status,
        ha_types::UpgradeInboxStatus::Approved
            | ha_types::UpgradeInboxStatus::InProgress
            | ha_types::UpgradeInboxStatus::RehearsalPassed
    );
    Ok(active_approved
        && rec.auto_promote_low_risk
        && rec.category.trim() == "low_risk_plugin")
}

pub(crate) async fn op_plugin_promote(ctx: KernelToolCtx<'_>) -> Result<String, String> {
    ensure_self_source_tech_master_ctx(&ctx)?;
    let plugin_id = ctx
        .args
        .req_str_with("pluginId", "missing required `pluginId`")?;
    let version = ctx
        .args
        .req_str_with("version", "missing required `version`")?;
    let request_id = ctx.args.opt_str("requestId").filter(|s| !s.trim().is_empty());
    let gate1_auto_promote_opted_in =
        resolve_gate1_auto_promote_opt_in(ctx.rt, request_id, plugin_id)?;
    // Kernel tool callers are agents and must NEVER self-grant human confirmation.
    // `gate1_auto_promote_opted_in` is read solely from the human-approved inbox record,
    // matched strictly to `plugin_id` and `category == "low_risk_plugin"`, and only
    // authorizes `Low` risk plugins after verified rehearsal.
    match ctx
        .rt
        .plugin_host
        .promote_plugin_with_gate1(plugin_id, version, false, gate1_auto_promote_opted_in)
        .await
        .map_err(|e| err_text(AgentErrorCode::OperationFailed, &e))?
    {
        PromotePluginOutcome::PromotedToDraining {
            entry,
            previous_active,
        } => {
            let mut completed_request_error: Option<String> = None;
            if let Some(rid) = request_id {
                if let Err(err) = ctx.rt.upgrade_inbox.mark_completed(rid) {
                    eprintln!(
                        "[plugin.promote] failed to mark upgrade request '{rid}' completed for plugin '{plugin_id}': {err}"
                    );
                    completed_request_error = Some(err);
                }
            }
            let mut payload = json!({
                "ok": true,
                "decision": "promoted",
                "previousActive": previous_active,
                "entry": entry,
            });
            if let (Some(err), Some(obj)) = (completed_request_error, payload.as_object_mut()) {
                obj.insert("completedRequestError".to_string(), json!(err));
            }
            ok_payload(payload)
        }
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
    ensure_self_source_tech_master_ctx(&ctx)?;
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

pub(crate) fn op_upgrade_request(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let target_plugin = ctx
        .args
        .req_str_with("targetPlugin", "missing required `targetPlugin`")?;
    let summary = ctx
        .args
        .req_str_with("summary", "missing required `summary`")?;
    let desired_capability = ctx
        .args
        .req_str_with("desiredCapability", "missing required `desiredCapability`")?;
    let evidence_refs = ctx.args.opt_str_vec("evidenceRefs");
    let category = ctx.args.opt_trimmed("category");

    let category_overrides = ctx
        .rt
        .bedrock_tunables()
        .plugin_host
        .upgrade_target_category_overrides;
    let (record, created) = ctx
        .rt
        .upgrade_inbox
        .submit_request_with_overrides(crate::upgrade_inbox::SubmitUpgradeRequest {
            reporter: ctx.holder,
            target_plugin,
            summary,
            desired_capability,
            evidence_refs: &evidence_refs,
            category_hint: category,
            category_overrides: &category_overrides,
        })
        .map_err(|e| err_text(AgentErrorCode::InvalidInput, &e))?;
    ok_payload(json!({
        "ok": true,
        "created": created,
        "request": record,
    }))
}

pub(crate) fn op_upgrade_inbox_list(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    ensure_self_source_tech_master_ctx(ctx)?;
    let status_filter = match ctx.args.opt_trimmed("status") {
        Some(raw) => Some(ha_types::UpgradeInboxStatus::parse_wire(raw).ok_or_else(|| {
            err_text(
                AgentErrorCode::InvalidInput,
                &format!("invalid `status` filter: '{raw}'"),
            )
        })?),
        None => None,
    };
    let limit = ctx.args.opt_usize("limit").unwrap_or(50).clamp(1, 500);
    let requests = ctx
        .rt
        .upgrade_inbox
        .list_requests(status_filter, limit)
        .map_err(|e| err_text(AgentErrorCode::OperationFailed, &e))?;
    ok_payload(json!({
        "ok": true,
        "requests": requests,
    }))
}

pub(crate) fn op_upgrade_triage(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    if ctx.snap.subagent_role.is_some() {
        return Err(err_text(
            AgentErrorCode::RoleToolNotAllowed,
            &format!(
                "UPGRADE_AUTHORITY_DENIED: subagent role {:?} cannot call upgrade.triage",
                ctx.snap.subagent_role
            ),
        ));
    }
    let expected = ctx.rt.self_source_tech_master_agent_key();
    let is_self_source_tm = is_self_source_tech_master_ctx(ctx);
    let verdict = ha_operators::fsm::evaluate_upgrade_authority(is_self_source_tm, false);
    if !verdict.upgrade_triage {
        return Err(err_text(
            AgentErrorCode::RoleToolNotAllowed,
            &format!(
                "UPGRADE_AUTHORITY_DENIED: upgrade.triage is restricted exclusively to self-source TechMaster ({expected:?}); caller='{}'",
                ctx.holder
            ),
        ));
    }
    let request_id = ctx
        .args
        .req_str_with("requestId", "missing required `requestId`")?;
    let triage_summary = ctx
        .args
        .req_str_with("triageSummary", "missing required `triageSummary`")?;
    let category = ctx.args.opt_trimmed("category");
    let record = ctx
        .rt
        .upgrade_inbox
        .attach_triage(request_id, triage_summary, category)
        .map_err(|e| err_text(AgentErrorCode::InvalidInput, &e))?;
    ok_payload(json!({
        "ok": true,
        "readOnly": true,
        "request": record,
    }))
}
