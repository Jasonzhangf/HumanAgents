use std::fs;
use std::path::Path;
use ha_compile_gate::*;

const ALLOWED_RUNTIME_TABLES: &[&str] = &[
    "KERNEL_TOOL_DISPATCH_TABLE",
    "CLUSTER_LEASE_TICK_TABLE",
    "EXT_CLI_SESSION_POLICY_TABLE",
];

const FORBIDDEN_SILENT_CALLS: &[&str] = &[
    "cas_task_transition(",
    "reopen_bug(",
    "record_task_input(",
    "enqueue_task_turn(",
];

/// G15 one-way ratchet for legacy handwritten string-literal branches in `ha-runtime`.
const ALLOWED_G15_LEGACY_STRING_MATCH_FNS: &[&str] = &[
    "boot_recovery.rs::KernelRuntime::has_unfinished_inbound_turn",
    "browser_bridge/cdp.rs::KernelRuntime::execute_local_browser_frame",
    "browser_bridge/takeover.rs::KernelRuntime::execute_local_browser_human_input",
    "browser_bridge/takeover.rs::KernelRuntime::handle_browser_takeover_intent",
    "chat_sessions.rs::KernelRuntime::create_chat_session",
    "chat_sessions.rs::KernelRuntime::search_chat_sessions",
    "checkpoint_mgmt.rs::walk_non_git_workspace_fingerprint",
    "dispatch/context_memory.rs::op_charter_read",
    "dispatch/context_memory.rs::op_checkpoint_save",
    "dispatch/context_memory.rs::op_inbox_list",
    "dispatch/context_memory.rs::op_memory_propose_approval",
    "dispatch/context_memory.rs::op_swarm_read",
    "dispatch/context_memory.rs::op_user_habits_read",
    "dispatch/context_memory.rs::op_user_habits_save",
    "dispatch/edge_tools.rs::op_cluster_stabilize",
    "dispatch/edge_tools.rs::op_file_hub",
    "dispatch/edge_tools.rs::op_file_sync",
    "dispatch/mcp_tools.rs::op_mcp_events_manage",
    "dispatch/mod.rs::parse_needs_user_correction_flag",
    "dispatch/plugin_rsi.rs::op_plugin_rehearse",
    "dispatch/task/close_turn.rs::KernelRuntime::commit_admitted_close",
    "dispatch/task/close_turn.rs::close_task",
    "dispatch/task/close_turn.rs::op_turn_end",
    "dispatch/task/mutate.rs::op_task_inspect",
    "dispatch/task/mutate.rs::op_task_manager_decision",
    "escalation/approval.rs::KernelRuntime::build_task_input_fields",
    "escalation/escalate_flow.rs::KernelRuntime::append_human_ask_chat_deduped",
    "image_gen.rs::KernelRuntime::execute_responses_image_tool",
    "image_gen.rs::newest_image_in_dir",
    "intake.rs::KernelRuntime::has_live_active_intake_for_session_in_state",
    "memory/approval.rs::KernelRuntime::expire_and_compact_pending_memories",
    "memory/approval.rs::KernelRuntime::update_markdown_file",
    "mobile_device.rs::KernelRuntime::android_a11y_action",
    "mobile_device.rs::is_power_or_sleep_key",
    "mobile_device.rs::map_android_keycode_to_global_action",
    "mobile_device.rs::map_vscreen_to_a11y_payload",
    "patrol_timer_runtime/watchdog/auto_recovery.rs::KernelRuntime::count_auto_recovery_waves_since_last_healthy_step",
    "patrol_timer_runtime/watchdog/auto_recovery.rs::KernelRuntime::trailing_consecutive_retries_and_hint",
    "plugin_host/discovery.rs::SidecarPluginDiscovery::discover_installed_with_errors",
    "plugin_host/wasm_sandbox.rs::load_and_validate_module",
    "projection.rs::KernelRuntime::compute_callchain_activity_and_stall_at",
    "projection.rs::KernelRuntime::load_folded_chat_snapshot_for_session",
    "projection.rs::KernelRuntime::project_tasks_batch",
    "provider_router.rs::resolve_effective_task_role_key",
    "swarm_board.rs::assign_swarm_member_aliases",
    "swarm_board.rs::is_valid_board_mention_token",
    "swarm_board.rs::task_matches_mention_list",
    "task_lifecycle/create.rs::KernelRuntime::deliver_and_wake_task",
    "task_lifecycle/mod.rs::admit_turn_end_via_chip",
    "task_lifecycle/transitions.rs::task_input_fields",
    "turn_loop/context.rs::KernelRuntime::assemble_context",
    "turn_loop/terminal_compaction.rs::format_turn_stop_compaction_material",
    "turn_loop/tool_exec.rs::IncrementalResourceLedger::is_resource_ledger_tool",
    "turn_loop/tool_exec.rs::KernelRuntime::execute_turn_tools",
    "turn_loop/tool_exec.rs::reduce_single_tool_result_with_tunables",
    "zterm_bridge.rs::KernelRuntime::execute_local_http_tunnel_request_ext",
    "zterm_bridge.rs::KernelRuntime::spawn_zterm_bridge_loop",
    "zterm_bridge.rs::is_binary_relay_content_type",
    "zterm_relay_host.rs::handle_relay_peer_signal",
];

fn main() {
    println!("cargo:rerun-if-changed=src");
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string());
    if let Err(violations) = check_crate_dir(Path::new(&manifest_dir)) {
        panic!(
            "COMPILE_GATE_VIOLATION [ha-runtime]: {} violation(s) detected:\n{}",
            violations.len(),
            violations.join("\n")
        );
    }
}

pub fn check_crate_dir(crate_dir: &Path) -> Result<(), Vec<String>> {
    let src_dir = crate_dir.join("src");
    if !src_dir.exists() {
        return Ok(());
    }
    let mut files = Vec::new();
    collect_rs_files(&src_dir, &mut files);
    files.sort();

    let mut violations = Vec::new();
    for file in files {
        let rel = file
            .strip_prefix(&src_dir)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        let file_name = file
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        let content = match fs::read_to_string(&file) {
            Ok(c) => c,
            Err(err) => {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [IO]: failed to read src/{}: {}",
                    rel, err
                ));
                continue;
            }
        };
        let prod = strip_comments_and_cfg_test(&content);
        let lines: Vec<&str> = prod.lines().collect();

        for (idx, line) in lines.iter().enumerate() {
            let line_no = idx + 1;

            // G1: forbid bypassing table engine (statement-window, whitespace-normalized)
            if contains_manual_table_scan(&lines, idx)
                || contains_fn_decl(line, "table_rows")
                || contains_fn_decl(line, "table_select")
            {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G1]: src/{}:{}: manual table scan or table_rows/table_select helper is forbidden; use appsdk_table_engine.",
                    rel, line_no
                ));
            }

            // G2: forbid private business decision tables outside whitelist
            if let Some(table_name) = extract_table_decl_name(line) {
                if !ALLOWED_RUNTIME_TABLES.contains(&table_name) {
                    violations.push(format!(
                        "COMPILE_GATE_VIOLATION [G2]: src/{}:{}: private decision table `{}` (const/static/LazyLock/OnceLock) is forbidden in ha-runtime; sink it into ha-operators.",
                        rel, line_no, table_name
                    ));
                }
            }

            // G4: forbid direct access to authoritative JSONL files outside sole owners
            // Note: storage.rs lists management_files() for daily backup inventory only.
            if line.contains("\"bugs.jsonl\"") && file_name != "bugs.rs" && file_name != "storage.rs" {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G4]: src/{}:{}: direct reference to \"bugs.jsonl\" is forbidden outside bugs.rs.",
                    rel, line_no
                ));
            }
            if line.contains("\"tickets.jsonl\"") && file_name != "tickets.rs" && file_name != "storage.rs" {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G4]: src/{}:{}: direct reference to \"tickets.jsonl\" is forbidden outside tickets.rs.",
                    rel, line_no
                ));
            }

            // G6: forbid silent error swallowing (`let _ =`) on authoritative write paths
            if contains_let_discard(line) {
                let stmt = collect_statement_window(&lines, idx, 5);
                for call in FORBIDDEN_SILENT_CALLS {
                    if stmt.contains(call) {
                        violations.push(format!(
                            "COMPILE_GATE_VIOLATION [G6]: src/{}:{}: silent `let _ =` on authoritative write `{}` is forbidden; propagate or handle the error explicitly.",
                            rel, line_no, call
                        ));
                    }
                }
                if stmt.contains("store.append(") && !is_allowed_debug_append(&rel, &stmt) {
                    violations.push(format!(
                        "COMPILE_GATE_VIOLATION [G6]: src/{}:{}: silent `let _ =` on `store.append(` is forbidden; propagate or handle the error explicitly.",
                        rel, line_no
                    ));
                }
            }

            // G7a: deadline_guard must delegate wait-target collection & classification to PDP tables
            if rel == "patrol_timer_runtime/watchdog/deadline_guard.rs" {
                for forbidden in [
                    "collect_live_descendant_ids_in_state(",
                    ".managed_exec_jobs",
                    "DeadlineGuardKind::OrphanedWait",
                    "DeadlineGuardKind::InternalApprovalWait",
                    "DeadlineGuardKind::RootInternalApprovalWait",
                    "DeadlineGuardKind::ActiveTurn",
                ] {
                    if line.contains(forbidden) {
                        violations.push(format!(
                            "COMPILE_GATE_VIOLATION [G7]: src/{}:{}: handwritten wait-target check `{}` is forbidden in deadline_guard; use inflight_wait_counts_in_state + evaluate_unresolved_wait_guard.",
                            rel, line_no, forbidden
                        ));
                    }
                }
            }

            // G7b: single-owner ManagedExec pending check via evaluate_managed_exec_is_pending
            if line.contains("|| !j.delivered") || line.contains("|| !job.delivered") {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G7]: src/{}:{}: handwritten `|| !delivered` managed-exec pending check is forbidden; use KernelRuntime::is_managed_exec_pending (evaluate_managed_exec_is_pending).",
                    rel, line_no
                ));
            }

            // G7c: delivery/cancel paths must obtain initial_delivered_on_enter from MANAGED_EXEC_STATUS_POLICY_TABLE
            if (rel == "managed_exec/delivery.rs" || rel == "managed_exec/ops.rs")
                && (line.contains("job.delivered = false")
                    || line.contains("job_mut.delivered = false"))
            {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G7]: src/{}:{}: literal `delivered = false` is forbidden; use evaluate_managed_exec_status_policy(status).initial_delivered_on_enter.",
                    rel, line_no
                ));
            }

            // G8a: single pause ledger SSOT (`inference-pause.json`); legacy `paused-tasks.json`
            // may only be referenced inside `pause_control.rs` for one-time migration/removal.
            if line.contains("\"paused-tasks.json\"") && file_name != "pause_control.rs" {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G8]: src/{}:{}: direct reference to \"paused-tasks.json\" is forbidden outside pause_control.rs; use inference-pause.json via pause_control.",
                    rel, line_no
                ));
            }

            // G8b: task-bound timer wakes must not pass `Some(task_id)` to `refresh_agent_idle_since_in_state`
            // to check whole-slot busyness (starves tasks on multi-concurrency `:implicit` slots).
            if line.contains("refresh_agent_idle_since_in_state(") {
                let stmt = collect_statement_window(&lines, idx, 3);
                if stmt.contains(", Some(") {
                    violations.push(format!(
                        "COMPILE_GATE_VIOLATION [G8]: src/{}:{}: `refresh_agent_idle_since_in_state(..., Some(...))` is forbidden; task-bound timers must use is_task_bound=true + target_task_active in TIMER_FIRE_ADMISSION_TABLE.",
                        rel, line_no
                    ));
                }
            }

            // G9a: `<turn-telemetry>` tail injection into LLM context is disabled.
            if rel.starts_with("turn_loop/") {
                for pat in ["build_turn_telemetry_tail_message", "\"<turn-telemetry>\""] {
                    if line.contains(pat) {
                        violations.push(format!(
                            "COMPILE_GATE_VIOLATION [G9]: src/{}:{}: `<turn-telemetry>` context injection `{}` is forbidden.",
                            rel, line_no, pat
                        ));
                    }
                }
            }

            // G9b: zero-subscriber SSE relay drops are normal and must not spam stderr.
            if rel == "projection.rs" && line.contains("[sse] relay broadcast dropped") {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G9]: src/{}:{}: zero-subscriber SSE broadcast drop stderr log is forbidden; guard with receiver_count() > 0.",
                    rel, line_no
                ));
            }

            // G10a: normal-run spill persistence must be table-driven via evaluate_tool_output_spill_policy.
            if rel == "turn_loop/tool_exec.rs"
                && line.contains("save_success_logs")
                && line.contains("needs_spill")
                && line.contains("&&")
            {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G10]: src/{}:{}: gating spill persistence on `save_success_logs && reduced.needs_spill` is forbidden; use evaluate_tool_output_spill_policy.",
                    rel, line_no
                ));
            }

            // G10b: truncation detection in http_sse.rs must delegate to FINISH_REASON_TRUNCATION_TABLE.
            if rel == "turn_loop/stream/http_sse.rs" {
                for pat in ["\"max_output_tokens\"", "\"length\""] {
                    if line.contains(pat) {
                        violations.push(format!(
                            "COMPILE_GATE_VIOLATION [G10]: src/{}:{}: handwritten truncation literal {} is forbidden in http_sse.rs; use is_max_tokens_finish_reason / evaluate_truncation_recovery.",
                            rel, line_no, pat
                        ));
                    }
                }
            }

            // G11a: forbid handwritten tool-name literal branches in ha-runtime.
            if let Some(pat) = contains_handwritten_tool_name_branch(&lines, idx) {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G11]: src/{}:{}: handwritten tool-name branch `{}` is forbidden; route through ha_operators::fsm::tool_permission_policy_op tables.",
                    rel, line_no, pat
                ));
            }

            // G11b: forbid hardcoded path/credential allowlists in ha-runtime.
            if let Some(pat) = contains_handwritten_path_permission_bypass(line) {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G11]: src/{}:{}: handwritten path/permission bypass `{}` is forbidden; use unified S5ToolSandboxPlan / check_read_path_boundary.",
                    rel, line_no, pat
                ));
            }

            // G11c: forbid handwritten role/permission comparisons in dispatch/.
            if rel.starts_with("dispatch/") {
                if let Some(pat) = contains_handwritten_role_permission_branch(&lines, idx) {
                    violations.push(format!(
                        "COMPILE_GATE_VIOLATION [G11]: src/{}:{}: handwritten role/permission branch `{}` is forbidden in dispatch/; query TOOL_CAPABILITY_PERMISSION_TABLE or domain PDP table.",
                        rel, line_no, pat
                    ));
                }
            }
        }

        // G13b/G13c: forbid direct struct-literal forging and mint-seal usage in production code.
        if !rel.ends_with("/tests.rs")
            && rel != "tests.rs"
            && !rel.ends_with("_test.rs")
            && !rel.contains("/tests/")
        {
            violations.extend(check_forbidden_proof_struct_literals(&rel, &content));
            violations.extend(check_forbidden_mint_seal_usage(&rel, &content));
            violations.extend(check_handwritten_string_match(
                &rel,
                &content,
                ALLOWED_G15_LEGACY_STRING_MATCH_FNS,
            ));
        }
    }

    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

fn is_allowed_debug_append(rel: &str, stmt: &str) -> bool {
    rel == "turn_loop/stream/http_sse.rs" && stmt.contains("\"debug.exchange\"")
}

