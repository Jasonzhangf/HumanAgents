//! Whitebox architectural tests asserting that all 5 discrete security-policy
//! decisions in `crates/ha-operators/src/tool_ops/safety_guard.rs` are declared
//! as `@table:decisions` / `@table:protocols` tables and evaluated via
//! `appsdk_table_engine::find_rule` / `FlagRowPolicy`.

use std::fs;
use std::path::Path;

fn read_safety_guard_source() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/tool_ops/safety_guard.rs");
    fs::read_to_string(&path).expect("read src/tool_ops/safety_guard.rs")
}

#[test]
fn safety_guard_declares_all_five_policy_tables_and_removes_handwritten_branches() {
    let src = read_safety_guard_source();

    // All 5 migrated decisions must be backed by declarative `@table:` declarations.
    let required_headers = [
        "// @table:decisions object=HeredocConsumerPolicy module=safety_guard",
        "// @table:protocols id=safety_guard.protected_charter_path object=ProtectedCharterPath module=safety_guard direction=inbound protocol=safety-guard-charter-path",
        "// @table:decisions object=FileWriteGuardPolicy module=safety_guard",
        "// @table:protocols id=safety_guard.dangerous_destructive_target object=DangerousDestructiveTarget module=safety_guard direction=inbound protocol=safety-guard-destructive-target",
        "// @table:decisions object=WriteLockedDeletePolicy module=safety_guard",
        "// @table:decisions object=FlagRuleShapePolicy module=safety_guard",
        "// @table:protocols id=safety_guard.blocked_flag_scope object=BlockedFlagScope module=safety_guard direction=inbound protocol=safety-guard-blocked-flag-scope",
        "// @table:decisions object=ShellGuardVerdictPolicy module=safety_guard",
    ];
    for header in required_headers {
        assert!(
            src.contains(header),
            "safety_guard.rs must declare table header: {header}"
        );
    }

    let required_consts = [
        "pub const PROTECTED_CHARTER_PATH_TABLE:",
        "pub const FILE_WRITE_GUARD_POLICY_TABLE:",
        "pub const DANGEROUS_DESTRUCTIVE_TARGETS_TABLE:",
        "pub const WRITE_LOCKED_DELETE_POLICY_TABLE:",
        "pub const FLAG_RULE_SHAPE_POLICY_TABLE:",
        "pub const BLOCKED_FLAG_SCOPE_TABLE:",
        "pub const SHELL_GUARD_VERDICT_POLICY_TABLE:",
    ];
    for decl in required_consts {
        assert!(
            src.contains(decl),
            "safety_guard.rs must define table constant: {decl}"
        );
    }

    // Evaluators must delegate to `appsdk_table_engine::find_rule` and `FlagRowPolicy`.
    assert!(
        src.contains("appsdk_table_engine::find_rule"),
        "safety_guard.rs must evaluate protocol lookup tables via appsdk_table_engine::find_rule"
    );
    assert!(
        src.contains("FlagRowPolicy"),
        "safety_guard.rs must evaluate boolean FlagRow decision tables via FlagRowPolicy"
    );

    // Confirm the legacy handwritten discrete policy branches are removed.
    let forbidden_legacy_branches = [
        "dir.eq_ignore_ascii_case(\".agents\")",
        "dir.eq_ignore_ascii_case(\"charters\")",
        "cleaned == \"~/*\"",
        "cleaned == \"$HOME/*\"",
        "else if f.starts_with(\"--\")",
        "if rule.scope == \"protected_or_wildcard\"",
        "if expanded_tok.starts_with(&format!(\"{dir_clean}/\"))",
    ];
    for legacy in forbidden_legacy_branches {
        assert!(
            !src.contains(legacy),
            "safety_guard.rs must not retain legacy handwritten policy branch: {legacy}"
        );
    }
}
