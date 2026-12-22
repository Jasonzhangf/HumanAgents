// @chip:circuit-pure
use super::kind_admission::opt_eq;
use super::*;
use pipeline_runtime::operators::{cmp, logic};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskCreateDispatchFacts {
    pub scope: DispatchScopeKind,
    pub caller_is_shared_main_session: bool,
    pub task_kind_source: TaskKindSource,
    pub delivery_mode: DispatchDeliveryMode,
    pub has_explicit_bug_ids: bool,
    pub has_explicit_ticket: bool,
    pub has_inheritable_parent_ticket: bool,
    pub has_explicit_worktree_cwd: bool,
    pub has_parent_worktree_cwd: bool,
    pub has_requested_write_scope: bool,
    pub role_has_configured_provider: bool,
    pub has_explicit_provider_id: bool,
    pub has_live_steer_target: bool,
    pub deferred: bool,
    pub has_reusable_implicit_for_ticket: bool,
    pub has_dependencies: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskCreateDispatchPlan {
    pub task_kind_source: TaskKindSource,
    pub archive_source: ArchiveSource,
    pub persist_bug_ids_on_task: bool,
    pub workspace_source: WorkspaceSource,
    pub write_scope_policy: WriteScopePolicy,
    pub dependency_policy: DependencyPolicy,
    pub provider_source: ProviderSource,
    pub execution_owner: ExecutionOwnerPolicy,
    pub ticket_binding: DispatchTicketBindingPolicy,
    pub parent_binding: ParentBindingPolicy,
    pub start_condition: StartConditionPolicy,
}

pub struct TaskCreateDispatchTables<'a> {
    pub archive_rules: &'a [ArchiveSourceRule],
    pub workspace_rules: &'a [WorkspaceSourceRule],
    pub dependency_rules: &'a [DependencyPolicyRule],
    pub provider_rules: &'a [ProviderSourceRule],
    pub execution_owner_rules: &'a [ExecutionOwnerRule],
    pub start_condition_rules: &'a [StartConditionRule],
}

impl Default for TaskCreateDispatchTables<'static> {
    fn default() -> Self {
        Self {
            archive_rules: ARCHIVE_SOURCE_TABLE,
            workspace_rules: WORKSPACE_SOURCE_TABLE,
            dependency_rules: DEPENDENCY_POLICY_TABLE,
            provider_rules: PROVIDER_SOURCE_TABLE,
            execution_owner_rules: EXECUTION_OWNER_TABLE,
            start_condition_rules: START_CONDITION_TABLE,
        }
    }
}

pub fn evaluate_task_create_dispatch_plan_with_tables(
    facts: TaskCreateDispatchFacts,
    tables: &TaskCreateDispatchTables<'_>,
) -> Result<TaskCreateDispatchPlan, String> {
    let archive_row = appsdk_table_engine::find_rule(tables.archive_rules, |r| {
        r.scope == facts.scope
            && r.has_explicit_bug_ids == facts.has_explicit_bug_ids
            && opt_eq(r.has_explicit_ticket, facts.has_explicit_ticket)
    })
    .map_err(|code| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            &format!("ARCHIVE_SOURCE_TABLE 规则冲突：{code}"),
        )
    })?
    .ok_or_else(|| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            "ARCHIVE_SOURCE_TABLE 无匹配规则（TABLE_NO_MATCH）。",
        )
    })?;

    let workspace_row = appsdk_table_engine::find_rule(tables.workspace_rules, |r| {
        r.scope == facts.scope
            && opt_eq(r.has_explicit_worktree_cwd, facts.has_explicit_worktree_cwd)
            && opt_eq(r.has_parent_worktree_cwd, facts.has_parent_worktree_cwd)
            && opt_eq(r.has_requested_write_scope, facts.has_requested_write_scope)
    })
    .map_err(|code| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            &format!("WORKSPACE_SOURCE_TABLE 规则冲突：{code}"),
        )
    })?
    .ok_or_else(|| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            "WORKSPACE_SOURCE_TABLE 无匹配规则（TABLE_NO_MATCH）。",
        )
    })?;

    let dependency_row = appsdk_table_engine::find_rule(tables.dependency_rules, |r| {
        opt_eq(r.scope, facts.scope) && r.delivery_mode == facts.delivery_mode
    })
    .map_err(|code| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            &format!("DEPENDENCY_POLICY_TABLE 规则冲突：{code}"),
        )
    })?
    .ok_or_else(|| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            "DEPENDENCY_POLICY_TABLE 无匹配规则（TABLE_NO_MATCH）。",
        )
    })?;

    let provider_row = appsdk_table_engine::find_rule(tables.provider_rules, |r| {
        r.role_has_configured_provider == facts.role_has_configured_provider
            && opt_eq(r.has_explicit_provider_id, facts.has_explicit_provider_id)
    })
    .map_err(|code| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            &format!("PROVIDER_SOURCE_TABLE 规则冲突：{code}"),
        )
    })?
    .ok_or_else(|| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            "PROVIDER_SOURCE_TABLE 无匹配规则（TABLE_NO_MATCH）。",
        )
    })?;

    let owner_row = appsdk_table_engine::find_rule(tables.execution_owner_rules, |r| {
        r.scope == facts.scope
            && opt_eq(
                r.caller_is_shared_main_session,
                facts.caller_is_shared_main_session,
            )
            && opt_eq(r.has_explicit_ticket, facts.has_explicit_ticket)
            && opt_eq(r.has_explicit_bug_ids, facts.has_explicit_bug_ids)
            && opt_eq(
                r.has_inheritable_parent_ticket,
                facts.has_inheritable_parent_ticket,
            )
    })
    .map_err(|code| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            &format!("EXECUTION_OWNER_TABLE 规则冲突：{code}"),
        )
    })?
    .ok_or_else(|| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            "EXECUTION_OWNER_TABLE 无匹配规则（TABLE_NO_MATCH）。",
        )
    })?;

    let requires_inbound_ticket_bind = logic::or(
        cmp::eq(
            owner_row.ticket_binding,
            DispatchTicketBindingPolicy::BindExistingInboundTicket,
        ),
        cmp::eq(
            owner_row.ticket_binding,
            DispatchTicketBindingPolicy::InheritActiveParentTicket,
        ),
    );
    let start_row = appsdk_table_engine::find_rule(tables.start_condition_rules, |r| {
        opt_eq(r.delivery_mode, facts.delivery_mode)
            && opt_eq(r.has_live_steer_target, facts.has_live_steer_target)
            && opt_eq(r.deferred, facts.deferred)
            && opt_eq(r.requires_inbound_ticket_bind, requires_inbound_ticket_bind)
            && opt_eq(
                r.has_reusable_implicit_for_ticket,
                facts.has_reusable_implicit_for_ticket,
            )
            && opt_eq(r.has_dependencies, facts.has_dependencies)
    })
    .map_err(|code| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            &format!("START_CONDITION_TABLE 规则冲突：{code}"),
        )
    })?
    .ok_or_else(|| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            "START_CONDITION_TABLE 无匹配规则（TABLE_NO_MATCH）。",
        )
    })?;

    Ok(TaskCreateDispatchPlan {
        task_kind_source: facts.task_kind_source,
        archive_source: archive_row.archive_source,
        persist_bug_ids_on_task: archive_row.persist_bug_ids_on_task,
        workspace_source: workspace_row.workspace_source,
        write_scope_policy: workspace_row.write_scope_policy,
        dependency_policy: dependency_row.policy,
        provider_source: provider_row.source,
        execution_owner: owner_row.execution_owner,
        ticket_binding: owner_row.ticket_binding,
        parent_binding: owner_row.parent_binding,
        start_condition: start_row.policy,
    })
}

pub fn evaluate_task_create_dispatch_plan(
    facts: TaskCreateDispatchFacts,
) -> Result<TaskCreateDispatchPlan, String> {
    evaluate_task_create_dispatch_plan_with_tables(facts, &TaskCreateDispatchTables::default())
}
