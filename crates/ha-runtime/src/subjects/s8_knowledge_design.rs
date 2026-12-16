//! S8 Knowledge & Design runtime Subject (`S8_KNOWLEDGE_DESIGN`, layer `L3Peripheral`).
//!
//! Pure memory approval settlement and collaborative design admission execute through
//! `ha_operators::subjects::s8_knowledge_design` (`S8_MEMORY_SETTLEMENT`, `S8_DESIGN_ADMISSION`).
//! Durable `pending.jsonl` / `MEMORY.md` / `SKILL.md` and `designs/` persistence remain solely
//! owned by `memory/` and `design.rs`.

use crate::KernelRuntime;
use ha_operators::fsm::DesignOp;
use ha_operators::subjects::s8_knowledge_design::{
    s8_design_admission, s8_memory_settlement, DesignAdmissionRequest, MemorySettlementRequest,
    DEFAULT_S8_DESIGN_ADMISSION_POLICY_TABLE, DEFAULT_S8_MEMORY_SETTLEMENT_POLICY_TABLE,
};
use ha_types::{
    AdmittedDesignTransition, AdmittedMemorySettlement, DesignSession, KernelError, MemoryEntry,
};
use pipeline_runtime::ontology::CompositeChip;

/// Adjudicates one memory approval/rejection settlement through `S8_MEMORY_SETTLEMENT`.
pub fn admit_memory_settlement(
    memory_id: &str,
    approved: bool,
    is_human_actor: bool,
    entry: Option<MemoryEntry>,
) -> Result<AdmittedMemorySettlement, KernelError> {
    let req = MemorySettlementRequest {
        memory_id: memory_id.to_string(),
        approved,
        is_human_actor,
        entry,
    };
    s8_memory_settlement()
        .run(&DEFAULT_S8_MEMORY_SETTLEMENT_POLICY_TABLE, req)
        .map_err(KernelError::Invalid)
}

/// Authoritative S8 runtime memory approval settlement entrypoint, delegating `pending.jsonl`,
/// `erp-improvements.md`, `SKILL.md`, and `MEMORY.md` persistence to `memory/approval.rs`.
pub fn settle_memory_via_chip(
    rt: &KernelRuntime,
    memory_id: &str,
    approved: bool,
    is_human_actor: bool,
) -> Result<AdmittedMemorySettlement, KernelError> {
    let clean_id = memory_id.trim();
    let entry = rt
        .list_active_memories(None)
        .into_iter()
        .find(|m| m.id == clean_id);
    let admitted = admit_memory_settlement(memory_id, approved, is_human_actor, entry)?;
    if !rt.persist_admitted_memory_settlement(&admitted) {
        return Err(KernelError::Invalid(format!(
            "failed to persist memory settlement for `{}`",
            admitted.memory
        )));
    }
    Ok(admitted)
}

/// Adjudicates one collaborative design session transition through `S8_DESIGN_ADMISSION`.
pub fn admit_design_transition(
    session: &DesignSession,
    op: DesignOp,
    has_draft: bool,
) -> Result<AdmittedDesignTransition, KernelError> {
    let req = DesignAdmissionRequest {
        design_id: session.design_id.clone(),
        project_id: session.project_id.clone(),
        current_status: session.status,
        op,
        has_draft,
    };
    s8_design_admission()
        .run(&DEFAULT_S8_DESIGN_ADMISSION_POLICY_TABLE, req)
        .map_err(KernelError::Invalid)
}

/// Applies one `S8_DESIGN_ADMISSION` transition onto `session`, persists `designs/`,
/// and broadcasts the resulting SSE event.
pub(crate) fn apply_design_transition(
    rt: &KernelRuntime,
    session: &mut DesignSession,
    op: DesignOp,
    has_draft: bool,
    status_message: String,
) -> Result<AdmittedDesignTransition, KernelError> {
    let admitted = admit_design_transition(session, op, has_draft)?;
    session.status = admitted.to;
    if admitted.clears_active_holder {
        session.active_ticket_holder_id = None;
        session.active_task_id = None;
    }
    session.status_message = Some(status_message);
    session.updated_at = chrono::Utc::now().to_rfc3339();
    rt.persist_and_broadcast_design(&admitted.session, session, admitted.event_type);
    Ok(admitted)
}

/// Authoritative S8 runtime design session transition entrypoint, delegating `designs/`
/// persistence and SSE broadcast to `design.rs`.
pub fn transition_design_via_chip(
    rt: &KernelRuntime,
    design_id: &str,
    op: DesignOp,
    has_draft: bool,
    status_message: String,
) -> Result<(DesignSession, AdmittedDesignTransition), KernelError> {
    let mut session = rt.get_design_session(design_id)?;
    let admitted = apply_design_transition(rt, &mut session, op, has_draft, status_message)?;
    Ok((session, admitted))
}
