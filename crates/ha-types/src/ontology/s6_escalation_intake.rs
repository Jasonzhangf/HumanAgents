//! Strongly-typed L2 Execution domain ports for Subject `S6_ESCALATION_INTAKE`
//! (Approvals escalation triage and agent priority inbox intake).

use super::ProjectScopeId;
use crate::{CanonicalAgentKey, InboxCategory, InboxPriority, PendingApproval, TaskSnapshot};

fn non_empty(raw: &str, what: &str) -> Result<String, String> {
    let value = raw.trim();
    if value.is_empty() {
        return Err(format!("{what} must not be empty"));
    }
    Ok(value.to_string())
}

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

/// Admitted escalation triage plan emitted by `S6_ESCALATION_TRIAGE`.
///
/// Carries the validated `PendingApproval` payload, journal event kind (`task.waiting` /
/// `task.blocked`), pass-through normalized options (zero fabricated defaults), and exact
/// notification routing flags.
#[derive(Debug, Clone, PartialEq)]
pub struct AdmittedEscalationTriage {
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

/// Action decided by `S6_INBOX_INTAKE` for an incoming agent priority inbox item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboxIntakeAction {
    CreateNew,
    UpdateExistingActive {
        existing_id: String,
        upgrade_priority: bool,
    },
}

/// Admitted agent priority inbox intake plan emitted by `S6_INBOX_INTAKE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedInboxIntake {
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

impl AdmittedInboxIntake {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        target_agent_key: &str,
        project: Option<ProjectScopeId>,
        category: InboxCategory,
        priority: InboxPriority,
        title: &str,
        summary: &str,
        source: &str,
        dedupe_key: Option<&str>,
        ref_task_id: Option<&str>,
        ref_ticket_id: Option<&str>,
        action: InboxIntakeAction,
    ) -> Result<Self, String> {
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
}

/// Session slash command kind recognized by `S6_CHAT_INTAKE_ROUTE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatSlashCommandKind {
    Compact,
    Clear,
    New,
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
    pub target_task: Option<TaskSnapshot>,
    pub target_task_id: Option<String>,
    pub target_task_belongs_to_agent_project: bool,
    pub active_tasks: Vec<TaskSnapshot>,
    pub agent_live_tasks: Vec<TaskSnapshot>,
    pub is_fake_provider: bool,
    pub mode: Option<String>,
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

/// Port emitted after validating target agent identity, task scope, and slash-command detection.
#[derive(Debug, Clone)]
pub struct ValidatedChatIntake {
    pub agent: CanonicalAgentKey,
    pub text: String,
    pub target_task_id: Option<String>,
    pub chosen_provider: Option<String>,
    pub mode: Option<String>,
    pub delivery_event_id: Option<String>,
    pub is_replay_cutoff: bool,
    pub slash_command: Option<(ChatSlashCommandKind, &'static str, String)>,
}

/// Admitted chat intake routing plan emitted by `S6_CHAT_INTAKE_ROUTE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedChatIntakeRoute {
    pub agent: CanonicalAgentKey,
    pub chosen_provider: Option<String>,
    pub delivery_event_id: Option<String>,
    pub preemption: ChatPreemptionDisposition,
    pub dispatch: ChatIntakeDispatchKind,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escalation_target_ref_requires_non_empty_task_id() {
        assert!(EscalationTargetRef::new("  ", None).is_err());
        let proj = ProjectScopeId::parse("proj-a").unwrap();
        let target = EscalationTargetRef::new(" task-1 ", Some(proj)).unwrap();
        assert_eq!(target.task_id(), "task-1");
        assert_eq!(target.project().map(ProjectScopeId::as_str), Some("proj-a"));
    }

    #[test]
    fn admitted_inbox_intake_rejects_blank_fields_and_human_target() {
        assert!(AdmittedInboxIntake::new(
            "human",
            None,
            InboxCategory::Approval,
            InboxPriority::P0,
            "Need review",
            "details",
            "escalation",
            None,
            None,
            None,
            InboxIntakeAction::CreateNew,
        )
        .is_err());

        assert!(AdmittedInboxIntake::new(
            "proj-a:explicit",
            None,
            InboxCategory::Task,
            InboxPriority::P1,
            "   ",
            "details",
            "swarm",
            None,
            None,
            None,
            InboxIntakeAction::CreateNew,
        )
        .is_err());

        let admitted = AdmittedInboxIntake::new(
            " proj-a:explicit ",
            Some(ProjectScopeId::parse("proj-a").unwrap()),
            InboxCategory::Approval,
            InboxPriority::P0,
            " Triage ",
            " summary ",
            " escalation ",
            Some("  "),
            Some(" task-1 "),
            None,
            InboxIntakeAction::CreateNew,
        )
        .unwrap();
        assert_eq!(admitted.target_agent_key, "proj-a:explicit");
        assert_eq!(admitted.title, "Triage");
        assert_eq!(admitted.dedupe_key, None);
        assert_eq!(admitted.ref_task_id.as_deref(), Some("task-1"));
    }
}
