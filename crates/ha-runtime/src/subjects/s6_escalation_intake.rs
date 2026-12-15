//! S6 Escalation & Intake runtime Subject (`S6_ESCALATION_INTAKE`, layer `L2Execution`).
//!
//! Pure triage and inbox-intake admission execute through `ha_operators::subjects::s6_escalation_intake`
//! (`S6_ESCALATION_TRIAGE`, `S6_INBOX_INTAKE`). Durable journal, turn-park, and inbox persistence remain
//! solely owned by `escalation/` and `inbox.rs`.

use crate::inbox::InboxEnqueueInput;
use crate::{KernelRuntime, ProjectedTask};
use ha_operators::subjects::s6_escalation_intake::{
    s6_escalation_triage, s6_inbox_intake, EscalationChainFacts, EscalationTriageRequest,
    ExistingInboxMatch, InboxIntakeRequest,
};
use ha_types::{
    AdmittedEscalationTriage, AdmittedInboxIntake, AgentInboxItem, ApprovalKind,
    BlockedCapability, KernelError, TaskSnapshot,
};
use pipeline_runtime::ontology::CompositeChip;
use std::sync::Arc;

/// Adjudicates one escalation triage request through `S6_ESCALATION_TRIAGE`.
///
/// Responsibility facts are read from persisted runtime state via `try_build_escalation_chain`
/// and validated inside the chip without synthesizing default approvals or options.
#[allow(clippy::too_many_arguments)]
pub fn admit_escalation_triage(
    rt: &KernelRuntime,
    snap: &TaskSnapshot,
    kind: ApprovalKind,
    reason: &str,
    options: &[String],
    requested_by: &str,
    multi_select: bool,
    capability: Option<BlockedCapability>,
    agent_only: bool,
) -> Result<AdmittedEscalationTriage, KernelError> {
    let resolved_chain = rt
        .try_build_escalation_chain(snap, requested_by, &kind)
        .map(|(chain, origin_initiator, raw_approver, _)| EscalationChainFacts {
            chain,
            origin_initiator,
            raw_approver,
        })
        .map_err(|e| e.to_string());

    let req = EscalationTriageRequest {
        task: snap.clone(),
        kind,
        reason: reason.to_string(),
        options: options.to_vec(),
        requested_by: requested_by.to_string(),
        multi_select,
        capability,
        agent_only,
        resolved_chain,
        approval_id: format!("apr-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
        created_at: chrono::Utc::now().to_rfc3339(),
    };

    s6_escalation_triage()
        .run(&(), req)
        .map_err(KernelError::Invalid)
}

/// Authoritative S6 runtime escalation triage entrypoint, delegating journal, turn park,
/// snapshot rebuild, and approver wakeups to `escalation/escalate_flow.rs`.
#[allow(clippy::too_many_arguments)]
pub fn escalate_task_via_chip(
    rt: &Arc<KernelRuntime>,
    task_id: &str,
    kind: ApprovalKind,
    reason: &str,
    options: &[String],
    requested_by: &str,
    multi_select: bool,
    capability: Option<BlockedCapability>,
    agent_only: bool,
) -> Result<ProjectedTask, KernelError> {
    if agent_only {
        rt.escalate_task_agent_ask(task_id, reason, options, requested_by)
    } else {
        rt.escalate_task_blocked_with_options_ex(
            task_id,
            kind,
            reason,
            options,
            requested_by,
            multi_select,
            capability,
        )
    }
}

/// Adjudicates one agent priority inbox intake request through `S6_INBOX_INTAKE`.
pub fn admit_inbox_intake(
    input: &InboxEnqueueInput,
    existing_active_match: Option<ExistingInboxMatch>,
) -> Result<AdmittedInboxIntake, KernelError> {
    let req = InboxIntakeRequest {
        target_agent_key: input.target_agent_key.clone(),
        project_id: input.project_id.clone(),
        category: input.category,
        priority: input.priority,
        title: input.title.clone(),
        summary: input.summary.clone(),
        source: input.source.clone(),
        dedupe_key: input.dedupe_key.clone(),
        ref_task_id: input.ref_task_id.clone(),
        ref_ticket_id: input.ref_ticket_id.clone(),
        existing_active_match,
    };

    s6_inbox_intake()
        .run(&(), req)
        .map_err(KernelError::Invalid)
}

/// Authoritative S6 runtime inbox intake entrypoint, delegating `agent-inbox.json`
/// persistence to `inbox.rs`.
pub fn enqueue_inbox_via_chip(
    rt: &KernelRuntime,
    input: InboxEnqueueInput,
) -> Result<(AgentInboxItem, bool), KernelError> {
    rt.enqueue_inbox_item(input)
}
