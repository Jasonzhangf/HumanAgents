//! Dead-upstream audit dispatch (read-only Auditor task reuse/spawn).
use std::sync::Arc;
use super::*;

fn dead_upstream_dispatch_response(
    reused: bool,
    project_id: &str,
    audited_task_ids: &[String],
    dead_upstream_ids: &[String],
    projection: ha_types::DeadUpstreamAuditProjection,
    task: ProjectedTask,
) -> Value {
    json!({
        "ok": true,
        "reused": reused,
        "projectId": project_id,
        "auditedCount": audited_task_ids.len(),
        "auditedTaskIds": audited_task_ids,
        "deadUpstreamIds": dead_upstream_ids,
        "auditTaskId": projection.audit_task_id,
        "auditAgentKey": projection.audit_agent_key,
        "auditOwnerLabel": projection.audit_owner_label,
        "phase": projection.phase,
        "phaseLabel": projection.phase_label,
        "badgeCls": projection.badge_cls,
        "ctaLabel": projection.cta_label,
        "step1Cls": projection.step1_cls,
        "step2Cls": projection.step2_cls,
        "isLive": projection.is_live,
        "deadUpstreamAudit": &projection,
        "task": task,
    })
}

impl KernelRuntime {
    /// Dispatches or reuses a dedicated read-only Auditor task (`S4_DEAD_UPSTREAM_AUDIT_DISPATCH`)
    /// inspecting dead-upstream blocked nodes in `project_id`.
    pub fn dispatch_dead_upstream_audit(
        self: &Arc<Self>,
        project_id: &str,
        task_ids: &[String],
        focus: Option<&str>,
    ) -> Result<Value, ha_types::KernelError> {
        let pid = ha_types::canonical_project_id(project_id).trim().to_string();
        let plan = crate::task_lifecycle::admit_dead_upstream_audit_dispatch(
            self,
            &pid,
            task_ids,
            focus,
        )?;
        match plan {
            ha_types::AdmittedDeadUpstreamAuditDispatch::ReuseExisting(plan) => {
                let existing_proj = self
                    .get_task(&plan.existing_task_id)
                    .ok_or_else(|| {
                        ha_types::KernelError::UnknownTask(plan.existing_task_id.clone())
                    })?;
                Ok(dead_upstream_dispatch_response(
                    true,
                    &pid,
                    &plan.audited_task_ids,
                    &plan.dead_upstream_ids,
                    plan.projection,
                    existing_proj,
                ))
            }
            ha_types::AdmittedDeadUpstreamAuditDispatch::SpawnAudit(plan) => {
                let cwd = self.find_project_cwd(&plan.project_id);
                let created = self.spawn_deep_audit_task(crate::bugs::DeepAuditTaskSpec {
                    task_id: Some(Self::new_audit_task_id()),
                    title: plan.title,
                    directive: plan.directive,
                    project_id: Some(plan.project_id.clone()),
                    ticket_id: None,
                    workspace_cwd: cwd,
                    agent_key: plan.auditor_key,
                    dispatch_purpose: Some(plan.dispatch_purpose),
                })?;
                self.broadcast_update(
                    "task.updated",
                    json!({
                        "projectId": plan.project_id,
                        "deadUpstreamAuditTaskId": created.snapshot.task_id,
                    }),
                );
                let projection = self.project_single_dead_upstream_audit(
                    &created.snapshot,
                    &plan.audited_task_ids,
                )?;
                Ok(dead_upstream_dispatch_response(
                    false,
                    &plan.project_id,
                    &plan.audited_task_ids,
                    &plan.dead_upstream_ids,
                    projection,
                    created,
                ))
            }
        }
    }
}


impl KernelRuntime {
    fn project_single_dead_upstream_audit(
        &self,
        audit_snap: &ha_types::TaskSnapshot,
        covered_task_ids: &[String],
    ) -> Result<ha_types::DeadUpstreamAuditProjection, ha_types::KernelError> {
        let st = self.read_scheduler();
        let cleanup_snap = ha_operators::project_center_op::find_cleanup_task_for_dead_audit(
            &st.tasks,
            &audit_snap.task_id,
        );
        ha_operators::project_center_op::project_dead_upstream_audit_entry(
            audit_snap,
            cleanup_snap,
            &st.active,
            covered_task_ids,
        )
        .map_err(ha_types::KernelError::Invalid)
    }
}
