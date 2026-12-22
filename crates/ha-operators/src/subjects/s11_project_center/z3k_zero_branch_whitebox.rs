//! Whitebox behavioral and zero-branch regression tests for Z3K S11 project center refactor.

use super::*;

const PURE_HEADER: &str = concat!("// @chip:", "circuit-pure");

fn production_prefix(src: &str) -> &str {
    src.split("#[cfg(test)]").next().unwrap_or(src)
}

fn count_if_match_tokens(src: &str) -> usize {
    let code_only: String = src
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    code_only
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|tok| *tok == "if" || *tok == "match")
        .count()
}

#[test]
fn z3k_s11_project_center_declares_circuit_pure_and_zero_branch() {
    let src = include_str!("mod.rs");
    assert!(
        src.lines().take(24).any(|line| line.trim() == PURE_HEADER),
        "mod.rs must declare the circuit-pure header"
    );
    assert_eq!(
        count_if_match_tokens(production_prefix(src)),
        0,
        "mod.rs production section must have zero handwritten if/match tokens"
    );
}

#[test]
fn z3k_s11_title_role_and_label_helpers_preserve_semantics() {
    assert_eq!(
        clean_display_title("收到消息唤醒：【派发协助】`修复` **验收**（HA-ERR-42）"),
        "修复 验收"
    );
    assert_eq!(clean_display_title("   "), "");
    assert_eq!(role_display_name("memory"), "记忆 Agent");
    assert_eq!(role_display_name("unknown"), "");
    assert_eq!(role_code_for_actor("user", None), "user");
    assert_eq!(role_code_for_actor("system:reconcile", None), "system");
    assert_eq!(
        role_code_for_actor("proj:reviewer", Some(SubagentRole::Reviewer)),
        "reviewer"
    );
    assert_eq!(
        role_code_for_actor("proj:worker", Some(SubagentRole::Worker)),
        "worker"
    );
    assert_eq!(
        format_source_actor_label("global", "全局", "ceo"),
        "全局 · CEO"
    );
    assert_eq!(
        format_source_actor_label("pid", "项目", "explicit"),
        "项目 · 交互 Agent"
    );
}
