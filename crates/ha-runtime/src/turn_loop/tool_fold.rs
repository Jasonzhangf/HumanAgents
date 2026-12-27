// @evolution:slow-bedrock
use ha_operators::tool_fold_op::{
    extract_existing_spill_path, format_folded_tool_message_with_preview_cap,
    safe_spill_segment, select_foldable_batch_with_limits, ToolFoldEligibilityFacts,
    ToolFoldLimits, FOLDED_TOOL_PREFIX,
};
pub(super) use ha_operators::tool_fold_op::safe_spill_segment as safe_file_segment;
use ha_types::{MessageRole, ModelMessage};
use std::path::Path;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ToolOutputFoldReport {
    pub folded_count: usize,
    pub chars_before: usize,
    pub chars_after: usize,
}

/// Thin IO shell delegating all folding policy decisions (eligibility, batch trigger,
/// preview cap, spill-path extraction, and formatting) to `ha_operators::tool_fold_op`.
pub(crate) fn fold_old_tool_outputs_amortized_with_tunables(
    task_id: &str,
    spill_dir: &Path,
    frozen_len: usize,
    messages: &mut [ModelMessage],
    ctx: &ha_types::ContextTunables,
) -> ToolOutputFoldReport {
    let keep_recent = ctx.tool_fold_keep_recent;
    let single_min_chars = ctx.tool_fold_single_min_chars;
    let batch_trigger_chars = ctx.tool_fold_batch_trigger_chars;
    let preview_max_chars = ctx.tool_fold_preview_max_chars;

    let start = frozen_len.min(messages.len());
    let tool_indices: Vec<usize> = (start..messages.len())
        .filter(|&idx| messages[idx].role == MessageRole::Tool)
        .collect();

    let limits = ToolFoldLimits {
        keep_recent,
        single_min_chars,
        batch_trigger_chars,
        preview_max_chars,
    };
    let eligible = select_foldable_batch_with_limits(&tool_indices, limits, |idx| {
        let msg = &messages[idx];
        ToolFoldEligibilityFacts {
            has_images: !msg.images.is_empty(),
            already_folded: msg.content.starts_with(FOLDED_TOOL_PREFIX),
            char_len: msg.content.chars().count(),
        }
    });
    if eligible.is_empty() {
        return ToolOutputFoldReport::default();
    }

    let mut report = ToolOutputFoldReport::default();
    let safe_task = safe_spill_segment(task_id, 0);
    let call_names: std::collections::HashMap<String, String> = messages
        .iter()
        .filter(|m| m.role == MessageRole::Assistant)
        .flat_map(|m| m.tool_calls.iter())
        .map(|tc| (tc.call_id.clone(), tc.name.clone()))
        .collect();
    for (idx, orig_chars) in eligible {
        let existing_spill =
            extract_existing_spill_path(&messages[idx].content).filter(|p| Path::new(p).is_file());
        let spill_path = match existing_spill {
            Some(path) => path,
            None => {
                if let Err(err) = ha_store::ensure_dir_exists(spill_dir) {
                    eprintln!(
                        "[ha-runtime][tool-fold] spill dir create failed for {task_id}: {err}"
                    );
                    continue;
                }
                let call_seg = safe_spill_segment(
                    messages[idx].tool_call_id.as_deref().unwrap_or(""),
                    idx,
                );
                let target = spill_dir.join(format!("{safe_task}-{call_seg}.txt"));
                if let Err(err) = ha_store::write_file_atomic(&target, &messages[idx].content) {
                    eprintln!(
                        "[ha-runtime][tool-fold] spill write failed for {task_id} ({}): {err}",
                        target.display()
                    );
                    continue;
                }
                target.display().to_string()
            }
        };

        let call_id = messages[idx]
            .tool_call_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("unknown");
        let tool_name = call_names
            .get(call_id)
            .map(String::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("tool");
        let folded = format_folded_tool_message_with_preview_cap(
            tool_name,
            call_id,
            orig_chars,
            &spill_path,
            &messages[idx].content,
            preview_max_chars,
        );
        let folded_chars = folded.chars().count();
        messages[idx].content = folded;
        report.folded_count += 1;
        report.chars_before += orig_chars;
        report.chars_after += folded_chars;
    }

    report
}

/// Amortized KV-cache-safe folding using default `ContextTunables`.
#[cfg(test)]
pub(crate) fn fold_old_tool_outputs_amortized(
    task_id: &str,
    spill_dir: &Path,
    frozen_len: usize,
    messages: &mut [ModelMessage],
) -> ToolOutputFoldReport {
    fold_old_tool_outputs_amortized_with_tunables(
        task_id,
        spill_dir,
        frozen_len,
        messages,
        &ha_types::ContextTunables::default(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new(tag: &str) -> Self {
            let dir = PathBuf::from("/Volumes/extension/tmp/humanagent/tests").join(format!(
                "{tag}-{}",
                uuid::Uuid::new_v4().simple()
            ));
            ha_store::ensure_dir_exists(&dir).expect("create temp test dir");
            Self(dir)
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            if let Err(err) = ha_store::remove_dir_all_if_exists(&self.0) {
                eprintln!("[tool-fold-test] cleanup failed for {}: {err}", self.0.display());
            }
        }
    }

    fn tool_msg(call_id: &str, content: String) -> ModelMessage {
        ModelMessage {
            role: MessageRole::Tool,
            content,
            tool_call_id: Some(call_id.into()),
            tool_calls: Vec::new(),
            images: Vec::new(),
        }
    }

    #[test]
    fn skips_folding_below_high_water_threshold_for_kv_cache_stability() {
        let tmp = TempRoot::new("tool-fold-skip");
        let mut msgs: Vec<ModelMessage> = (0..6)
            .map(|i| tool_msg(&format!("c-{i}"), "x".repeat(3_000)))
            .collect();
        let before = msgs.clone();

        let report = fold_old_tool_outputs_amortized("task-skip", &tmp.0, 0, &mut msgs);
        assert_eq!(report, ToolOutputFoldReport::default());
        assert_eq!(msgs, before);
    }

    #[test]
    fn folds_old_large_tool_outputs_in_one_batch_preserving_recent_and_frozen_and_spills() {
        let tmp = TempRoot::new("tool-fold-batch");
        let spill_dir = tmp.0.join(".ha-tmp").join("spills");
        let existing_spill = spill_dir.join("task-batch-existing.txt");
        ha_store::ensure_dir_exists(&spill_dir).expect("create spill dir");
        ha_store::write_file_atomic(&existing_spill, "original spilled body").expect("write spill");

        let mut msgs = Vec::new();
        let frozen_body = "F".repeat(5_000);
        msgs.push(tool_msg("frozen-1", frozen_body.clone()));

        // Assistant message carrying tool names for old calls so header resolves tool=exec_command.
        msgs.push(ModelMessage {
            role: MessageRole::Assistant,
            content: String::new(),
            tool_call_id: None,
            tool_calls: (0..10)
                .map(|i| ha_types::ToolCall {
                    call_id: format!("old-{i}"),
                    name: "exec_command".into(),
                    arguments: std::collections::BTreeMap::new(),
                })
                .collect(),
            images: Vec::new(),
        });

        // 10 old large tool outputs (>= 30,000 chars total); #3 already references an existing spill.
        let mut expected_bodies = Vec::new();
        for i in 0..10 {
            let body = if i == 3 {
                format!(
                    "truncated output full_output={} {}",
                    existing_spill.display(),
                    "S".repeat(3_200)
                )
            } else {
                format!("entry-{i}\nline2   {}\n{}", "A".repeat(3_200), "end")
            };
            expected_bodies.push(body.clone());
            msgs.push(tool_msg(&format!("old-{i}"), body));
        }

        // 4 recent large tool outputs must remain untouched.
        let recent_bodies: Vec<String> = (0..4)
            .map(|i| format!("recent-{i} {}", "R".repeat(2_500)))
            .collect();
        for (i, body) in recent_bodies.iter().enumerate() {
            msgs.push(tool_msg(&format!("recent-{i}"), body.clone()));
        }

        let report = fold_old_tool_outputs_amortized("task-batch", &spill_dir, 1, &mut msgs);
        assert_eq!(report.folded_count, 10);
        assert!(report.chars_after < report.chars_before / 5);

        // Frozen prefix message untouched.
        assert_eq!(msgs[0].content, frozen_body);

        // All 10 old messages folded with lossless spill pointers and preserved metadata.
        for i in 0..10 {
            let m = &msgs[2 + i];
            assert_eq!(m.role, MessageRole::Tool);
            assert_eq!(m.tool_call_id.as_deref(), Some(format!("old-{i}").as_str()));
            assert!(m.content.starts_with(FOLDED_TOOL_PREFIX));
            assert!(m.content.contains("tool=exec_command"));
            if i == 3 {
                assert!(m.content.contains(&existing_spill.display().to_string()));
                assert_eq!(
                    std::fs::read_to_string(&existing_spill).expect("read existing spill"),
                    "original spilled body"
                );
            } else {
                let fold_path = spill_dir.join(format!("task-batch-old-{i}.txt"));
                assert!(m.content.contains(&fold_path.display().to_string()));
                assert_eq!(
                    std::fs::read_to_string(&fold_path).expect("read written spill"),
                    expected_bodies[i]
                );
            }
        }

        // 4 recent messages untouched.
        for (i, body) in recent_bodies.iter().enumerate() {
            assert_eq!(&msgs[12 + i].content, body);
        }

        // Second pass is idempotent.
        let second = fold_old_tool_outputs_amortized("task-batch", &spill_dir, 1, &mut msgs);
        assert_eq!(second, ToolOutputFoldReport::default());
    }

    #[test]
    fn resetting_token_cursor_after_fold_reclaims_budget_tokens() {
        use ha_operators::context_op::budget::{Budget, TokenCursor};
        use ha_operators::subjects::s5_turn_context_plan::TurnLayout;

        let tmp = TempRoot::new("tool-fold-cursor");
        let spill_dir = tmp.0.join(".ha-tmp").join("spills");
        let mut msgs: Vec<ModelMessage> = (0..14)
            .map(|i| tool_msg(&format!("c-{i}"), "Z".repeat(3_500)))
            .collect();

        let budget = Budget::for_window_with_threshold(200_000, 90, 0, &[]);
        let tokens_before = budget.tokens(&msgs);
        let mut layout = TurnLayout {
            inbox: crate::inbox::InboxNotices::default(),
            journal_len: 0,
            checkpoint_count: 0,
            input_scan_seq: 0,
            seen_goal_patch_seq: 0,
            folded_goal_patch_seq: 0,
            frozen_len: 0,
            history_boundary: 0,
            has_handoff: false,
            token_cursor: TokenCursor {
                scanned_len: msgs.len(),
                running_tokens: tokens_before,
                frozen_tokens: 0,
                frozen_scanned_len: 0,
            },
            retained_steps: 0,
            resume_prompt: None,
            latest_instruction: String::new(),
        };

        let report = fold_old_tool_outputs_amortized("task-cursor", &spill_dir, layout.frozen_len, &mut msgs);
        assert_eq!(report.folded_count, 10);
        layout.token_cursor = TokenCursor::default();
        assert_eq!(layout.token_cursor.scanned_len, 0);
        assert_eq!(layout.token_cursor.running_tokens, 0);
        let tokens_after = budget.tokens(&msgs);
        assert!(tokens_after < tokens_before / 2, "before={tokens_before} after={tokens_after}");
    }

    #[test]
    fn missing_existing_spill_path_is_rematerialized_under_canonical_name() {
        let tmp = TempRoot::new("tool-fold-remat");
        let spill_dir = tmp.0.join(".ha-tmp").join("spills");
        ha_store::ensure_dir_exists(&spill_dir).expect("create spill dir");
        let stale_path = spill_dir.join("gone-missing.txt");
        let mut msgs: Vec<ModelMessage> = (0..14)
            .map(|i| {
                if i == 0 {
                    tool_msg(
                        "old-stale",
                        format!(
                            "完整输出已落盘: {}\n{}",
                            stale_path.display(),
                            "S".repeat(3_500)
                        ),
                    )
                } else {
                    tool_msg(&format!("c-{i}"), "T".repeat(3_500))
                }
            })
            .collect();

        let report = fold_old_tool_outputs_amortized("task-remat", &spill_dir, 0, &mut msgs);
        assert_eq!(report.folded_count, 10);
        let canonical = spill_dir.join("task-remat-old-stale.txt");
        assert!(canonical.is_file(), "canonical spill must be materialized");
        let expected_ptr = format!("full_output={}]", canonical.display());
        assert!(
            msgs[0].content.contains(&expected_ptr),
            "folded header must point to canonical spill, got: {}",
            msgs[0].content
        );
        assert!(
            !msgs[0]
                .content
                .contains(&format!("full_output={}]", stale_path.display())),
            "folded header must not point to missing stale spill"
        );
    }
}
