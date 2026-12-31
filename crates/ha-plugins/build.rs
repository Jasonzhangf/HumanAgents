use ha_compile_gate::*;
use std::fs;
use std::path::Path;

/// G15 one-way ratchet for legacy handwritten string-literal branches in `ha-plugins`.
const ALLOWED_G15_LEGACY_STRING_MATCH_FNS: &[&str] = &[
    "bin/ha-plugin-agy.rs::AgySidecarHandler::handle",
    "bin/ha-plugin-pi.rs::PiSidecarHandler::handle",
    "bin/ha-plugin-qqbot.rs::QqbotSidecarHandler::handle",
    "hot_override.rs::DefaultHotOverridePlugin::dry_run_report_json",
    "patrol_jobs.rs::DefaultPatrolPlugin::finish_patrol_trigger_after_optional_script",
    "patrol_jobs.rs::DefaultPatrolPlugin::project_patrol_jobs_for_overview",
    "pi_backend/checkpoint_rpc.rs::KernelRuntime::handle_pi_ctrl_http",
    "pi_backend/checkpoint_rpc.rs::KernelRuntime::handle_pi_step_end",
    "pi_backend/checkpoint_rpc.rs::read_http_post_json",
    "pi_backend/cli_args.rs::probe_pi_model",
    "pi_backend/controller_ext.rs::is_pi_builtin_superseded_tool",
    "sidecar_server.rs::SidecarConfig::is_rehearsal_mode",
];

fn main() {
    println!("cargo:rerun-if-changed=src");
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string());
    if let Err(violations) = check_crate_dir(Path::new(&manifest_dir)) {
        panic!(
            "COMPILE_GATE_VIOLATION [ha-plugins]: {} violation(s) detected:\n{}",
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
        let content = match fs::read_to_string(&file) {
            Ok(c) => c,
            Err(err) => {
                violations.push(format!("COMPILE_GATE_VIOLATION [IO]: failed to read src/{}: {}", rel, err));
                continue;
            }
        };
        let prod = strip_comments_and_cfg_test(&content);
        let lines: Vec<&str> = prod.lines().collect();
        for (idx, line) in lines.iter().enumerate() {
            let line_no = idx + 1;
            if contains_manual_table_scan(&lines, idx)
                || contains_fn_decl(line, "table_rows")
                || contains_fn_decl(line, "table_select")
            {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G1]: src/{}:{}: manual table scan or helper is forbidden.",
                    rel, line_no
                ));
            }
            if let Some(table_name) = extract_table_decl_name(line) {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G2]: src/{}:{}: private decision table `{}` is forbidden in ha-plugins.",
                    rel, line_no, table_name
                ));
            }
            if line.contains("\"bugs.jsonl\"") || line.contains("\"tickets.jsonl\"") {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G4]: src/{}:{}: direct ledger file access is forbidden in ha-plugins.",
                    rel, line_no
                ));
            }
            if let Some(pat) = contains_handwritten_tool_name_branch(&lines, idx) {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G11]: src/{}:{}: handwritten tool-name branch `{}` is forbidden in ha-plugins; use ha_operators::fsm::tool_permission_policy_op tables.",
                    rel, line_no, pat
                ));
            }
            if let Some(pat) = contains_handwritten_path_permission_bypass(line) {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G11]: src/{}:{}: handwritten path/permission bypass `{}` is forbidden in ha-plugins; use unified S5ToolSandboxPlan / check_read_path_boundary.",
                    rel, line_no, pat
                ));
            }
            if let Some(pat) = contains_handwritten_role_permission_branch(&lines, idx) {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G11]: src/{}:{}: handwritten role/permission branch `{}` is forbidden in ha-plugins; use ha_operators::fsm::tool_permission_policy_op tables.",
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
