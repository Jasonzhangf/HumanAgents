use ha_compile_gate::{
    check_forbidden_mint_seal_usage, check_forbidden_proof_struct_literals,
    check_handwritten_string_match, collect_rs_files,
    contains_fn_decl, contains_manual_table_scan, strip_comments_and_cfg_test,
};
use std::fs;
use std::path::Path;

/// G15 one-way ratchet for legacy handwritten string-literal branches in `ha-ui`.
const ALLOWED_G15_LEGACY_STRING_MATCH_FNS: &[&str] = &[
    "chips/borderless_stream_chip.rs::render_live_inline_turn_html",
    "chips/dual_layer_settings_chip.rs::render_plugins_sub_tab",
    "chips/dual_layer_settings_chip.rs::render_settings_subpage",
    "chips/project_global_panels_chip.rs::render_comm_board",
    "live_sync/actions.rs::hydrate_swarm_board",
    "live_sync/actions.rs::ingest_http_response",
    "live_sync/actions.rs::ingest_sse_event",
    "live_sync/actions.rs::on_task_op_dispatched",
    "live_sync/bootstrap.rs::on_panel_opened",
    "live_sync/bootstrap.rs::queue_session_search",
    "live_sync/bootstrap.rs::queue_usage_stats_refresh",
    "live_sync/generic_ops.rs::on_generic_backend_op",
    "live_sync/hydrate.rs::hydrate_active_intakes",
    "live_sync/hydrate_extras.rs::hydrate_patrol_events",
    "live_sync/hydrate_extras.rs::hydrate_vscreen_op_result",
    "live_sync/hydrate_extras.rs::infer_zterm_auth_mode",
    "live_sync/hydrate_extras.rs::parse_mobile_security_mode",
    "live_sync/task_detail.rs::hydrate_chat_send_ack",
    "ops/context_inspection_op.rs::group_meta",
    "ops/context_inspection_op.rs::layer_scope",
    "ops/context_inspection_op.rs::render_live_context",
    "ops/context_inspection_op.rs::role_label",
    "ops/endpoint_keyring_op.rs::classify_endpoint_profile",
    "ops/task_fsm_gate_op.rs::build_global_workers_distribution",
    "ops/task_fsm_gate_op.rs::classify_global_worker_role_parts",
    "ops/task_fsm_gate_op.rs::resolve_ui_http_error_disposition",
    "provider_editor.rs::ProviderWorkbenchState::set_field",
    "provider_routing.rs::apply_fallback_to_slot",
    "provider_routing.rs::apply_provider_route_mutation",
    "provider_routing.rs::built_in_role_effort",
    "provider_routing.rs::normalize_effort_input",
    "store.rs::UiV2Action::from_json_value",
    "store.rs::UiV2AppStore::apply_action",
    "store.rs::UiV2AppStore::is_multi_session_agent_key",
    "store.rs::UiV2AppStore::is_provider_picker_browsing",
    "wasm_abi.rs::dispatch_ui_command_json",
    "wasm_abi.rs::render_named_surface",
];

fn main() {
    println!("cargo:rerun-if-changed=src");
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string());
    if let Err(violations) = check_crate_dir(Path::new(&manifest_dir)) {
        panic!(
            "COMPILE_GATE_VIOLATION ha-ui: {} violation(s) detected:\n{}",
            violations.len(),
            violations.join("\n")
        );
    }
}

fn strip_comments_and_cfg_test_utf8(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut chars = src.chars().peekable();
    let mut block_depth = 0usize;
    let mut in_line_comment = false;
    let mut in_string = false;
    let mut escaped = false;
    while let Some(c) = chars.next() {
        if in_line_comment {
            if c == '\n' {
                in_line_comment = false;
                out.push('\n');
            }
            continue;
        }
        if block_depth > 0 {
            if c == '/' && chars.peek() == Some(&'*') {
                chars.next();
                block_depth += 1;
            } else if c == '*' && chars.peek() == Some(&'/') {
                chars.next();
                block_depth -= 1;
            } else if c == '\n' {
                out.push('\n');
            } else {
                out.push(' ');
            }
            continue;
        }
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        if c == '/' && chars.peek() == Some(&'/') {
            chars.next();
            in_line_comment = true;
            continue;
        }
        if c == '/' && chars.peek() == Some(&'*') {
            chars.next();
            block_depth = 1;
            continue;
        }
        if c == '"' {
            in_string = true;
            out.push(c);
            continue;
        }
        out.push(c);
    }
    let mut prod = String::new();
    for line in out.lines() {
        if line.trim_start().starts_with("#[cfg(test)]") {
            break;
        }
        prod.push_str(line);
        prod.push('\n');
    }
    prod
}

pub fn check_crate_dir(crate_dir: &Path) -> Result<(), Vec<String>> {
    let src_dir = crate_dir.join("src");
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
        let Ok(content) = fs::read_to_string(&file) else { continue };
        let prod = strip_comments_and_cfg_test(&content);
        let lines: Vec<&str> = prod.lines().collect();
        for (idx, line) in lines.iter().copied().enumerate() {
            if contains_manual_table_scan(&lines, idx)
                || contains_fn_decl(line, "table_rows")
                || contains_fn_decl(line, "table_select")
            {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G1]: src/{}:{}: manual table scan or table_rows/table_select helper is forbidden; use appsdk_table_engine.",
                    rel,
                    idx + 1
                ));
            }
        }
        if rel == "chips/space_index_chip.rs" {
            let utf8_prod = strip_comments_and_cfg_test_utf8(&content);
            for (idx, line) in utf8_prod.lines().enumerate() {
                for pat in [
                    "\"role-kind-interactive\"",
                    "\"role-kind-orchestrator\"",
                    "\"role-kind-worker\"",
                    "== \"ceo\"",
                    "== \"explicit\"",
                    "== \"implicit\"",
                ] {
                    if line.contains(pat) {
                        violations.push(format!(
                            "COMPILE_GATE_VIOLATION [G2]: src/{}:{}: handwritten role taxonomy or role-key branch '{}' is forbidden; consume AGENT_ROLE_DISPLAY_TABLE via ha_types::task_projection_core.",
                            rel,
                            idx + 1,
                            pat
                        ));
                    }
                }
                for pat in [
                    "== \"空闲\"",
                    "!= \"空闲\"",
                    ".contains(\"待确认\")",
                    ".contains(\"待审批\")",
                    ".contains(\"待回答\")",
                    ".contains(\"is-alert\")",
                    "matches!(proj.state_text",
                ] {
                    if line.contains(pat) {
                        violations.push(format!(
                            "COMPILE_GATE_VIOLATION [G2]: src/{}:{}: post-PDP header status override '{}' is forbidden; consume SPACE_ROLE_HEADER_STATE_TABLE / SPACE_PROJECT_HEADER_STATE_TABLE via task_fsm_gate_op.",
                            rel,
                            idx + 1,
                            pat
                        ));
                    }
                }
            }
        }
        if rel == "live_sync/task_detail.rs" {
            let utf8_prod = strip_comments_and_cfg_test_utf8(&content);
            for (idx, line) in utf8_prod.lines().enumerate() {
                for pat in ["\"task.retry\"", "\"task.empty_response_retry\""] {
                    if line.contains(pat) {
                        violations.push(format!(
                            "COMPILE_GATE_VIOLATION [G3]: src/{}:{}: handwritten retry step policy '{}' is forbidden; consume LIVE_JOURNAL_TRANSIENT_STEP_TABLE via task_fsm_gate_op.",
                            rel,
                            idx + 1,
                            pat
                        ));
                    }
                }
            }
        }
        if rel != "provider_editor.rs" {
            let utf8_prod = strip_comments_and_cfg_test_utf8(&content);
            for (idx, line) in utf8_prod.lines().enumerate() {
                for pat in [
                    ".provider_editor.",
                    ".provider_model_probes",
                    ".provider_probe_inflight_tags",
                    ".provider_probe_seq",
                    "fn render_pool_tab",
                    "data-bop-form=\"provider-upsert\"",
                ] {
                    if line.contains(pat) {
                        violations.push(format!(
                            "COMPILE_GATE_VIOLATION [G4]: src/{}:{}: unmediated Provider Workbench access or legacy bypass '{}' is forbidden outside provider_editor.rs.",
                            rel,
                            idx + 1,
                            pat
                        ));
                    }
                }
                if rel == "chips/dual_layer_settings_chip.rs" {
                    for pat in [
                        "== \"codex-responses\"",
                        "== \"chat-completions\"",
                        "== \"anthropic-messages\"",
                        "== \"openai-chat\"",
                    ] {
                        if line.contains(pat) {
                            violations.push(format!(
                                "COMPILE_GATE_VIOLATION [G4]: src/{}:{}: handwritten provider protocol branch '{}' is forbidden; consume PROVIDER_EDITOR_PROTOCOL_TABLE.",
                                rel,
                                idx + 1,
                                pat
                            ));
                        }
                    }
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
