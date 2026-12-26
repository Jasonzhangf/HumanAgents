use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use ha_compile_gate::{collect_rs_files, contains_fn_decl, contains_manual_table_scan, strip_comments_and_cfg_test};

#[path = "src/op_contract_table.rs"]
pub mod op_contract_table;
#[path = "src/prompt_table.rs"]
pub mod prompt_table;
#[path = "src/role_budget_table.rs"]
pub mod role_budget_table;
#[path = "src/env_tuning_table.rs"]
pub mod env_tuning_table;
#[path = "src/prompt_kernel_table.rs"]
pub mod prompt_kernel_table;

use op_contract_table::{
    RoleSurfaceMask, ACP_OP_CONTRACT_TABLE, ARCHITECTURAL_PERMISSION_LAW_TABLE,
    HTTP_UI_OP_CONTRACT_TABLE, OPERATION_CONTRACT_TABLE, ROLE_TOOL_SURFACE_BUDGET_TABLE,
    TOOL_GROUP_TABLE,
};
use prompt_table::{
    PromptToolCategory, PROMPT_ITEM_TABLE, PROMPT_ROLE_COMPOSITION_TABLE,
    STANDALONE_PROMPT_TABLE,
};

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let compiled_dir = out_dir.join("compiled_prompts");
    fs::create_dir_all(&compiled_dir).expect("create compiled_prompts dir");

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/prompt_table.rs");
    println!("cargo:rerun-if-changed=src/op_contract_table.rs");
    println!("cargo:rerun-if-changed=src/role_budget_table.rs");
    println!("cargo:rerun-if-changed=src/env_tuning_table.rs");
    println!("cargo:rerun-if-changed=src/prompt_kernel_table.rs");

    if let Err(violations) = check_crate_dir(&manifest_dir) {
        panic!(
            "COMPILE_GATE_VIOLATION [ha-config]: {} violation(s) detected:\n{}",
            violations.len(),
            violations.join("\n")
        );
    }
    compile_and_verify_op_contract_lists(&out_dir);

    let mut item_map = BTreeMap::new();
    for item in PROMPT_ITEM_TABLE {
        let abs = manifest_dir.join(item.rel_path);
        println!("cargo:rerun-if-changed={}", item.rel_path);
        let content = fs::read_to_string(&abs).unwrap_or_else(|err| {
            panic!(
                "prompt item `{}` missing at {}: {err}",
                item.id,
                abs.display()
            )
        });
        assert!(
            !content.trim().is_empty(),
            "prompt item `{}` at {} must not be empty",
            item.id,
            abs.display()
        );
        let content = render_role_budget_tokens(&content);
        if item_map.insert(item.id, content).is_some() {
            panic!("duplicate prompt item id `{}` in PROMPT_ITEM_TABLE", item.id);
        }
    }

    let mut seen_standalone = BTreeSet::new();
    for spec in STANDALONE_PROMPT_TABLE {
        assert!(
            seen_standalone.insert(spec.id),
            "duplicate standalone prompt id `{}` in STANDALONE_PROMPT_TABLE",
            spec.id
        );
        let abs = manifest_dir.join(spec.rel_path);
        println!("cargo:rerun-if-changed={}", spec.rel_path);
        let content = fs::read_to_string(&abs).unwrap_or_else(|err| {
            panic!(
                "standalone prompt `{}` missing at {}: {err}",
                spec.id,
                abs.display()
            )
        });
        assert!(
            !content.trim().is_empty(),
            "standalone prompt `{}` at {} must not be empty",
            spec.id,
            abs.display()
        );
        assert!(
            content.len() <= spec.max_bytes,
            "standalone prompt `{}` ({} bytes) exceeds max_bytes={} in STANDALONE_PROMPT_TABLE",
            spec.id,
            content.len(),
            spec.max_bytes
        );
    }

    let mut seen_roles = BTreeSet::new();
    for role in PROMPT_ROLE_COMPOSITION_TABLE {
        assert!(
            seen_roles.insert(role.role_id),
            "duplicate role_id `{}` in PROMPT_ROLE_COMPOSITION_TABLE",
            role.role_id
        );
        let has_human_channel = role
            .tool_categories
            .contains(&PromptToolCategory::HumanChannel);
        let has_tech_master_direct = role
            .tool_categories
            .contains(&PromptToolCategory::TechMasterDirect);
        let has_human_rel = role.item_ids.contains(&"user_relation_explicit_ceo");
        let has_isolated_rel = role.item_ids.contains(&"user_relation_isolated");
        let has_tech_master_rel = role.item_ids.contains(&"user_relation_tech_master");
        if has_human_channel {
            assert!(
                has_human_rel && !has_isolated_rel && !has_tech_master_rel,
                "role `{}` exposes HumanChannel so it must include `user_relation_explicit_ceo` and exclude `user_relation_isolated`",
                role.role_id
            );
        } else if has_tech_master_direct {
            assert!(
                has_tech_master_rel && !has_human_rel && !has_isolated_rel,
                "role `{}` exposes TechMasterDirect so it must include `user_relation_tech_master` and exclude `user_relation_explicit_ceo` and `user_relation_isolated`",
                role.role_id
            );
        } else {
            assert!(
                !has_human_rel && has_isolated_rel && !has_tech_master_rel,
                "role `{}` has no HumanChannel so it must include `user_relation_isolated` and exclude `user_relation_explicit_ceo`",
                role.role_id
            );
        }

        let mut parts = Vec::new();
        for item_id in role.item_ids {
            let body = item_map.get(item_id).unwrap_or_else(|| {
                panic!(
                    "role `{}` references unknown prompt item `{}`",
                    role.role_id, item_id
                )
            });
            parts.push(body.trim().to_string());
        }
        parts.push(format!(
            "<!-- compiled-prompt: role={} title=\"{}\" items=[{}] skills=[{}] -->",
            role.role_id,
            role.title,
            role.item_ids.join(","),
            role.routed_skills.join(",")
        ));
        let compiled_md = parts.join("\n\n") + "\n";
        assert!(
            compiled_md.len() <= role.max_compiled_bytes,
            "compiled prompt `{}` ({} bytes) exceeds max_compiled_bytes={} in PROMPT_ROLE_COMPOSITION_TABLE; deduplicate or move long-tail workflows into on-demand skills",
            role.compiled_filename,
            compiled_md.len(),
            role.max_compiled_bytes
        );
        write_if_changed(&compiled_dir.join(role.compiled_filename), &compiled_md);
    }
}


pub fn check_crate_dir(crate_dir: &Path) -> Result<(), Vec<String>> {
    let mut violations = Vec::new();
    let src_dir = crate_dir.join("src");
    let mut files = Vec::new();
    collect_rs_files(&src_dir, &mut files);
    files.sort();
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
    }
    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

fn render_role_budget_tokens(content: &str) -> String {
    let mut rendered = content.to_string();
    for rule in role_budget_table::ROLE_TURN_BUDGET_POLICY_TABLE {
        let Some(token) = rule.prompt_token else { continue };
        let value = if token.ends_with("MAX_FILES}}") {
            rule.max_changed_files
        } else {
            rule.max_tool_calls
        };
        rendered = rendered.replace(token, &value.to_string());
    }
    for (token, value) in prompt_kernel_table::PROMPT_KERNEL_TOKEN_TABLE {
        rendered = rendered.replace(*token, &value.to_string());
    }
    for leftover in rendered.split("{{").skip(1) {
        let token_head = leftover.split("}}").next().unwrap_or("");
        assert!(
            !token_head.starts_with("ROLE_BUDGET_")
                && !token_head.starts_with("RETRY_")
                && !token_head.starts_with("REVIEW_"),
            "unresolved prompt kernel token `{{{{{token_head}}}}}`"
        );
    }
    rendered
}

fn compile_and_verify_op_contract_lists(out_dir: &Path) {
    let mut seen_groups = BTreeSet::new();
    for grp in TOOL_GROUP_TABLE {
        assert!(
            !grp.code.trim().is_empty() && !grp.summary.trim().is_empty(),
            "TOOL_GROUP_TABLE entry `{}` must have non-empty code and summary",
            grp.code
        );
        assert!(
            seen_groups.insert(grp.code),
            "duplicate tool group code `{}` in TOOL_GROUP_TABLE",
            grp.code
        );
    }

    for b in ROLE_TOOL_SURFACE_BUDGET_TABLE {
        assert!(
            b.max_l1_tokens > 0 && b.max_l1_tokens <= 2_000,
            "ROLE_TOOL_SURFACE_BUDGET_TABLE entry `{}` max_l1_tokens={} must be in 1..=2000",
            b.name,
            b.max_l1_tokens
        );
    }

    let mut seen = BTreeMap::new();
    for row in OPERATION_CONTRACT_TABLE {
        assert!(
            !row.name.trim().is_empty() && !row.description.trim().is_empty(),
            "OPERATION_CONTRACT_TABLE entry `{}` must have non-empty name and description",
            row.name
        );
        assert_eq!(
            row.hot_roles.0 & !row.roles.0,
            0,
            "OPERATION_CONTRACT_TABLE entry `{}` has hot_roles bits outside roles",
            row.name
        );
        if seen.insert(row.name, row).is_some() {
            panic!("duplicate operation `{}` in OPERATION_CONTRACT_TABLE", row.name);
        }
        for alias in row.aliases {
            assert!(
                !alias.trim().is_empty(),
                "OPERATION_CONTRACT_TABLE entry `{}` contains empty alias",
                row.name
            );
            if seen.insert(alias, row).is_some() {
                panic!(
                    "duplicate alias `{alias}` on `{}` in OPERATION_CONTRACT_TABLE",
                    row.name
                );
            }
        }
    }

    let mut seen_http = BTreeSet::new();
    for row in HTTP_UI_OP_CONTRACT_TABLE {
        assert!(
            !row.route.trim().is_empty() && !row.guard.trim().is_empty(),
            "HTTP_UI_OP_CONTRACT_TABLE entry `{}` must have non-empty route and guard",
            row.route
        );
        assert!(
            seen_http.insert(row.route),
            "duplicate route `{}` in HTTP_UI_OP_CONTRACT_TABLE",
            row.route
        );
    }

    let mut seen_acp = BTreeSet::new();
    for row in ACP_OP_CONTRACT_TABLE {
        assert!(
            !row.method.trim().is_empty() && !row.guard.trim().is_empty(),
            "ACP_OP_CONTRACT_TABLE entry `{}` must have non-empty method and guard",
            row.method
        );
        assert!(
            seen_acp.insert(row.method),
            "duplicate method `{}` in ACP_OP_CONTRACT_TABLE",
            row.method
        );
    }

    for law in ARCHITECTURAL_PERMISSION_LAW_TABLE {
        assert!(
            !law.actor.is_empty()
                && !law.channel.is_empty()
                && !law.target.is_empty()
                && !law.guard.is_empty(),
            "ARCHITECTURAL_PERMISSION_LAW_TABLE row must not contain empty fields"
        );
    }

    let non_human = RoleSurfaceMask(
        RoleSurfaceMask::PATROL.0
            | RoleSurfaceMask::IMPLICIT.0
            | RoleSurfaceMask::MEMORY.0
            | RoleSurfaceMask::SUB_REVIEWER.0
            | RoleSurfaceMask::SUB_AUDITOR.0
            | RoleSurfaceMask::SUB_WORKER.0
            | RoleSurfaceMask::SUB_TECH_MASTER.0,
    );
    for human_tool in ["ask.user", "user.reply", "user.present", "browser.takeover", "vault.request_credential"] {
        let r = seen.get(human_tool).expect("human-only tool exists");
        assert_eq!(
            r.roles.0 & non_human.0,
            0,
            "human-only tool `{human_tool}` leaked into non-human role mask"
        );
    }
    for user_facing_tool in ["user.reply", "user.present"] {
        let tool_row = seen.get(user_facing_tool).expect("user-facing tool exists");
        assert_eq!(
            tool_row.roles,
            RoleSurfaceMask::USER_FACING,
            "`{user_facing_tool}` must be restricted strictly to RoleSurfaceMask::USER_FACING (CEO | EXPLICIT | TECH_MASTER)"
        );
    }
    let task_close_row = seen.get("task.close").expect("task.close tool exists");
    for user_facing_param in ["userReply"] {
        let param = task_close_row
            .params
            .iter()
            .find(|p| p.name == user_facing_param)
            .expect("task.close user-facing param exists");
        assert_eq!(
            param.visible_roles,
            RoleSurfaceMask::USER_FACING,
            "`task.close.{user_facing_param}` must be visible strictly to RoleSurfaceMask::USER_FACING"
        );
    }
    let turn_end_row = seen.get("turn.end").expect("turn.end tool exists");
    let user_summary_param = turn_end_row
        .params
        .iter()
        .find(|p| p.name == "userSummary")
        .expect("turn.end userSummary param exists");
    assert_eq!(
        user_summary_param.visible_roles,
        RoleSurfaceMask::USER_FACING,
        "`turn.end.userSummary` must be visible strictly to RoleSurfaceMask::USER_FACING"
    );
    for reviewer_param in ["verdict", "reportPath"] {
        let param = turn_end_row
            .params
            .iter()
            .find(|p| p.name == reviewer_param)
            .expect("reviewer turn.end param exists");
        assert_eq!(
            param.visible_roles,
            RoleSurfaceMask::SUB_REVIEWER,
            "`turn.end.{reviewer_param}` must be visible strictly to RoleSurfaceMask::SUB_REVIEWER"
        );
    }
    let non_workspace_writers = RoleSurfaceMask(
        RoleSurfaceMask::CEO.0
            | RoleSurfaceMask::MEMORY.0
            | RoleSurfaceMask::AUDITOR.0
            | RoleSurfaceMask::SUB_REVIEWER.0
            | RoleSurfaceMask::SUB_AUDITOR.0
            | RoleSurfaceMask::DESIGN_READONLY.0,
    );
    for write_tool in ["write_file", "edit_file"] {
        let r = seen.get(write_tool).expect("workspace write tool exists");
        assert_eq!(
            r.roles.0 & non_workspace_writers.0,
            0,
            "workspace write tool `{write_tool}` leaked into CEO or read-only role mask"
        );
    }

    for worker_forbidden in [
        "swarm.spawn",
        "task.create",
        "task.handoff",
        "ticket.create",
        "patrol.subscribe",
    ] {
        let r = seen.get(worker_forbidden).expect("orchestration tool exists");
        assert!(
            !r.roles.contains(RoleSurfaceMask::SUB_WORKER),
            "leaf SUB_WORKER must never expose `{worker_forbidden}`"
        );
        assert!(
            !r.roles.contains(RoleSurfaceMask::SUB_TECH_MASTER),
            "leaf SUB_TECH_MASTER must never expose `{worker_forbidden}`"
        );
        if matches!(worker_forbidden, "task.handoff" | "ticket.create" | "patrol.subscribe") {
            assert!(
                !r.roles.contains(RoleSurfaceMask::TECH_MASTER),
                "TECH_MASTER must never expose `{worker_forbidden}`"
            );
        }
    }

    for r in OPERATION_CONTRACT_TABLE {
        assert!(
            r.hot_roles.0 == 0 || r.expose_to_model,
            "OPERATION_CONTRACT_TABLE `{}` sets non-empty hot_roles without expose_to_model=true (use .expose(...))",
            r.name
        );
        assert!(
            !r.expose_to_model || r.hot_roles.0 != 0,
            "OPERATION_CONTRACT_TABLE `{}` sets expose_to_model=true with empty hot_roles (dead .expose(R::NONE))",
            r.name
        );
    }
    for (tool, expected_roles) in [
        (
            "swarm.list",
            RoleSurfaceMask::CEO
                .or(RoleSurfaceMask::EXPLICIT)
                .or(RoleSurfaceMask::IMPLICIT)
                .or(RoleSurfaceMask::PATROL)
                .or(RoleSurfaceMask::AUDITOR)
                .or(RoleSurfaceMask::SUB_AUDITOR)
                .or(RoleSurfaceMask::TECH_MASTER),
        ),
        (
            "swarm.read",
            RoleSurfaceMask::CEO
                .or(RoleSurfaceMask::EXPLICIT)
                .or(RoleSurfaceMask::IMPLICIT)
                .or(RoleSurfaceMask::AUDITOR)
                .or(RoleSurfaceMask::SUB_AUDITOR)
                .or(RoleSurfaceMask::TECH_MASTER)
                .or(RoleSurfaceMask::SUB_WORKER)
                .or(RoleSurfaceMask::SUB_REVIEWER),
        ),
        ("swarm.rewire", RoleSurfaceMask::IMPLICIT),
        ("swarm.post", RoleSurfaceMask::SUB_WORKER),
    ] {
        let r = seen.get(tool).expect("swarm visibility contract tool exists");
        assert!(
            r.expose_to_model && r.hot_roles.contains(expected_roles),
            "OPERATION_CONTRACT_TABLE `{tool}` must be exposed on expected role mask"
        );
    }

    let surfaces: &[(&str, &str, RoleSurfaceMask)] = &[
        ("TOOLS_CEO", "MODEL_TOOLS_CEO", RoleSurfaceMask::CEO),
        ("TOOLS_EXPLICIT", "MODEL_TOOLS_EXPLICIT", RoleSurfaceMask::EXPLICIT),
        ("TOOLS_PATROL", "MODEL_TOOLS_PATROL", RoleSurfaceMask::PATROL),
        ("TOOLS_IMPLICIT", "MODEL_TOOLS_IMPLICIT", RoleSurfaceMask::IMPLICIT),
        ("TOOLS_MEMORY", "MODEL_TOOLS_MEMORY", RoleSurfaceMask::MEMORY),
        ("TOOLS_AUDITOR", "MODEL_TOOLS_AUDITOR", RoleSurfaceMask::AUDITOR),
        ("TOOLS_TECH_MASTER", "MODEL_TOOLS_TECH_MASTER", RoleSurfaceMask::TECH_MASTER),
        ("TOOLS_SUB_REVIEWER", "MODEL_TOOLS_SUB_REVIEWER", RoleSurfaceMask::SUB_REVIEWER),
        ("TOOLS_SUB_AUDITOR", "MODEL_TOOLS_SUB_AUDITOR", RoleSurfaceMask::SUB_AUDITOR),
        ("TOOLS_SUB_WORKER", "MODEL_TOOLS_SUB_WORKER", RoleSurfaceMask::SUB_WORKER),
        ("TOOLS_SUB_TECH_MASTER", "MODEL_TOOLS_SUB_TECH_MASTER", RoleSurfaceMask::SUB_TECH_MASTER),
        ("TOOLS_DESIGN_AUTHOR", "MODEL_TOOLS_DESIGN_AUTHOR", RoleSurfaceMask::DESIGN_AUTHOR),
        ("TOOLS_DESIGN_READONLY", "MODEL_TOOLS_DESIGN_READONLY", RoleSurfaceMask::DESIGN_READONLY),
    ];

    let mut code = String::from("// @generated by build.rs from OPERATION_CONTRACT_TABLE\n");
    for (auth_const, model_const, bit) in surfaces {
        let mut auth_names: Vec<&str> = Vec::new();
        let mut model_names: Vec<&str> = Vec::new();
        for r in OPERATION_CONTRACT_TABLE.iter().filter(|r| r.roles.contains(*bit)) {
            auth_names.push(r.name);
            for alias in r.aliases {
                auth_names.push(alias);
            }
            if r.expose_to_model {
                model_names.push(r.name);
            }
        }
        if auth_names.contains(&"approval.approve") {
            assert!(
                auth_names.contains(&"approval.reject") && auth_names.contains(&"approval.escalate"),
                "surface `{auth_const}` violates approval-triad closure"
            );
        }
        let joined_auth = auth_names
            .iter()
            .map(|n| format!("{n:?}"))
            .collect::<Vec<_>>()
            .join(", ");
        let joined_model = model_names
            .iter()
            .map(|n| format!("{n:?}"))
            .collect::<Vec<_>>()
            .join(", ");
        code.push_str(&format!("pub const {auth_const}: &[&str] = &[{joined_auth}];\n"));
        code.push_str(&format!("pub const {model_const}: &[&str] = &[{joined_model}];\n"));
    }
    write_if_changed(&out_dir.join("compiled_op_lists.rs"), &code);
}

fn write_if_changed(path: &Path, content: &str) {
    if let Ok(existing) = fs::read_to_string(path) {
        if existing == content {
            return;
        }
    }
    fs::write(path, content).unwrap_or_else(|err| {
        panic!("failed writing compiled output {}: {err}", path.display());
    });
}
