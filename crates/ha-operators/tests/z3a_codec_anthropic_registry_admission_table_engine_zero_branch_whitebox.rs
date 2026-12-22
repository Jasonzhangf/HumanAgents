use ha_operators::fsm::{
    lookup_admission_by_wire_kind, lookup_dispatch_purpose_policy, resolve_gate_tier_task_kind,
    table_evaluate_transition, ArchiveRequirement, CanonicalDispatchKind, TransitionRule,
};
use ha_operators::tool_ops::is_pure_readonly_tool;
use ha_types::{BugKind, DispatchPurposeKind, TaskKind};

fn source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read source")
}

#[test]
fn z3a_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/codec_anthropic.rs",
        "src/tool_ops/registry.rs",
        "src/fsm/dispatch_policy_op/admission.rs",
        "src/fsm/table_engine.rs",
    ] {
        assert!(
            source(rel).lines().next().unwrap_or("") == "// @chip:circuit-pure",
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z3a_admission_kinds_archives_and_gate_tiers_preserved() {
    assert_eq!(CanonicalDispatchKind::Simple.as_str(), "simple");
    assert_eq!(CanonicalDispatchKind::Discussion.as_str(), "discussion");
    assert_eq!(CanonicalDispatchKind::Dev.as_str(), "dev");
    assert_eq!(CanonicalDispatchKind::Work.as_str(), "work");
    assert!(!ArchiveRequirement::None.requires_archive());
    assert!(ArchiveRequirement::ActiveBug.requires_archive());
    assert!(ArchiveRequirement::ActiveFeature.requires_archive());
    assert!(ArchiveRequirement::ActiveBugOrFeature.requires_archive());
    assert_eq!(
        ArchiveRequirement::ActiveBug.expected_single_bug_kind(),
        Some(BugKind::Bug)
    );
    assert_eq!(
        ArchiveRequirement::ActiveFeature.expected_single_bug_kind(),
        Some(BugKind::Feature)
    );
    assert_eq!(ArchiveRequirement::None.expected_single_bug_kind(), None);
    assert_eq!(
        ArchiveRequirement::ActiveBugOrFeature.expected_single_bug_kind(),
        None
    );
    assert_eq!(resolve_gate_tier_task_kind(Some(" FAST ")), Some(TaskKind::Fast));
    assert_eq!(resolve_gate_tier_task_kind(Some("simple")), Some(TaskKind::Simple));
    assert_eq!(resolve_gate_tier_task_kind(Some("   ")), None);
    assert_eq!(resolve_gate_tier_task_kind(Some("unknown")), None);
    assert_eq!(resolve_gate_tier_task_kind(None), None);
    let debug = lookup_admission_by_wire_kind("debug").unwrap();
    assert_eq!(debug.canonical_kind, CanonicalDispatchKind::Debug);
    assert!(lookup_dispatch_purpose_policy(DispatchPurposeKind::MemoryAudit).is_memory_background);
}

#[test]
fn z3a_tool_registry_and_table_engine_behaviors_preserved() {
    assert!(is_pure_readonly_tool("file.read"));
    assert!(is_pure_readonly_tool("grep_search"));
    assert!(!is_pure_readonly_tool("write_file"));
    assert!(!is_pure_readonly_tool("nonexistent.tool"));

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum S {
        A,
        B,
    }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum O {
        Go,
        Stop,
    }
    let rules = [TransitionRule::new(S::A, O::Go, S::B)];
    assert_eq!(
        table_evaluate_transition(S::A, O::Go, &rules, |_, _| "denied").unwrap(),
        S::B
    );
    assert_eq!(
        table_evaluate_transition(S::A, O::Stop, &rules, |_, _| "denied by table").unwrap_err(),
        "denied by table"
    );
}
