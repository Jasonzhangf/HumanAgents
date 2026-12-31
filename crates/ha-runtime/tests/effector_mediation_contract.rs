use std::fs;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

/// Strip `//` line comments so contract checks do not trip on docstrings/comments.
fn strip_line_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    for line in src.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("//") {
            out.push('\n');
            continue;
        }
        let code = line.split("//").next().unwrap_or("");
        out.push_str(code);
        out.push('\n');
    }
    out
}

fn has_pub_fn_decl(src: &str, name: &str) -> bool {
    let needle_sync = format!("pub fn {name}(");
    let needle_async = format!("pub async fn {name}(");
    src.lines().any(|line| {
        let t = line.trim_start();
        t.starts_with(&needle_sync) || t.starts_with(&needle_async)
    })
}

const NARROWED_BUG_METHODS: &[&str] = &[
    "create_bug",
    "update_bug_with_actor",
    "dispatch_bugs_to_explicit",
    "clear_auto_dispatch_cooldown",
];

const NARROWED_TICKET_METHODS: &[&str] = &[
    "next_root_ticket_id",
    "next_sub_ticket_id",
    "attach_ticket_review_receipt",
    "close_sub_ticket",
    "resolve_or_reject_ticket",
    "resolve_or_reject_ticket_with_outcome",
];

const FORBIDDEN_EXTERNAL_CALLS: &[&str] = &[
    ".create_bug(",
    ".update_bug_with_actor(",
    ".dispatch_bugs_to_explicit(",
    ".clear_auto_dispatch_cooldown(",
    ".next_root_ticket_id(",
    ".next_sub_ticket_id(",
    ".attach_ticket_review_receipt(",
    ".close_sub_ticket(",
    ".resolve_or_reject_ticket(",
    ".resolve_or_reject_ticket_with_outcome(",
    ".mint_dispatch_ticket_with_kind_and_bugs(",
    ".create_structured_ticket_with_wakeup_opt(",
    ".create_structured_ticket_with_wakeup_status_admitted(",
];

#[test]
fn bugs_and_tickets_narrow_bare_string_bypass_methods_out_of_pub_surface() {
    let root = repo_root();
    let bugs_src = fs::read_to_string(root.join("crates/ha-runtime/src/bugs.rs"))
        .expect("read bugs.rs");
    let tickets_src = fs::read_to_string(root.join("crates/ha-runtime/src/tickets.rs"))
        .expect("read tickets.rs");

    for name in NARROWED_BUG_METHODS {
        assert!(
            !has_pub_fn_decl(&bugs_src, name),
            "bugs.rs must NOT expose bare-string bypass `{name}` as `pub fn`"
        );
    }
    for name in NARROWED_TICKET_METHODS {
        assert!(
            !has_pub_fn_decl(&tickets_src, name),
            "tickets.rs must NOT expose bare-string bypass `{name}` as `pub fn`"
        );
    }

    // Authoritative mediated entry points remain public.
    for required in [
        "create_bug_via_chip",
        "update_bug_via_chip",
        "dispatch_bug_via_chip",
        "dispatch_bug_via_chip_with_mode",
        "dispatch_bugs_batch_to_explicit",
    ] {
        assert!(
            has_pub_fn_decl(&bugs_src, required),
            "bugs.rs must keep mediated entry point `{required}` public"
        );
    }
    for required in ["create_ticket_via_chip", "settle_ticket_via_chip"] {
        assert!(
            has_pub_fn_decl(&tickets_src, required),
            "tickets.rs must keep mediated entry point `{required}` public"
        );
    }
}

#[test]
fn external_crates_route_bug_and_ticket_mutations_through_mediated_entries() {
    let root = repo_root();
    let mut files = Vec::new();
    collect_rs_files(&root.join("crates/ha-server/src"), &mut files);
    collect_rs_files(&root.join("crates/ha-plugins/src"), &mut files);
    files.sort();
    assert!(!files.is_empty(), "expected ha-server/ha-plugins source files");

    let mut violations = Vec::new();
    for path in files {
        let rel = path
            .strip_prefix(&root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let raw = fs::read_to_string(&path).expect("read source file");
        let code = strip_line_comments(&raw);
        for (idx, line) in code.lines().enumerate() {
            for forbidden in FORBIDDEN_EXTERNAL_CALLS {
                if line.contains(forbidden) {
                    violations.push(format!("{rel}:{}: forbidden bypass call `{forbidden}`", idx + 1));
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "external crates must not call narrowed bare-string Bug/Ticket mutation bypasses:\n{}",
        violations.join("\n")
    );

    let resource_op = strip_line_comments(
        &fs::read_to_string(root.join("crates/ha-server/src/routes/resource_op.rs"))
            .expect("read resource_op.rs"),
    );
    for mediated in [
        "ha_runtime::bugs::create_bug_via_chip(",
        "ha_runtime::bugs::update_bug_via_chip(",
        "ha_runtime::tickets::create_ticket_via_chip(",
        "ha_runtime::tickets::settle_ticket_via_chip(",
    ] {
        assert!(
            resource_op.contains(mediated),
            "resource_op.rs must route mutations through `{mediated}`"
        );
    }
}
