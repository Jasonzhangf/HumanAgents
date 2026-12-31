// @evolution:slow-bedrock
use ha_types::{MessageRole, ModelMessage};
use std::path::Path;

const FOLDED_TOOL_PREFIX: &str = "[folded tool output ";
/// Small safety margin past an `N * align` boundary so folds never touch the sealed block edge.
pub const TOOL_FOLD_ALIGN_SUFFIX_MARGIN_TOKENS: usize = 16;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ToolOutputFoldReport {
    pub folded_count: usize,
    pub chars_before: usize,
    pub chars_after: usize,
}

/// Tracks real server-reported `inputTokens` checkpoints `(sent_msg_len, input_tokens)` and the
/// monotonically advancing KV-cache block boundary sealed against further in-place folds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolFoldCacheAnchorState {
    anchors: Vec<(usize, usize)>,
    sealed_block_tokens: usize,
}

impl ToolFoldCacheAnchorState {
    pub fn record_server_usage(&mut self, sent_msg_len: usize, input_tokens: usize) {
        if input_tokens == 0 {
            return;
        }
        self.anchors.retain(|&(m, _)| m < sent_msg_len);
        self.anchors.push((sent_msg_len, input_tokens));
        if self.sealed_block_tokens > input_tokens {
            self.sealed_block_tokens = 0;
        }
    }

    pub fn reset(&mut self) {
        self.anchors.clear();
        self.sealed_block_tokens = 0;
    }

    pub fn sealed_block_tokens(&self) -> usize {
        self.sealed_block_tokens
    }

    pub fn anchor_count(&self) -> usize {
        self.anchors.len()
    }

    /// Computes positive server-calibrated extra tokens (`server_input_tokens - local_estimate`)
    /// so step context budget evaluation and output-cap fitting track real provider tokenization
    /// plus append-only message growth since the latest server usage anchor.
    pub fn calibrated_extra_tokens(
        &self,
        tools_tokens: usize,
        messages: &[ModelMessage],
        fallback_server_tokens: Option<usize>,
    ) -> usize {
        if let Some(&(anchor_len, server_tokens)) = self
            .anchors
            .iter()
            .rev()
            .find(|&&(len, _)| len <= messages.len())
        {
            let local_at_anchor =
                ha_operators::wasm_chips::budget::estimate_messages_tokens_wasm(
                    tools_tokens,
                    &messages[..anchor_len],
                    None,
                )
                .unwrap_or(tools_tokens);
            return server_tokens.saturating_sub(local_at_anchor);
        }
        let Some(server_tokens) = fallback_server_tokens.filter(|&t| t > 0) else {
            return 0;
        };
        let local_now = ha_operators::wasm_chips::budget::estimate_messages_tokens_wasm(
            tools_tokens,
            messages,
            None,
        )
        .unwrap_or(tools_tokens);
        server_tokens.saturating_sub(local_now)
    }

    fn first_msg_idx_at_or_after(&self, min_tokens: usize) -> Option<usize> {
        self.anchors
            .iter()
            .find(|&&(_, tokens)| tokens >= min_tokens)
            .map(|&(msg_len, _)| msg_len)
    }
}

fn extract_existing_spill_path(content: &str) -> Option<String> {
    let marker = ".ha-tmp/spills/";
    let idx = content.find(marker)?;
    let prefix_start = content[..idx]
        .rfind(|c: char| c.is_whitespace() || matches!(c, '(' | '[' | '"' | '\'' | '=' | '`'))
        .map_or(0, |pos| pos + 1);
    let tail_end = content[idx..]
        .find(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | '"' | '\'' | ',' | ';' | '`'))
        .map_or(content.len(), |off| idx + off);
    let candidate = content[prefix_start..tail_end].trim();
    (!candidate.is_empty()).then(|| candidate.to_string())
}

fn compact_preview(content: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(max_chars.min(content.len()));
    let mut prev_ws = true;
    let mut count = 0usize;
    for ch in content.chars() {
        if count >= max_chars {
            break;
        }
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                count += 1;
                prev_ws = true;
            }
        } else {
            out.push(ch);
            count += 1;
            prev_ws = false;
        }
    }
    out.trim().to_string()
}

pub(super) fn safe_file_segment(raw: &str, fallback_idx: usize) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    if cleaned.is_empty() {
        format!("idx-{fallback_idx}")
    } else {
        cleaned
    }
}

/// Amortized KV-cache-safe folding of old, large tool outputs into lossless spill pointers.
/// Does zero mutations until the total foldable chars outside the frozen prefix and the
/// most recent `ctx.tool_fold_keep_recent` reach `ctx.tool_fold_batch_trigger_chars`, preserving
/// byte-identical KV-cache prefixes during ordinary steps.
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

    if tool_indices.len() <= keep_recent {
        return ToolOutputFoldReport::default();
    }

    let cutoff = tool_indices.len() - keep_recent;
    let eligible: Vec<(usize, usize)> = tool_indices[..cutoff]
        .iter()
        .copied()
        .filter_map(|idx| {
            let msg = &messages[idx];
            if !msg.images.is_empty() || msg.content.starts_with(FOLDED_TOOL_PREFIX) {
                return None;
            }
            let char_len = msg.content.chars().count();
            (char_len > single_min_chars).then_some((idx, char_len))
        })
        .collect();

    let foldable_total_chars: usize = eligible.iter().map(|&(_, len)| len).sum();
    if foldable_total_chars < batch_trigger_chars {
        return ToolOutputFoldReport::default();
    }

    apply_tool_output_folds(task_id, spill_dir, messages, eligible, preview_max_chars)
}

/// Block-aligned amortized tool folding anchored on real server-reported `inputTokens`.
/// Never mutates tool messages before the highest safe `N * align` KV-cache block boundary
/// (plus `TOOL_FOLD_ALIGN_SUFFIX_MARGIN_TOKENS`) that yields enough foldable output, and
/// advances `sealed_block_tokens` monotonically so sealed prefix blocks remain intact.
pub fn fold_old_tool_outputs_aligned_with_tunables(
    task_id: &str,
    spill_dir: &Path,
    frozen_len: usize,
    messages: &mut [ModelMessage],
    ctx: &ha_types::ContextTunables,
    cache_state: &mut ToolFoldCacheAnchorState,
) -> ToolOutputFoldReport {
    let min_ctx = ctx.tool_fold_min_context_tokens;
    if min_ctx > 0 {
        let cur_tokens = if let Some(&(_, t)) = cache_state.anchors.last() {
            t
        } else {
            messages.iter().map(|m| m.content.chars().count()).sum::<usize>() / 4
        };
        if cur_tokens < min_ctx {
            return ToolOutputFoldReport::default();
        }
    }

    let align = ctx.tool_fold_cache_block_align_tokens;
    if align == 0 {
        return fold_old_tool_outputs_amortized_with_tunables(
            task_id,
            spill_dir,
            frozen_len,
            messages,
            ctx,
        );
    }
    if cache_state.anchors.is_empty() {
        return ToolOutputFoldReport::default();
    }

    let keep_recent = ctx.tool_fold_keep_recent;
    let single_min_chars = ctx.tool_fold_single_min_chars;
    let batch_trigger_chars = ctx.tool_fold_batch_trigger_chars;
    let preview_max_chars = ctx.tool_fold_preview_max_chars;

    let frozen_start = frozen_len.min(messages.len());
    let all_tool_indices: Vec<usize> = (frozen_start..messages.len())
        .filter(|&idx| messages[idx].role == MessageRole::Tool)
        .collect();
    if all_tool_indices.len() <= keep_recent {
        return ToolOutputFoldReport::default();
    }
    let cutoff = all_tool_indices.len() - keep_recent;
    let foldable_candidates = &all_tool_indices[..cutoff];

    let latest_tokens = cache_state.anchors.last().map(|&(_, t)| t).unwrap_or(0);
    let max_block = (latest_tokens / align) * align;
    let min_block = cache_state
        .sealed_block_tokens
        .max(if latest_tokens >= align { align } else { 0 });
    if max_block < min_block {
        return ToolOutputFoldReport::default();
    }

    let mut b = max_block;
    loop {
        let start_idx_opt = if b == 0 {
            Some(frozen_start)
        } else {
            cache_state
                .first_msg_idx_at_or_after(b.saturating_add(TOOL_FOLD_ALIGN_SUFFIX_MARGIN_TOKENS))
                .map(|idx| idx.max(frozen_start).min(messages.len()))
        };
        if let Some(start_idx) = start_idx_opt {
            let eligible: Vec<(usize, usize)> = foldable_candidates
                .iter()
                .copied()
                .filter(|&idx| idx >= start_idx)
                .filter_map(|idx| {
                    let msg = &messages[idx];
                    if !msg.images.is_empty() || msg.content.starts_with(FOLDED_TOOL_PREFIX) {
                        return None;
                    }
                    let char_len = msg.content.chars().count();
                    (char_len > single_min_chars).then_some((idx, char_len))
                })
                .collect();
            let foldable_total_chars: usize = eligible.iter().map(|&(_, len)| len).sum();
            if foldable_total_chars >= batch_trigger_chars {
                let first_folded_idx = eligible[0].0;
                let report = apply_tool_output_folds(
                    task_id,
                    spill_dir,
                    messages,
                    eligible,
                    preview_max_chars,
                );
                if report.folded_count > 0 {
                    cache_state.sealed_block_tokens = cache_state.sealed_block_tokens.max(b);
                    cache_state.anchors.retain(|&(m, _)| m <= first_folded_idx);
                }
                return report;
            }
        }
        if b <= min_block {
            break;
        }
        b = b.saturating_sub(align);
    }

    ToolOutputFoldReport::default()
}

fn apply_tool_output_folds(
    task_id: &str,
    spill_dir: &Path,
    messages: &mut [ModelMessage],
    eligible: Vec<(usize, usize)>,
    preview_max_chars: usize,
) -> ToolOutputFoldReport {
    let mut report = ToolOutputFoldReport::default();
    let safe_task = safe_file_segment(task_id, 0);
    let call_names: std::collections::HashMap<String, String> = messages
        .iter()
        .filter(|m| m.role == MessageRole::Assistant)
        .flat_map(|m| m.tool_calls.iter())
        .map(|tc| (tc.call_id.clone(), tc.name.clone()))
        .collect();
    for (idx, orig_chars) in eligible {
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
        let is_checkpoint_journal_tool =
            ha_operators::fsm::is_checkpoint_journal_fold_tool(tool_name);
        let is_swarm_read_tool = ha_operators::fsm::is_swarm_read_fold_tool(tool_name);
        let is_swarm_board_tool = ha_operators::fsm::is_swarm_board_fold_tool(tool_name);
        let preview = compact_preview(&messages[idx].content, preview_max_chars);
        let folded = if is_checkpoint_journal_tool {
            format!(
                "{FOLDED_TOOL_PREFIX}tool={tool_name} call_id={call_id} original_chars={orig_chars}]\n{preview}\n... (folded older checkpoint/journal read to save context; re-query directly via checkpoint.op(action=\"read\", checkpointId=..., keyword=..., seq=..., full=true) instead of reading spill files)"
            )
        } else if is_swarm_read_tool {
            format!(
                "{FOLDED_TOOL_PREFIX}tool={tool_name} call_id={call_id} original_chars={orig_chars}]\n{preview}\n... (folded older swarm.read output to save context; re-query directly via swarm.read(taskId=..., keyword=..., seq=..., full=true) instead of reading spill files)"
            )
        } else if is_swarm_board_tool {
            format!(
                "{FOLDED_TOOL_PREFIX}tool={tool_name} call_id={call_id} original_chars={orig_chars}]\n{preview}\n... (folded older swarm.board output to save context; re-query directly via swarm.board(since=..., keyword=...) instead of reading spill files)"
            )
        } else {
            let existing_spill = extract_existing_spill_path(&messages[idx].content)
                .filter(|p| Path::new(p).is_file());
            let spill_path = match existing_spill {
                Some(path) => path,
                None => {
                    if let Err(err) = ha_store::ensure_dir_exists(spill_dir) {
                        eprintln!(
                            "[ha-runtime][tool-fold] spill dir create failed for {task_id}: {err}"
                        );
                        continue;
                    }
                    let call_seg = safe_file_segment(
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
            format!(
                "{FOLDED_TOOL_PREFIX}tool={tool_name} call_id={call_id} original_chars={orig_chars} full_output={spill_path}]\n{preview}\n... (folded older tool output to save context; use read_file on full_output if exact details are needed)"
            )
        };
        let folded_chars = folded.chars().count();
        messages[idx].content = folded;
        report.folded_count += 1;
        report.chars_before += orig_chars;
        report.chars_after += folded_chars;
    }

    report
}

/// Amortized KV-cache-safe folding using default `ContextTunables`.
#[cfg_attr(not(test), allow(dead_code))]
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
            let dir = PathBuf::from(ha_types::test_tmp_root()).join("tests").join(format!(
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
            checkpoint_chain_start: 0,
            checkpoint_chain_len: 0,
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
            boot_recovery_notice: None,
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

    #[test]
    fn checkpoint_read_fold_skips_spill_file_and_guides_native_requery() {
        let tmp = TempRoot::new("tool-fold-ckpt");
        let spill_dir = tmp.0.join(".ha-tmp").join("spills");
        let mut msgs = Vec::new();
        for i in 0..14 {
            let cid = format!("ckpt-{i}");
            let tool_name = if i == 0 {
                "checkpoint.read"
            } else {
                "exec_command"
            };
            msgs.push(ModelMessage {
                role: MessageRole::Assistant,
                content: String::new(),
                tool_calls: vec![ha_types::ToolCall {
                    call_id: cid.clone(),
                    name: tool_name.to_string(),
                    arguments: std::collections::BTreeMap::new(),
                }],
                tool_call_id: None,
                images: Vec::new(),
            });
            msgs.push(tool_msg(&cid, "C".repeat(3_500)));
        }

        let report = fold_old_tool_outputs_amortized("task-ckpt", &spill_dir, 0, &mut msgs);
        assert!(report.folded_count >= 1);
        let ckpt_spill = spill_dir.join("task-ckpt-ckpt-0.txt");
        assert!(
            !ckpt_spill.exists(),
            "checkpoint.read must not materialize a spill file at {}",
            ckpt_spill.display()
        );
        let folded_ckpt = &msgs[1].content;
        assert!(
            folded_ckpt.contains(r#"checkpoint.op(action="read""#),
            "expected native checkpoint.op re-query hint, got: {folded_ckpt}"
        );
        assert!(
            !folded_ckpt.contains("use fs.read on full_output"),
            "checkpoint.read fold must not tell model to fs.read a spill file"
        );
    }

    #[test]
    fn swarm_read_fold_skips_spill_file_and_guides_native_requery() {
        let tmp = TempRoot::new("tool-fold-swarm-read");
        let spill_dir = tmp.0.join(".ha-tmp").join("spills");
        let mut msgs = Vec::new();
        for i in 0..14 {
            let cid = format!("sw-{i}");
            let tool_name = if i == 0 {
                "swarm.read"
            } else {
                "exec_command"
            };
            msgs.push(ModelMessage {
                role: MessageRole::Assistant,
                content: String::new(),
                tool_calls: vec![ha_types::ToolCall {
                    call_id: cid.clone(),
                    name: tool_name.to_string(),
                    arguments: std::collections::BTreeMap::new(),
                }],
                tool_call_id: None,
                images: Vec::new(),
            });
            msgs.push(tool_msg(&cid, "S".repeat(3_500)));
        }

        let report = fold_old_tool_outputs_amortized("task-sw", &spill_dir, 0, &mut msgs);
        assert!(report.folded_count >= 1);
        let swarm_spill = spill_dir.join("task-sw-sw-0.txt");
        assert!(
            !swarm_spill.exists(),
            "swarm.read must not materialize a spill file at {}",
            swarm_spill.display()
        );
        let folded_swarm = &msgs[1].content;
        assert!(
            folded_swarm.contains("swarm.read("),
            "expected native swarm.read re-query hint, got: {folded_swarm}"
        );
        assert!(
            !folded_swarm.contains("use fs.read on full_output"),
            "swarm.read fold must not tell model to fs.read a spill file"
        );
    }

    #[test]
    fn calibrated_extra_tokens_captures_server_delta_and_preserves_tail_growth() {
        let mut state = ToolFoldCacheAnchorState::default();
        let mut msgs = vec![
            ModelMessage {
                role: MessageRole::System,
                content: "sys".into(),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::User,
                content: "紧凑中文指令与多字节内容".into(),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            },
        ];
        // Before any server usage is recorded, fallback usage token floor calibrates underestimation.
        let base_est = ha_operators::wasm_chips::budget::estimate_messages_tokens_wasm(100, &msgs, None)
            .unwrap();
        assert_eq!(state.calibrated_extra_tokens(100, &msgs, None), 0);
        assert_eq!(
            state.calibrated_extra_tokens(100, &msgs, Some(5_000)),
            5_000usize.saturating_sub(base_est)
        );

        // Record actual server inputTokens=6,200 at sent_msg_len=2.
        state.record_server_usage(msgs.len(), 6_200);
        let extra_at_2 = state.calibrated_extra_tokens(100, &msgs, None);
        assert_eq!(base_est + extra_at_2, 6_200);

        // Append new tool result messages: total calibrated estimate grows by new tail tokens on top of 6,200.
        msgs.push(tool_msg("c1", "A".repeat(4_000)));
        let total_est_at_3 = ha_operators::wasm_chips::budget::estimate_messages_tokens_wasm(100, &msgs, None)
            .unwrap();
        let extra_at_3 = state.calibrated_extra_tokens(100, &msgs, None);
        assert_eq!(extra_at_3, extra_at_2);
        assert!(total_est_at_3 + extra_at_3 > 7_000);
    }
}
