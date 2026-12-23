//! Ontology-bound `Catalog::bind` routing for all 69 kernel tool calls (`KERNEL_TOOL_DISPATCH_TABLE`).
//!
//! Compile-time checked via `pipeline_runtime::catalog::checked` and bound once against
//! `ha_config::ha_ontology()` via `Catalog::bind`, eliminating `enum KernelToolHandler`
//! and linear dispatch scans while guaranteeing 1:1 bijection with `OPERATION_CONTRACT_TABLE`.

use crate::KernelRuntime;
use ha_types::{FileChangeRecord, TaskSnapshot, ToolCall, ToolResult, DEFAULT_GLOBAL_PROJECT_ID};
use pipeline_runtime::catalog::{checked, Catalog, Operation};
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, OnceLock},
};

mod args;
mod context_memory;
mod edge_tools;
mod escalation_comm;
mod mcp_tools;
mod patrol_timer;
#[path = "task/close_turn.rs"]
mod task_close_turn;
#[path = "task/create.rs"]
mod task_create;
#[path = "task/mutate.rs"]
mod task_mutate;
mod tech_master_evolution;
mod ticket_bug;

pub(crate) use args::{
    err_outcome, err_text, ok_payload, ok_payload as ok_json, ok_text, DispatchArgs,
    DispatchArgsExt,
};

#[derive(Clone, Copy)]
pub(crate) struct KernelToolCtx<'a> {
    pub rt: &'a Arc<KernelRuntime>,
    pub task_id: &'a str,
    pub snap: &'a TaskSnapshot,
    pub holder: &'a str,
    pub call: &'a ToolCall,
    pub args: DispatchArgs<'a>,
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

pub(super) type BoxToolFuture<'a> =
    Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>>;

pub struct KernelToolCall {
    pub rt: Arc<KernelRuntime>,
    pub task_id: String,
    pub snap: TaskSnapshot,
    pub holder: String,
    pub call: ToolCall,
    pub turn_file_changes: Vec<FileChangeRecord>,
}

pub enum KernelToolOutcome {
    Ready(Result<String, String>),
    Future(Pin<Box<dyn Future<Output = Result<String, String>> + Send>>),
}

macro_rules! sync_tool {
    ($f:path) => {{
        fn invoke(c: KernelToolCall) -> KernelToolOutcome {
            let ctx = KernelToolCtx {
                rt: &c.rt,
                task_id: &c.task_id,
                snap: &c.snap,
                holder: &c.holder,
                call: &c.call,
                args: ha_config::JsonOpArgs(&c.call.arguments),
                turn_file_changes: &c.turn_file_changes,
            };
            KernelToolOutcome::Ready($f(&ctx))
        }
        invoke
    }};
}

macro_rules! async_tool {
    ($f:path) => {{
        fn invoke(c: KernelToolCall) -> KernelToolOutcome {
            KernelToolOutcome::Future(Box::pin(async move {
                let ctx = KernelToolCtx {
                    rt: &c.rt,
                    task_id: &c.task_id,
                    snap: &c.snap,
                    holder: &c.holder,
                    call: &c.call,
                    args: ha_config::JsonOpArgs(&c.call.arguments),
                    turn_file_changes: &c.turn_file_changes,
                };
                $f(ctx).await
            }))
        }
        invoke
    }};
}

const fn kt_op(
    tool: &'static str,
    object: &'static str,
    via: Option<(&'static str, &'static str, &'static str)>,
    guard: &'static str,
    chip: fn(KernelToolCall) -> KernelToolOutcome,
) -> Operation<KernelToolCall, KernelToolOutcome> {
    Operation::new(tool, &[], object, via, guard, chip)
}

// @table:routes protocol=kernel_tool module=dispatch
pub const KERNEL_TOOL_DISPATCH_TABLE: &[Operation<KernelToolCall, KernelToolOutcome>] = checked(&[
    // Layer-1 / Layer-2 Meta-Tool Bridge (2)
    kt_op("tool.help", "RuntimeGovernanceState", None, "readonly_query", sync_tool!(context_memory::op_tool_help)),
    kt_op("tool.call", "RuntimeGovernanceState", None, "meta_tool_unwrap", sync_tool!(context_memory::op_tool_call_fallback)),
    // Unified Swarm orchestration primitives (9)
    kt_op("swarm.spawn", "Task", Some(("Task", "spawns", "downward")), "explicit_or_ceo_target_only", async_tool!(task_create::op_task_create)),
    kt_op("swarm.send", "InboxItem", None, "explicit_coalesce_only", async_tool!(escalation_comm::op_swarm_send)),
    kt_op("swarm.list", "Task", None, "readonly_query", sync_tool!(context_memory::op_swarm_list)),
    kt_op("swarm.read", "Task", None, "scoped_read", sync_tool!(context_memory::op_swarm_read)),
    kt_op("swarm.post", "Board", Some(("Task", "projects_to", "downward")), "explicit_coalesce_only", sync_tool!(context_memory::op_swarm_post)),
    kt_op("board.post", "Board", Some(("Task", "projects_to", "downward")), "explicit_coalesce_only", sync_tool!(context_memory::op_swarm_post)),
    kt_op("swarm.board", "Board", Some(("Task", "projects_to", "downward")), "readonly_query", sync_tool!(context_memory::op_swarm_board)),
    kt_op("board.messages", "Board", Some(("Task", "projects_to", "downward")), "readonly_query", sync_tool!(context_memory::op_swarm_board)),
    kt_op("swarm.model", "Task", None, "non_closed_only", sync_tool!(context_memory::op_swarm_model)),
    kt_op("swarm.rewire", "Task", None, "non_closed_only", sync_tool!(task_mutate::op_swarm_rewire)),
    kt_op("swarm.stop", "Task", None, "live_task_only", async_tool!(task_mutate::op_swarm_stop)),
    // Task lifecycle, planning, review & turn end (11)
    kt_op("task.create", "Task", Some(("Task", "spawns", "downward")), "explicit_or_ceo_target_only", async_tool!(task_create::op_task_create)),
    kt_op("task.inspect", "Task", None, "scoped_read", sync_tool!(task_mutate::op_task_inspect)),
    kt_op("task.handoff", "Task", None, "owner_epoch_cas", sync_tool!(task_mutate::op_task_handoff)),
    kt_op("task.resume", "Task", None, "live_or_paused_only", sync_tool!(task_mutate::op_task_resume)),
    kt_op("task.update", "Task", None, "non_closed_only", async_tool!(task_mutate::op_task_update)),
    kt_op("task.set_title", "Task", None, "non_closed_only", async_tool!(task_mutate::op_task_set_title)),
    kt_op("task.accept", "Task", None, "manager_current_delivery_only", sync_tool!(task_mutate::op_task_accept)),
    kt_op("task.reject", "Task", None, "manager_current_delivery_only", sync_tool!(task_mutate::op_task_reject)),
    kt_op("plan.update", "Task", None, "live_task_only", sync_tool!(task_mutate::op_plan_update)),
    kt_op("task.close", "Task", None, "no_live_subtasks", sync_tool!(task_close_turn::op_task_close)),
    kt_op("review.write_report", "ReviewReceipt", Some(("Task", "evidences", "downward")), "review_md_contract", sync_tool!(task_close_turn::op_review_write_report)),
    kt_op("turn.end", "Turn", Some(("Task", "executes", "downward")), "turn_end_authority_conservation", sync_tool!(task_close_turn::op_turn_end)),
    kt_op("vdag.exec", "Turn", Some(("Task", "executes", "downward")), "turn_end_authority_conservation", async_tool!(KernelRuntime::op_vdag_exec_entry)),
    // Ticket & Bug ERP (9)
    kt_op("ticket.create", "Ticket", Some(("Workspace", "scopes", "downward")), "project_scoped", async_tool!(ticket_bug::op_ticket_create)),
    kt_op("ticket.list", "Ticket", None, "readonly_query", sync_tool!(ticket_bug::op_ticket_list)),
    kt_op("ticket.update", "Ticket", None, "ticket_holder_only", sync_tool!(ticket_bug::op_ticket_update)),
    kt_op("ticket.resolve", "Ticket", None, "ticket_resolve_guard", sync_tool!(ticket_bug::op_ticket_resolve)),
    kt_op("ticket.reject", "Ticket", None, "active_ticket_only", sync_tool!(ticket_bug::op_ticket_reject)),
    kt_op("bug.search", "Bug", None, "readonly_query", sync_tool!(ticket_bug::op_bug_search)),
    kt_op("bug.create", "Bug", Some(("Workspace", "scopes", "downward")), "project_scoped", sync_tool!(ticket_bug::op_bug_create)),
    kt_op("bug.reopen", "Bug", None, "clears_stale_resolution", sync_tool!(ticket_bug::op_bug_reopen)),
    kt_op("bug.update", "Bug", None, "no_active_tickets_on_close", sync_tool!(ticket_bug::op_bug_update)),
    // Patrol, timers & managed async exec (12)
    kt_op("timer.schedule", "PendingTimer", None, "bounded_timer", sync_tool!(patrol_timer::op_timer_schedule)),
    kt_op("exec.status", "ManagedExecJob", None, "scoped_read", sync_tool!(crate::managed_exec::op_exec_status)),
    kt_op("exec.cancel", "ManagedExecJob", None, "live_task_only", sync_tool!(crate::managed_exec::op_exec_cancel)),
    kt_op("exec.set_timeout", "ManagedExecJob", None, "live_task_only", sync_tool!(crate::managed_exec::op_exec_set_timeout)),
    kt_op("patrol.status", "PatrolEvent", None, "readonly_query", sync_tool!(patrol_timer::op_patrol_status)),
    kt_op("patrol.silence", "PatrolEvent", None, "extend_only_min_300s", sync_tool!(patrol_timer::op_patrol_silence)),
    kt_op("patrol.subscribe", "PatrolJob", None, "project_scoped", sync_tool!(patrol_timer::op_patrol_subscribe)),
    kt_op("patrol.unsubscribe", "PatrolJob", None, "project_scoped", sync_tool!(patrol_timer::op_patrol_unsubscribe)),
    kt_op("patrol.create", "PatrolJob", None, "project_scoped", sync_tool!(patrol_timer::op_patrol_create)),
    kt_op("patrol.list", "PatrolJob", None, "readonly_query", sync_tool!(patrol_timer::op_patrol_list)),
    kt_op("patrol.update", "PatrolJob", None, "project_scoped", sync_tool!(patrol_timer::op_patrol_update)),
    kt_op("patrol.delete", "PatrolJob", None, "project_scoped", sync_tool!(patrol_timer::op_patrol_delete)),
    kt_op("patrol.trigger", "PatrolJob", None, "patrol_fsm_gate", sync_tool!(patrol_timer::op_patrol_trigger)),
    // Escalation, approval & inter-agent comm (10)
    kt_op("qqbot.send", "Gateway", None, "configured_channel_only", async_tool!(escalation_comm::op_qqbot_send)),
    kt_op("permission.request", "Approval", Some(("Task", "requests", "upward")), "routes_to_explicit_or_human", sync_tool!(escalation_comm::op_permission_request)),
    kt_op("approval.approve", "Approval", Some(("Task", "requests", "upward")), "human_channel_for_human_only", async_tool!(escalation_comm::op_approval_decision)),
    kt_op("approval.reject", "Approval", Some(("Task", "requests", "upward")), "preserves_contract_for_manager", async_tool!(escalation_comm::op_approval_decision)),
    kt_op("approval.escalate", "Approval", Some(("Task", "requests", "upward")), "requires_existing_approval", async_tool!(escalation_comm::op_approval_decision)),
    kt_op("comm.inbox", "InboxItem", None, "readonly_query", sync_tool!(escalation_comm::op_comm_inbox)),
    kt_op("comm.send", "InboxItem", None, "explicit_coalesce_only", async_tool!(escalation_comm::op_comm_send)),
    kt_op("user.reply", "Task", None, "same_channel_reply", sync_tool!(escalation_comm::op_user_reply)),
    kt_op("user.present", "Task", None, "same_channel_reply", sync_tool!(escalation_comm::op_user_present)),
    kt_op("ask.user", "Approval", Some(("Task", "requests", "upward")), "active_ceo_node_only", sync_tool!(escalation_comm::op_ask_user)),
    kt_op("ask.agent", "Approval", Some(("Task", "requests", "upward")), "routes_to_creator_only", sync_tool!(escalation_comm::op_ask_agent)),
    // Context, checkpoints, inbox, workspace, policy & memory (14)
    kt_op("scope.status", "Workspace", None, "readonly_query", sync_tool!(context_memory::op_scope_status)),
    kt_op("policy.manage", "RuntimeGovernanceState", None, "explicit_or_ceo_policy", sync_tool!(context_memory::op_policy_manage)),
    kt_op("inbox.list", "InboxItem", None, "readonly_query", sync_tool!(context_memory::op_inbox_list)),
    kt_op("inbox.claim", "InboxItem", None, "inbox_fsm_claim", sync_tool!(context_memory::op_inbox_claim)),
    kt_op("inbox.complete", "InboxItem", None, "inbox_fsm_complete", sync_tool!(context_memory::op_inbox_complete)),
    kt_op("board.read", "Board", Some(("Task", "projects_to", "downward")), "readonly_query", sync_tool!(context_memory::op_board_read)),
    kt_op("session.list", "Task", None, "readonly_query", sync_tool!(context_memory::op_session_list)),
    kt_op("checkpoint.search", "Task", None, "readonly_query", sync_tool!(context_memory::op_checkpoint_search)),
    kt_op("checkpoint.edit", "Task", None, "active_task_only", sync_tool!(context_memory::op_checkpoint_edit)),
    kt_op("checkpoint.prune", "Task", None, "active_task_only", sync_tool!(context_memory::op_checkpoint_prune)),
    kt_op("checkpoint.read", "Task", None, "scoped_read", sync_tool!(context_memory::op_checkpoint_read)),
    kt_op("checkpoint.tree", "Task", None, "scoped_read", sync_tool!(context_memory::op_checkpoint_tree)),
    kt_op("checkpoint.save", "Task", None, "active_task_only", sync_tool!(context_memory::op_checkpoint_save)),
    kt_op("checkpoint.load", "Task", None, "active_task_only", async_tool!(context_memory::op_checkpoint_load)),
    kt_op("workspace.create", "Workspace", None, "explicit_project_registration", async_tool!(context_memory::op_workspace_create)),
    kt_op("memory.commit_default", "MemoryEntry", None, "memory_root_only", sync_tool!(context_memory::op_memory_commit_default)),
    kt_op("memory.propose_approval", "MemoryEntry", None, "human_approve_required", sync_tool!(context_memory::op_memory_propose_approval)),
    kt_op("user.habits_read", "MemoryEntry", None, "readonly_query", sync_tool!(context_memory::op_user_habits_read)),
    kt_op("user.habits_save", "MemoryEntry", None, "user_habits_local_md", sync_tool!(context_memory::op_user_habits_save)),
    // Edge capabilities (7)
    kt_op("remote.machines", "ClusterNodeState", None, "readonly_cluster_query", async_tool!(edge_tools::op_remote_machines)),
    kt_op("remote.exec", "ClusterNodeState", None, "zterm_credential_and_safety", async_tool!(edge_tools::op_remote_exec)),
    kt_op("node.upgrade", "DaemonReleaseManifest", None, "cluster_ota_only", async_tool!(edge_tools::op_node_upgrade)),
    kt_op("browser.nodes", "BrowserArbitrator", None, "readonly_query", async_tool!(edge_tools::op_browser_nodes)),
    kt_op("browser.op", "BrowserArbitrator", None, "arbitrator_agent_active", async_tool!(edge_tools::op_browser_op)),
    kt_op("browser.takeover", "BrowserArbitrator", None, "arbitrator_human_handoff", async_tool!(edge_tools::op_browser_takeover)),
    kt_op("vault.request_credential", "MachineVault", None, "explicit_only", sync_tool!(edge_tools::op_vault_request_credential)),
    kt_op("file.deliver", "ClusterNodeState", None, "zterm_delivery_guard", async_tool!(edge_tools::op_file_deliver)),
    kt_op("file.hub", "ClusterNodeState", None, "zterm_file_hub_guard", async_tool!(edge_tools::op_file_hub)),
    kt_op("file.sync", "ClusterNodeState", None, "zterm_sync_guard", async_tool!(edge_tools::op_file_sync)),
    kt_op("image.generate", "Workspace", None, "provider_image_gen_guard", async_tool!(edge_tools::op_image_generate)),
    // Built-in native macOS Computer Use (Layer-2 cold only; zero L1 tools[] bloat or MCP header pollution) (3)
    kt_op("cua.op", "Workspace", None, "cua_host_app_guard", async_tool!(edge_tools::op_cua_op)),
    kt_op("cua.batch", "Workspace", None, "cua_host_app_guard", async_tool!(edge_tools::op_cua_batch)),
    kt_op("cua.reset", "Workspace", None, "cua_host_app_guard", async_tool!(edge_tools::op_cua_reset)),
    // Lazy MCP client capabilities (Layer-2 cold only; zero dynamic schemas in L1 tools[]) (5)
    kt_op("mcp.list_servers", "Workspace", None, "mcp_read_guard", async_tool!(mcp_tools::op_mcp_list_servers)),
    kt_op("mcp.list_tools", "Workspace", None, "mcp_read_guard", async_tool!(mcp_tools::op_mcp_list_tools)),
    kt_op("mcp.call", "Workspace", None, "mcp_call_admission_guard", async_tool!(mcp_tools::op_mcp_call)),
    kt_op("mcp.list_resources", "Workspace", None, "mcp_read_guard", async_tool!(mcp_tools::op_mcp_list_resources)),
    kt_op("mcp.read_resource", "Workspace", None, "mcp_read_guard", async_tool!(mcp_tools::op_mcp_read_resource)),
    // TechMaster-exclusive self-evolution (Layer-2 cold; isolated to TechMaster roles) (4)
    kt_op("tech_master.evolution_inspect", "TechMasterEvolution", None, "tech_master_only_evolution_read", sync_tool!(tech_master_evolution::op_tech_master_evolution_inspect)),
    kt_op("tech_master.evolution_stage", "TechMasterEvolution", None, "tech_master_only_evolution_stage", sync_tool!(tech_master_evolution::op_tech_master_evolution_stage)),
    kt_op("tech_master.evolution_transition", "TechMasterEvolution", None, "tech_master_only_evolution_transition", sync_tool!(tech_master_evolution::op_tech_master_evolution_transition)),
    kt_op("tech_master.evolution_retrospective", "TechMasterEvolution", None, "tech_master_only_evolution_retrospective", sync_tool!(tech_master_evolution::op_tech_master_evolution_retrospective)),
    kt_op("tech_master.override_manage", "HotOverrideAsset", None, "tech_master_only_override_manage", sync_tool!(tech_master_evolution::op_tech_master_override_manage)),
    kt_op("tech_master.override_telemetry", "HotOverrideAsset", None, "tech_master_only_override_telemetry", sync_tool!(tech_master_evolution::op_tech_master_override_telemetry)),
]);

/// Returns the single ontology-bound `Catalog` for all 69 kernel runtime tools.
pub fn kernel_tool_catalog() -> &'static Catalog<'static, KernelToolCall, KernelToolOutcome> {
    static CATALOG: OnceLock<Catalog<'static, KernelToolCall, KernelToolOutcome>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        Catalog::bind(KERNEL_TOOL_DISPATCH_TABLE, ha_config::ha_ontology())
            .expect("KERNEL_TOOL_DISPATCH_TABLE must bind cleanly against ha_ontology()")
    })
}

impl KernelRuntime {
    pub async fn handle_kernel_tool(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        call: &ToolCall,
        turn_file_changes: &[FileChangeRecord],
    ) -> Option<ToolResult> {
        let effective_call: std::borrow::Cow<'_, ToolCall> = if call.name == "tool.call"
            || ha_operators::tool_ops::vdag_op::is_high_density_mux_operator(&call.name)
        {
            match ha_operators::fsm::turn_tool_policy_op::unwrap_meta_tool_call(call) {
                Ok(unwrapped) => std::borrow::Cow::Owned(unwrapped),
                Err(denied) => return Some(denied),
            }
        } else {
            std::borrow::Cow::Borrowed(call)
        };
        let call = effective_call.as_ref();
        let bound = kernel_tool_catalog().resolve(call.name.as_str())?;
        if let Err(msg) = ha_config::validate_kernel_tool_args(&call.name, &call.arguments) {
            let hint = ha_config::lookup_op_contract(&call.name)
                .filter(|r| !r.l2_guide.is_empty())
                .map(|r| format!(" Hint: {} (see tool.help(names=[\"{}\"])).", r.l2_guide, call.name))
                .unwrap_or_else(|| format!(" Hint: call tool.help(names=[\"{}\"]) for schema.", call.name));
            return Some(ToolResult {
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                ok: false,
                output: format!("{msg}{hint}"),
                semantic: None,
            });
        }
        let role_label = ha_types::ConsoleAgentRole::from_agent_key(holder).as_str();
        let started = std::time::Instant::now();
        let invoke_args = KernelToolCall {
            rt: Arc::clone(self),
            task_id: task_id.to_string(),
            snap: snap.clone(),
            holder: holder.to_string(),
            call: call.clone(),
            turn_file_changes: turn_file_changes.to_vec(),
        };
        let outcome = match bound.invoke(invoke_args) {
            KernelToolOutcome::Ready(res) => res,
            KernelToolOutcome::Future(fut) => fut.await,
        };
        let elapsed_ms = started.elapsed().as_millis() as u64;
        let (ok, output) = match outcome {
            Ok(out) => (true, out),
            Err(msg) => (false, msg),
        };
        self.record_tool_telemetry_if_observed(
            &call.name,
            "builtin",
            Some(task_id),
            Some(role_label),
            ok,
            elapsed_ms,
            (!ok).then_some(output.as_str()),
        );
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
    use ha_config::RoleSurfaceMask;
    use serde_json::Value;

    #[test]
    fn kernel_tool_catalog_binds_meta_tools_and_help_respects_role_isolation() {
        let catalog = kernel_tool_catalog();
        assert!(catalog.resolve("tool.help").is_some());
        assert!(catalog.resolve("tool.call").is_some());

        // Group lookup returns full parameter schemas + l2Guide for authorized role.
        let ledger = ha_config::render_tool_help_json(
            RoleSurfaceMask::EXPLICIT,
            true,
            Some("ledger"),
            &[],
        );
        assert_eq!(ledger["ok"], true);
        let ledger_tools = ledger["tools"].as_array().expect("ledger tools array");
        let bug_search = ledger_tools
            .iter()
            .find(|t| t["name"] == "bug.search")
            .expect("bug.search in ledger group");
        assert_eq!(bug_search["tier"], "cold");
        assert!(bug_search.get("l2Guide").and_then(Value::as_str).is_some_and(|s| !s.is_empty()));
        assert!(bug_search["parameters"]["properties"]["query"]["description"].is_string());

        // Reviewer cannot inspect unauthorized tools (`write_file`, `patrol.create`).
        let rev = ha_config::render_tool_help_json(
            RoleSurfaceMask::SUB_REVIEWER,
            true,
            None,
            &["bug.search".to_string(), "write_file".to_string(), "patrol.create".to_string()],
        );
        let rev_tools = rev["tools"].as_array().expect("reviewer tools array");
        assert_eq!(rev_tools.len(), 1);
        assert_eq!(rev_tools[0]["name"], "bug.search");
        let missing = rev["notFoundOrUnauthorized"]
            .as_array()
            .expect("missing list present");
        assert!(missing.iter().any(|v| v == "write_file"));
        assert!(missing.iter().any(|v| v == "patrol.create"));

        // Non-active-CEO node excludes `ask.user` from tool.help lookup.
        let remote = ha_config::render_tool_help_json(
            RoleSurfaceMask::EXPLICIT,
            false,
            None,
            &["ask.user".to_string()],
        );
        assert_eq!(remote["tools"].as_array().expect("tools").len(), 0);
        assert!(remote["notFoundOrUnauthorized"]
            .as_array()
            .expect("missing")
            .iter()
            .any(|v| v == "ask.user"));
    }
}

