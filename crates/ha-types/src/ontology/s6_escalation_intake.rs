//! Strongly-typed L2 Execution domain ports for Subject `S6_ESCALATION_INTAKE`
//! (Approvals escalation triage and agent priority inbox intake).

use super::{non_empty, ProjectScopeId, SubjectMintSeal};
use crate::{CanonicalAgentKey, InboxCategory, InboxPriority, PendingApproval, TaskSnapshot};

/// Strongly-typed reference to one Task target entering S6 escalation triage.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EscalationTargetRef {
    task_id: String,
    project: Option<ProjectScopeId>,
}

impl EscalationTargetRef {
    pub fn new(task_id: &str, project: Option<ProjectScopeId>) -> Result<Self, String> {
        Ok(Self {
            task_id: non_empty(task_id, "taskId")?,
            project,
        })
    }

    pub fn task_id(&self) -> &str {
        &self.task_id
    }

    pub fn project(&self) -> Option<&ProjectScopeId> {
        self.project.as_ref()
    }
}

/// Inputs for minting an `AdmittedEscalationTriage` inside `ha-operators/src/subjects/`.
pub struct AdmittedEscalationTriageInput {
    pub target: EscalationTargetRef,
    pub approval: PendingApproval,
    pub event_kind: &'static str,
    pub normalized_options: Vec<String>,
    pub multi_select: bool,
    pub origin_initiator: String,
    pub current_approver: String,
    pub requires_human: bool,
    pub notify_internal_approver: bool,
    pub notify_human_permission_owner: bool,
}

/// Admitted escalation triage plan emitted by `S6_ESCALATION_TRIAGE`.
///
/// Carries the validated `PendingApproval` payload, journal event kind (`task.waiting` /
/// `task.blocked`), pass-through normalized options (zero fabricated defaults), and exact
/// notification routing flags.
#[derive(Debug, Clone, PartialEq)]
pub struct AdmittedEscalationTriage {
    target: EscalationTargetRef,
    approval: PendingApproval,
    event_kind: &'static str,
    normalized_options: Vec<String>,
    multi_select: bool,
    origin_initiator: String,
    current_approver: String,
    requires_human: bool,
    notify_internal_approver: bool,
    notify_human_permission_owner: bool,
}

impl AdmittedEscalationTriage {
    pub fn mint(_seal: SubjectMintSeal, input: AdmittedEscalationTriageInput) -> Self {
        Self {
            target: input.target,
            approval: input.approval,
            event_kind: input.event_kind,
            normalized_options: input.normalized_options,
            multi_select: input.multi_select,
            origin_initiator: input.origin_initiator,
            current_approver: input.current_approver,
            requires_human: input.requires_human,
            notify_internal_approver: input.notify_internal_approver,
            notify_human_permission_owner: input.notify_human_permission_owner,
        }
    }

    pub fn target(&self) -> &EscalationTargetRef {
        &self.target
    }

    pub fn approval(&self) -> &PendingApproval {
        &self.approval
    }

    pub fn event_kind(&self) -> &'static str {
        self.event_kind
    }

    pub fn normalized_options(&self) -> &[String] {
        &self.normalized_options
    }

    pub fn multi_select(&self) -> bool {
        self.multi_select
    }

    pub fn origin_initiator(&self) -> &str {
        &self.origin_initiator
    }

    pub fn current_approver(&self) -> &str {
        &self.current_approver
    }

    pub fn requires_human(&self) -> bool {
        self.requires_human
    }

    pub fn notify_internal_approver(&self) -> bool {
        self.notify_internal_approver
    }

    pub fn notify_human_permission_owner(&self) -> bool {
        self.notify_human_permission_owner
    }
}

/// Action decided by `S6_INBOX_INTAKE` for an incoming agent priority inbox item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboxIntakeAction {
    CreateNew,
    UpdateExistingActive {
        existing_id: String,
        upgrade_priority: bool,
    },
}

/// Owned fields extracted from `AdmittedInboxIntake` via `into_parts`.
pub struct InboxIntakeParts {
    pub target_agent_key: String,
    pub project: Option<ProjectScopeId>,
    pub category: InboxCategory,
    pub priority: InboxPriority,
    pub title: String,
    pub summary: String,
    pub source: String,
    pub dedupe_key: Option<String>,
    pub ref_task_id: Option<String>,
    pub ref_ticket_id: Option<String>,
    pub action: InboxIntakeAction,
}

/// Admitted agent priority inbox intake plan emitted by `S6_INBOX_INTAKE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedInboxIntake {
    target_agent_key: String,
    project: Option<ProjectScopeId>,
    category: InboxCategory,
    priority: InboxPriority,
    title: String,
    summary: String,
    source: String,
    dedupe_key: Option<String>,
    ref_task_id: Option<String>,
    ref_ticket_id: Option<String>,
    action: InboxIntakeAction,
}

/// Inputs for validating and constructing an `AdmittedInboxIntake`.
pub struct AdmittedInboxIntakeInput<'a> {
    pub target_agent_key: &'a str,
    pub project: Option<ProjectScopeId>,
    pub category: InboxCategory,
    pub priority: InboxPriority,
    pub title: &'a str,
    pub summary: &'a str,
    pub source: &'a str,
    pub dedupe_key: Option<&'a str>,
    pub ref_task_id: Option<&'a str>,
    pub ref_ticket_id: Option<&'a str>,
    pub action: InboxIntakeAction,
}

impl AdmittedInboxIntake {
    pub fn mint(
        _seal: SubjectMintSeal,
        input: AdmittedInboxIntakeInput<'_>,
    ) -> Result<Self, String> {
        let AdmittedInboxIntakeInput {
            target_agent_key,
            project,
            category,
            priority,
            title,
            summary,
            source,
            dedupe_key,
            ref_task_id,
            ref_ticket_id,
            action,
        } = input;
        let target = non_empty(target_agent_key, "targetAgentKey")?;
        if target == "human" {
            return Err("inbox intake targets agent task bars only, not human".to_string());
        }
        Ok(Self {
            target_agent_key: target,
            project,
            category,
            priority,
            title: non_empty(title, "inbox title")?,
            summary: summary.trim().to_string(),
            source: non_empty(source, "inbox source")?,
            dedupe_key: dedupe_key
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            ref_task_id: ref_task_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            ref_ticket_id: ref_ticket_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            action,
        })
    }

    pub fn target_agent_key(&self) -> &str {
        &self.target_agent_key
    }

    pub fn project(&self) -> Option<&ProjectScopeId> {
        self.project.as_ref()
    }

    pub fn category(&self) -> InboxCategory {
        self.category
    }

    pub fn priority(&self) -> InboxPriority {
        self.priority
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn summary(&self) -> &str {
        &self.summary
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn dedupe_key(&self) -> Option<&str> {
        self.dedupe_key.as_deref()
    }

    pub fn ref_task_id(&self) -> Option<&str> {
        self.ref_task_id.as_deref()
    }

    pub fn ref_ticket_id(&self) -> Option<&str> {
        self.ref_ticket_id.as_deref()
    }

    pub fn action(&self) -> &InboxIntakeAction {
        &self.action
    }

    pub fn into_parts(self) -> InboxIntakeParts {
        InboxIntakeParts {
            target_agent_key: self.target_agent_key,
            project: self.project,
            category: self.category,
            priority: self.priority,
            title: self.title,
            summary: self.summary,
            source: self.source,
            dedupe_key: self.dedupe_key,
            ref_task_id: self.ref_task_id,
            ref_ticket_id: self.ref_ticket_id,
            action: self.action,
        }
    }
}

/// Session slash command kind recognized by `S6_CHAT_INTAKE_ROUTE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatSlashCommandKind {
    Compact,
    Clear,
    New,
    Side,
}

/// Preemption disposition computed from `CONTROL_PLANE_PREEMPTION_TABLE` for chat intake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatPreemptionDisposition {
    Idle,
    PreemptActiveBackground,
    SerializeWait,
}

/// Pure routing decision emitted by `S6_CHAT_INTAKE_ROUTE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatIntakeDispatchKind {
    SlashCommand {
        kind: ChatSlashCommandKind,
        command: String,
        args: String,
    },
    ResumeWaiting {
        waiting_task_id: String,
    },
    Enqueue {
        task_id: Option<String>,
    },
    SteerTask {
        task_id: String,
    },
    DirectLocalDispatch {
        title: String,
    },
    ClassifyNewOrSteer,
}

/// Cold read-only task snapshots and scope facts supplied to `S6_CHAT_INTAKE_ROUTE` via `&C`.
#[derive(Debug, Clone, Default)]
pub struct ChatIntakeContext {
    pub session_id: Option<String>,
    pub target_task: Option<TaskSnapshot>,
    pub target_task_id: Option<String>,
    pub target_task_belongs_to_agent_project: bool,
    pub target_isolated_direct_session_owner: Option<String>,
    pub active_tasks: Vec<TaskSnapshot>,
    pub agent_live_tasks: Vec<TaskSnapshot>,
    pub is_fake_provider: bool,
    pub mode: Option<String>,
    pub interactive_mode: Option<crate::InteractiveMode>,
    pub is_replay_cutoff: bool,
    pub disable_slash_commands: bool,
}

/// Compact hot-port request (`<= 64B`) entering `S6_CHAT_INTAKE_ROUTE`.
#[derive(Debug, Clone, Copy)]
pub struct ChatIntakeRouteRequest<'a> {
    pub text: &'a str,
    pub raw_agent_key: Option<&'a str>,
    pub provider_id: Option<&'a str>,
    pub delivery_event_id: Option<&'a str>,
}

/// Inputs for minting a `ValidatedChatIntake` inside `ha-operators/src/subjects/`.
pub struct ValidatedChatIntakeInput {
    pub agent: CanonicalAgentKey,
    pub text: String,
    pub target_task_id: Option<String>,
    pub chosen_provider: Option<String>,
    pub mode: Option<String>,
    pub delivery_event_id: Option<String>,
    pub is_replay_cutoff: bool,
    pub slash_command: Option<(ChatSlashCommandKind, &'static str, String)>,
}

/// Owned fields extracted from `ValidatedChatIntake` via `into_parts`.
pub struct ChatIntakeParts {
    pub agent: CanonicalAgentKey,
    pub text: String,
    pub target_task_id: Option<String>,
    pub chosen_provider: Option<String>,
    pub mode: Option<String>,
    pub delivery_event_id: Option<String>,
    pub is_replay_cutoff: bool,
    pub slash_command: Option<(ChatSlashCommandKind, &'static str, String)>,
}

/// Port emitted after validating target agent identity, task scope, and slash-command detection.
#[derive(Debug, Clone)]
pub struct ValidatedChatIntake {
    agent: CanonicalAgentKey,
    text: String,
    target_task_id: Option<String>,
    chosen_provider: Option<String>,
    mode: Option<String>,
    delivery_event_id: Option<String>,
    is_replay_cutoff: bool,
    slash_command: Option<(ChatSlashCommandKind, &'static str, String)>,
}

impl ValidatedChatIntake {
    pub fn mint(_seal: SubjectMintSeal, input: ValidatedChatIntakeInput) -> Self {
        Self {
            agent: input.agent,
            text: input.text,
            target_task_id: input.target_task_id,
            chosen_provider: input.chosen_provider,
            mode: input.mode,
            delivery_event_id: input.delivery_event_id,
            is_replay_cutoff: input.is_replay_cutoff,
            slash_command: input.slash_command,
        }
    }

    pub fn agent(&self) -> &CanonicalAgentKey {
        &self.agent
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn target_task_id(&self) -> Option<&str> {
        self.target_task_id.as_deref()
    }

    pub fn chosen_provider(&self) -> Option<&str> {
        self.chosen_provider.as_deref()
    }

    pub fn mode(&self) -> Option<&str> {
        self.mode.as_deref()
    }

    pub fn delivery_event_id(&self) -> Option<&str> {
        self.delivery_event_id.as_deref()
    }

    pub fn is_replay_cutoff(&self) -> bool {
        self.is_replay_cutoff
    }

    pub fn slash_command(&self) -> Option<&(ChatSlashCommandKind, &'static str, String)> {
        self.slash_command.as_ref()
    }

    pub fn into_parts(self) -> ChatIntakeParts {
        ChatIntakeParts {
            agent: self.agent,
            text: self.text,
            target_task_id: self.target_task_id,
            chosen_provider: self.chosen_provider,
            mode: self.mode,
            delivery_event_id: self.delivery_event_id,
            is_replay_cutoff: self.is_replay_cutoff,
            slash_command: self.slash_command,
        }
    }
}

/// Admitted chat intake routing plan emitted by `S6_CHAT_INTAKE_ROUTE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedChatIntakeRoute {
    agent: CanonicalAgentKey,
    chosen_provider: Option<String>,
    delivery_event_id: Option<String>,
    preemption: ChatPreemptionDisposition,
    dispatch: ChatIntakeDispatchKind,
}

impl AdmittedChatIntakeRoute {
    pub fn mint(
        _seal: SubjectMintSeal,
        agent: CanonicalAgentKey,
        chosen_provider: Option<String>,
        delivery_event_id: Option<String>,
        preemption: ChatPreemptionDisposition,
        dispatch: ChatIntakeDispatchKind,
    ) -> Self {
        Self {
            agent,
            chosen_provider,
            delivery_event_id,
            preemption,
            dispatch,
        }
    }

    pub fn agent(&self) -> &CanonicalAgentKey {
        &self.agent
    }

    pub fn chosen_provider(&self) -> Option<&str> {
        self.chosen_provider.as_deref()
    }

    pub fn delivery_event_id(&self) -> Option<&str> {
        self.delivery_event_id.as_deref()
    }

    pub fn preemption(&self) -> ChatPreemptionDisposition {
        self.preemption
    }

    pub fn dispatch(&self) -> &ChatIntakeDispatchKind {
        &self.dispatch
    }

    pub fn into_parts(
        self,
    ) -> (
        CanonicalAgentKey,
        Option<String>,
        Option<String>,
        ChatPreemptionDisposition,
        ChatIntakeDispatchKind,
    ) {
        (
            self.agent,
            self.chosen_provider,
            self.delivery_event_id,
            self.preemption,
            self.dispatch,
        )
    }
}

