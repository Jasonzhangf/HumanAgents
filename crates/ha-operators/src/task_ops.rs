use crate::fsm::task_fsm_op::StartFailure;
use ha_types::{
    is_ceo_agent, DeliveryOutcome, ImageAttachment, JournalSink, KernelError,
    SubagentRole, TaskAuthorityRole, TaskSnapshot, TaskStage, TaskStatus,
};
use serde_json::Value;
use std::collections::BTreeMap;
use uuid::Uuid;
use pipeline_runtime::operators::parse_gate;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskCloseAuthorityRule {
    pub caller_non_empty: Option<bool>,
    pub is_creator: Option<bool>,
    pub is_manager: Option<bool>,
    pub is_privileged_actor: Option<bool>,
    pub has_caller_authority_role: Option<bool>,
    pub has_participant_authority_role: Option<bool>,
    pub is_self_owned_user_facing_root: Option<bool>,
    pub allowed: bool,
}

// @table:decisions object=TaskCloseAuthority module=task-ops
pub const TASK_CLOSE_AUTHORITY_TABLE: &[TaskCloseAuthorityRule] = &[
    TaskCloseAuthorityRule {
        caller_non_empty: Some(false),
        is_creator: None,
        is_manager: None,
        is_privileged_actor: None,
        has_caller_authority_role: None,
        has_participant_authority_role: None,
        is_self_owned_user_facing_root: None,
        allowed: false,
    },
    TaskCloseAuthorityRule {
        caller_non_empty: Some(true),
        is_creator: Some(true),
        is_manager: None,
        is_privileged_actor: None,
        has_caller_authority_role: None,
        has_participant_authority_role: None,
        is_self_owned_user_facing_root: None,
        allowed: true,
    },
    TaskCloseAuthorityRule {
        caller_non_empty: Some(true),
        is_creator: None,
        is_manager: Some(true),
        is_privileged_actor: None,
        has_caller_authority_role: None,
        has_participant_authority_role: None,
        is_self_owned_user_facing_root: None,
        allowed: true,
    },
    TaskCloseAuthorityRule {
        caller_non_empty: Some(true),
        is_creator: None,
        is_manager: None,
        is_privileged_actor: Some(true),
        has_caller_authority_role: None,
        has_participant_authority_role: None,
        is_self_owned_user_facing_root: None,
        allowed: true,
    },
    TaskCloseAuthorityRule {
        caller_non_empty: Some(true),
        is_creator: None,
        is_manager: None,
        is_privileged_actor: None,
        has_caller_authority_role: Some(true),
        has_participant_authority_role: None,
        is_self_owned_user_facing_root: None,
        allowed: true,
    },
    TaskCloseAuthorityRule {
        caller_non_empty: Some(true),
        is_creator: None,
        is_manager: None,
        is_privileged_actor: None,
        has_caller_authority_role: None,
        has_participant_authority_role: Some(true),
        is_self_owned_user_facing_root: None,
        allowed: true,
    },
    TaskCloseAuthorityRule {
        caller_non_empty: Some(true),
        is_creator: None,
        is_manager: None,
        is_privileged_actor: None,
        has_caller_authority_role: None,
        has_participant_authority_role: None,
        is_self_owned_user_facing_root: Some(true),
        allowed: true,
    },
    TaskCloseAuthorityRule {
        caller_non_empty: Some(true),
        is_creator: Some(false),
        is_manager: Some(false),
        is_privileged_actor: Some(false),
        has_caller_authority_role: Some(false),
        has_participant_authority_role: Some(false),
        is_self_owned_user_facing_root: Some(false),
        allowed: false,
    },
];

fn is_close_authority_role(role: TaskAuthorityRole) -> bool {
    matches!(
        role,
        TaskAuthorityRole::Creator
            | TaskAuthorityRole::ProjectCreator
            | TaskAuthorityRole::Manager
            | TaskAuthorityRole::Admin
    )
}

/// Three-tier closure authority check:
/// - Task creator, project manager, or admin/CEO may close a task.
/// - Pure executors/workers can NEVER self-close a parent task they did not create.
pub fn can_actor_close_task(
    snap: &TaskSnapshot,
    caller_id: &str,
    caller_roles: &[TaskAuthorityRole],
) -> bool {
    let caller_non_empty = !caller_id.is_empty();
    let is_creator = snap.creator_id.as_deref() == Some(caller_id);
    let is_manager = snap.manager_id.as_deref() == Some(caller_id);
    let is_privileged_actor =
        matches!(caller_id, "admin" | "project_creator" | "manager") || is_ceo_agent(caller_id);
    let has_caller_authority_role = caller_roles.iter().copied().any(is_close_authority_role);
    let has_participant_authority_role = snap
        .participants
        .iter()
        .any(|p| p.actor_id == caller_id && is_close_authority_role(p.role));
    let is_self_owned_user_facing_root = snap
        .creator_id
        .as_deref()
        .is_some_and(|c| c.eq_ignore_ascii_case("user"))
        && snap.parent_task_id.is_none()
        && snap.subagent_role.is_none()
        && snap.agent_key.as_deref() == Some(caller_id)
        && is_scoped_user_facing_agent_key(caller_id);

    appsdk_table_engine::decide(&(TASK_CLOSE_AUTHORITY_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let rule = *__r; {
        rule.caller_non_empty.is_none_or(|v| v == caller_non_empty)
            && rule.is_creator.is_none_or(|v| v == is_creator)
            && rule.is_manager.is_none_or(|v| v == is_manager)
            && rule
                .is_privileged_actor
                .is_none_or(|v| v == is_privileged_actor)
            && rule
                .has_caller_authority_role
                .is_none_or(|v| v == has_caller_authority_role)
            && rule
                .has_participant_authority_role
                .is_none_or(|v| v == has_participant_authority_role)
            && rule
                .is_self_owned_user_facing_root
                .is_none_or(|v| v == is_self_owned_user_facing_root)
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
    .map(|rule| rule.allowed)
    .expect("TASK_CLOSE_AUTHORITY_TABLE must be exhaustive")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionDeliveryWakeAction {
    /// `deliveryEventId` was already folded into `consumed_delivery_ids`; return idempotently.
    AlreadyConsumed,
    /// Shared main session is waiting/blocked on an active approval; park directive into Priority Inbox.
    ParkInInbox,
    /// Non-main task is waiting/blocked on an active approval; skip without clobbering approval.
    SkipApprovalWait,
    /// Task is actively running; defer requeue if active in runtime, otherwise ensure queued.
    DeferRequeueOrEnqueue,
    /// Task is already queued; drain queue.
    DrainQueued,
    /// Task is created and ready to be queued.
    EnqueueCreated,
    /// Non-terminal non-running/queued/created task without blocking approval; resume or enqueue.
    ResumeOrEnqueue,
    /// Task is closed or in a terminal status (`Succeeded`/`Stopped`/`Failed`); reopen and enqueue.
    ReopenAndEnqueue,
}

impl SessionDeliveryWakeAction {
    pub fn needs_reopen(self) -> bool {
        matches!(self, Self::ReopenAndEnqueue)
    }

    pub fn is_active_or_scheduled(self) -> bool {
        matches!(
            self,
            Self::DeferRequeueOrEnqueue | Self::DrainQueued | Self::EnqueueCreated
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionDeliveryWakeFacts {
    pub already_consumed: bool,
    pub status: TaskStatus,
    pub is_closed: bool,
    pub has_pending_approval: bool,
    pub is_shared_main_session: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionDeliveryWakeRule {
    pub already_consumed: Option<bool>,
    pub status: Option<TaskStatus>,
    pub is_closed: Option<bool>,
    pub has_pending_approval: Option<bool>,
    pub is_shared_main_session: Option<bool>,
    pub action: SessionDeliveryWakeAction,
}

// @table:decisions object=SessionDeliveryWake module=task-ops
pub const SESSION_DELIVERY_WAKE_TABLE: &[SessionDeliveryWakeRule] = &[
    // 1. Idempotent short-circuit when deliveryEventId was already consumed.
    SessionDeliveryWakeRule {
        already_consumed: Some(true),
        status: None,
        is_closed: None,
        has_pending_approval: None,
        is_shared_main_session: None,
        action: SessionDeliveryWakeAction::AlreadyConsumed,
    },
    // 2. Closed stage always requires reopen + enqueue.
    SessionDeliveryWakeRule {
        already_consumed: Some(false),
        status: None,
        is_closed: Some(true),
        has_pending_approval: None,
        is_shared_main_session: None,
        action: SessionDeliveryWakeAction::ReopenAndEnqueue,
    },
    // 3. Running / Queued / Created tasks are already active or scheduled.
    SessionDeliveryWakeRule {
        already_consumed: Some(false),
        status: Some(TaskStatus::Running),
        is_closed: Some(false),
        has_pending_approval: None,
        is_shared_main_session: None,
        action: SessionDeliveryWakeAction::DeferRequeueOrEnqueue,
    },
    SessionDeliveryWakeRule {
        already_consumed: Some(false),
        status: Some(TaskStatus::Queued),
        is_closed: Some(false),
        has_pending_approval: None,
        is_shared_main_session: None,
        action: SessionDeliveryWakeAction::DrainQueued,
    },
    SessionDeliveryWakeRule {
        already_consumed: Some(false),
        status: Some(TaskStatus::Created),
        is_closed: Some(false),
        has_pending_approval: None,
        is_shared_main_session: None,
        action: SessionDeliveryWakeAction::EnqueueCreated,
    },
    // 4. Shared main session blocked or waiting on approval -> park in Priority Inbox.
    SessionDeliveryWakeRule {
        already_consumed: Some(false),
        status: Some(TaskStatus::Blocked),
        is_closed: Some(false),
        has_pending_approval: None,
        is_shared_main_session: Some(true),
        action: SessionDeliveryWakeAction::ParkInInbox,
    },
    SessionDeliveryWakeRule {
        already_consumed: Some(false),
        status: Some(TaskStatus::Waiting),
        is_closed: Some(false),
        has_pending_approval: Some(true),
        is_shared_main_session: Some(true),
        action: SessionDeliveryWakeAction::ParkInInbox,
    },
    // 5. Non-main task with pending approval -> skip without clobbering approval.
    SessionDeliveryWakeRule {
        already_consumed: Some(false),
        status: None,
        is_closed: Some(false),
        has_pending_approval: Some(true),
        is_shared_main_session: Some(false),
        action: SessionDeliveryWakeAction::SkipApprovalWait,
    },
    // 6. Non-terminal non-active tasks without blocking approval -> resume or enqueue.
    SessionDeliveryWakeRule {
        already_consumed: Some(false),
        status: Some(TaskStatus::Waiting),
        is_closed: Some(false),
        has_pending_approval: Some(false),
        is_shared_main_session: None,
        action: SessionDeliveryWakeAction::ResumeOrEnqueue,
    },
    SessionDeliveryWakeRule {
        already_consumed: Some(false),
        status: Some(TaskStatus::Blocked),
        is_closed: Some(false),
        has_pending_approval: Some(false),
        is_shared_main_session: Some(false),
        action: SessionDeliveryWakeAction::ResumeOrEnqueue,
    },
    SessionDeliveryWakeRule {
        already_consumed: Some(false),
        status: Some(TaskStatus::ReadyForReview),
        is_closed: Some(false),
        has_pending_approval: None,
        is_shared_main_session: None,
        action: SessionDeliveryWakeAction::ResumeOrEnqueue,
    },
    // 7. Terminal statuses -> reopen and enqueue.
    SessionDeliveryWakeRule {
        already_consumed: Some(false),
        status: Some(TaskStatus::Succeeded),
        is_closed: Some(false),
        has_pending_approval: None,
        is_shared_main_session: None,
        action: SessionDeliveryWakeAction::ReopenAndEnqueue,
    },
    SessionDeliveryWakeRule {
        already_consumed: Some(false),
        status: Some(TaskStatus::Stopped),
        is_closed: Some(false),
        has_pending_approval: None,
        is_shared_main_session: None,
        action: SessionDeliveryWakeAction::ReopenAndEnqueue,
    },
    SessionDeliveryWakeRule {
        already_consumed: Some(false),
        status: Some(TaskStatus::Failed),
        is_closed: Some(false),
        has_pending_approval: None,
        is_shared_main_session: None,
        action: SessionDeliveryWakeAction::ReopenAndEnqueue,
    },
];

pub fn evaluate_session_delivery_wake(
    facts: SessionDeliveryWakeFacts,
) -> SessionDeliveryWakeAction {
    appsdk_table_engine::decide(&(SESSION_DELIVERY_WAKE_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let rule = *__r; {
        rule.already_consumed
            .is_none_or(|v| v == facts.already_consumed)
            && rule.status.is_none_or(|v| v == facts.status)
            && rule.is_closed.is_none_or(|v| v == facts.is_closed)
            && rule
                .has_pending_approval
                .is_none_or(|v| v == facts.has_pending_approval)
            && rule
                .is_shared_main_session
                .is_none_or(|v| v == facts.is_shared_main_session)
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
    .map(|rule| rule.action)
    .expect("SESSION_DELIVERY_WAKE_TABLE must be exhaustive")
}

pub fn evaluate_session_delivery_wake_for_snapshot(
    snap: &TaskSnapshot,
    already_consumed: bool,
    is_shared_main_session: bool,
) -> SessionDeliveryWakeAction {
    evaluate_session_delivery_wake(SessionDeliveryWakeFacts {
        already_consumed,
        status: snap.status,
        is_closed: snap.stage == Some(TaskStage::Closed),
        has_pending_approval: snap.pending_approval.is_some(),
        is_shared_main_session,
    })
}

/// Single authoritative predicate for whether a task is non-archived, non-closed,
/// and in an active or scheduled execution status (`Running` / `Queued` / `Created`).
pub fn is_task_active_or_scheduled(snap: &TaskSnapshot) -> bool {
    !snap.archived
        && evaluate_session_delivery_wake_for_snapshot(snap, false, false).is_active_or_scheduled()
}

#[derive(Debug, Default, Clone)]
pub struct TaskCreateInput {
    pub task_id: Option<String>,
    pub title: String,
    pub directive: String,
    pub project_id: Option<String>,
    pub parent_task_id: Option<String>,
    pub parent_branch_epoch: Option<u64>,
    pub ticket_id: Option<String>,
    pub bug_ids: Vec<String>,
    pub canonical_dispatch_kind: Option<String>,
    pub delivery_event_id: Option<String>,
    /// Delivery version captured when an independent Reviewer task is created.
    pub reviewed_delivery_version: Option<u64>,
    pub creator_id: Option<String>,
    pub manager_id: Option<String>,
    pub leader_agent_key: Option<String>,
    pub initial_owner: Option<String>,
    pub agent_key: Option<String>,
    pub session_id: Option<String>,
    pub workspace_cwd: Option<String>,
    pub subagent_role: Option<SubagentRole>,
    pub task_kind: Option<ha_types::TaskKind>,
    pub task_category: Option<ha_types::TaskCategory>,
    pub memory_audit_source_task_ids: Vec<String>,
    pub dispatch_purpose: Option<ha_types::DispatchPurpose>,
    pub provider_id: Option<String>,
    pub model_override: Option<String>,
    pub depends_on: Vec<String>,
    pub dependency_requirements: BTreeMap<String, ha_types::DependencyRequirement>,
    pub requires_manager_acceptance: bool,
    pub write_scope: Vec<String>,
    pub enabled_mcp_servers: Vec<String>,
    pub images: Vec<ImageAttachment>,
}

/// Returns `true` strictly for non-empty, `:`-scoped, non-framework agent keys whose role is user-facing.
pub fn is_scoped_user_facing_agent_key(actor_key: &str) -> bool {
    let s = actor_key.trim();
    !s.is_empty()
        && s.contains(':')
        && !s.eq_ignore_ascii_case("user")
        && !s.eq_ignore_ascii_case("human")
        && !s.starts_with("framework-")
        && ha_types::is_user_facing_agent_key(s)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskCreateManagerSource {
    ExplicitInput,
    CurrentOwnerUserFacing,
    ProjectDefaultExplicit,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskCreateManagerFacts {
    pub has_explicit_manager_id: bool,
    pub creator_is_user: bool,
    pub is_root_non_subagent: bool,
    pub owner_is_scoped_user_facing_agent: bool,
    pub has_project_id: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskCreateManagerRule {
    pub has_explicit_manager_id: Option<bool>,
    pub creator_is_user: Option<bool>,
    pub is_root_non_subagent: Option<bool>,
    pub owner_is_scoped_user_facing_agent: Option<bool>,
    pub has_project_id: Option<bool>,
    pub source: TaskCreateManagerSource,
}

// @table:decisions object=TaskCreateManagerResolution module=task-ops
pub const TASK_CREATE_MANAGER_RESOLUTION_TABLE: &[TaskCreateManagerRule] = &[
    TaskCreateManagerRule {
        has_explicit_manager_id: Some(true),
        creator_is_user: None,
        is_root_non_subagent: None,
        owner_is_scoped_user_facing_agent: None,
        has_project_id: None,
        source: TaskCreateManagerSource::ExplicitInput,
    },
    TaskCreateManagerRule {
        has_explicit_manager_id: Some(false),
        creator_is_user: Some(true),
        is_root_non_subagent: Some(true),
        owner_is_scoped_user_facing_agent: Some(true),
        has_project_id: None,
        source: TaskCreateManagerSource::CurrentOwnerUserFacing,
    },
    TaskCreateManagerRule {
        has_explicit_manager_id: Some(false),
        creator_is_user: Some(false),
        is_root_non_subagent: None,
        owner_is_scoped_user_facing_agent: None,
        has_project_id: Some(true),
        source: TaskCreateManagerSource::ProjectDefaultExplicit,
    },
    TaskCreateManagerRule {
        has_explicit_manager_id: Some(false),
        creator_is_user: Some(true),
        is_root_non_subagent: Some(false),
        owner_is_scoped_user_facing_agent: None,
        has_project_id: Some(true),
        source: TaskCreateManagerSource::ProjectDefaultExplicit,
    },
    TaskCreateManagerRule {
        has_explicit_manager_id: Some(false),
        creator_is_user: Some(true),
        is_root_non_subagent: Some(true),
        owner_is_scoped_user_facing_agent: Some(false),
        has_project_id: Some(true),
        source: TaskCreateManagerSource::ProjectDefaultExplicit,
    },
    TaskCreateManagerRule {
        has_explicit_manager_id: Some(false),
        creator_is_user: Some(false),
        is_root_non_subagent: None,
        owner_is_scoped_user_facing_agent: None,
        has_project_id: Some(false),
        source: TaskCreateManagerSource::None,
    },
    TaskCreateManagerRule {
        has_explicit_manager_id: Some(false),
        creator_is_user: Some(true),
        is_root_non_subagent: Some(false),
        owner_is_scoped_user_facing_agent: None,
        has_project_id: Some(false),
        source: TaskCreateManagerSource::None,
    },
    TaskCreateManagerRule {
        has_explicit_manager_id: Some(false),
        creator_is_user: Some(true),
        is_root_non_subagent: Some(true),
        owner_is_scoped_user_facing_agent: Some(false),
        has_project_id: Some(false),
        source: TaskCreateManagerSource::None,
    },
];

pub fn evaluate_task_create_manager_source(
    facts: TaskCreateManagerFacts,
) -> TaskCreateManagerSource {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::find_rule(TASK_CREATE_MANAGER_RESOLUTION_TABLE, |r| {
        m(r.has_explicit_manager_id, facts.has_explicit_manager_id)
            && m(r.creator_is_user, facts.creator_is_user)
            && m(r.is_root_non_subagent, facts.is_root_non_subagent)
            && m(
                r.owner_is_scoped_user_facing_agent,
                facts.owner_is_scoped_user_facing_agent,
            )
            && m(r.has_project_id, facts.has_project_id)
    })
    .expect("unique table rule")
    .expect("TASK_CREATE_MANAGER_RESOLUTION_TABLE must be complete")
    .source
}

pub fn resolve_task_create_manager_id(
    explicit_manager_id: Option<&str>,
    creator_id: &str,
    has_parent_task: bool,
    has_subagent_role: bool,
    current_owner: &str,
    project_id: Option<&str>,
) -> Option<String> {
    let clean_explicit = parse_gate::first_non_empty(&[explicit_manager_id]);
    let clean_project = parse_gate::first_non_empty(&[project_id]);
    let source = evaluate_task_create_manager_source(TaskCreateManagerFacts {
        has_explicit_manager_id: clean_explicit.is_some(),
        creator_is_user: creator_id.eq_ignore_ascii_case("user"),
        is_root_non_subagent: !has_parent_task && !has_subagent_role,
        owner_is_scoped_user_facing_agent: is_scoped_user_facing_agent_key(current_owner),
        has_project_id: clean_project.is_some(),
    });
    match source {
        TaskCreateManagerSource::ExplicitInput => clean_explicit.map(ToString::to_string),
        TaskCreateManagerSource::CurrentOwnerUserFacing => Some(current_owner.trim().to_string()),
        TaskCreateManagerSource::ProjectDefaultExplicit => {
            clean_project.map(ha_types::default_explicit_agent_for_project)
        }
        TaskCreateManagerSource::None => None,
    }
}

pub fn task_create_op(store: &dyn JournalSink, input: TaskCreateInput) -> Result<TaskSnapshot, KernelError> {
    let task_id = input
        .task_id
        .unwrap_or_else(|| format!("task-{}", &Uuid::new_v4().simple().to_string()[..8]));
    let creator_id = input
        .creator_id
        .or_else(|| input.agent_key.clone())
        .unwrap_or_else(|| "user".to_string());
    let current_owner = input
        .initial_owner
        .or_else(|| input.agent_key.clone())
        .unwrap_or_else(|| creator_id.clone());
    let manager_id = resolve_task_create_manager_id(
        input.manager_id.as_deref(),
        &creator_id,
        input.parent_task_id.is_some(),
        input.subagent_role.is_some(),
        &current_owner,
        input.project_id.as_deref(),
    );
    let requires_creator_close =
        creator_id != current_owner && !creator_id.eq_ignore_ascii_case("user");

    let (_, snap) = store.cas_task_transition_box(&task_id, 0, "task.created", Box::new(move |_, _| {
        let mut m = BTreeMap::new();
        m.insert("title".into(), Value::String(input.title.clone()));
        m.insert("directive".into(), Value::String(input.directive.clone()));
        if let Some(v) = &input.project_id {
            m.insert("projectId".into(), Value::String(v.clone()));
        }
        if let Some(v) = &input.parent_task_id {
            m.insert("parentTaskId".into(), Value::String(v.clone()));
        }
        if let Some(ep) = input.parent_branch_epoch {
            m.insert("parentBranchEpoch".into(), Value::from(ep));
        }
        if let Some(v) = input.reviewed_delivery_version {
            m.insert("reviewedDeliveryVersion".into(), Value::from(v));
        }
        if let Some(v) = &input.ticket_id {
            m.insert("ticketId".into(), Value::String(v.clone()));
        }
        if !input.bug_ids.is_empty() {
            let mut norm_bugs: Vec<Value> = Vec::new();
            let mut seen_lower: Vec<String> = Vec::new();
            for raw in &input.bug_ids {
                let clean = raw.trim();
                if !clean.is_empty() {
                    let lower = clean.to_ascii_lowercase();
                    if !seen_lower.contains(&lower) {
                        seen_lower.push(lower);
                        norm_bugs.push(Value::String(clean.to_string()));
                    }
                }
            }
            if !norm_bugs.is_empty() {
                m.insert("bugIds".into(), Value::Array(norm_bugs));
            }
        }
        if let Some(ck) = input
            .canonical_dispatch_kind
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            m.insert("canonicalDispatchKind".into(), Value::String(ck.to_string()));
        }
        if let Some(eid) = input
            .delivery_event_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            m.insert("deliveryEventId".into(), Value::String(eid.to_string()));
        }
        m.insert("creatorId".into(), Value::String(creator_id.clone()));
        if let Some(v) = &manager_id {
            m.insert("managerId".into(), Value::String(v.clone()));
        }
        if let Some(v) = input
            .leader_agent_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            m.insert("leaderAgentKey".into(), Value::String(v.to_string()));
        }
        m.insert("currentOwner".into(), Value::String(current_owner.clone()));
        m.insert("stage".into(), Value::String("dispatching".into()));
        m.insert("requiresCreatorClose".into(), Value::Bool(requires_creator_close));
        if let Some(r) = input.subagent_role {
            if let Ok(v) = serde_json::to_value(r) {
                m.insert("subagentRole".into(), v);
            }
        }
        if let Some(tk) = input.task_kind {
            if let Ok(v) = serde_json::to_value(tk) {
                m.insert("taskKind".into(), v);
            }
        }
        let effective_category = input.task_category.unwrap_or_else(|| {
            if input.agent_key.as_deref().is_some_and(ha_types::is_design_agent_key)
                || manager_id.as_deref().is_some_and(ha_types::is_design_agent_key)
            {
                ha_types::TaskCategory::DesignMember
            } else {
                ha_types::TaskCategory::Standard
            }
        });
        if !effective_category.is_standard() {
            if let Ok(v) = serde_json::to_value(effective_category) {
                m.insert("taskCategory".into(), v);
            }
        }
        if let Some(dp) = &input.dispatch_purpose {
            if let Ok(v) = serde_json::to_value(dp) {
                m.insert("dispatchPurpose".into(), v);
            }
        }
        if let Some(v) = &input.provider_id {
            m.insert("providerId".into(), Value::String(v.clone()));
        }
        if let Some(v) = &input.model_override {
            m.insert("modelOverride".into(), Value::String(v.clone()));
        }
        if !input.depends_on.is_empty() {
            m.insert("dependsOn".into(), Value::Array(input.depends_on.iter().cloned().map(Value::String).collect()));
        }
        if !input.dependency_requirements.is_empty() {
            let requirements = input.dependency_requirements.iter().map(|(task_id, requirement)| {
                let value = match requirement {
                    ha_types::DependencyRequirement::Submitted => "submitted",
                    ha_types::DependencyRequirement::Accepted => "accepted",
                    ha_types::DependencyRequirement::Verified => "verified",
                    ha_types::DependencyRequirement::LegacySuccess => "legacy_success",
                };
                (task_id.clone(), Value::String(value.into()))
            }).collect();
            m.insert("dependencyRequirements".into(), Value::Object(requirements));
        }
        if input.requires_manager_acceptance {
            m.insert("requiresManagerAcceptance".into(), Value::Bool(true));
        }
        if !input.write_scope.is_empty() {
            m.insert("writeScope".into(), Value::Array(input.write_scope.iter().cloned().map(Value::String).collect()));
        }
        let normalized_mcp = crate::mcp_op::normalize_mcp_server_selection(&input.enabled_mcp_servers);
        if !normalized_mcp.is_empty() {
            m.insert("enabledMcpServers".into(), Value::Array(normalized_mcp.into_iter().map(Value::String).collect()));
        }
        if !input.images.is_empty() {
            if let Ok(v) = serde_json::to_value(&input.images) {
                m.insert("images".into(), v);
            }
        }
        let eff_agent = input.agent_key.clone().unwrap_or_else(|| current_owner.clone());
        m.insert("agentKey".into(), Value::String(eff_agent));
        if let Some(v) = input
            .session_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            m.insert("sessionId".into(), Value::String(v.to_string()));
        }
        if let Some(v) = &input.workspace_cwd {
            m.insert("workspaceCwd".into(), Value::String(v.clone()));
        }
        if !input.memory_audit_source_task_ids.is_empty() {
            m.insert(
                "memoryAuditSourceTaskIds".into(),
                Value::Array(
                    input
                        .memory_audit_source_task_ids
                        .iter()
                        .cloned()
                        .map(Value::String)
                        .collect(),
                ),
            );
        }
        m
    }))?;
    Ok(snap)
}

/// Called with the task journal locked. A failed start leaves only an unstarted
/// task snapshot for explicit error handling, never permission to infer.
pub fn task_start_op(
    journal: &dyn JournalSink,
    current: &TaskSnapshot,
    holder: &str,
    start: &crate::fsm::TaskTransitionPlan,
) -> Result<TaskSnapshot, (StartFailure, KernelError)> {
    let id = &current.task_id;
    start
        .validate_start()
        .map_err(|code| (StartFailure::Admission, KernelError::Invalid(code.into())))?;
    journal
        .append(
            &journal.journal_path(id),
            start.event_kind,
            BTreeMap::from([("holder".into(), Value::from(holder))]),
        )
        .map_err(|err| (StartFailure::Started, err))?;
    let started = journal
        .rebuild_task_snapshot(id)
        .ok_or_else(|| (StartFailure::Started, KernelError::UnknownTask(id.clone())))?;
    if started.status != start.next_status
        || started.stage != start.next_stage
        || started.turn_count != current.turn_count.saturating_add(1)
    {
        return Err((
            StartFailure::Started,
            KernelError::Invalid(format!("unconfirmed start for {id}")),
        ));
    }
    Ok(started)
}

pub fn task_handoff_op(
    store: &dyn JournalSink,
    task_id: &str,
    from_actor_id: &str,
    to_owner: &str,
    expected_epoch: u64,
    stage: TaskStage,
    reason: Option<&str>,
    progress_note: Option<&str>,
) -> Result<TaskSnapshot, KernelError> {
    task_handoff_with_review_op(
        store, task_id, from_actor_id, to_owner, expected_epoch, stage, reason, progress_note, None,
    )
}

/// A review is recoverable only from the handoff that won the epoch CAS.
/// The parent publishes this exact receipt, including its original ID.
pub fn task_handoff_with_review_op(
    store: &dyn JournalSink,
    task_id: &str,
    from_actor_id: &str,
    to_owner: &str,
    expected_epoch: u64,
    stage: TaskStage,
    reason: Option<&str>,
    progress_note: Option<&str>,
    review: Option<&ha_types::ReviewReceipt>,
) -> Result<TaskSnapshot, KernelError> {
    let review = review.map(serde_json::to_value).transpose()?;
    let stage_val = serde_json::to_value(stage)?;
    let from_s = from_actor_id.to_string();
    let to_s = to_owner.to_string();
    let reason_s = reason.map(ToString::to_string);
    let note_s = progress_note.map(ToString::to_string);
    let (_, snap) = store.cas_task_transition_box(task_id, expected_epoch, "task.handoff", Box::new(move |_, _| {
        let mut m = BTreeMap::new();
        m.insert("fromOwner".into(), Value::String(from_s.clone()));
        m.insert("byActorId".into(), Value::String(from_s));
        m.insert("toOwner".into(), Value::String(to_s));
        m.insert("stage".into(), stage_val);
        if let Some(receipt) = review {
            m.insert("reviewReceipt".into(), receipt);
        }
        if let Some(r) = reason_s {
            m.insert("reason".into(), Value::String(r));
        }
        if let Some(n) = note_s {
            m.insert("progressNote".into(), Value::String(n));
        }
        m
    }))?;
    Ok(snap)
}

pub fn task_close_op(
    store: &dyn JournalSink,
    task_id: &str,
    caller_id: &str,
    caller_roles: &[TaskAuthorityRole],
    outcome: &str,
    summary: Option<&str>,
) -> Result<TaskSnapshot, KernelError> {
    task_close_with_delivery_op(store, task_id, caller_id, caller_roles, outcome, summary, None)
}

pub fn task_close_with_delivery_op(
    store: &dyn JournalSink,
    task_id: &str,
    caller_id: &str,
    caller_roles: &[TaskAuthorityRole],
    outcome: &str,
    summary: Option<&str>,
    delivery_outcome: Option<DeliveryOutcome>,
) -> Result<TaskSnapshot, KernelError> {
    let existing = store
        .rebuild_task_snapshot(task_id)
        .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;
    task_close_at_snapshot_op(store, &existing, caller_id, caller_roles, outcome, summary, delivery_outcome)
}

/// Close only at the epoch admitted by the caller, including after checkpoint release.
pub fn task_close_at_snapshot_op(
    store: &dyn JournalSink,
    existing: &TaskSnapshot,
    caller_id: &str,
    caller_roles: &[TaskAuthorityRole],
    outcome: &str,
    summary: Option<&str>,
    delivery_outcome: Option<DeliveryOutcome>,
) -> Result<TaskSnapshot, KernelError> {
    let task_id = existing.task_id.as_str();
    if !can_actor_close_task(existing, caller_id, caller_roles) {
        return Err(KernelError::TaskCloseForbidden {
            task_id: task_id.to_string(),
            caller_id: caller_id.to_string(),
        });
    }
    let caller_s = caller_id.to_string();
    let outcome_s = outcome.to_string();
    let summary_s = summary.map(ToString::to_string);
    let delivery_s = delivery_outcome.map(|d| d.as_str().to_string());
    let (_, snap) = store.cas_task_transition_box(task_id, existing.owner_epoch, "task.closed", Box::new(move |_, _| {
        let mut m = BTreeMap::new();
        m.insert("closedBy".into(), Value::String(caller_s));
        m.insert("outcome".into(), Value::String(outcome_s));
        if let Some(s) = summary_s {
            m.insert("summary".into(), Value::String(s));
        }
        if let Some(ds) = delivery_s {
            m.insert("deliveryOutcome".into(), Value::String(ds));
        }
        m
    }))?;
    Ok(snap)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_store::JsonlStore;

    #[test]
    fn enforces_three_tier_close_authority_cas_handoff_and_durable_archive_lineage() {
        let dir = std::env::temp_dir().join(format!("ha-task-ops-{}", Uuid::new_v4().simple()));
        let store = JsonlStore::new(&dir);
        let created = task_create_op(
            &store,
            TaskCreateInput {
                title: "Build module".into(),
                directive: "Implement X".into(),
                project_id: Some("p1".into()),
                bug_ids: vec!["BUG-p1-0001".into()],
                canonical_dispatch_kind: Some("debug".into()),
                creator_id: Some("p1:explicit".into()),
                initial_owner: Some("p1:implicit".into()),
                write_scope: vec!["src/a.rs".into()],
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(created.owner_epoch, 1);
        assert_eq!(created.write_scope, vec!["src/a.rs"]);
        assert_eq!(created.bug_ids, vec!["BUG-p1-0001"]);
        assert_eq!(created.canonical_dispatch_kind.as_deref(), Some("debug"));

        // Executor cannot self-close (must return structured TASK_CLOSE_FORBIDDEN)
        let err = task_close_op(&store, &created.task_id, "p1:implicit", &[], "succeeded", None);
        assert!(matches!(
            err,
            Err(KernelError::TaskCloseForbidden { ref caller_id, .. }) if caller_id == "p1:implicit"
        ));

        // H2 negative invariant: committing a checkpoint outcome must NOT close the task or overwrite stage=Closed
        let _ = crate::checkpoint_op::commit_checkpoint(
            &store,
            &created.task_id,
            crate::checkpoint_op::CommitCheckpointInput {
                outcome: "succeeded".into(),
                summary: "executor checkpoint".into(),
                turn_count: 1,
                compressed: None,
                recovery_state: None,
            },
        )
        .unwrap();
        let after_ckpt = store.rebuild_task_snapshot(&created.task_id).unwrap();
        assert_ne!(after_ckpt.stage, Some(TaskStage::Closed));

        // Handoff to creator then creator closes with structured DeliveryOutcome
        let handed = task_handoff_op(
            &store,
            &created.task_id,
            "p1:implicit",
            "p1:explicit",
            created.owner_epoch,
            TaskStage::ReadyForReview,
            Some("done"),
            None,
        )
        .unwrap();
        assert_eq!(handed.owner_epoch, 2);

        let closed = task_close_with_delivery_op(
            &store,
            &created.task_id,
            "p1:explicit",
            &[],
            "succeeded",
            Some("verified"),
            Some(DeliveryOutcome::VerifiedDelivered),
        )
        .unwrap();
        assert_eq!(closed.stage, Some(TaskStage::Closed));
        assert_eq!(closed.owner_epoch, 3);
        assert_eq!(closed.delivery_outcome, Some(DeliveryOutcome::VerifiedDelivered));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn user_initiated_tasks_never_require_creator_close_while_agent_delegations_do() {
        let dir = std::env::temp_dir().join(format!(
            "ha-creator-close-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let store = ha_store::JsonlStore::new(&dir);
        let user_top = task_create_op(
            &store,
            TaskCreateInput {
                title: "User initiated explicit task".into(),
                directive: "deliver directly".into(),
                project_id: Some("p1".into()),
                agent_key: Some("p1:explicit".into()),
                creator_id: Some("user".into()),
                initial_owner: Some("p1:explicit".into()),
                task_kind: Some(ha_types::TaskKind::Simple),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!user_top.requires_creator_close);

        let agent_delegated = task_create_op(
            &store,
            TaskCreateInput {
                title: "Agent delegated task".into(),
                directive: "implement".into(),
                project_id: Some("p1".into()),
                agent_key: Some("p1:implicit".into()),
                creator_id: Some("p1:explicit".into()),
                initial_owner: Some("p1:implicit".into()),
                task_kind: Some(ha_types::TaskKind::Simple),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(agent_delegated.requires_creator_close);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn can_actor_close_task_table_covers_all_authority_branches() {
        let dir = std::env::temp_dir().join(format!(
            "ha-close-auth-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let store = ha_store::JsonlStore::new(&dir);
        let mut snap = task_create_op(
            &store,
            TaskCreateInput {
                title: "Close auth test".into(),
                directive: "test".into(),
                project_id: Some("p1".into()),
                creator_id: Some("p1:explicit".into()),
                manager_id: Some("p1:manager".into()),
                initial_owner: Some("p1:implicit".into()),
                task_kind: Some(ha_types::TaskKind::Simple),
                ..Default::default()
            },
        )
        .unwrap();
        snap.participants.push(ha_types::TaskParticipant {
            actor_id: "p1:participant_mgr".into(),
            role: TaskAuthorityRole::Manager,
            joined_at: String::new(),
        });
        snap.participants.push(ha_types::TaskParticipant {
            actor_id: "p1:worker".into(),
            role: TaskAuthorityRole::Executor,
            joined_at: String::new(),
        });

        // Empty caller_id is always rejected even with privileged caller_roles.
        assert!(!can_actor_close_task(&snap, "", &[TaskAuthorityRole::Admin]));
        // Creator and manager may close.
        assert!(can_actor_close_task(&snap, "p1:explicit", &[]));
        assert!(can_actor_close_task(&snap, "p1:manager", &[]));
        // Privileged static actors and CEO may close.
        assert!(can_actor_close_task(&snap, "admin", &[]));
        assert!(can_actor_close_task(&snap, "project_creator", &[]));
        assert!(can_actor_close_task(&snap, "manager", &[]));
        assert!(can_actor_close_task(&snap, "global:ceo", &[]));
        // Caller authority roles allow close; executor role does not.
        assert!(can_actor_close_task(
            &snap,
            "p1:someone",
            &[TaskAuthorityRole::ProjectCreator]
        ));
        assert!(!can_actor_close_task(
            &snap,
            "p1:someone",
            &[TaskAuthorityRole::Executor]
        ));
        // Participant with authority role may close; executor participant may not.
        assert!(can_actor_close_task(&snap, "p1:participant_mgr", &[]));
        assert!(!can_actor_close_task(&snap, "p1:worker", &[]));
        // Unrelated caller is rejected.
        assert!(!can_actor_close_task(&snap, "p1:implicit", &[]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_delivery_wake_table_covers_all_status_branches_exhaustively() {
        let all_statuses = [
            TaskStatus::Created,
            TaskStatus::Queued,
            TaskStatus::Running,
            TaskStatus::Waiting,
            TaskStatus::Blocked,
            TaskStatus::ReadyForReview,
            TaskStatus::Succeeded,
            TaskStatus::Stopped,
            TaskStatus::Failed,
        ];

        for already_consumed in [false, true] {
            for status in all_statuses {
                for is_closed in [false, true] {
                    for has_pending_approval in [false, true] {
                        for is_shared_main_session in [false, true] {
                            let actual = evaluate_session_delivery_wake(SessionDeliveryWakeFacts {
                                already_consumed,
                                status,
                                is_closed,
                                has_pending_approval,
                                is_shared_main_session,
                            });
                            let expected = if already_consumed {
                                SessionDeliveryWakeAction::AlreadyConsumed
                            } else if is_closed {
                                SessionDeliveryWakeAction::ReopenAndEnqueue
                            } else {
                                match status {
                                    TaskStatus::Running => {
                                        SessionDeliveryWakeAction::DeferRequeueOrEnqueue
                                    }
                                    TaskStatus::Queued => SessionDeliveryWakeAction::DrainQueued,
                                    TaskStatus::Created => {
                                        SessionDeliveryWakeAction::EnqueueCreated
                                    }
                                    TaskStatus::Blocked if is_shared_main_session => {
                                        SessionDeliveryWakeAction::ParkInInbox
                                    }
                                    TaskStatus::Waiting
                                        if is_shared_main_session && has_pending_approval =>
                                    {
                                        SessionDeliveryWakeAction::ParkInInbox
                                    }
                                    _ if !is_shared_main_session && has_pending_approval => {
                                        SessionDeliveryWakeAction::SkipApprovalWait
                                    }
                                    TaskStatus::Waiting
                                    | TaskStatus::Blocked
                                    | TaskStatus::ReadyForReview => {
                                        SessionDeliveryWakeAction::ResumeOrEnqueue
                                    }
                                    TaskStatus::Succeeded
                                    | TaskStatus::Stopped
                                    | TaskStatus::Failed => {
                                        SessionDeliveryWakeAction::ReopenAndEnqueue
                                    }
                                }
                            };
                            assert_eq!(
                                actual, expected,
                                "mismatch for already_consumed={already_consumed} status={status:?} is_closed={is_closed} has_pending_approval={has_pending_approval} is_shared_main_session={is_shared_main_session}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn is_task_active_or_scheduled_matches_only_open_unarchived_inflight_statuses() {
        let dir = std::env::temp_dir().join(format!(
            "ha-active-sched-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let store = ha_store::JsonlStore::new(&dir);
        let base = task_create_op(
            &store,
            TaskCreateInput {
                title: "Active check".into(),
                directive: "test".into(),
                project_id: Some("p1".into()),
                ..Default::default()
            },
        )
        .unwrap();

        for (status, expected) in [
            (TaskStatus::Created, true),
            (TaskStatus::Queued, true),
            (TaskStatus::Running, true),
            (TaskStatus::Waiting, false),
            (TaskStatus::Blocked, false),
            (TaskStatus::ReadyForReview, false),
            (TaskStatus::Succeeded, false),
            (TaskStatus::Stopped, false),
            (TaskStatus::Failed, false),
        ] {
            let mut s = base.clone();
            s.status = status;
            s.archived = false;
            s.stage = Some(TaskStage::Executing);
            assert_eq!(is_task_active_or_scheduled(&s), expected, "status={status:?}");

            s.stage = Some(TaskStage::Closed);
            assert!(!is_task_active_or_scheduled(&s), "closed status={status:?}");

            s.stage = Some(TaskStage::Executing);
            s.archived = true;
            assert!(!is_task_active_or_scheduled(&s), "archived status={status:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tech_master_direct_user_task_defaults_manager_and_allows_self_close_for_legacy_while_blocking_subagent() {
        let dir = std::env::temp_dir().join(format!(
            "ha-tm-close-auth-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let store = ha_store::JsonlStore::new(&dir);
        let created = task_create_op(
            &store,
            TaskCreateInput {
                title: "Direct TechMaster research".into(),
                directive: "analyze".into(),
                project_id: Some("p1".into()),
                creator_id: Some("user".into()),
                initial_owner: Some("p1:tech_master".into()),
                agent_key: Some("p1:tech_master".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(created.manager_id.as_deref(), Some("p1:tech_master"));
        assert!(can_actor_close_task(&created, "p1:tech_master", &[]));

        // Legacy pre-fix direct TechMaster task had manager_id = p1:explicit.
        let mut legacy = created.clone();
        legacy.manager_id = Some("p1:explicit".into());
        assert!(can_actor_close_task(&legacy, "p1:tech_master", &[]));

        // SubagentRole::TechMaster must NOT self-close a delegated task.
        let sub = task_create_op(
            &store,
            TaskCreateInput {
                title: "Sub TechMaster".into(),
                directive: "crack".into(),
                project_id: Some("p1".into()),
                parent_task_id: Some("parent-1".into()),
                subagent_role: Some(SubagentRole::TechMaster),
                creator_id: Some("p1:explicit".into()),
                initial_owner: Some("p1:implicit".into()),
                agent_key: Some("p1:implicit".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!can_actor_close_task(&sub, "p1:implicit", &[]));
        assert!(!can_actor_close_task(&sub, "p1:tech_master", &[]));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn task_create_without_agent_key_never_sets_bare_user_as_manager_id() {
        let dir = std::path::PathBuf::from(format!(
            "/Volumes/extension/tmp/humanagent/ha-task-ops-mgr-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("create test dir");
        let store = ha_store::JsonlStore::new(&dir);
        let created = task_create_op(
            &store,
            TaskCreateInput {
                title: "Ask default options".into(),
                directive: "Need choice".into(),
                project_id: Some("gp-mvp".into()),
                ..Default::default()
            },
        )
        .unwrap();
        drop(std::fs::remove_dir_all(&dir));
        assert_eq!(created.manager_id.as_deref(), Some("global:ceo"));
    }

    #[test]
    fn task_create_manager_resolution_table_covers_all_32_combinations_uniquely() {
        for has_explicit_manager_id in [false, true] {
            for creator_is_user in [false, true] {
                for is_root_non_subagent in [false, true] {
                    for owner_is_scoped_user_facing_agent in [false, true] {
                        for has_project_id in [false, true] {
                            let actual = evaluate_task_create_manager_source(TaskCreateManagerFacts {
                                has_explicit_manager_id,
                                creator_is_user,
                                is_root_non_subagent,
                                owner_is_scoped_user_facing_agent,
                                has_project_id,
                            });
                            let expected = if has_explicit_manager_id {
                                TaskCreateManagerSource::ExplicitInput
                            } else if creator_is_user
                                && is_root_non_subagent
                                && owner_is_scoped_user_facing_agent
                            {
                                TaskCreateManagerSource::CurrentOwnerUserFacing
                            } else if has_project_id {
                                TaskCreateManagerSource::ProjectDefaultExplicit
                            } else {
                                TaskCreateManagerSource::None
                            };
                            assert_eq!(actual, expected);
                        }
                    }
                }
            }
        }

        assert_eq!(
            resolve_task_create_manager_id(
                None,
                "user",
                false,
                false,
                "p1:tech_master",
                Some("p1"),
            )
            .as_deref(),
            Some("p1:tech_master")
        );
        assert_eq!(
            resolve_task_create_manager_id(None, "user", false, false, "user", Some("gp-mvp"))
                .as_deref(),
            Some("global:ceo")
        );
        assert_eq!(
            resolve_task_create_manager_id(None, "user", false, false, "user", Some("p1"))
                .as_deref(),
            Some("p1:explicit")
        );
        assert!(!is_scoped_user_facing_agent_key("user"));
        assert!(!is_scoped_user_facing_agent_key("human"));
        assert!(!is_scoped_user_facing_agent_key("framework-monitor"));
        assert!(is_scoped_user_facing_agent_key("p1:tech_master"));
    }
}
