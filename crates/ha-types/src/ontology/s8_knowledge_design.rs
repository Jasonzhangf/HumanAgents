//! Strongly-typed L3 Peripheral domain ports for Subject `S8_KNOWLEDGE_DESIGN`
//! (Memory approval settlement and collaborative Design session admission).

use super::{non_empty, ProjectScopeId, SubjectMintSeal};
use crate::{DesignSessionStatus, MemoryApprovalStatus, MemoryEntry};
use serde::{Deserialize, Serialize};

/// Reference to one Memory approval entry entering S8 settlement.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MemorySettlementRef {
    memory_id: String,
    project: Option<ProjectScopeId>,
}

impl MemorySettlementRef {
    pub fn new(memory_id: &str, project: Option<ProjectScopeId>) -> Result<Self, String> {
        Ok(Self {
            memory_id: non_empty(memory_id, "memoryId")?,
            project,
        })
    }

    pub fn memory_id(&self) -> &str {
        &self.memory_id
    }

    pub fn project(&self) -> Option<&ProjectScopeId> {
        self.project.as_ref()
    }
}

/// Target document lane selected by `S8_MEMORY_SETTLEMENT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemorySettlementTarget {
    SkipMissing,
    StandardMemoryDoc,
}

/// Inputs for minting an `AdmittedMemorySettlement` inside `ha-operators/src/subjects/`.
pub struct AdmittedMemorySettlementInput {
    pub memory: MemorySettlementRef,
    pub approved: bool,
    pub next_status: MemoryApprovalStatus,
    pub ledger_event_kind: &'static str,
    pub track_reflection: bool,
    pub is_meta_reflection: bool,
    pub target: MemorySettlementTarget,
    pub entry: Option<MemoryEntry>,
}

/// Admitted Memory approval settlement plan emitted by `S8_MEMORY_SETTLEMENT`.
#[derive(Debug, Clone, PartialEq)]
pub struct AdmittedMemorySettlement {
    memory: MemorySettlementRef,
    approved: bool,
    next_status: MemoryApprovalStatus,
    ledger_event_kind: &'static str,
    track_reflection: bool,
    is_meta_reflection: bool,
    target: MemorySettlementTarget,
    entry: Option<MemoryEntry>,
}

impl AdmittedMemorySettlement {
    pub fn mint(_seal: SubjectMintSeal, input: AdmittedMemorySettlementInput) -> Self {
        Self {
            memory: input.memory,
            approved: input.approved,
            next_status: input.next_status,
            ledger_event_kind: input.ledger_event_kind,
            track_reflection: input.track_reflection,
            is_meta_reflection: input.is_meta_reflection,
            target: input.target,
            entry: input.entry,
        }
    }

    pub fn memory(&self) -> &MemorySettlementRef {
        &self.memory
    }

    pub fn approved(&self) -> bool {
        self.approved
    }

    pub fn next_status(&self) -> MemoryApprovalStatus {
        self.next_status
    }

    pub fn ledger_event_kind(&self) -> &'static str {
        self.ledger_event_kind
    }

    pub fn track_reflection(&self) -> bool {
        self.track_reflection
    }

    pub fn is_meta_reflection(&self) -> bool {
        self.is_meta_reflection
    }

    pub fn target(&self) -> MemorySettlementTarget {
        self.target
    }

    pub fn entry(&self) -> Option<&MemoryEntry> {
        self.entry.as_ref()
    }
}

/// Validated reference to one collaborative `DesignSession` scoped to a project.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DesignSessionRef {
    design_id: String,
    project: ProjectScopeId,
}

impl DesignSessionRef {
    pub fn new(design_id: &str, project: ProjectScopeId) -> Result<Self, String> {
        let clean = non_empty(design_id, "designId")?;
        if clean.contains('/') || clean.contains('\\') || clean.contains("..") {
            return Err(format!("非法的 designId: '{design_id}'"));
        }
        Ok(Self {
            design_id: clean,
            project,
        })
    }

    pub fn design_id(&self) -> &str {
        &self.design_id
    }

    pub fn project(&self) -> &ProjectScopeId {
        &self.project
    }
}

/// Admitted collaborative Design session transition emitted by `S8_DESIGN_ADMISSION`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedDesignTransition {
    session: DesignSessionRef,
    from: DesignSessionStatus,
    to: DesignSessionStatus,
    has_draft: bool,
    event_type: &'static str,
    clears_active_holder: bool,
}

impl AdmittedDesignTransition {
    pub fn mint(
        _seal: SubjectMintSeal,
        session: DesignSessionRef,
        from: DesignSessionStatus,
        to: DesignSessionStatus,
        has_draft: bool,
        event_type: &'static str,
        clears_active_holder: bool,
    ) -> Self {
        Self {
            session,
            from,
            to,
            has_draft,
            event_type,
            clears_active_holder,
        }
    }

    pub fn session(&self) -> &DesignSessionRef {
        &self.session
    }

    pub fn from(&self) -> DesignSessionStatus {
        self.from
    }

    pub fn to(&self) -> DesignSessionStatus {
        self.to
    }

    pub fn has_draft(&self) -> bool {
        self.has_draft
    }

    pub fn event_type(&self) -> &'static str {
        self.event_type
    }

    pub fn clears_active_holder(&self) -> bool {
        self.clears_active_holder
    }
}

