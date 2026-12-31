//! Whitebox regression tests for `BUG-global-0009`:
//! - `ContextTunables` 9 new fields default & strict clamping/validation
//! - `PRE_CLOSE_CHECKLIST_GATE_TABLE` rejects contradictory `verified=false` + `succeeded` even after prompt
//! - `format_recent_goals_catalog` & `reopen_append` reactivating a `done` goal
//! - `apply_lossless_detail_bound` preserves footer and `fullDetailPath` pointer

use ha_operators::bedrock_tunables_op::{clamp_bedrock_tunables, validate_bedrock_tunables_strict};
use ha_operators::checkpoint_op::apply_lossless_detail_bound;
use ha_operators::closeout_checklist_op::{
    evaluate_pre_close_checklist_gate, PreCloseChecklistDecision, PreCloseChecklistGateInput,
};
use ha_operators::goal_patch_op::{
    active_portfolio_goal_ids, fold_portfolio_goals, format_recent_goals_catalog,
    RecentGoalCatalogItem,
};
use ha_types::{BedrockTunables, GoalPatchEntry, GoalPatchMode};

#[test]
fn context_tunables_new_fields_default_clamp_and_validate() {
    let d = BedrockTunables::default();
    assert_eq!(d.context.trace_tool_output_inline_chars, 65_536);
    assert_eq!(d.context.checkpoint_detail_inline_chars, 32_000);
    assert_eq!(d.context.checkpoint_key_facts_max, 128);
    assert_eq!(d.context.checkpoint_artifacts_max, 64);
    assert_eq!(d.context.checkpoint_lookup_history_max, 64);
    assert_eq!(d.context.fallback_key_fact_max_chars, 600);
    assert_eq!(d.context.prompt_next_goal_max_chars, 4_000);
    assert_eq!(d.context.parent_handoff_digest_max_chars, 3_200);
    assert_eq!(d.context.recent_goals_catalog_limit, 20);
    assert!(validate_bedrock_tunables_strict(&d).is_ok());

    let mut bad = d.clone();
    bad.context.trace_tool_output_inline_chars = 100;
    bad.context.checkpoint_detail_inline_chars = 999_999;
    bad.context.recent_goals_catalog_limit = 0;
    let errs = validate_bedrock_tunables_strict(&bad).expect_err("out-of-range must fail strict validation");
    assert!(errs.iter().any(|e| e.contains("traceToolOutputInlineChars")));
    assert!(errs.iter().any(|e| e.contains("checkpointDetailInlineChars")));
    assert!(errs.iter().any(|e| e.contains("recentGoalsCatalogLimit")));

    let clamped = clamp_bedrock_tunables(bad);
    assert_eq!(clamped.context.trace_tool_output_inline_chars, 8_192);
    assert_eq!(clamped.context.checkpoint_detail_inline_chars, 131_072);
    assert_eq!(clamped.context.recent_goals_catalog_limit, 5);
    assert!(validate_bedrock_tunables_strict(&clamped).is_ok());
}

#[test]
fn pre_close_gate_rejects_contradictory_unverified_succeeded_even_on_retry() {
    let input = PreCloseChecklistGateInput {
        is_synthetic_delegated_close: false,
        is_terminal_closeout: true,
        outcome_is_succeeded: true,
        role_exempt: false,
        role_is_daemon_exempt: false,
        delivery_outcome_exempt: false,
        had_side_effect_tools: true,
        has_open_browser: false,
        has_open_worktree: false,
        has_soft_unverifiable_resources: false,
        retention_noted: false,
        has_unverified_file_write: false,
        checklist_explicitly_unverified: true,
        verification_exemption_noted: false,
        checklist_provided: true,
        already_prompted_this_epoch: true,
    };
    assert!(matches!(
        evaluate_pre_close_checklist_gate(&input),
        PreCloseChecklistDecision::RejectContradictoryCloseout { .. }
    ));

    // Unverified write without explicit contradiction only emits non-blocking reminder.
    let mut unverified_write = input.clone();
    unverified_write.checklist_explicitly_unverified = false;
    unverified_write.has_unverified_file_write = true;
    unverified_write.already_prompted_this_epoch = false;
    assert!(matches!(
        evaluate_pre_close_checklist_gate(&unverified_write),
        PreCloseChecklistDecision::RequireVerificationOnce { .. }
    ));
}

#[test]
fn recent_goals_catalog_and_reopen_append_reactivate_done_goal() {
    let catalog = format_recent_goals_catalog(
        &[
            RecentGoalCatalogItem {
                task_id: "task-a".into(),
                goal_tags: vec!["goal:alpha".into()],
                title: "Refactor auth flow".into(),
                outcome: "succeeded".into(),
                final_checkpoint_id: "ckpt-a-final".into(),
            },
            RecentGoalCatalogItem {
                task_id: "task-b".into(),
                goal_tags: vec![],
                title: "Fix sidebar".into(),
                outcome: "succeeded".into(),
                final_checkpoint_id: "ckpt-b-final".into(),
            },
        ],
        1,
    )
    .expect("catalog rendered");
    assert!(catalog.contains("<recent-goals-catalog>"));
    assert!(catalog.contains("task-a | goal:alpha | succeeded"));
    assert!(catalog.contains("ckpt-a-final"));
    assert!(!catalog.contains("task-b"), "catalog must honor limit=1");
    assert!(catalog.contains("mode=\"reopen_append\""));

    let patches = vec![
        GoalPatchEntry {
            patch_seq: 1,
            mode: GoalPatchMode::Append,
            text: "Build alpha".into(),
            ts: "2026-12-31T01:00:00Z".into(),
            delivery_event_id: None,
            goal_id: Some("goal:alpha".into()),
            goal_status: Some("active".into()),
            linked_task_ids: vec!["task-w1".into()],
        },
        GoalPatchEntry {
            patch_seq: 2,
            mode: GoalPatchMode::Append,
            text: "Alpha done".into(),
            ts: "2026-12-31T01:05:00Z".into(),
            delivery_event_id: None,
            goal_id: Some("goal:alpha".into()),
            goal_status: Some("done".into()),
            linked_task_ids: vec![],
        },
        GoalPatchEntry {
            patch_seq: 3,
            mode: GoalPatchMode::Append,
            text: "Reopen alpha for follow-up tweak".into(),
            ts: "2026-12-31T01:20:00Z".into(),
            delivery_event_id: None,
            goal_id: Some("goal:alpha".into()),
            goal_status: None,
            linked_task_ids: vec![],
        },
    ];
    let (_, _, items) = fold_portfolio_goals(&patches, None);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].status, "active");
    assert_eq!(active_portfolio_goal_ids(&patches), vec!["goal:alpha"]);
}

#[test]
fn apply_lossless_detail_bound_preserves_blob_pointer_and_footer() {
    let body = "A".repeat(40_000);
    let rendered = format!("{body}\n\n### 回查指引\n- seq=1..10");
    let bounded = apply_lossless_detail_bound(
        &rendered,
        32_000,
        Some("/tmp/task-x/blobs/ckpt-1-detail.md"),
    );
    assert!(bounded.chars().count() <= 32_000);
    assert!(bounded.contains("/tmp/task-x/blobs/ckpt-1-detail.md"));
    assert!(bounded.contains("### 回查指引"));
}
