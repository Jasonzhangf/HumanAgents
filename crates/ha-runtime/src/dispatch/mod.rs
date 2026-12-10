//! Owns table-driven routing of kernel tool calls to runtime capability handlers.
//! `handle_kernel_tool` looks up `call.name` in static `KERNEL_TOOL_ROUTES` and dispatches to
//! the owning domain group; unrecognized calls return `None`.
use crate::KernelRuntime;
use ha_types::{FileChangeRecord, TaskSnapshot, ToolCall};
use std::sync::Arc;

mod context_memory;
mod edge_tools;
mod escalation_comm;
mod patrol_timer;
mod task;
mod ticket_bug;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KernelToolGroup {
    Task,
    TicketBug,
    PatrolTimer,
    EscalationComm,
    ContextMemory,
    EdgeTools,
}

// @table:routes protocol=kernel_tool module=dispatch
const KERNEL_TOOL_ROUTES: &[(&str, KernelToolGroup)] = &[
    // Task lifecycle & planning
    ("task.create", KernelToolGroup::Task),
    ("task.handoff", KernelToolGroup::Task),
    ("task.resume", KernelToolGroup::Task),
    ("task.update", KernelToolGroup::Task),
    ("task.close", KernelToolGroup::Task),
    ("task.inspect", KernelToolGroup::Task),
    ("plan.update", KernelToolGroup::Task),
    ("review.write_report", KernelToolGroup::Task),
    ("turn.end", KernelToolGroup::Task),
    // Ticket & Bug ERP
    ("ticket.create", KernelToolGroup::TicketBug),
    ("ticket.list", KernelToolGroup::TicketBug),
    ("ticket.update", KernelToolGroup::TicketBug),
    ("ticket.resolve", KernelToolGroup::TicketBug),
    ("ticket.reject", KernelToolGroup::TicketBug),
    ("bug.search", KernelToolGroup::TicketBug),
    ("bug.create", KernelToolGroup::TicketBug),
    ("bug.reopen", KernelToolGroup::TicketBug),
    ("bug.update", KernelToolGroup::TicketBug),
    // Patrol & timers
    ("timer.schedule", KernelToolGroup::PatrolTimer),
    ("patrol.status", KernelToolGroup::PatrolTimer),
    ("patrol.subscribe", KernelToolGroup::PatrolTimer),
    ("patrol.unsubscribe", KernelToolGroup::PatrolTimer),
    ("patrol.create", KernelToolGroup::PatrolTimer),
    ("patrol.list", KernelToolGroup::PatrolTimer),
    ("patrol.update", KernelToolGroup::PatrolTimer),
    ("patrol.delete", KernelToolGroup::PatrolTimer),
    ("patrol.trigger", KernelToolGroup::PatrolTimer),
    ("patrol.silence", KernelToolGroup::PatrolTimer),
    // Escalation & communication
    ("permission.request", KernelToolGroup::EscalationComm),
    ("approval.approve", KernelToolGroup::EscalationComm),
    ("approval.reject", KernelToolGroup::EscalationComm),
    ("approval.escalate", KernelToolGroup::EscalationComm),
    ("user.reply", KernelToolGroup::EscalationComm),
    ("ask.user", KernelToolGroup::EscalationComm),
    ("ask.agent", KernelToolGroup::EscalationComm),
    ("comm.inbox", KernelToolGroup::EscalationComm),
    ("comm.send", KernelToolGroup::EscalationComm),
    ("qqbot.send", KernelToolGroup::EscalationComm),
    // Context, checkpoints, inbox & memory
    ("scope.status", KernelToolGroup::ContextMemory),
    ("policy.manage", KernelToolGroup::ContextMemory),
    ("board.read", KernelToolGroup::ContextMemory),
    ("session.list", KernelToolGroup::ContextMemory),
    ("checkpoint.search", KernelToolGroup::ContextMemory),
    ("inbox.list", KernelToolGroup::ContextMemory),
    ("inbox.claim", KernelToolGroup::ContextMemory),
    ("inbox.complete", KernelToolGroup::ContextMemory),
    ("checkpoint.edit", KernelToolGroup::ContextMemory),
    ("checkpoint.prune", KernelToolGroup::ContextMemory),
    ("checkpoint.read", KernelToolGroup::ContextMemory),
    ("memory.commit_default", KernelToolGroup::ContextMemory),
    ("memory.propose_approval", KernelToolGroup::ContextMemory),
    ("workspace.create", KernelToolGroup::ContextMemory),
    // Edge capabilities (web, remote, browser, vault)
    ("web.search", KernelToolGroup::EdgeTools),
    ("web.fetch", KernelToolGroup::EdgeTools),
    ("remote.machines", KernelToolGroup::EdgeTools),
    ("remote.exec", KernelToolGroup::EdgeTools),
    ("node.upgrade", KernelToolGroup::EdgeTools),
    ("browser.nodes", KernelToolGroup::EdgeTools),
    ("browser.op", KernelToolGroup::EdgeTools),
    ("browser.takeover", KernelToolGroup::EdgeTools),
    ("vault.request_credential", KernelToolGroup::EdgeTools),
];

fn lookup_kernel_tool_group(name: &str) -> Option<KernelToolGroup> {
    KERNEL_TOOL_ROUTES
        .iter()
        .find(|(tool, _)| *tool == name)
        .map(|(_, group)| *group)
}

impl KernelRuntime {
    pub async fn handle_kernel_tool(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        call: &ToolCall,
        turn_file_changes: &[FileChangeRecord],
    ) -> Option<ha_types::ToolResult> {
        match lookup_kernel_tool_group(call.name.as_str())? {
            KernelToolGroup::Task => {
                self.handle_task_tool(task_id, snap, holder, call, turn_file_changes)
                    .await
            }
            KernelToolGroup::TicketBug => {
                self.handle_ticket_bug_tool(task_id, snap, holder, call)
                    .await
            }
            KernelToolGroup::PatrolTimer => {
                self.handle_patrol_timer_tool(task_id, snap, holder, call)
                    .await
            }
            KernelToolGroup::EscalationComm => {
                self.handle_escalation_comm_tool(task_id, snap, holder, call)
                    .await
            }
            KernelToolGroup::ContextMemory => {
                self.handle_context_memory_tool(task_id, snap, holder, call)
                    .await
            }
            KernelToolGroup::EdgeTools => {
                self.handle_edge_tools_tool(task_id, snap, holder, call)
                    .await
            }
        }
    }
}
