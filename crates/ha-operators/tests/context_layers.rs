use ha_operators::context_op::build_checkpoints_context_prompt;
use ha_types::CheckpointData;

fn checkpoint(n: usize) -> CheckpointData {
    CheckpointData {
        checkpoint_id: format!("ref-{n}"),
        turn_count: n as u64,
        outcome: if n == 2 { "failed" } else { "succeeded" }.into(),
        title: format!("Title {n}"),
        summary: format!("Summary {n}"),
        detail: format!("evidence-{n}!"),
        created_at: "2026-12-12T00:00:00Z".into(),
        compressed: None,
        recovery_state: None,
    }
}

#[test]
fn chronological_cache_prefix_survives_a_failed_turn() {
    let history = [checkpoint(1), checkpoint(2), checkpoint(3)];
    let first = build_checkpoints_context_prompt(&history[..2]);
    let next = build_checkpoints_context_prompt(&history);
    assert!(next.starts_with(&first));
    assert!(!next.contains("Summary 2"));
    assert!(!next.contains("evidence-2!"));
}

#[test]
fn a_count_boundary_alone_never_changes_old_checkpoint_text() {
    let history: Vec<_> = (1..=1000).map(checkpoint).collect();
    let prompt = build_checkpoints_context_prompt(&history);
    assert!(prompt.contains("ref:ref-1000]"));
    assert!(prompt.starts_with(&build_checkpoints_context_prompt(&history[..999])));
    assert!(prompt.contains("evidence-1!"));
    assert!(prompt.contains("checkpoint.search"));
    assert_eq!(prompt.matches("ref:ref-").count(), 1000);
}
