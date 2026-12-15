//! Strongly-typed L3 Peripheral domain ports for Subject `S8_KNOWLEDGE_DESIGN`
//! (Memory approval settlement and collaborative Design session admission).

use super::{non_empty, ProjectScopeId};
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
    ErpSkillLedger,
    StandardMemoryDoc,
}

/// Admitted Memory approval settlement plan emitted by `S8_MEMORY_SETTLEMENT`.
#[derive(Debug, Clone, PartialEq)]
pub struct AdmittedMemorySettlement {
    pub memory: MemorySettlementRef,
    pub approved: bool,
    pub next_status: MemoryApprovalStatus,
    pub ledger_event_kind: &'static str,
    pub track_reflection: bool,
    pub is_meta_reflection: bool,
    pub target: MemorySettlementTarget,
    pub entry: Option<MemoryEntry>,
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
    pub session: DesignSessionRef,
    pub from: DesignSessionStatus,
    pub to: DesignSessionStatus,
    pub has_draft: bool,
    pub event_type: &'static str,
    pub clears_active_holder: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_settlement_ref_requires_non_empty_id() {
        assert!(MemorySettlementRef::new("   ", None).is_err());
        let proj = ProjectScopeId::parse("proj-s8").unwrap();
        let mref = MemorySettlementRef::new(" mem-1234 ", Some(proj)).unwrap();
        assert_eq!(mref.memory_id(), "mem-1234");
        assert_eq!(mref.project().map(ProjectScopeId::as_str), Some("proj-s8"));
    }

    #[test]
    fn design_session_ref_rejects_blank_and_traversal_ids() {
        let proj = ProjectScopeId::parse("proj-s8").unwrap();
        assert!(DesignSessionRef::new("  ", proj.clone()).is_err());
        assert!(DesignSessionRef::new("../escape", proj.clone()).is_err());
        assert!(DesignSessionRef::new("a/b", proj.clone()).is_err());
        assert!(DesignSessionRef::new("a\\b", proj.clone()).is_err());
        let dref = DesignSessionRef::new(" design-abc ", proj).unwrap();
        assert_eq!(dref.design_id(), "design-abc");
        assert_eq!(dref.project().as_str(), "proj-s8");
    }
}
