//! Strongly-typed L0/L1 ontology ports shared by Subject chips.
//!
//! Each port is a distinct type, so a chip chain cannot pass a request where an
//! adjudicated result is expected, or mix raw identifier strings across steps.
//! Identifiers are parsed once at construction; downstream steps trust them.
use pipeline_runtime::operators::parse_gate;

pub mod seal;
pub use seal::*;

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
    BugKind, BugStatus, ConsoleAgentRole, DeliveryOutcome, ReviewReceipt,
    TaskAuthorityRole, TaskSnapshot, TaskStatus, TicketRecord, TicketStatus,
};
use serde::{Deserialize, Serialize, Serializer};
use std::fmt;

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
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(try_from = "String")]
pub struct ProjectScopeId(String);

impl Serialize for ProjectScopeId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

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

macro_rules! impl_ontology_explicit_str_ref {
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

        impl Serialize for $ty {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.$accessor())
            }
        }
    };
}

impl_ontology_explicit_str_ref!(TaskExecutionRef, task_id);
impl_ontology_explicit_str_ref!(DesignSessionRef, design_id);
impl_ontology_explicit_str_ref!(MemorySettlementRef, memory_id);
impl_ontology_explicit_str_ref!(EscalationTargetRef, task_id);
impl_ontology_explicit_str_ref!(PatrolSweepRef, sweep_id);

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
    request: PolicyMutationRequest,
    scope: PolicyScope,
}

impl ValidatedPolicyScope {
    pub fn mint(
        _seal: SubjectMintSeal,
        request: PolicyMutationRequest,
        scope: PolicyScope,
    ) -> Self {
        Self { request, scope }
    }

    pub fn request(&self) -> &PolicyMutationRequest {
        &self.request
    }

    pub fn scope(&self) -> &PolicyScope {
        &self.scope
    }

    pub fn into_parts(self) -> (PolicyMutationRequest, PolicyScope) {
        (self.request, self.scope)
    }
}

/// Scope that the policy authority table has granted to the actor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizedPolicyScope {
    request: PolicyMutationRequest,
    scope: PolicyScope,
}

impl AuthorizedPolicyScope {
    pub fn mint(
        _seal: SubjectMintSeal,
        request: PolicyMutationRequest,
        scope: PolicyScope,
    ) -> Self {
        Self { request, scope }
    }

    pub fn request(&self) -> &PolicyMutationRequest {
        &self.request
    }

    pub fn scope(&self) -> &PolicyScope {
        &self.scope
    }

    pub fn into_parts(self) -> (PolicyMutationRequest, PolicyScope) {
        (self.request, self.scope)
    }
}

/// Final executable governance plan produced by the S1 chip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizedPolicyPlan {
    actor_role: ConsoleAgentRole,
    action: PolicyActionKind,
    scope: PolicyScope,
    target_project: Option<ProjectScopeId>,
}

impl AuthorizedPolicyPlan {
    pub fn mint(
        _seal: SubjectMintSeal,
        actor_role: ConsoleAgentRole,
        action: PolicyActionKind,
        scope: PolicyScope,
        target_project: Option<ProjectScopeId>,
    ) -> Self {
        Self {
            actor_role,
            action,
            scope,
            target_project,
        }
    }

    pub fn actor_role(&self) -> ConsoleAgentRole {
        self.actor_role
    }

    pub fn action(&self) -> PolicyActionKind {
        self.action
    }

    pub fn scope(&self) -> &PolicyScope {
        &self.scope
    }

    pub fn target_project(&self) -> Option<&ProjectScopeId> {
        self.target_project.as_ref()
    }

    pub fn into_parts(self) -> (ConsoleAgentRole, PolicyActionKind, PolicyScope, Option<ProjectScopeId>) {
        (self.actor_role, self.action, self.scope, self.target_project)
    }
}

/// Raw `workspace.create` input and local path facts collected at the tool boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceCreateRequest {
    pub can_manage_global_workspace: bool,
    pub ceo_agent_key: String,
    pub raw_cwd: String,
    pub name: String,
    pub project_name: Option<Box<String>>,
    pub create_if_missing: bool,
    pub machine_id: Option<Box<String>>,
    pub machine_name: Option<Box<String>>,
    pub is_inside_data_root: bool,
    pub data_root_display: String,
    pub path_exists: bool,
    pub path_is_dir: bool,
}

/// Role-authorized `workspace.create` request before directory boundary validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedWorkspaceRole {
    request: WorkspaceCreateRequest,
}

impl ValidatedWorkspaceRole {
    pub fn mint(_seal: SubjectMintSeal, request: WorkspaceCreateRequest) -> Self {
        Self { request }
    }

    pub fn request(&self) -> &WorkspaceCreateRequest {
        &self.request
    }

    pub fn into_request(self) -> WorkspaceCreateRequest {
        self.request
    }
}

/// Inputs for minting an `AdmittedWorkspaceCreate` inside `ha-operators/src/subjects/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedWorkspaceCreateInput {
    pub raw_cwd: String,
    pub name: String,
    pub project_name: Option<String>,
    pub create_if_missing: bool,
    pub need_mkdir_local: bool,
    pub machine_id: Option<String>,
    pub machine_name: Option<String>,
}

/// Fully admitted `workspace.create` plan ready for optional directory creation and registry upsert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedWorkspaceCreate {
    raw_cwd: String,
    name: String,
    project_name: Option<String>,
    create_if_missing: bool,
    need_mkdir_local: bool,
    machine_id: Option<String>,
    machine_name: Option<String>,
}

impl AdmittedWorkspaceCreate {
    pub fn mint(_seal: SubjectMintSeal, input: AdmittedWorkspaceCreateInput) -> Self {
        Self {
            raw_cwd: input.raw_cwd,
            name: input.name,
            project_name: input.project_name,
            create_if_missing: input.create_if_missing,
            need_mkdir_local: input.need_mkdir_local,
            machine_id: input.machine_id,
            machine_name: input.machine_name,
        }
    }

    pub fn raw_cwd(&self) -> &str {
        &self.raw_cwd
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn project_name(&self) -> Option<&str> {
        self.project_name.as_deref()
    }

    pub fn create_if_missing(&self) -> bool {
        self.create_if_missing
    }

    pub fn need_mkdir_local(&self) -> bool {
        self.need_mkdir_local
    }

    pub fn machine_id(&self) -> Option<&str> {
        self.machine_id.as_deref()
    }

    pub fn machine_name(&self) -> Option<&str> {
        self.machine_name.as_deref()
    }

    pub fn into_parts(self) -> AdmittedWorkspaceCreateInput {
        AdmittedWorkspaceCreateInput {
            raw_cwd: self.raw_cwd,
            name: self.name,
            project_name: self.project_name,
            create_if_missing: self.create_if_missing,
            need_mkdir_local: self.need_mkdir_local,
            machine_id: self.machine_id,
            machine_name: self.machine_name,
        }
    }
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

impl_ontology_explicit_str_ref!(BugArchiveRef, bug_id);

/// Bug/Feature creation that passed boundary parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedBugCreate {
    project: ProjectScopeId,
    kind: BugKind,
    title: String,
    description: String,
    severity: String,
    created_by: String,
}

impl AdmittedBugCreate {
    pub fn mint(
        _seal: SubjectMintSeal,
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

    pub fn with_severity(mut self, _seal: SubjectMintSeal, severity: String) -> Self {
        self.severity = severity;
        self
    }

    pub fn project(&self) -> &ProjectScopeId {
        &self.project
    }

    pub fn kind(&self) -> BugKind {
        self.kind
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn description(&self) -> &str {
        &self.description
    }

    pub fn severity(&self) -> &str {
        &self.severity
    }

    pub fn created_by(&self) -> &str {
        &self.created_by
    }

    pub fn into_parts(self) -> (ProjectScopeId, BugKind, String, String, String, String) {
        (
            self.project,
            self.kind,
            self.title,
            self.description,
            self.severity,
            self.created_by,
        )
    }
}

/// Bug status transition admitted by the Bug FSM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedBugTransition {
    bug: BugArchiveRef,
    from: BugStatus,
    to: BugStatus,
    resolution: Option<String>,
}

impl AdmittedBugTransition {
    pub fn mint(
        _seal: SubjectMintSeal,
        bug: BugArchiveRef,
        from: BugStatus,
        to: BugStatus,
        resolution: Option<&str>,
    ) -> Self {
        Self {
            bug,
            from,
            to,
            resolution: parse_gate::first_non_empty(&[resolution.as_deref()]).map(str::to_string),
        }
    }

    pub fn bug(&self) -> &BugArchiveRef {
        &self.bug
    }

    pub fn from(&self) -> BugStatus {
        self.from
    }

    pub fn to(&self) -> BugStatus {
        self.to
    }

    pub fn resolution(&self) -> Option<&str> {
        self.resolution.as_deref()
    }

    pub fn into_parts(self) -> (BugArchiveRef, BugStatus, BugStatus, Option<String>) {
        (self.bug, self.from, self.to, self.resolution)
    }
}

/// Bug dispatch admitted for one target agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedBugDispatch {
    bug: BugArchiveRef,
    target_agent_key: String,
}

impl AdmittedBugDispatch {
    pub fn mint(
        _seal: SubjectMintSeal,
        bug: BugArchiveRef,
        target_agent_key: &str,
    ) -> Result<Self, String> {
        Ok(Self {
            bug,
            target_agent_key: non_empty(target_agent_key, "targetAgentKey")?,
        })
    }

    pub fn bug(&self) -> &BugArchiveRef {
        &self.bug
    }

    pub fn target_agent_key(&self) -> &str {
        &self.target_agent_key
    }

    pub fn into_parts(self) -> (BugArchiveRef, String) {
        (self.bug, self.target_agent_key)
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

impl_ontology_explicit_str_ref!(TicketCommitmentRef, ticket_id);

/// Ticket dispatch admitted from one principal to another project's explicit agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedTicketDispatch {
    project: ProjectScopeId,
    from_agent_key: String,
    assignee_agent_key: String,
    kind: String,
    title: String,
    description: String,
    bugs: Vec<BugArchiveRef>,
}

impl AdmittedTicketDispatch {
    pub fn mint(
        _seal: SubjectMintSeal,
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

    pub fn project(&self) -> &ProjectScopeId {
        &self.project
    }

    pub fn from_agent_key(&self) -> &str {
        &self.from_agent_key
    }

    pub fn assignee_agent_key(&self) -> &str {
        &self.assignee_agent_key
    }

    pub fn kind(&self) -> &str {
        &self.kind
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn description(&self) -> &str {
        &self.description
    }

    pub fn bugs(&self) -> &[BugArchiveRef] {
        &self.bugs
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
    ticket: TicketCommitmentRef,
    to: TicketStatus,
    delivery_outcome: DeliveryOutcome,
    resolution: Option<String>,
}

impl AdmittedTicketSettlement {
    pub fn mint(
        _seal: SubjectMintSeal,
        ticket: TicketCommitmentRef,
        to: TicketStatus,
        delivery_outcome: DeliveryOutcome,
        resolution: Option<&str>,
    ) -> Self {
        Self {
            ticket,
            to,
            delivery_outcome,
            resolution: parse_gate::first_non_empty(&[resolution.as_deref()]).map(str::to_string),
        }
    }

    pub fn ticket(&self) -> &TicketCommitmentRef {
        &self.ticket
    }

    pub fn to(&self) -> TicketStatus {
        self.to
    }

    pub fn delivery_outcome(&self) -> DeliveryOutcome {
        self.delivery_outcome
    }

    pub fn resolution(&self) -> Option<&str> {
        self.resolution.as_deref()
    }

    pub fn into_parts(self) -> (TicketCommitmentRef, TicketStatus, DeliveryOutcome, Option<String>) {
        (self.ticket, self.to, self.delivery_outcome, self.resolution)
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
#[allow(clippy::large_enum_variant)]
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
    pub review_tier: crate::ReviewTier,
    pub ticket_kind: Option<String>,
    pub has_code_or_file_changes: bool,
    pub has_live_children_or_delegations: bool,
    pub latest_receipt: Option<ReviewReceipt>,
    pub latest_receipt_report_fact: CloseTurnReportFileFact,
    pub delegated_children: CloseTurnDelegatedChildrenFact,
}

/// Pure single-track Leader handoff decision evaluated for subagent `turn.end` returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseTurnHybridHandoffAction {
    NotApplicable,
    WakeLeader {
        target_task_id: Option<String>,
        rejection_breaker_tripped: bool,
    },
}

/// Cold read-only task snapshots, pre-probed runtime state facts, and delegation match IDs
/// supplied to `S4_TASK_CLOSE_TURN` via `&CloseTurnContext`.
#[derive(Debug, Clone, Default)]
pub struct CloseTurnContext {
    pub target_task: Option<TaskSnapshot>,
    pub expected_turn_snapshot: Option<TaskSnapshot>,
    pub live_child_ids: Vec<String>,
    pub live_outgoing_ticket_ids: Vec<String>,
    pub report_event: Option<CloseTurnReviewReportEvent>,
    pub probed_report_file: Option<Result<String, String>>,
    pub is_shared_main_session: bool,
    pub target_belongs_to_holder_project: bool,
    pub unsettled_inbound_ticket_id: Option<String>,
    pub has_inflight_delegations: bool,
    pub requires_engineering_review: bool,
    pub has_valid_review_escalation_recipient: bool,
    pub delivery_facts: Option<CloseTurnDeliveryFacts>,
    pub delivery_facts_error: Option<String>,
    pub parent_prior_valid_rejection_count: usize,
    pub has_committed_review_handoff: bool,
}

/// Structured stop reason required for user-facing top-level `task.close`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseStopReason {
    Completed,
    Blocked,
    Failed,
    Cancelled,
}

// @table:protocols object=CloseStopReason module=ha_types
pub const CLOSE_STOP_REASON_WIRE_TABLE: &[(&'static str, CloseStopReason)] = &[
    ("completed", CloseStopReason::Completed),
    ("blocked", CloseStopReason::Blocked),
    ("failed", CloseStopReason::Failed),
    ("cancelled", CloseStopReason::Cancelled),
    ("canceled", CloseStopReason::Cancelled),
];

impl CloseStopReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Blocked => "blocked",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        appsdk_table_engine::find_rule(CLOSE_STOP_REASON_WIRE_TABLE, |&(wire, _)| {
            wire.eq_ignore_ascii_case(trimmed)
        })
        .expect("CLOSE_STOP_REASON_WIRE_TABLE must be conflict-free")
        .map(|&(_, reason)| reason)
    }
}

/// Borrowed turn/close command body wrapped by `CloseTurnRequest<'a>`.
#[derive(Debug, Clone)]
pub struct CloseTurnRequestBody<'a> {
    pub mode: CloseTurnMode,
    pub target_task_id: &'a str,
    pub caller_task_id: &'a str,
    pub holder: &'a str,
    pub outcome: &'a str,
    pub raw_summary: Option<&'a str>,
    pub user_reply: Option<&'a str>,
    pub raw_stop_reason: Option<&'a str>,
    pub raw_next_step: Option<&'a str>,
    pub raw_delivery_outcome: Option<&'a str>,
    pub checkpoint_title: Option<&'a str>,
    pub should_rollback: bool,
    pub explicit_verdict: Option<&'a str>,
    pub raw_report_path: Option<&'a str>,
    pub wait_since_board_seq: Option<u64>,
    pub raw_wake_on_board: Option<&'a str>,
}

/// Compact hot-port request (`8B <= 64B`) entering `S4_TASK_CLOSE_TURN`.
#[derive(Debug, Clone)]
pub struct CloseTurnRequest<'a>(Box<CloseTurnRequestBody<'a>>);

impl<'a> CloseTurnRequest<'a> {
    pub fn new(body: CloseTurnRequestBody<'a>) -> Self {
        Self(Box::new(body))
    }

    pub fn body(&self) -> &CloseTurnRequestBody<'a> {
        &self.0
    }

    pub fn into_body(self) -> Box<CloseTurnRequestBody<'a>> {
        self.0
    }
}

/// Inputs for minting a `ValidatedCloseTurnOwnership` inside `ha-operators/src/subjects/`.
#[derive(Debug, Clone)]
pub struct ValidatedCloseTurnOwnershipInput {
    pub mode: CloseTurnMode,
    pub task: TaskExecutionRef,
    pub closing_self: bool,
    pub holder: String,
    pub outcome: String,
    pub summary: String,
    pub user_summary: String,
    pub explicit_user_summary_provided: bool,
    pub user_reply: Option<String>,
    pub parsed_stop_reason: Option<CloseStopReason>,
    pub next_step: Option<String>,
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
    pub has_inflight_delegations: bool,
    pub requires_engineering_review: bool,
    pub has_valid_review_escalation_recipient: bool,
    pub delivery_facts: Option<CloseTurnDeliveryFacts>,
    pub delivery_facts_error: Option<String>,
    pub parent_prior_valid_rejection_count: usize,
}

/// Port emitted by `ValidateCloseTurnOwnership` after verifying snapshot identity,
/// turn ownership epoch, close authority, and reviewer report contract.
#[derive(Debug, Clone)]
pub struct ValidatedCloseTurnOwnership {
    mode: CloseTurnMode,
    task: TaskExecutionRef,
    closing_self: bool,
    holder: String,
    outcome: String,
    summary: String,
    user_summary: String,
    explicit_user_summary_provided: bool,
    user_reply: Option<String>,
    parsed_stop_reason: Option<CloseStopReason>,
    next_step: Option<String>,
    parsed_delivery_outcome: Option<DeliveryOutcome>,
    effective_delivery_outcome: Option<DeliveryOutcome>,
    checkpoint_title: Option<String>,
    should_rollback: bool,
    explicit_verdict: Option<String>,
    verified_review_report_path: Option<String>,
    reviewed_delivery_version: Option<u64>,
    wait_since_board_seq: Option<u64>,
    wake_on_board: Option<String>,
    is_shared_main_session: bool,
    close_roles: Vec<TaskAuthorityRole>,
    unsettled_inbound_ticket_id: Option<String>,
    has_inflight_delegations: bool,
    requires_engineering_review: bool,
    has_valid_review_escalation_recipient: bool,
    delivery_facts: Option<CloseTurnDeliveryFacts>,
    delivery_facts_error: Option<String>,
    parent_prior_valid_rejection_count: usize,
}

impl ValidatedCloseTurnOwnership {
    pub fn mint(_seal: SubjectMintSeal, input: ValidatedCloseTurnOwnershipInput) -> Self {
        Self {
            mode: input.mode,
            task: input.task,
            closing_self: input.closing_self,
            holder: input.holder,
            outcome: input.outcome,
            summary: input.summary,
            user_summary: input.user_summary,
            explicit_user_summary_provided: input.explicit_user_summary_provided,
            user_reply: input.user_reply,
            parsed_stop_reason: input.parsed_stop_reason,
            next_step: input.next_step,
            parsed_delivery_outcome: input.parsed_delivery_outcome,
            effective_delivery_outcome: input.effective_delivery_outcome,
            checkpoint_title: input.checkpoint_title,
            should_rollback: input.should_rollback,
            explicit_verdict: input.explicit_verdict,
            verified_review_report_path: input.verified_review_report_path,
            reviewed_delivery_version: input.reviewed_delivery_version,
            wait_since_board_seq: input.wait_since_board_seq,
            wake_on_board: input.wake_on_board,
            is_shared_main_session: input.is_shared_main_session,
            close_roles: input.close_roles,
            unsettled_inbound_ticket_id: input.unsettled_inbound_ticket_id,
            has_inflight_delegations: input.has_inflight_delegations,
            requires_engineering_review: input.requires_engineering_review,
            has_valid_review_escalation_recipient: input.has_valid_review_escalation_recipient,
            delivery_facts: input.delivery_facts,
            delivery_facts_error: input.delivery_facts_error,
            parent_prior_valid_rejection_count: input.parent_prior_valid_rejection_count,
        }
    }

    pub fn mode(&self) -> CloseTurnMode {
        self.mode
    }

    pub fn task(&self) -> &TaskExecutionRef {
        &self.task
    }

    pub fn into_parts(self) -> ValidatedCloseTurnOwnershipInput {
        ValidatedCloseTurnOwnershipInput {
            mode: self.mode,
            task: self.task,
            closing_self: self.closing_self,
            holder: self.holder,
            outcome: self.outcome,
            summary: self.summary,
            user_summary: self.user_summary,
            explicit_user_summary_provided: self.explicit_user_summary_provided,
            user_reply: self.user_reply,
            parsed_stop_reason: self.parsed_stop_reason,
            next_step: self.next_step,
            parsed_delivery_outcome: self.parsed_delivery_outcome,
            effective_delivery_outcome: self.effective_delivery_outcome,
            checkpoint_title: self.checkpoint_title,
            should_rollback: self.should_rollback,
            explicit_verdict: self.explicit_verdict,
            verified_review_report_path: self.verified_review_report_path,
            reviewed_delivery_version: self.reviewed_delivery_version,
            wait_since_board_seq: self.wait_since_board_seq,
            wake_on_board: self.wake_on_board,
            is_shared_main_session: self.is_shared_main_session,
            close_roles: self.close_roles,
            unsettled_inbound_ticket_id: self.unsettled_inbound_ticket_id,
            has_inflight_delegations: self.has_inflight_delegations,
            requires_engineering_review: self.requires_engineering_review,
            has_valid_review_escalation_recipient: self.has_valid_review_escalation_recipient,
            delivery_facts: self.delivery_facts,
            delivery_facts_error: self.delivery_facts_error,
            parent_prior_valid_rejection_count: self.parent_prior_valid_rejection_count,
        }
    }
}

/// Inputs for minting an `AdjudicatedCloseTurnConservation` inside `ha-operators/src/subjects/`.
#[derive(Debug, Clone)]
pub struct AdjudicatedCloseTurnConservationInput {
    pub mode: CloseTurnMode,
    pub task: TaskExecutionRef,
    pub closing_self: bool,
    pub holder: String,
    pub effect: CloseTurnEffectKind,
    pub outcome: String,
    pub ui_conclusion_outcome: String,
    pub summary: String,
    pub user_summary: String,
    pub explicit_user_summary_provided: bool,
    pub user_reply: Option<String>,
    pub stop_reason: Option<CloseStopReason>,
    pub next_step: Option<String>,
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
    pub parent_prior_valid_rejection_count: usize,
}

/// Port emitted by `AdjudicateCloseTurnConservation` after evaluating `CROSS_OBJECT_EXIT_TABLE`
/// (turn-end conservation, ticket conservation, review circuit breaker) and
/// `adjudicate_engineering_delivery_acceptance`.
#[derive(Debug, Clone)]
pub struct AdjudicatedCloseTurnConservation {
    mode: CloseTurnMode,
    task: TaskExecutionRef,
    closing_self: bool,
    holder: String,
    effect: CloseTurnEffectKind,
    outcome: String,
    ui_conclusion_outcome: String,
    summary: String,
    user_summary: String,
    explicit_user_summary_provided: bool,
    user_reply: Option<String>,
    stop_reason: Option<CloseStopReason>,
    next_step: Option<String>,
    parsed_delivery_outcome: Option<DeliveryOutcome>,
    effective_delivery_outcome: Option<DeliveryOutcome>,
    checkpoint_title: Option<String>,
    close_roles: Vec<TaskAuthorityRole>,
    turn_end_task_status: Option<TaskStatus>,
    review_breaker_escalated: bool,
    explicit_verdict: Option<String>,
    verified_review_report_path: Option<String>,
    reviewed_delivery_version: Option<u64>,
    verified_review_receipt_id: Option<String>,
    wait_since_board_seq: Option<u64>,
    wake_on_board: Option<String>,
    parent_prior_valid_rejection_count: usize,
}

impl AdjudicatedCloseTurnConservation {
    pub fn mint(_seal: SubjectMintSeal, input: AdjudicatedCloseTurnConservationInput) -> Self {
        Self {
            mode: input.mode,
            task: input.task,
            closing_self: input.closing_self,
            holder: input.holder,
            effect: input.effect,
            outcome: input.outcome,
            ui_conclusion_outcome: input.ui_conclusion_outcome,
            summary: input.summary,
            user_summary: input.user_summary,
            explicit_user_summary_provided: input.explicit_user_summary_provided,
            user_reply: input.user_reply,
            stop_reason: input.stop_reason,
            next_step: input.next_step,
            parsed_delivery_outcome: input.parsed_delivery_outcome,
            effective_delivery_outcome: input.effective_delivery_outcome,
            checkpoint_title: input.checkpoint_title,
            close_roles: input.close_roles,
            turn_end_task_status: input.turn_end_task_status,
            review_breaker_escalated: input.review_breaker_escalated,
            explicit_verdict: input.explicit_verdict,
            verified_review_report_path: input.verified_review_report_path,
            reviewed_delivery_version: input.reviewed_delivery_version,
            verified_review_receipt_id: input.verified_review_receipt_id,
            wait_since_board_seq: input.wait_since_board_seq,
            wake_on_board: input.wake_on_board,
            parent_prior_valid_rejection_count: input.parent_prior_valid_rejection_count,
        }
    }

    pub fn mode(&self) -> CloseTurnMode {
        self.mode
    }

    pub fn task(&self) -> &TaskExecutionRef {
        &self.task
    }

    pub fn effect(&self) -> CloseTurnEffectKind {
        self.effect
    }

    pub fn outcome(&self) -> &str {
        &self.outcome
    }

    pub fn effective_delivery_outcome(&self) -> Option<DeliveryOutcome> {
        self.effective_delivery_outcome
    }

    pub fn explicit_verdict(&self) -> Option<&str> {
        self.explicit_verdict.as_deref()
    }

    pub fn verified_review_report_path(&self) -> Option<&str> {
        self.verified_review_report_path.as_deref()
    }

    pub fn parent_prior_valid_rejection_count(&self) -> usize {
        self.parent_prior_valid_rejection_count
    }

    pub fn into_parts(self) -> AdjudicatedCloseTurnConservationInput {
        AdjudicatedCloseTurnConservationInput {
            mode: self.mode,
            task: self.task,
            closing_self: self.closing_self,
            holder: self.holder,
            effect: self.effect,
            outcome: self.outcome,
            ui_conclusion_outcome: self.ui_conclusion_outcome,
            summary: self.summary,
            user_summary: self.user_summary,
            explicit_user_summary_provided: self.explicit_user_summary_provided,
            user_reply: self.user_reply,
            stop_reason: self.stop_reason,
            next_step: self.next_step,
            parsed_delivery_outcome: self.parsed_delivery_outcome,
            effective_delivery_outcome: self.effective_delivery_outcome,
            checkpoint_title: self.checkpoint_title,
            close_roles: self.close_roles,
            turn_end_task_status: self.turn_end_task_status,
            review_breaker_escalated: self.review_breaker_escalated,
            explicit_verdict: self.explicit_verdict,
            verified_review_report_path: self.verified_review_report_path,
            reviewed_delivery_version: self.reviewed_delivery_version,
            verified_review_receipt_id: self.verified_review_receipt_id,
            wait_since_board_seq: self.wait_since_board_seq,
            wake_on_board: self.wake_on_board,
            parent_prior_valid_rejection_count: self.parent_prior_valid_rejection_count,
        }
    }
}

/// Inputs for minting an `AdmittedCloseTurn` inside `ha-operators/src/subjects/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedCloseTurnInput {
    pub mode: CloseTurnMode,
    pub task: TaskExecutionRef,
    pub closing_self: bool,
    pub effect: CloseTurnEffectKind,
    pub outcome: String,
    pub ui_conclusion_outcome: String,
    pub summary: String,
    pub user_summary: String,
    pub explicit_user_summary_provided: bool,
    pub effective_user_delivery: String,
    pub stop_reason: Option<CloseStopReason>,
    pub next_step: Option<String>,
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

/// Final admitted close/turn-end plan emitted by `S4_TASK_CLOSE_TURN`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedCloseTurn {
    mode: CloseTurnMode,
    task: TaskExecutionRef,
    closing_self: bool,
    effect: CloseTurnEffectKind,
    outcome: String,
    ui_conclusion_outcome: String,
    summary: String,
    user_summary: String,
    explicit_user_summary_provided: bool,
    effective_user_delivery: String,
    stop_reason: Option<CloseStopReason>,
    next_step: Option<String>,
    parsed_delivery_outcome: Option<DeliveryOutcome>,
    effective_delivery_outcome: Option<DeliveryOutcome>,
    close_roles: Vec<TaskAuthorityRole>,
    turn_end_task_status: Option<TaskStatus>,
    review_breaker_escalated: bool,
    explicit_verdict: Option<String>,
    verified_review_report_path: Option<String>,
    reviewed_delivery_version: Option<u64>,
    verified_review_receipt_id: Option<String>,
    wait_since_board_seq: Option<u64>,
    wake_on_board: Option<String>,
    hybrid_handoff: CloseTurnHybridHandoffAction,
    auto_project_name: Option<String>,
    emit_user_chat: bool,
    update_in_memory_task: bool,
    retain_from_queue: bool,
    check_board_lost_wakeup: bool,
    post_review_ok_board_message: bool,
}

impl AdmittedCloseTurn {
    pub fn mint(_seal: SubjectMintSeal, input: AdmittedCloseTurnInput) -> Self {
        Self {
            mode: input.mode,
            task: input.task,
            closing_self: input.closing_self,
            effect: input.effect,
            outcome: input.outcome,
            ui_conclusion_outcome: input.ui_conclusion_outcome,
            summary: input.summary,
            user_summary: input.user_summary,
            explicit_user_summary_provided: input.explicit_user_summary_provided,
            effective_user_delivery: input.effective_user_delivery,
            stop_reason: input.stop_reason,
            next_step: input.next_step,
            parsed_delivery_outcome: input.parsed_delivery_outcome,
            effective_delivery_outcome: input.effective_delivery_outcome,
            close_roles: input.close_roles,
            turn_end_task_status: input.turn_end_task_status,
            review_breaker_escalated: input.review_breaker_escalated,
            explicit_verdict: input.explicit_verdict,
            verified_review_report_path: input.verified_review_report_path,
            reviewed_delivery_version: input.reviewed_delivery_version,
            verified_review_receipt_id: input.verified_review_receipt_id,
            wait_since_board_seq: input.wait_since_board_seq,
            wake_on_board: input.wake_on_board,
            hybrid_handoff: input.hybrid_handoff,
            auto_project_name: input.auto_project_name,
            emit_user_chat: input.emit_user_chat,
            update_in_memory_task: input.update_in_memory_task,
            retain_from_queue: input.retain_from_queue,
            check_board_lost_wakeup: input.check_board_lost_wakeup,
            post_review_ok_board_message: input.post_review_ok_board_message,
        }
    }

    pub fn mode(&self) -> CloseTurnMode { self.mode }
    pub fn task(&self) -> &TaskExecutionRef { &self.task }
    pub fn closing_self(&self) -> bool { self.closing_self }
    pub fn effect(&self) -> CloseTurnEffectKind { self.effect }
    pub fn outcome(&self) -> &str { &self.outcome }
    pub fn ui_conclusion_outcome(&self) -> &str { &self.ui_conclusion_outcome }
    pub fn summary(&self) -> &str { &self.summary }
    pub fn user_summary(&self) -> &str { &self.user_summary }
    pub fn explicit_user_summary_provided(&self) -> bool { self.explicit_user_summary_provided }
    pub fn effective_user_delivery(&self) -> &str { &self.effective_user_delivery }
    pub fn stop_reason(&self) -> Option<CloseStopReason> { self.stop_reason }
    pub fn next_step(&self) -> Option<&str> { self.next_step.as_deref() }
    pub fn parsed_delivery_outcome(&self) -> Option<DeliveryOutcome> { self.parsed_delivery_outcome }
    pub fn effective_delivery_outcome(&self) -> Option<DeliveryOutcome> { self.effective_delivery_outcome }
    pub fn close_roles(&self) -> &[TaskAuthorityRole] { &self.close_roles }
    pub fn turn_end_task_status(&self) -> Option<TaskStatus> { self.turn_end_task_status }
    pub fn review_breaker_escalated(&self) -> bool { self.review_breaker_escalated }
    pub fn explicit_verdict(&self) -> Option<&str> { self.explicit_verdict.as_deref() }
    pub fn verified_review_report_path(&self) -> Option<&str> { self.verified_review_report_path.as_deref() }
    pub fn reviewed_delivery_version(&self) -> Option<u64> { self.reviewed_delivery_version }
    pub fn verified_review_receipt_id(&self) -> Option<&str> { self.verified_review_receipt_id.as_deref() }
    pub fn wait_since_board_seq(&self) -> Option<u64> { self.wait_since_board_seq }
    pub fn wake_on_board(&self) -> Option<&str> { self.wake_on_board.as_deref() }
    pub fn hybrid_handoff(&self) -> &CloseTurnHybridHandoffAction { &self.hybrid_handoff }
    pub fn auto_project_name(&self) -> Option<&str> { self.auto_project_name.as_deref() }
    pub fn emit_user_chat(&self) -> bool { self.emit_user_chat }
    pub fn update_in_memory_task(&self) -> bool { self.update_in_memory_task }
    pub fn retain_from_queue(&self) -> bool { self.retain_from_queue }
    pub fn check_board_lost_wakeup(&self) -> bool { self.check_board_lost_wakeup }
    pub fn post_review_ok_board_message(&self) -> bool { self.post_review_ok_board_message }

    pub fn into_parts(self) -> AdmittedCloseTurnInput {
        AdmittedCloseTurnInput {
            mode: self.mode,
            task: self.task,
            closing_self: self.closing_self,
            effect: self.effect,
            outcome: self.outcome,
            ui_conclusion_outcome: self.ui_conclusion_outcome,
            summary: self.summary,
            user_summary: self.user_summary,
            explicit_user_summary_provided: self.explicit_user_summary_provided,
            effective_user_delivery: self.effective_user_delivery,
            stop_reason: self.stop_reason,
            next_step: self.next_step,
            parsed_delivery_outcome: self.parsed_delivery_outcome,
            effective_delivery_outcome: self.effective_delivery_outcome,
            close_roles: self.close_roles,
            turn_end_task_status: self.turn_end_task_status,
            review_breaker_escalated: self.review_breaker_escalated,
            explicit_verdict: self.explicit_verdict,
            verified_review_report_path: self.verified_review_report_path,
            reviewed_delivery_version: self.reviewed_delivery_version,
            verified_review_receipt_id: self.verified_review_receipt_id,
            wait_since_board_seq: self.wait_since_board_seq,
            wake_on_board: self.wake_on_board,
            hybrid_handoff: self.hybrid_handoff,
            auto_project_name: self.auto_project_name,
            emit_user_chat: self.emit_user_chat,
            update_in_memory_task: self.update_in_memory_task,
            retain_from_queue: self.retain_from_queue,
            check_board_lost_wakeup: self.check_board_lost_wakeup,
            post_review_ok_board_message: self.post_review_ok_board_message,
        }
    }
}

