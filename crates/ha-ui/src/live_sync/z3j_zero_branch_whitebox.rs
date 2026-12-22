//! Whitebox behavioral and zero-branch regression tests for Z3J live_sync refactor.

use super::*;
use ha_types::{SubagentRole, TaskStatus};
use serde_json::json;

const PURE_HEADER: &str = concat!("// @chip:", "circuit-pure");

const Z3J_TARGETS: &[&str] = &[
    "actions.rs",
    "bootstrap.rs",
    "generic_ops.rs",
    "hydrate.rs",
    "hydrate_extras.rs",
    "task_detail.rs",
];

fn production_prefix(src: &str) -> &str {
    src.split("#[cfg(test)]").next().unwrap_or(src)
}

fn count_if_match_tokens(src: &str) -> usize {
    src.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|tok| *tok == "if" || *tok == "match")
        .count()
}

#[test]
fn z3j_target_files_declare_circuit_pure_and_zero_branch() {
    for rel in Z3J_TARGETS {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/live_sync")
            .join(rel);
        let src = std::fs::read_to_string(&path).map_err(|e| format!("read {rel}: {e}")).unwrap();
        assert!(
            src.lines().take(24).any(|line| line.trim() == PURE_HEADER),
            "{rel} must declare the circuit-pure header"
        );
        let prod = production_prefix(&src);
        assert_eq!(
            count_if_match_tokens(prod),
            0,
            "{rel} production section must have zero handwritten if/match tokens"
        );
    }
}

#[test]
fn z3j_parsers_and_escaping_preserve_semantics() {
    assert_eq!(parse_task_status_str("running"), TaskStatus::Running);
    assert_eq!(parse_task_status_str("readyForReview"), TaskStatus::ReadyForReview);
    assert_eq!(parse_task_status_str("unknown"), TaskStatus::Queued);
    assert_eq!(parse_subagent_role_str("reviewer"), Some(SubagentRole::Reviewer));
    assert_eq!(parse_subagent_role_str("other"), None);
    assert_eq!(normalize_ticket_kind("bug"), "bug");
    assert_eq!(normalize_ticket_kind("unknown"), "feature");
    assert_eq!(q("a\"b\n"), "\"a\\\"b\\n\"");
    assert_eq!(short_ts("2026-12-22T01:02:03"), "01:02:03");
}

#[test]
fn z3j_hydrators_keep_startup_gate_and_ota_flags() {
    let mut store = UiV2AppStore::default();
    hydrate_startup_gate(
        &mut store,
        &json!({"gate": {"paused": true, "reason": "restart storm"}}),
    );
    assert_eq!(store.startup_gate_reason.as_deref(), Some("restart storm"));
    hydrate_startup_gate(&mut store, &json!({"gate": {"paused": false}}));
    assert_eq!(store.startup_gate_reason, None);

    hydrate_ota_status(
        &mut store,
        &json!({
            "pendingUpdateReady": true,
            "pendingRelease": {"version": "1.2.3", "releaseId": "rel-1"}
        }),
    );
    assert_eq!(store.remote_flags.ota_staged_version.as_deref(), Some("1.2.3"));
    assert_eq!(store.remote_flags.ota_staged_release_id.as_deref(), Some("rel-1"));
    hydrate_ota_status(&mut store, &json!({"pendingUpdateReady": false}));
    assert_eq!(store.remote_flags.ota_staged_version, None);
}
