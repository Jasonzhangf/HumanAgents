//! Owns routing of kernel tool calls to runtime capability handlers.
//! `handle_kernel_tool` selects task, ticket/bug, patrol/timer, escalation/communication,
//! context/memory, or edge handlers; unrecognized calls return `None`.
//! Routes runtime effects while domain contracts and pure operators stay in their crates.
use crate::KernelRuntime;
use ha_types::{FileChangeRecord, TaskSnapshot, ToolCall};
use std::sync::Arc;

mod task;
mod ticket_bug;
mod patrol_timer;
mod escalation_comm;
mod context_memory;
mod edge_tools;

impl KernelRuntime {
    pub async fn handle_kernel_tool(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        call: &ToolCall,
        turn_file_changes: &[FileChangeRecord],
    ) -> Option<ha_types::ToolResult> {
        match call.name.as_str() {
            "task.create" | "task.handoff" | "task.resume" | "task.update" | "task.close"
            | "task.inspect" | "plan.update" | "review.write_report" | "turn.end" => {
                self.handle_task_tool(task_id, snap, holder, call, turn_file_changes).await
            }
            "ticket.create" | "ticket.list" | "ticket.update" | "ticket.resolve" | "ticket.reject"
            | "bug.search" | "bug.create" | "bug.reopen" | "bug.update" => {
                self.handle_ticket_bug_tool(task_id, snap, holder, call).await
            }
            "timer.schedule" | "patrol.status" | "patrol.subscribe" | "patrol.unsubscribe"
            | "patrol.create" | "patrol.list" | "patrol.update" | "patrol.delete"
            | "patrol.trigger" | "patrol.silence" => {
                self.handle_patrol_timer_tool(task_id, snap, holder, call).await
            }
            "permission.request" | "approval.approve" | "approval.reject" | "approval.escalate"
            | "ask.user" | "ask.agent" | "comm.inbox" | "comm.send" | "qqbot.send" => {
                self.handle_escalation_comm_tool(task_id, snap, holder, call).await
            }
            "scope.status" | "board.read" | "session.list" | "checkpoint.search"
            | "inbox.list" | "inbox.claim" | "inbox.complete"
            | "checkpoint.edit" | "checkpoint.prune" | "checkpoint.read"
            | "memory.commit_default" | "memory.propose_approval" | "workspace.create" => {
                self.handle_context_memory_tool(task_id, snap, holder, call).await
            }
            "web.search" | "web.fetch" | "remote.machines" | "remote.exec" | "node.upgrade"
            | "browser.nodes" | "browser.op" | "browser.takeover" | "vault.request_credential" => {
                self.handle_edge_tools_tool(task_id, snap, holder, call).await
            }
            _ => None,
        }
    }
}
