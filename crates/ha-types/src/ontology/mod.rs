//! Strongly-typed L0/L1 ontology ports shared by Subject chips.
//!
//! Each port is a distinct type, so a chip chain cannot pass a request where an
//! adjudicated result is expected, or mix raw identifier strings across steps.
//! Identifiers are parsed once at construction; downstream steps trust them.

pub mod s6_escalation_intake;
pub use s6_escalation_intake::*;
pub mod s9_edge_channels;
pub use s9_edge_channels::*;

pub mod s7_patrol_telemetry;
pub use s7_patrol_telemetry::*;

pub mod s8_knowledge_design;
pub use s8_knowledge_design::*;
pub mod s10_provider_routing;
pub use s10_provider_routing::*;
pub mod s11_projection;
pub use s11_projection::*;

use crate::{
    BugKind, BugStatus, ConsoleAgentRole, DeliveryOutcome, ReviewReceipt, SubagentRole,
    TaskAuthorityRole, TaskSnapshot, TaskStatus, TicketRecord, TicketStatus,
};
use serde::{Deserialize, Serialize, Serializer};
use std::fmt;
use std::ops::Deref;

pub mod s5_turn_verification;
pub use s5_turn_verification::*;

fn non_empty(raw: &str, what: &str) -> Result<String, String> {
    let value = raw.trim();
    if value.is_empty() {
        return Err(format!("{what} must not be empty"));
    }
    Ok(value.to_string())
}

// ---------------------------------------------------------------------------
// L0 Base: S1 Workspace Governance
// ---------------------------------------------------------------------------

/// Non-empty, trimmed project identifier.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProjectScopeId(String);

impl ProjectScopeId {
    pub fn parse(raw: &str) -> Result<Self, String> {
        non_empty(raw, "projectId").map(Self)
    }

    /// Parses an optional raw identifier; blank values mean "absent".
    pub fn parse_optional(raw: Option<&str>) -> Option<Self> {
        raw.and_then(|value| Self::parse(value).ok())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ProjectScopeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for ProjectScopeId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Deref for ProjectScopeId {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl From<ProjectScopeId> for String {
    fn from(value: ProjectScopeId) -> Self {
        value.0
    }
}

impl TryFrom<&str> for ProjectScopeId {
    type Error = String;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

impl TryFrom<String> for ProjectScopeId {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

macro_rules! impl_ontology_str_ref {
    ($ty:ident, $accessor:ident) => {
        impl $ty {
            pub fn as_str(&self) -> &str {
                self.$accessor()
            }
        }

        impl fmt::Display for $ty {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.$accessor())
            }
        }

        impl AsRef<str> for $ty {
            fn as_ref(&self) -> &str {
                self.$accessor()
            }
        }

        impl Deref for $ty {
            type Target = str;

            fn deref(&self) -> &Self::Target {
                self.$accessor()
            }
        }

        impl From<$ty> for String {
            fn from(value: $ty) -> Self {
                value.$accessor().to_string()
            }
        }

        impl Serialize for $ty {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.$accessor())
            }
        }
    };
}

impl_ontology_str_ref!(TaskExecutionRef, task_id);
impl_ontology_str_ref!(DesignSessionRef, design_id);
impl_ontology_str_ref!(MemorySettlementRef, memory_id);
impl_ontology_str_ref!(EscalationTargetRef, task_id);
impl_ontology_str_ref!(PatrolSweepRef, sweep_id);

impl fmt::Display for TurnStepRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.task_id(), self.step_index())
    }
}

impl fmt::Display for EdgeInboundRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.channel(), self.sender_id())
    }
}

impl fmt::Display for ClusterRouteRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}->{}({})",
            self.local_node_id(),
            self.target_node_id(),
            self.topic()
        )
    }
}

/// Target of a runtime policy mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyScope {
    Global,
    Project(ProjectScopeId),
}

/// Mutating `policy.manage` actions. Read-only inspection is not a mutation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyActionKind {
    UpdatePolicy,
    AddAllowedPath,
    RemoveAllowedPath,
}

/// Raw mutation request as received at the tool boundary (scope and action not yet resolved).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyMutationRequest {
    pub actor_role: ConsoleAgentRole,
    pub actor_project: Option<ProjectScopeId>,
    pub requested_scope: String,
    pub target_project: Option<ProjectScopeId>,
    pub action: String,
}

impl PolicyMutationRequest {
    pub fn new(
        actor_role: ConsoleAgentRole,
        actor_project_id: Option<&str>,
        requested_scope: &str,
        target_project_id: Option<&str>,
        action: &str,
    ) -> Self {
        Self {
            actor_role,
            actor_project: ProjectScopeId::parse_optional(actor_project_id),
            requested_scope: requested_scope.trim().to_string(),
            target_project: ProjectScopeId::parse_optional(target_project_id),
            action: action.trim().to_string(),
        }
    }
}

/// Request whose scope has been resolved; authority not yet adjudicated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedPolicyScope {
    pub request: PolicyMutationRequest,
    pub scope: PolicyScope,
}

/// Scope that the policy authority table has granted to the actor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizedPolicyScope {
    pub request: PolicyMutationRequest,
    pub scope: PolicyScope,
}

/// Final executable governance plan produced by the S1 chip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizedPolicyPlan {
    pub actor_role: ConsoleAgentRole,
    pub action: PolicyActionKind,
    pub scope: PolicyScope,
    pub target_project: Option<ProjectScopeId>,
}

/// Raw `workspace.create` input and local path facts collected at the tool boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceCreateRequest {
    pub can_manage_global_workspace: bool,
    pub ceo_agent_key: String,
    pub raw_cwd: String,
    pub name: String,
    pub project_name: Option<String>,
    pub create_if_missing: bool,
    pub machine_id: Option<String>,
    pub machine_name: Option<String>,
    pub is_inside_data_root: bool,
    pub data_root_display: String,
    pub path_exists: bool,
    pub path_is_dir: bool,
}

/// Role-authorized `workspace.create` request before directory boundary validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedWorkspaceRole {
    pub request: WorkspaceCreateRequest,
}

/// Fully admitted `workspace.create` plan ready for optional directory creation and registry upsert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedWorkspaceCreate {
    pub raw_cwd: String,
    pub name: String,
    pub project_name: Option<String>,
    pub create_if_missing: bool,
    pub need_mkdir_local: bool,
    pub machine_id: Option<String>,
    pub machine_name: Option<String>,
}

// ---------------------------------------------------------------------------
// L1 Ledger: S2 Archive (Bug / Feature)
// ---------------------------------------------------------------------------

/// Reference to one persisted Bug/Feature archive inside its project.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BugArchiveRef {
    bug_id: String,
    project: ProjectScopeId,
}

impl BugArchiveRef {
    pub fn new(bug_id: &str, project: ProjectScopeId) -> Result<Self, String> {
        Ok(Self { bug_id: non_empty(bug_id, "bugId")?, project })
    }

    pub fn bug_id(&self) -> &str {
        &self.bug_id
    }

    pub fn project(&self) -> &ProjectScopeId {
        &self.project
    }
}

impl_ontology_str_ref!(BugArchiveRef, bug_id);

/// Bug/Feature creation that passed boundary parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedBugCreate {
    pub project: ProjectScopeId,
    pub kind: BugKind,
    pub title: String,
    pub description: String,
    pub severity: String,
    pub created_by: String,
}

impl AdmittedBugCreate {
    pub fn new(
        project: ProjectScopeId,
        kind: BugKind,
        title: &str,
        description: &str,
        severity: Option<&str>,
        created_by: &str,
    ) -> Result<Self, String> {
        Ok(Self {
            project,
            kind,
            title: non_empty(title, "bug title")?,
            description: description.trim().to_string(),
            severity: crate::normalize_bug_severity(severity),
            created_by: non_empty(created_by, "createdBy")?,
        })
    }
}

/// Bug status transition admitted by the Bug FSM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedBugTransition {
    pub bug: BugArchiveRef,
    pub from: BugStatus,
    pub to: BugStatus,
    pub resolution: Option<String>,
}

impl AdmittedBugTransition {
    pub fn new(bug: BugArchiveRef, from: BugStatus, to: BugStatus, resolution: Option<&str>) -> Self {
        Self {
            bug,
            from,
            to,
            resolution: resolution.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string),
        }
    }
}

/// Bug dispatch admitted for one target agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedBugDispatch {
    pub bug: BugArchiveRef,
    pub target_agent_key: String,
}

impl AdmittedBugDispatch {
    pub fn new(bug: BugArchiveRef, target_agent_key: &str) -> Result<Self, String> {
        Ok(Self { bug, target_agent_key: non_empty(target_agent_key, "targetAgentKey")? })
    }
}

// ---------------------------------------------------------------------------
// L1 Ledger: S3 Commitment (Ticket)
// ---------------------------------------------------------------------------

/// Reference to one persisted cross-principal Ticket commitment.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TicketCommitmentRef {
    ticket_id: String,
    project: ProjectScopeId,
}

impl TicketCommitmentRef {
    pub fn new(ticket_id: &str, project: ProjectScopeId) -> Result<Self, String> {
        Ok(Self { ticket_id: non_empty(ticket_id, "ticketId")?, project })
    }

    pub fn ticket_id(&self) -> &str {
        &self.ticket_id
    }

    pub fn project(&self) -> &ProjectScopeId {
        &self.project
    }
}

impl_ontology_str_ref!(TicketCommitmentRef, ticket_id);

/// Ticket dispatch admitted from one principal to another project's explicit agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedTicketDispatch {
    pub project: ProjectScopeId,
    pub from_agent_key: String,
    pub assignee_agent_key: String,
    pub kind: String,
    pub title: String,
    pub description: String,
    pub bugs: Vec<BugArchiveRef>,
}

impl AdmittedTicketDispatch {
    pub fn new(
        project: ProjectScopeId,
        from_agent_key: &str,
        assignee_agent_key: &str,
        kind: &str,
        title: &str,
        description: &str,
        bugs: Vec<BugArchiveRef>,
    ) -> Result<Self, String> {
        Ok(Self {
            project,
            from_agent_key: non_empty(from_agent_key, "fromAgentKey")?,
            assignee_agent_key: non_empty(assignee_agent_key, "assigneeAgentKey")?,
            kind: non_empty(kind, "ticket kind")?,
            title: non_empty(title, "ticket title")?,
            description: description.trim().to_string(),
            bugs,
        })
    }
}

/// Outcome of an idempotent Ticket creation.
#[derive(Debug, Clone, PartialEq)]
pub enum TicketCreationResult {
    Created(TicketRecord),
    Reused(TicketRecord),
}

impl TicketCreationResult {
    pub fn record(&self) -> &TicketRecord {
        match self {
            Self::Created(record) | Self::Reused(record) => record,
        }
    }

    pub fn into_record(self) -> TicketRecord {
        match self {
            Self::Created(record) | Self::Reused(record) => record,
        }
    }

    pub fn is_created(&self) -> bool {
        matches!(self, Self::Created(_))
    }
}

/// Ticket settlement admitted by the delivery acceptance adjudicator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedTicketSettlement {
    pub ticket: TicketCommitmentRef,
    pub to: TicketStatus,
    pub delivery_outcome: DeliveryOutcome,
    pub resolution: Option<String>,
}

impl AdmittedTicketSettlement {
    pub fn new(
        ticket: TicketCommitmentRef,
        to: TicketStatus,
        delivery_outcome: DeliveryOutcome,
        resolution: Option<&str>,
    ) -> Self {
        Self {
            ticket,
            to,
            delivery_outcome,
            resolution: resolution.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string),
        }
    }
}

pub mod s4_execution;
pub use s4_execution::*;

// ---------------------------------------------------------------------------
// L2 Execution: S4 Close / Turn-End Ports (`S4_TASK_CLOSE_TURN`)
// ---------------------------------------------------------------------------

/// Entry mode for `S4_TASK_CLOSE_TURN`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseTurnMode {
    TaskClose,
    AdmitClose,
    TurnEnd,
}

/// Resolved effect of an admitted `turn.end` or `task.close` transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseTurnEffectKind {
    Rollback,
    Wait,
    Close,
    Idle,
    Return,
}

/// Pre-recorded `review.report_written` event facts read from Reviewer journal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloseTurnReviewReportEvent {
    pub report_path: Option<String>,
    pub reviewed_task_id: Option<String>,
    pub reviewed_delivery_version: Option<u64>,
}

/// Pre-evaluated child delegation acceptance fact passed into `adjudicate_engineering_delivery_acceptance`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseTurnDelegatedChildrenFact {
    NotApplicable,
    AllPassed {
        verified_receipt: Option<ReviewReceipt>,
    },
    Failed {
        kind: ReviewAcceptanceFailureKind,
        reason: String,
    },
}

/// Pre-collected report file probe result mirroring `review_op::ReviewReportFileFact`
/// so `S4_TASK_CLOSE_TURN` executes zero IO.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseTurnReportFileFact {
    Valid { path: String, bytes: usize },
    MissingPath,
    NotMarkdown { path: String },
    PathMismatch { path: String, receipt_path: String },
    FileMissing { path: String },
    TooShort { path: String, bytes: usize },
    ReadError { path: String, error: String },
}

/// Pre-collected zero-IO engineering delivery acceptance facts for a closing task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloseTurnDeliveryFacts {
    pub requires_engineering_review: bool,
    pub ticket_kind: Option<String>,
    pub has_code_or_file_changes: bool,
    pub has_live_children_or_delegations: bool,
    pub latest_receipt: Option<ReviewReceipt>,
    pub latest_receipt_report_fact: CloseTurnReportFileFact,
    pub delegated_children: CloseTurnDelegatedChildrenFact,
}

/// Pure hybrid Swarm-Board peer handoff decision evaluated for subagent `turn.end` returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseTurnHybridHandoffAction {
    NotApplicable,
    WakeReviewerPeer {
        target_task_id: String,
    },
    WakeWorkerPeerForRework {
        target_task_id: String,
    },
    WakeLeader {
        target_task_id: Option<String>,
        rejection_breaker_tripped: bool,
    },
}

/// Raw request entering `S4_TASK_CLOSE_TURN`.
#[derive(Debug, Clone)]
pub struct CloseTurnRequest {
    pub mode: CloseTurnMode,
    pub target_task_id: String,
    pub caller_task_id: String,
    pub holder: String,
    pub target_task: Option<TaskSnapshot>,
    pub expected_turn_snapshot: Option<TaskSnapshot>,
    pub outcome: String,
    pub raw_summary: Option<String>,
    pub user_reply: Option<String>,
    pub raw_delivery_outcome: Option<String>,
    pub checkpoint_title: Option<String>,
    pub should_rollback: bool,
    pub explicit_verdict: Option<String>,
    pub raw_report_path: Option<String>,
    pub report_event: Option<CloseTurnReviewReportEvent>,
    pub probed_report_file: Option<Result<String, String>>,
    pub wait_since_board_seq: Option<u64>,
    pub raw_wake_on_board: Option<String>,
    pub is_shared_main_session: bool,
    pub target_belongs_to_holder_project: bool,
    pub unsettled_inbound_ticket_id: Option<String>,
    pub live_child_ids: Vec<String>,
    pub live_outgoing_ticket_ids: Vec<String>,
    pub has_inflight_delegations: bool,
    pub requires_engineering_review: bool,
    pub has_valid_review_escalation_recipient: bool,
    pub delivery_facts: Option<CloseTurnDeliveryFacts>,
    pub delivery_facts_error: Option<String>,
    pub peer_reviewer_matches: Vec<String>,
    pub peer_worker_matches: Vec<String>,
    pub parent_prior_valid_rejection_count: usize,
    pub has_committed_review_handoff: bool,
}

/// Port emitted by `ValidateCloseTurnOwnership` after verifying snapshot identity,
/// turn ownership epoch, close authority, and reviewer report contract.
#[derive(Debug, Clone)]
pub struct ValidatedCloseTurnOwnership {
    pub mode: CloseTurnMode,
    pub task: TaskExecutionRef,
    pub closing_self: bool,
    pub holder: String,
    pub target_task: TaskSnapshot,
    pub outcome: String,
    pub summary: String,
    pub user_summary: String,
    pub user_reply: Option<String>,
    pub parsed_delivery_outcome: Option<DeliveryOutcome>,
    pub effective_delivery_outcome: Option<DeliveryOutcome>,
    pub checkpoint_title: Option<String>,
    pub should_rollback: bool,
    pub explicit_verdict: Option<String>,
    pub verified_review_report_path: Option<String>,
    pub reviewed_delivery_version: Option<u64>,
    pub wait_since_board_seq: Option<u64>,
    pub wake_on_board: Option<String>,
    pub is_shared_main_session: bool,
    pub close_roles: Vec<TaskAuthorityRole>,
    pub unsettled_inbound_ticket_id: Option<String>,
    pub live_child_ids: Vec<String>,
    pub live_outgoing_ticket_ids: Vec<String>,
    pub has_inflight_delegations: bool,
    pub requires_engineering_review: bool,
    pub has_valid_review_escalation_recipient: bool,
    pub delivery_facts: Option<CloseTurnDeliveryFacts>,
    pub delivery_facts_error: Option<String>,
    pub peer_reviewer_matches: Vec<String>,
    pub peer_worker_matches: Vec<String>,
    pub parent_prior_valid_rejection_count: usize,
}

/// Port emitted by `AdjudicateCloseTurnConservation` after evaluating `CROSS_OBJECT_EXIT_TABLE`
/// (turn-end conservation, ticket conservation, review circuit breaker) and
/// `adjudicate_engineering_delivery_acceptance`.
#[derive(Debug, Clone)]
pub struct AdjudicatedCloseTurnConservation {
    pub mode: CloseTurnMode,
    pub task: TaskExecutionRef,
    pub closing_self: bool,
    pub holder: String,
    pub target_task: TaskSnapshot,
    pub effect: CloseTurnEffectKind,
    pub outcome: String,
    pub summary: String,
    pub user_summary: String,
    pub user_reply: Option<String>,
    pub parsed_delivery_outcome: Option<DeliveryOutcome>,
    pub effective_delivery_outcome: Option<DeliveryOutcome>,
    pub checkpoint_title: Option<String>,
    pub close_roles: Vec<TaskAuthorityRole>,
    pub turn_end_task_status: Option<TaskStatus>,
    pub review_breaker_escalated: bool,
    pub explicit_verdict: Option<String>,
    pub verified_review_report_path: Option<String>,
    pub reviewed_delivery_version: Option<u64>,
    pub verified_review_receipt_id: Option<String>,
    pub wait_since_board_seq: Option<u64>,
    pub wake_on_board: Option<String>,
    pub peer_reviewer_matches: Vec<String>,
    pub peer_worker_matches: Vec<String>,
    pub parent_prior_valid_rejection_count: usize,
}

/// Final admitted close/turn-end plan emitted by `S4_TASK_CLOSE_TURN`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedCloseTurn {
    pub mode: CloseTurnMode,
    pub task: TaskExecutionRef,
    pub closing_self: bool,
    pub effect: CloseTurnEffectKind,
    pub outcome: String,
    pub summary: String,
    pub user_summary: String,
    pub effective_user_delivery: String,
    pub parsed_delivery_outcome: Option<DeliveryOutcome>,
    pub effective_delivery_outcome: Option<DeliveryOutcome>,
    pub close_roles: Vec<TaskAuthorityRole>,
    pub turn_end_task_status: Option<TaskStatus>,
    pub review_breaker_escalated: bool,
    pub explicit_verdict: Option<String>,
    pub verified_review_report_path: Option<String>,
    pub reviewed_delivery_version: Option<u64>,
    pub verified_review_receipt_id: Option<String>,
    pub wait_since_board_seq: Option<u64>,
    pub wake_on_board: Option<String>,
    pub hybrid_handoff: CloseTurnHybridHandoffAction,
    pub auto_project_name: Option<String>,
    pub emit_user_chat: bool,
    pub update_in_memory_task: bool,
    pub retain_from_queue: bool,
    pub check_board_lost_wakeup: bool,
    pub post_review_ok_board_message: bool,
}

impl AdmittedCloseTurn {
    pub fn subagent_role_label(role: Option<SubagentRole>) -> &'static str {
        match role {
            Some(SubagentRole::Worker) => "worker",
            Some(SubagentRole::Planner) => "planner",
            Some(SubagentRole::Reviewer) => "reviewer",
            Some(SubagentRole::Auditor) => "auditor",
            None => "lead",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_scope_id_rejects_blank_and_trims() {
        assert!(ProjectScopeId::parse("  ").is_err());
        assert_eq!(ProjectScopeId::parse(" proj ").unwrap().as_str(), "proj");
        assert_eq!(ProjectScopeId::parse_optional(Some("")), None);
    }

    #[test]
    fn ledger_refs_require_ids_and_keep_project_binding() {
        let project = ProjectScopeId::parse("p1").unwrap();
        assert!(BugArchiveRef::new(" ", project.clone()).is_err());
        let bug = BugArchiveRef::new("bug-1", project.clone()).unwrap();
        assert_eq!(bug.project().as_str(), "p1");
        let dispatch = AdmittedBugDispatch::new(bug.clone(), "p1:explicit").unwrap();
        assert_eq!(dispatch.bug.bug_id(), "bug-1");
        let ticket = TicketCommitmentRef::new("t-1", project).unwrap();
        assert_eq!(ticket.ticket_id(), "t-1");
    }

    #[test]
    fn typed_ontology_refs_preserve_wire_json_and_ergonomic_traits() {
        let project = ProjectScopeId::parse("proj-wire").unwrap();
        assert_eq!(serde_json::to_string(&project).unwrap(), "\"proj-wire\"");
        let parsed_proj: ProjectScopeId = serde_json::from_str("\"proj-wire\"").unwrap();
        assert_eq!(parsed_proj, project);
        assert_eq!(project.to_string(), "proj-wire");
        assert_eq!(project.as_ref(), "proj-wire");
        let proj_str: &str = &project;
        assert_eq!(proj_str, "proj-wire");
        let proj_owned: String = project.clone().into();
        assert_eq!(proj_owned, "proj-wire");

        let bug = BugArchiveRef::new("BUG-0001", project.clone()).unwrap();
        assert_eq!(serde_json::to_string(&bug).unwrap(), "\"BUG-0001\"");
        assert_eq!(bug.as_str(), "BUG-0001");
        assert_eq!(format!("{bug}"), "BUG-0001");
        assert_eq!(bug.as_ref(), "BUG-0001");
        let bug_owned: String = bug.into();
        assert_eq!(bug_owned, "BUG-0001");

        let ticket = TicketCommitmentRef::new("tkt-1", project.clone()).unwrap();
        assert_eq!(serde_json::to_string(&ticket).unwrap(), "\"tkt-1\"");
        assert_eq!(format!("{ticket}"), "tkt-1");
        assert_eq!(ticket.as_ref(), "tkt-1");

        let task = TaskExecutionRef::new("task-1", Some(project.clone())).unwrap();
        assert_eq!(serde_json::to_string(&task).unwrap(), "\"task-1\"");
        assert_eq!(task.as_str(), "task-1");
        assert_eq!(format!("{task}"), "task-1");

        let design = DesignSessionRef::new("design-1", project.clone()).unwrap();
        assert_eq!(serde_json::to_string(&design).unwrap(), "\"design-1\"");
        assert_eq!(design.as_str(), "design-1");

        let mem = MemorySettlementRef::new("mem-1", Some(project.clone())).unwrap();
        assert_eq!(serde_json::to_string(&mem).unwrap(), "\"mem-1\"");
        assert_eq!(mem.as_str(), "mem-1");

        let esc = EscalationTargetRef::new("task-esc", Some(project.clone())).unwrap();
        assert_eq!(serde_json::to_string(&esc).unwrap(), "\"task-esc\"");
        assert_eq!(esc.as_str(), "task-esc");

        let sweep = PatrolSweepRef::new("sweep-1", Some(project)).unwrap();
        assert_eq!(serde_json::to_string(&sweep).unwrap(), "\"sweep-1\"");
        assert_eq!(sweep.as_str(), "sweep-1");

        let step = TurnStepRef::new("task-1", 2).unwrap();
        assert_eq!(step.to_string(), "task-1:2");

        let inbound = EdgeInboundRef::new("qqbot", "u-1", None).unwrap();
        assert_eq!(inbound.to_string(), "qqbot:u-1");

        let route = ClusterRouteRef::new("mac", "wrt", "qqbot.inbound").unwrap();
        assert_eq!(route.to_string(), "mac->wrt(qqbot.inbound)");
    }
}
