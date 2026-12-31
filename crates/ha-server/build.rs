use std::fs;
use std::path::Path;
use ha_compile_gate::*;

// Explicitly registered ha-server tables. Every const/static/LazyLock/OnceLock `*_TABLE`
// declaration in this crate must be listed here with its owner reason.
const ALLOWED_SERVER_TABLES: &[&str] = &[
    // CLI argument/subcommand dispatch in main.rs (non-business CLI routing).
    "CLI_CONFIG_FLAG_TABLE",
    "SERVER_CLI_COMMAND_TABLE",
    "DAEMON_CLI_SUBCOMMAND_TABLE",
    // CLI client route dispatch tables (HTTP client mapping only).
    "CLI_BUG_OP_ROUTE_TABLE",
    "CLI_WORKSPACE_OP_ROUTE_TABLE",
    "CLI_CLIENT_COMMAND_TABLE",
    // HTTP protocol route table (transport mount table; permissions live in ha-config).
    "HTTP_PROTOCOL_ROUTE_TABLE",
    // ACP JSON-RPC method route table (transport dispatch; permissions live in ha-config).
    "ACP_METHOD_TABLE",
];

const FORBIDDEN_SILENT_CALLS: &[&str] = &[
    "stop_agent_cascade(",
    "qqbot_start_gateway(",
    "cas_task_transition(",
    "reopen_bug(",
    "record_task_input(",
    "enqueue_task_turn(",
    "store.append(",
];

/// G15 one-way ratchet for legacy handwritten string-literal branches in `ha-server`.
const ALLOWED_G15_LEGACY_STRING_MATCH_FNS: &[&str] = &[
    "cli_client.rs::bug_create_handler",
    "cli_client.rs::build_bug_update_fields",
    "cli_client.rs::collect_bug_dispatch_ids",
    "cli_client.rs::extract_external_projects",
    "cli_client.rs::resolve_project_target",
    "daemon/lkg_rollback.rs::run_daemon_subcommand",
    "daemon/ota_upgrade.rs::ensure_node_identity",
    "daemon/ota_upgrade.rs::loopback_http_get_json",
    "daemon/service_install.rs::activate_daemon_permission",
    "guardian/audit.rs::read_ceo_url_from_config",
    "guardian/supervisor.rs::GuardianState::rollback_active",
    "main.rs::detect_startup_power_tier",
    "main.rs::run_guardian_cli",
    "node_proxy/sse_proxy.rs::proxy_to_node",
    "routes/query_table.rs::infer_file_mime_type",
    "routes/resource_op.rs::op_plugin_rehearse",
    "routes/tasks.rs::is_closed_ticket_json",
    "routes/ui.rs::resolve_ui_static_path",
    "ui_bundle.rs::validate_bundle_asset_rel",
];

fn main() {
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=Cargo.toml");
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string());
    if let Err(violations) = check_crate_dir(Path::new(&manifest_dir)) {
        panic!(
            "COMPILE_GATE_VIOLATION [ha-server]: {} violation(s) detected:\n{}",
            violations.len(),
            violations.join("\n")
        );
    }
}

pub fn check_crate_dir(crate_dir: &Path) -> Result<(), Vec<String>> {
    let mut violations = Vec::new();

    // G5 (Cargo.toml): forbid ha-store / ha_store in [dependencies]
    let cargo_toml = crate_dir.join("Cargo.toml");
    if cargo_toml.exists() {
        match fs::read_to_string(&cargo_toml) {
            Ok(content) => check_cargo_toml(&content, &mut violations),
            Err(err) => violations.push(format!(
                "COMPILE_GATE_VIOLATION [IO]: failed to read Cargo.toml: {}",
                err
            )),
        }
    }

    let src_dir = crate_dir.join("src");
    if !src_dir.exists() {
        return if violations.is_empty() {
            Ok(())
        } else {
            Err(violations)
        };
    }

    let mut files = Vec::new();
    collect_rs_files(&src_dir, &mut files);
    files.sort();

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
        let prod = strip_comments_and_cfg_test(&content);
        let lines: Vec<&str> = prod.lines().collect();

        for (idx, line) in lines.iter().copied().enumerate() {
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

            // G2: forbid unregistered decision tables in ha-server (const/static/LazyLock/OnceLock)
            if let Some(table_name) = extract_table_decl_name(line) {
                if !ALLOWED_SERVER_TABLES.contains(&table_name) {
                    violations.push(format!(
                        "COMPILE_GATE_VIOLATION [G2]: src/{}:{}: decision table `{}` is forbidden in ha-server; register it explicitly with owner reason or sink it into ha-operators.",
                        rel, line_no, table_name
                    ));
                }
            }

            // G6: forbid silent `let _ =` on authoritative write paths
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
            }

            // G4: forbid direct access to bugs.jsonl / tickets.jsonl
            if line.contains("\"bugs.jsonl\"") || line.contains("\"tickets.jsonl\"") {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G4]: src/{}:{}: direct reference to bugs.jsonl/tickets.jsonl is forbidden in ha-server.",
                    rel, line_no
                ));
            }

            // G5 (src): forbid ha-store / ha_store penetration
            if line.contains("ha-store") || line.contains("ha_store") {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G5]: src/{}:{}: direct ha-store/ha_store reference is forbidden in ha-server; route through ha-runtime.",
                    rel, line_no
                ));
            }

            // G11a/G11b/G11c: forbid handwritten tool-name branches, path allowlists, and role/permission checks.
            if let Some(pat) = contains_handwritten_tool_name_branch(&lines, idx) {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G11]: src/{}:{}: handwritten tool-name branch `{}` is forbidden in ha-server.",
                    rel, line_no, pat
                ));
            }
            if let Some(pat) = contains_handwritten_path_permission_bypass(line) {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G11]: src/{}:{}: handwritten path/permission bypass `{}` is forbidden in ha-server.",
                    rel, line_no, pat
                ));
            }
            if let Some(pat) = contains_handwritten_role_permission_branch(&lines, idx) {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G11]: src/{}:{}: handwritten role/permission branch `{}` is forbidden in ha-server; route through ha_config / ha_operators PDP tables.",
                    rel, line_no, pat
                ));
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

fn check_cargo_toml(content: &str, violations: &mut Vec<String>) {
    let mut section = String::new();
    for (idx, raw_line) in content.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_string();
            continue;
        }
        let in_prod_deps = section == "dependencies" || section.starts_with("dependencies.");
        if in_prod_deps && (line.contains("ha-store") || line.contains("ha_store")) {
            violations.push(format!(
                "COMPILE_GATE_VIOLATION [G5]: Cargo.toml:{}: direct `ha-store` dependency in [dependencies] is forbidden in ha-server.",
                line_no
            ));
        }
    }
}

