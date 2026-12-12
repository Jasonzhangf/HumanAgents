//! Single-level table-driven routing of kernel tool calls (`KERNEL_TOOL_DISPATCH_TABLE`).
//!
//! Eliminates two-level group routing, duplicate `ToolResult` wrapper closures, and untyped
//! `call.arguments.get(...).and_then(...)` extraction chains across all 61 kernel runtime tools.
use crate::KernelRuntime;
use ha_types::{FileChangeRecord, TaskSnapshot, ToolCall, ToolResult, DEFAULT_GLOBAL_PROJECT_ID};
use serde::{de::DeserializeOwned, Serialize};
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

#[derive(Clone, Copy)]
pub(super) struct ToolArgs<'a>(pub &'a BTreeMap<String, Value>);

impl<'a> ToolArgs<'a> {
    pub fn raw(&self, k: &str) -> Option<&'a Value> {
        self.0.get(k)
    }
    pub fn has_any(&self, keys: &[&str]) -> bool {
        keys.iter().any(|k| self.0.contains_key(*k))
    }
    pub fn str(&self, k: &str) -> Option<&'a str> {
        self.0.get(k).and_then(Value::as_str)
    }
    pub fn str_or(&self, k: &str, def: &'a str) -> &'a str {
        self.str(k).unwrap_or(def)
    }
    pub fn trimmed(&self, k: &str) -> Option<&'a str> {
        self.str(k).map(str::trim).filter(|s| !s.is_empty())
    }
    pub fn trimmed_or(&self, k: &str, def: &'a str) -> &'a str {
        self.trimmed(k).unwrap_or(def)
    }
    pub fn alias_str(&self, keys: &[&str]) -> Option<&'a str> {
        keys.iter().find_map(|k| self.str(k))
    }
    pub fn alias_trimmed(&self, keys: &[&str]) -> Option<&'a str> {
        keys.iter().find_map(|k| self.trimmed(k))
    }
    pub fn bool(&self, k: &str) -> Option<bool> {
        self.0.get(k).and_then(Value::as_bool)
    }
    pub fn bool_or(&self, k: &str, def: bool) -> bool {
        self.bool(k).unwrap_or(def)
    }
    pub fn alias_bool_or(&self, keys: &[&str], def: bool) -> bool {
        keys.iter().find_map(|k| self.bool(k)).unwrap_or(def)
    }
    pub fn u64(&self, k: &str) -> Option<u64> {
        self.0.get(k).and_then(Value::as_u64)
    }
    pub fn u64_or(&self, k: &str, def: u64) -> u64 {
        self.u64(k).unwrap_or(def)
    }
    pub fn alias_u64(&self, keys: &[&str]) -> Option<u64> {
        keys.iter().find_map(|k| self.u64(k))
    }
    pub fn str_vec(&self, k: &str) -> Vec<String> {
        self.0
            .get(k)
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
            .unwrap_or_default()
    }
    pub fn option_labels(&self, k: &str) -> Vec<String> {
        self.0
            .get(k)
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        item.as_str()
                            .or_else(|| item.get("label").and_then(Value::as_str))
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(String::from)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
    pub fn parse<T: DeserializeOwned>(&self, k: &str) -> Option<T> {
        self.0.get(k).and_then(|v| serde_json::from_value(v.clone()).ok())
    }
    pub fn parse_strict<T: DeserializeOwned>(&self, k: &str) -> Result<Option<T>, String> {
        match self.0.get(k) {
            Some(v) => serde_json::from_value(v.clone())
                .map(Some)
                .map_err(|e| format!("{k} 格式错误：{e}")),
            None => Ok(None),
        }
    }
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self.0).unwrap_or_default()
    }
}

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
                if p.is_empty() { DEFAULT_GLOBAL_PROJECT_ID } else { p }
            })
    }
}

pub(super) fn ok_json(val: impl Serialize) -> Result<String, String> {
    Ok(serde_json::to_string(&val).unwrap_or_else(|_| "{}".into()))
}

pub(super) type BoxToolFuture<'a> = Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>>;

#[derive(Clone, Copy)]
pub(super) enum KernelToolHandler {
    Sync(fn(&KernelToolCtx<'_>) -> Result<String, String>),
    Async(for<'a> fn(KernelToolCtx<'a>) -> BoxToolFuture<'a>),
}

use KernelToolHandler::{Async, Sync};

// @table:routes protocol=kernel_tool module=dispatch
const KERNEL_TOOL_DISPATCH_TABLE: &[(&str, KernelToolHandler)] = &[
    // Unified Swarm orchestration primitives (4 canonical + legacy aliases below)
    ("swarm.spawn", Async(task_create::op_task_create)),
    ("swarm.send", Async(escalation_comm::op_swarm_send)),
    ("swarm.list", Sync(context_memory::op_swarm_list)),
    ("swarm.read", Sync(context_memory::op_swarm_read)),
    // Task lifecycle, planning, review & turn end (9)
    ("task.create", Async(task_create::op_task_create)),
    ("task.inspect", Sync(task_mutate::op_task_inspect)),
    ("task.handoff", Sync(task_mutate::op_task_handoff)),
    ("task.resume", Sync(task_mutate::op_task_resume)),
    ("task.update", Async(task_mutate::op_task_update)),
    ("plan.update", Sync(task_mutate::op_plan_update)),
    ("task.close", Sync(task_close_turn::op_task_close)),
    ("review.write_report", Sync(task_close_turn::op_review_write_report)),
    ("turn.end", Sync(task_close_turn::op_turn_end)),
    // Ticket & Bug ERP (9)
    ("ticket.create", Async(ticket_bug::op_ticket_create)),
    ("ticket.list", Sync(ticket_bug::op_ticket_list)),
    ("ticket.update", Sync(ticket_bug::op_ticket_update)),
    ("ticket.resolve", Sync(ticket_bug::op_ticket_resolve)),
    ("ticket.reject", Sync(ticket_bug::op_ticket_reject)),
    ("bug.search", Sync(ticket_bug::op_bug_search)),
    ("bug.create", Sync(ticket_bug::op_bug_create)),
    ("bug.reopen", Sync(ticket_bug::op_bug_reopen)),
    ("bug.update", Sync(ticket_bug::op_bug_update)),
    // Patrol & timers (10)
    ("timer.schedule", Sync(patrol_timer::op_timer_schedule)),
    ("patrol.status", Sync(patrol_timer::op_patrol_status)),
    ("patrol.silence", Sync(patrol_timer::op_patrol_silence)),
    ("patrol.subscribe", Sync(patrol_timer::op_patrol_subscribe)),
    ("patrol.unsubscribe", Sync(patrol_timer::op_patrol_unsubscribe)),
    ("patrol.create", Sync(patrol_timer::op_patrol_create)),
    ("patrol.list", Sync(patrol_timer::op_patrol_list)),
    ("patrol.update", Sync(patrol_timer::op_patrol_update)),
    ("patrol.delete", Sync(patrol_timer::op_patrol_delete)),
    ("patrol.trigger", Sync(patrol_timer::op_patrol_trigger)),
    // Escalation, approval & inter-agent comm (10)
    ("qqbot.send", Async(escalation_comm::op_qqbot_send)),
    ("permission.request", Sync(escalation_comm::op_permission_request)),
    ("approval.approve", Async(escalation_comm::op_approval_decision)),
    ("approval.reject", Async(escalation_comm::op_approval_decision)),
    ("approval.escalate", Async(escalation_comm::op_approval_decision)),
    ("comm.inbox", Sync(escalation_comm::op_comm_inbox)),
    ("comm.send", Async(escalation_comm::op_comm_send)),
    ("user.reply", Sync(escalation_comm::op_user_reply)),
    ("ask.user", Sync(escalation_comm::op_ask_user)),
    ("ask.agent", Sync(escalation_comm::op_ask_agent)),
    // Context, checkpoints, inbox, workspace, policy & memory (14)
    ("scope.status", Sync(context_memory::op_scope_status)),
    ("policy.manage", Sync(context_memory::op_policy_manage)),
    ("inbox.list", Sync(context_memory::op_inbox_list)),
    ("inbox.claim", Sync(context_memory::op_inbox_claim)),
    ("inbox.complete", Sync(context_memory::op_inbox_complete)),
    ("board.read", Sync(context_memory::op_board_read)),
    ("session.list", Sync(context_memory::op_session_list)),
    ("checkpoint.search", Sync(context_memory::op_checkpoint_search)),
    ("checkpoint.edit", Sync(context_memory::op_checkpoint_edit)),
    ("checkpoint.prune", Sync(context_memory::op_checkpoint_prune)),
    ("checkpoint.read", Sync(context_memory::op_checkpoint_read)),
    ("workspace.create", Async(context_memory::op_workspace_create)),
    ("memory.commit_default", Sync(context_memory::op_memory_commit_default)),
    ("memory.propose_approval", Sync(context_memory::op_memory_propose_approval)),
    // Edge capabilities (9)
    ("web.search", Async(edge_tools::op_web_search)),
    ("web.fetch", Async(edge_tools::op_web_fetch)),
    ("remote.machines", Async(edge_tools::op_remote_machines)),
    ("remote.exec", Async(edge_tools::op_remote_exec)),
    ("node.upgrade", Async(edge_tools::op_node_upgrade)),
    ("browser.nodes", Async(edge_tools::op_browser_nodes)),
    ("browser.op", Async(edge_tools::op_browser_op)),
    ("browser.takeover", Async(edge_tools::op_browser_takeover)),
    ("vault.request_credential", Sync(edge_tools::op_vault_request_credential)),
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
        let (_, handler) = KERNEL_TOOL_DISPATCH_TABLE
            .iter()
            .find(|(tool, _)| *tool == call.name.as_str())?;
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
            args: ToolArgs(&call.arguments),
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
        for (name, _) in KERNEL_TOOL_DISPATCH_TABLE {
            assert!(
                dispatch_set.insert(*name),
                "duplicate tool `{name}` in KERNEL_TOOL_DISPATCH_TABLE"
            );
        }
        assert_eq!(
            contract_kernel, dispatch_set,
            "OPERATION_CONTRACT_TABLE (KernelRuntime) and KERNEL_TOOL_DISPATCH_TABLE must stay in 1:1 bijection"
        );
    }
}
