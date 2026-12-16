//! Single-level table-driven routing of kernel tool calls (`KERNEL_TOOL_DISPATCH_TABLE`).
//!
//! Eliminates two-level group routing, duplicate `ToolResult` wrapper closures, and untyped
//! `call.arguments.get(...).and_then(...)` extraction chains across all 61 kernel runtime tools.
use crate::KernelRuntime;
use ha_types::{FileChangeRecord, TaskSnapshot, ToolCall, ToolResult, DEFAULT_GLOBAL_PROJECT_ID};
use serde::Serialize;
use serde_json::Value;
use std::{collections::BTreeMap, future::Future, pin::Pin, sync::Arc};

mod context_memory;
mod edge_tools;
mod escalation_comm;
mod patrol_timer;
#[path = "task/close_turn.rs"]
mod task_close_turn;
#[path = "task/create.rs"]
mod task_create;
#[path = "task/mutate.rs"]
mod task_mutate;
mod ticket_bug;

pub(super) type ToolArgs<'a> = ha_types::JsonOpArgs<'a, BTreeMap<String, Value>>;

#[derive(Clone, Copy)]
pub(super) struct KernelToolCtx<'a> {
    pub rt: &'a Arc<KernelRuntime>,
    pub task_id: &'a str,
    pub snap: &'a TaskSnapshot,
    pub holder: &'a str,
    pub call: &'a ToolCall,
    pub args: ToolArgs<'a>,
    pub turn_file_changes: &'a [FileChangeRecord],
}

impl<'a> KernelToolCtx<'a> {
    pub fn caller_project_id(&self) -> &'a str {
        self.snap
            .project_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                let p = ha_types::project_id_from_agent_key(self.holder);
                if p.is_empty() {
                    DEFAULT_GLOBAL_PROJECT_ID
                } else {
                    p
                }
            })
    }
}

pub(super) fn ok_json(val: impl Serialize) -> Result<String, String> {
    Ok(serde_json::to_string(&val).unwrap_or_else(|_| "{}".into()))
}

pub(super) type BoxToolFuture<'a> =
    Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>>;

#[derive(Clone, Copy)]
pub(super) enum KernelToolHandler {
    Sync(fn(&KernelToolCtx<'_>) -> Result<String, String>),
    Async(for<'a> fn(KernelToolCtx<'a>) -> BoxToolFuture<'a>),
}

use KernelToolHandler::{Async, Sync};

#[derive(Clone, Copy)]
struct KernelToolRouteRow {
    pub tool: &'static str,
    pub guard: &'static str,
    pub handler: KernelToolHandler,
}

const fn kt_row(
    tool: &'static str,
    guard: &'static str,
    handler: KernelToolHandler,
) -> KernelToolRouteRow {
    KernelToolRouteRow {
        tool,
        guard,
        handler,
    }
}

// @table:routes protocol=kernel_tool module=dispatch
const KERNEL_TOOL_DISPATCH_TABLE: &[KernelToolRouteRow] = &[
    // Unified Swarm orchestration primitives (4 canonical + legacy aliases below)
    kt_row(
        "swarm.spawn",
        "explicit_or_ceo_target_only",
        Async(task_create::op_task_create),
    ),
    kt_row(
        "swarm.send",
        "explicit_coalesce_only",
        Async(escalation_comm::op_swarm_send),
    ),
    kt_row(
        "swarm.list",
        "readonly_query",
        Sync(context_memory::op_swarm_list),
    ),
    kt_row(
        "swarm.read",
        "scoped_read",
        Sync(context_memory::op_swarm_read),
    ),
    kt_row(
        "swarm.post",
        "explicit_coalesce_only",
        Sync(context_memory::op_swarm_post),
    ),
    kt_row(
        "board.post",
        "explicit_coalesce_only",
        Sync(context_memory::op_swarm_post),
    ),
    kt_row(
        "swarm.board",
        "readonly_query",
        Sync(context_memory::op_swarm_board),
    ),
    kt_row(
        "board.messages",
        "readonly_query",
        Sync(context_memory::op_swarm_board),
    ),
    kt_row(
        "swarm.model",
        "non_closed_only",
        Sync(context_memory::op_swarm_model),
    ),
    // Task lifecycle, planning, review & turn end (9)
    kt_row(
        "task.create",
        "explicit_or_ceo_target_only",
        Async(task_create::op_task_create),
    ),
    kt_row(
        "task.inspect",
        "scoped_read",
        Sync(task_mutate::op_task_inspect),
    ),
    kt_row(
        "task.handoff",
        "owner_epoch_cas",
        Sync(task_mutate::op_task_handoff),
    ),
    kt_row(
        "task.resume",
        "live_or_paused_only",
        Sync(task_mutate::op_task_resume),
    ),
    kt_row(
        "task.update",
        "non_closed_only",
        Async(task_mutate::op_task_update),
    ),
    kt_row(
        "task.accept",
        "manager_current_delivery_only",
        Sync(task_mutate::op_task_accept),
    ),
    kt_row(
        "task.reject",
        "manager_current_delivery_only",
        Sync(task_mutate::op_task_reject),
    ),
    kt_row(
        "plan.update",
        "live_task_only",
        Sync(task_mutate::op_plan_update),
    ),
    kt_row(
        "task.close",
        "no_live_subtasks",
        Sync(task_close_turn::op_task_close),
    ),
    kt_row(
        "review.write_report",
        "review_md_contract",
        Sync(task_close_turn::op_review_write_report),
    ),
    kt_row(
        "turn.end",
        "turn_end_authority_conservation",
        Sync(task_close_turn::op_turn_end),
    ),
    // Ticket & Bug ERP (9)
    kt_row(
        "ticket.create",
        "project_scoped",
        Async(ticket_bug::op_ticket_create),
    ),
    kt_row(
        "ticket.list",
        "readonly_query",
        Sync(ticket_bug::op_ticket_list),
    ),
    kt_row(
        "ticket.update",
        "ticket_holder_only",
        Sync(ticket_bug::op_ticket_update),
    ),
    kt_row(
        "ticket.resolve",
        "ticket_resolve_guard",
        Sync(ticket_bug::op_ticket_resolve),
    ),
    kt_row(
        "ticket.reject",
        "active_ticket_only",
        Sync(ticket_bug::op_ticket_reject),
    ),
    kt_row(
        "bug.search",
        "readonly_query",
        Sync(ticket_bug::op_bug_search),
    ),
    kt_row(
        "bug.create",
        "project_scoped",
        Sync(ticket_bug::op_bug_create),
    ),
    kt_row(
        "bug.reopen",
        "clears_stale_resolution",
        Sync(ticket_bug::op_bug_reopen),
    ),
    kt_row(
        "bug.update",
        "no_active_tickets_on_close",
        Sync(ticket_bug::op_bug_update),
    ),
    // Patrol & timers (10)
    kt_row(
        "timer.schedule",
        "bounded_timer",
        Sync(patrol_timer::op_timer_schedule),
    ),
    kt_row(
        "patrol.status",
        "readonly_query",
        Sync(patrol_timer::op_patrol_status),
    ),
    kt_row(
        "patrol.silence",
        "extend_only_min_300s",
        Sync(patrol_timer::op_patrol_silence),
    ),
    kt_row(
        "patrol.subscribe",
        "project_scoped",
        Sync(patrol_timer::op_patrol_subscribe),
    ),
    kt_row(
        "patrol.unsubscribe",
        "project_scoped",
        Sync(patrol_timer::op_patrol_unsubscribe),
    ),
    kt_row(
        "patrol.create",
        "project_scoped",
        Sync(patrol_timer::op_patrol_create),
    ),
    kt_row(
        "patrol.list",
        "readonly_query",
        Sync(patrol_timer::op_patrol_list),
    ),
    kt_row(
        "patrol.update",
        "project_scoped",
        Sync(patrol_timer::op_patrol_update),
    ),
    kt_row(
        "patrol.delete",
        "project_scoped",
        Sync(patrol_timer::op_patrol_delete),
    ),
    kt_row(
        "patrol.trigger",
        "patrol_fsm_gate",
        Sync(patrol_timer::op_patrol_trigger),
    ),
    // Escalation, approval & inter-agent comm (10)
    kt_row(
        "qqbot.send",
        "configured_channel_only",
        Async(escalation_comm::op_qqbot_send),
    ),
    kt_row(
        "permission.request",
        "routes_to_explicit_or_human",
        Sync(escalation_comm::op_permission_request),
    ),
    kt_row(
        "approval.approve",
        "human_channel_for_human_only",
        Async(escalation_comm::op_approval_decision),
    ),
    kt_row(
        "approval.reject",
        "preserves_contract_for_manager",
        Async(escalation_comm::op_approval_decision),
    ),
    kt_row(
        "approval.escalate",
        "requires_existing_approval",
        Async(escalation_comm::op_approval_decision),
    ),
    kt_row(
        "comm.inbox",
        "readonly_query",
        Sync(escalation_comm::op_comm_inbox),
    ),
    kt_row(
        "comm.send",
        "explicit_coalesce_only",
        Async(escalation_comm::op_comm_send),
    ),
    kt_row(
        "user.reply",
        "same_channel_reply",
        Sync(escalation_comm::op_user_reply),
    ),
    kt_row(
        "ask.user",
        "active_ceo_node_only",
        Sync(escalation_comm::op_ask_user),
    ),
    kt_row(
        "ask.agent",
        "routes_to_creator_only",
        Sync(escalation_comm::op_ask_agent),
    ),
    // Context, checkpoints, inbox, workspace, policy & memory (14)
    kt_row(
        "scope.status",
        "readonly_query",
        Sync(context_memory::op_scope_status),
    ),
    kt_row(
        "policy.manage",
        "explicit_or_ceo_policy",
        Sync(context_memory::op_policy_manage),
    ),
    kt_row(
        "inbox.list",
        "readonly_query",
        Sync(context_memory::op_inbox_list),
    ),
    kt_row(
        "inbox.claim",
        "inbox_fsm_claim",
        Sync(context_memory::op_inbox_claim),
    ),
    kt_row(
        "inbox.complete",
        "inbox_fsm_complete",
        Sync(context_memory::op_inbox_complete),
    ),
    kt_row(
        "board.read",
        "readonly_query",
        Sync(context_memory::op_board_read),
    ),
    kt_row(
        "session.list",
        "readonly_query",
        Sync(context_memory::op_session_list),
    ),
    kt_row(
        "checkpoint.search",
        "readonly_query",
        Sync(context_memory::op_checkpoint_search),
    ),
    kt_row(
        "checkpoint.edit",
        "active_task_only",
        Sync(context_memory::op_checkpoint_edit),
    ),
    kt_row(
        "checkpoint.prune",
        "active_task_only",
        Sync(context_memory::op_checkpoint_prune),
    ),
    kt_row(
        "checkpoint.read",
        "scoped_read",
        Sync(context_memory::op_checkpoint_read),
    ),
    kt_row(
        "workspace.create",
        "explicit_project_registration",
        Async(context_memory::op_workspace_create),
    ),
    kt_row(
        "memory.commit_default",
        "memory_root_only",
        Sync(context_memory::op_memory_commit_default),
    ),
    kt_row(
        "memory.propose_approval",
        "human_approve_required",
        Sync(context_memory::op_memory_propose_approval),
    ),
    // Edge capabilities (9)
    kt_row(
        "web.search",
        "non_blocking_side_branch",
        Async(edge_tools::op_web_search),
    ),
    kt_row(
        "web.fetch",
        "non_blocking_side_branch",
        Async(edge_tools::op_web_fetch),
    ),
    kt_row(
        "remote.machines",
        "readonly_cluster_query",
        Async(edge_tools::op_remote_machines),
    ),
    kt_row(
        "remote.exec",
        "zterm_credential_and_safety",
        Async(edge_tools::op_remote_exec),
    ),
    kt_row(
        "node.upgrade",
        "cluster_ota_only",
        Async(edge_tools::op_node_upgrade),
    ),
    kt_row(
        "browser.nodes",
        "readonly_query",
        Async(edge_tools::op_browser_nodes),
    ),
    kt_row(
        "browser.op",
        "arbitrator_agent_active",
        Async(edge_tools::op_browser_op),
    ),
    kt_row(
        "browser.takeover",
        "arbitrator_human_handoff",
        Async(edge_tools::op_browser_takeover),
    ),
    kt_row(
        "vault.request_credential",
        "explicit_only",
        Sync(edge_tools::op_vault_request_credential),
    ),
];

impl KernelRuntime {
    pub async fn handle_kernel_tool(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        call: &ToolCall,
        turn_file_changes: &[FileChangeRecord],
    ) -> Option<ToolResult> {
        let row = KERNEL_TOOL_DISPATCH_TABLE
            .iter()
            .find(|r| r.tool == call.name.as_str())?;
        if row.guard.is_empty() {
            return Some(ToolResult {
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                ok: false,
                output: format!("kernel tool `{}` missing guard", row.tool),
                semantic: None,
            });
        }
        let handler = &row.handler;
        if let Err(msg) = ha_config::validate_kernel_tool_args(&call.name, &call.arguments) {
            return Some(ToolResult {
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                ok: false,
                output: msg,
                semantic: None,
            });
        }
        let ctx = KernelToolCtx {
            rt: self,
            task_id,
            snap,
            holder,
            call,
            args: ha_types::JsonOpArgs(&call.arguments),
            turn_file_changes,
        };
        let outcome = match *handler {
            Sync(f) => f(&ctx),
            Async(f) => f(ctx).await,
        };
        let (ok, output) = match outcome {
            Ok(out) => (true, out),
            Err(msg) => (false, msg),
        };
        Some(ToolResult {
            call_id: call.call_id.clone(),
            name: call.name.clone(),
            ok,
            output,
            semantic: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{OpBackend, OPERATION_CONTRACT_TABLE};
    use std::collections::BTreeSet;

    #[test]
    fn kernel_tool_dispatch_table_matches_operation_contract_bijection() {
        let contract_kernel: BTreeSet<&str> = OPERATION_CONTRACT_TABLE
            .iter()
            .filter(|r| r.backend == OpBackend::KernelRuntime)
            .flat_map(|r| std::iter::once(r.name).chain(r.aliases.iter().copied()))
            .collect();
        let mut dispatch_set = BTreeSet::new();
        for row in KERNEL_TOOL_DISPATCH_TABLE {
            assert!(
                dispatch_set.insert(row.tool),
                "duplicate tool `{}` in KERNEL_TOOL_DISPATCH_TABLE",
                row.tool
            );
            let contract = ha_config::lookup_op_contract(row.tool)
                .unwrap_or_else(|| panic!("missing op contract for `{}`", row.tool));
            assert_eq!(
                row.guard, contract.permission.guard,
                "guard mismatch on kernel tool `{}`",
                row.tool
            );
        }
        assert_eq!(
            contract_kernel, dispatch_set,
            "OPERATION_CONTRACT_TABLE (KernelRuntime) and KERNEL_TOOL_DISPATCH_TABLE must stay in 1:1 bijection"
        );
    }
}
