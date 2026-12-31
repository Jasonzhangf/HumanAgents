use std::fs;
use std::path::Path;
use ha_compile_gate::*;

/// G15 one-way ratchet for legacy handwritten string-literal branches in `ha-operators`.
const ALLOWED_G15_LEGACY_STRING_MATCH_FNS: &[&str] = &[
    "android_storage_policy_op.rs::is_valid_mount_alias",
    "bug_op.rs::apply_bug_journal_entry",
    "cache_slot_op.rs::is_non_public_host",
    "charter_op.rs::CharterStatus::parse_str",
    "charter_op.rs::CrossProjectSyncMode::parse_str",
    "charter_op.rs::DeliveryStopPolicy::parse_str",
    "charter_op.rs::parse_project_charter_md",
    "checkpoint_op.rs::build_path_keyed_file_working_set",
    "checkpoint_op.rs::normalize_checkpoint_tag",
    "checkpoint_op.rs::outcome_status_auto_tag",
    "chrome_cdp_op.rs::chrome_cdp_exec_op",
    "closeout_checklist_op.rs::derive_task_resource_ledger",
    "closeout_checklist_op.rs::detects_standalone_browser_exec",
    "closeout_checklist_op.rs::extract_worktree_added",
    "closeout_checklist_op.rs::first_positional_after_flags",
    "closeout_checklist_op.rs::handle_worktree_closed",
    "closeout_checklist_op.rs::is_confirmed_non_scratch_file_write_call",
    "closeout_checklist_op.rs::is_ego_browser_help_or_skill",
    "closeout_checklist_op.rs::is_verification_tool_call",
    "closeout_checklist_op.rs::strip_shell_prefixes",
    "code_intel/engine/calls_flow.rs::extract_calls_in_function",
    "code_intel/engine/calls_flow.rs::trace_calls",
    "code_intel/engine/calls_flow.rs::trace_value_flow",
    "code_intel/engine/index.rs::execute_raw",
    "code_intel/engine/index.rs::parse_args",
    "code_intel/engine/index.rs::should_skip_dir",
    "code_intel/engine/symbols.rs::is_keyword",
    "code_intel/nncode.rs::AdmittedTrace::preflight",
    "codec_responses.rs::raw_responses_event_is_first_response",
    "codec_responses.rs::raw_responses_event_is_heartbeat",
    "codec_responses.rs::responses_item_is_nonempty_first_response",
    "fsm/approval_policy_op.rs::authorize_approval_resolution_with_role",
    "fsm/approval_policy_op.rs::upsert_or_append_habits_markdown",
    "fsm/dispatch_policy_op/swarm_send.rs::resolve_swarm_redelivery",
    "fsm/hot_override_fsm_op.rs::validate_relative_override_path",
    "fsm/object_coupling_table.rs::CloseOutcomeKind::from_outcome_str",
    "fsm/plugin_lifecycle_fsm_op.rs::PLUGIN_MANIFEST_VALIDATORS",
    "fsm/task_fsm_op.rs::STAGE_UPDATES",
    "fsm/ticket_fsm_op.rs::apply_ticket_journal_entry",
    "fsm/ticket_fsm_op.rs::lookup_ticket_kind_spec",
    "goal_patch_op.rs::is_terminal_portfolio_goal_status",
    "image_gen_op.rs::normalize_image_size",
    "model_sample_op.rs::collect_json_files",
    "patrol_op.rs::resolve_timezone_offset",
    "system_metrics_op.rs::PowerTier::parse_wire",
    "task_ops.rs::can_actor_close_task",
    "tool_ops/fs_sandbox/path_utils.rs::matches_destructive_detector",
    "tool_ops/readonly_plan.rs::plan_readonly_exec",
    "tool_ops/readonly_plan.rs::readonly_diff_revisions",
    "tool_ops/readonly_plan.rs::readonly_segment_argv",
    "tool_ops/safety_guard.rs::classify_heredoc_opener_line",
    "tool_ops/safety_guard.rs::expand_home_prefix",
    "tool_ops/safety_guard.rs::segment_targets_protected_or_wildcard",
    "tool_ops/shell_semantic.rs::tokenize_shell_segment",
    "tool_ops/shell_semantic.rs::unwrap_shell_tokens",
    "tool_ops/vdag_op.rs::lower_high_density_tool_call",
    "tool_ops/vdag_op.rs::resolve_vdag_ref_token",
    "zterm_bridge_op.rs::classify_zterm_device_kind",
    "zterm_bridge_op.rs::detect_zterm_shell_kind",
    "zterm_bridge_op.rs::extract_delivery_targets_from_directory",
    "zterm_bridge_op.rs::resolve_zterm_runtime_path_with_env",
];

fn main() {
    println!("cargo:rerun-if-changed=src");
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string());
    if let Err(violations) = check_crate_dir(Path::new(&manifest_dir)) {
        panic!(
            "COMPILE_GATE_VIOLATION [ha-operators]: {} violation(s) detected:\n{}",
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
    let mut registry_source = String::new();
    let mut compiled_chip_defs: Vec<(String, usize, String)> = Vec::new();
    for file in files {
        let rel = file
            .strip_prefix(&src_dir)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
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
        if rel == "subjects/mod.rs" {
            registry_source = content.clone();
        }
        let prod = strip_comments_and_cfg_test(&content);
        let in_subjects = rel.starts_with("subjects/");
        let in_pure_chip_domain = PURE_CHIP_DOMAINS.iter().any(|p| rel.starts_with(p));
        let declares_decision_table = content.contains("@table:decisions");
        let lines: Vec<&str> = prod.lines().collect();

        for (idx, line) in lines.iter().copied().enumerate() {
            let line_no = idx + 1;

            if line.trim_start().starts_with("#[") && line.contains("compile_chips") {
                if let Some(chip_fn) = find_following_fn_name(&lines, idx + 1) {
                    compiled_chip_defs.push((rel.clone(), line_no, chip_fn));
                }
            }

            // G1: forbid bypassing table engine via manual table iteration or local table_rows/table_select helpers
            if contains_manual_table_scan(&lines, idx)
                || contains_fn_decl(line, "table_rows")
                || contains_fn_decl(line, "table_select")
            {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G1]: src/{}:{}: manual table scan or table_rows/table_select helper is forbidden; use appsdk_table_engine::find_rule / compile_chips.",
                    rel, line_no
                ));
            }

            // G3: forbid empty cold-slot CompositeChip<()> in src/subjects/
            if in_subjects && line.contains("CompositeChip<()>") {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G3]: src/{}:{}: CompositeChip<()> empty cold-slot is forbidden in subjects/; bind real subject input/output types.",
                    rel, line_no
                ));
            }

            // G7: pure chip domains (subjects/, fsm/) and every file declaring a decision table
            // must stay zero-IO; effectors live outside.
            if in_pure_chip_domain || declares_decision_table {
                let scope = if in_pure_chip_domain {
                    PURE_CHIP_DOMAINS.iter().find(|p| rel.starts_with(*p)).copied().unwrap_or("")
                } else {
                    "decision-table file"
                };
                for needle in FORBIDDEN_PURE_DOMAIN_IO {
                    if line.contains(needle) {
                        violations.push(format!(
                            "COMPILE_GATE_VIOLATION [G7]: src/{}:{}: `{}` is forbidden in {}; collect the IO fact in the runtime/effector caller and pass it in.",
                            rel, line_no, needle, scope
                        ));
                    }
                }
            }

            // G8: forbid a second FSM declaration path in production src.
            for needle in FORBIDDEN_SECOND_FSM_PATHS {
                if line.contains(needle) {
                    violations.push(format!(
                        "COMPILE_GATE_VIOLATION [G8]: src/{}:{}: `{}` introduces a second FSM declaration path; production FSM evaluation must go through the single ontology `Transitions` binding (docs/architecture/fsm-evaluation-authority.md).",
                        rel, line_no, needle
                    ));
                }
            }

            // G6: forbid silent `let _ =` on authoritative JSONL write paths
            if contains_let_discard(line) {
                let stmt = collect_statement_window(&lines, idx, 5);
                for call in FORBIDDEN_SILENT_WRITE_CALLS {
                    if stmt.contains(call) {
                        violations.push(format!(
                            "COMPILE_GATE_VIOLATION [G6]: src/{}:{}: silent `let _ =` on authoritative write `{}` is forbidden; propagate or handle the error explicitly.",
                            rel, line_no, call
                        ));
                    }
                }
            }

            // G11a: forbid handwritten tool-name literal branches in tool_ops/.
            if rel.starts_with("tool_ops/") {
                if let Some(pat) = contains_handwritten_tool_name_branch(&lines, idx) {
                    violations.push(format!(
                        "COMPILE_GATE_VIOLATION [G11]: src/{}:{}: handwritten tool-name branch `{}` is forbidden in tool_ops/; declare a static table evaluated via appsdk_table_engine::find_rule.",
                        rel, line_no, pat
                    ));
                }
            }
        }

        // G13c: forbid mint-seal usage anywhere outside `src/subjects/`.
        if !rel.ends_with("/tests.rs")
            && rel != "tests.rs"
            && !rel.ends_with("_test.rs")
            && !rel.contains("/tests/")
        {
            if in_subjects {
                // Zero allowlist for G15 across all S1-S11 authoritative Subject chips.
                violations.extend(check_handwritten_string_match(&rel, &content, &[]));
            } else {
                violations.extend(check_forbidden_proof_struct_literals(&rel, &content));
                violations.extend(check_forbidden_mint_seal_usage(&rel, &content));
                violations.extend(check_handwritten_string_match(
                    &rel,
                    &content,
                    ALLOWED_G15_LEGACY_STRING_MATCH_FNS,
                ));
            }
        }
    }

    // G9: every #[compile_chips] function must be registered in REGISTERED_CHIPS_TABLE (subjects/mod.rs)
    for (rel, line_no, chip_fn) in compiled_chip_defs {
        let needle = format!("\"{}\"", chip_fn);
        if !registry_source.contains(&needle) {
            violations.push(format!(
                "COMPILE_GATE_VIOLATION [G9]: src/{}:{}: `#[compile_chips]` fn `{}` is not registered in `REGISTERED_CHIPS_TABLE` (subjects/mod.rs).",
                rel, line_no, chip_fn
            ));
        }
    }

    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

fn find_following_fn_name(lines: &[&str], start_idx: usize) -> Option<String> {
    let end = (start_idx + 6).min(lines.len());
    for line in &lines[start_idx..end] {
        let trimmed = line.trim();
        if let Some(rest) = trimmed
            .strip_prefix("pub fn ")
            .or_else(|| trimmed.strip_prefix("pub(crate) fn "))
            .or_else(|| trimmed.strip_prefix("fn "))
        {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !name.is_empty() {
                return Some(name);
            }
        }
    }
    None
}

/// Pure chip domain directories: zero std::fs / std::process / subprocess IO allowed.
const PURE_CHIP_DOMAINS: &[&str] = &["subjects/", "fsm/"];

const FORBIDDEN_PURE_DOMAIN_IO: &[&str] = &[
    "std::fs::",
    "std::process::",
    "tokio::fs::",
    "Command::new(",
];

/// Second FSM declaration paths forbidden in production code.
const FORBIDDEN_SECOND_FSM_PATHS: &[&str] = &[
    "TableFsmSpec",
    "TableFsmDriver",
    "appsdk_table_engine::transition",
    "appsdk_table_engine::execute",
];

const FORBIDDEN_SILENT_WRITE_CALLS: &[&str] = &[
    "append_jsonl_line(",
    "append_jsonl_line_with_mode(",
];
