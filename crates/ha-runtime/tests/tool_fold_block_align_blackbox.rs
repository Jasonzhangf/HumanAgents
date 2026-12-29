//! Blackbox regression test verifying server-`inputTokens`-anchored, KV-cache block-aligned
//! amortized tool output folding and `KernelRuntime::set_bedrock_tunables` hot-reload.
//! Linked to `BUG-proj-787818a8-0190`.

use ha_runtime::{
    fold_old_tool_outputs_aligned_with_tunables, KernelRuntime, ToolFoldCacheAnchorState,
};
use ha_types::{BedrockTunables, ContextTunables, MessageRole, ModelMessage, ToolCall};
use std::path::PathBuf;
use std::sync::Arc;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let dir = PathBuf::from(ha_types::test_tmp_root()).join("tests").join(format!(
            "{tag}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if let Err(err) = std::fs::remove_dir_all(&self.0) {
            eprintln!("[tool-fold-align-bb] cleanup failed: {err}");
        }
    }
}

fn make_temp_runtime(dir: &std::path::Path) -> Arc<KernelRuntime> {
    let ws_dir = dir.join("workspace");
    std::fs::create_dir_all(&ws_dir).expect("create workspace");
    let mut cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.to_path_buf()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    cfg.agent_cwd = ws_dir;
    KernelRuntime::new(cfg, false)
}

fn tool_msg(call_id: &str, body: String) -> ModelMessage {
    ModelMessage {
        role: MessageRole::Tool,
        content: body,
        tool_call_id: Some(call_id.into()),
        tool_calls: Vec::new(),
        images: Vec::new(),
    }
}

fn assistant_calls(ids: &[&str]) -> ModelMessage {
    ModelMessage {
        role: MessageRole::Assistant,
        content: String::new(),
        tool_call_id: None,
        tool_calls: ids
            .iter()
            .map(|id| ToolCall {
                call_id: (*id).into(),
                name: "exec.op".into(),
                arguments: std::collections::BTreeMap::new(),
            })
            .collect(),
        images: Vec::new(),
    }
}

#[tokio::test]
async fn runtime_hot_reloads_and_validates_tool_fold_cache_block_align_tokens() {
    let tmp = TempDirGuard::new("tool-fold-align-rt");
    let rt = make_temp_runtime(&tmp.0);
    assert_eq!(
        rt.bedrock_tunables()
            .context
            .tool_fold_cache_block_align_tokens,
        8_192
    );

    let mut next = BedrockTunables::default();
    next.context.tool_fold_cache_block_align_tokens = 4_096;
    rt.set_bedrock_tunables(next)
        .expect("4096 must be accepted");
    assert_eq!(
        rt.bedrock_tunables()
            .context
            .tool_fold_cache_block_align_tokens,
        4_096
    );

    let mut invalid = BedrockTunables::default();
    invalid.context.tool_fold_cache_block_align_tokens = 65_537;
    assert!(
        rt.set_bedrock_tunables(invalid).is_err(),
        "65537 must be rejected fail-closed"
    );
}

#[test]
fn aligned_tool_fold_preserves_sealed_8192_block_and_prunes_stale_anchors() {
    let tmp = TempDirGuard::new("tool-fold-align-blocks");
    let spill_dir = tmp.0.join(".ha-tmp").join("spills");

    // Reproduces task-4dd65fe9 batch 2:
    // - An early 1,800-char tool output sits just after 24,576 (anchor = 24,800, inside sealed 32,768).
    // - Later tool outputs (> 30k chars) sit strictly after 32,768 + 16 (anchors 33,100 .. 49,200).
    // - 4 recent tool outputs sit at the tail and must never be folded.
    let mut msgs = vec![
        ModelMessage {
            role: MessageRole::System,
            content: "sys".into(),
            tool_call_id: None,
            tool_calls: Vec::new(),
            images: Vec::new(),
        },
        ModelMessage {
            role: MessageRole::User,
            content: "dir".into(),
            tool_call_id: None,
            tool_calls: Vec::new(),
            images: Vec::new(),
        },
        assistant_calls(&["early-in-block"]),
        tool_msg("early-in-block", "E".repeat(1_800)),
    ];
    let early_idx = msgs.len() - 1;
    let early_before = msgs[early_idx].content.clone();

    let mut cache_state = ToolFoldCacheAnchorState::default();
    cache_state.record_server_usage(msgs.len(), 24_800);

    // Push filler assistant+tool pair whose server inputTokens crosses 32,768 + 16.
    msgs.push(assistant_calls(&["cross-boundary"]));
    msgs.push(tool_msg("cross-boundary", "B".repeat(500)));
    cache_state.record_server_usage(msgs.len(), 33_100);

    let mut late_indices = Vec::new();
    for i in 0..8usize {
        let cid = format!("late-{i}");
        msgs.push(assistant_calls(&[cid.as_str()]));
        msgs.push(tool_msg(&cid, "L".repeat(4_000)));
        late_indices.push(msgs.len() - 1);
        cache_state.record_server_usage(msgs.len(), 34_500 + i * 1_800);
    }

    // 4 recent tool messages must stay unfolded.
    let mut recent_indices = Vec::new();
    for i in 0..4usize {
        let cid = format!("recent-{i}");
        msgs.push(assistant_calls(&[cid.as_str()]));
        msgs.push(tool_msg(&cid, "R".repeat(2_000)));
        recent_indices.push(msgs.len() - 1);
        cache_state.record_server_usage(msgs.len(), 49_500 + i * 600);
    }
    let recent_before: Vec<String> = recent_indices
        .iter()
        .map(|&i| msgs[i].content.clone())
        .collect();

    let default_ctx = ContextTunables::default();
    assert_eq!(default_ctx.tool_fold_cache_block_align_tokens, 8_192);
    assert_eq!(default_ctx.tool_fold_min_context_tokens, 60_000);
    // Below the 60k default minimum context watermark, folding is skipped to protect KV cache.
    let skipped = fold_old_tool_outputs_aligned_with_tunables(
        "task-align-skip",
        &spill_dir,
        2,
        &mut msgs,
        &default_ctx,
        &mut cache_state,
    );
    assert_eq!(skipped.folded_count, 0);

    let ctx = ContextTunables {
        tool_fold_min_context_tokens: 0,
        ..ContextTunables::default()
    };
    let report = fold_old_tool_outputs_aligned_with_tunables(
        "task-align-a",
        &spill_dir,
        2,
        &mut msgs,
        &ctx,
        &mut cache_state,
    );

    assert_eq!(report.folded_count, 8, "only late-0..7 should fold");
    assert_eq!(
        msgs[early_idx].content, early_before,
        "early tool output inside sealed 32768 block must NOT be rewritten"
    );
    for &idx in &late_indices {
        assert!(
            msgs[idx].content.starts_with("[folded tool output "),
            "late tool output at {idx} must be folded"
        );
    }
    for (idx, before) in recent_indices.into_iter().zip(recent_before) {
        assert_eq!(msgs[idx].content, before, "recent tool output must stay unfolded");
    }
    assert_eq!(cache_state.sealed_block_tokens(), 32_768);
    assert!(
        cache_state.anchor_count() <= 2,
        "stale post-fold anchors must be pruned, got {}",
        cache_state.anchor_count()
    );

    // Scenario B: monotonic seal — adding only 10,000 chars after 32,768 must NOT fold or go backwards.
    msgs.push(assistant_calls(&["after-a"]));
    msgs.push(tool_msg("after-a", "A".repeat(10_000)));
    cache_state.record_server_usage(msgs.len(), 42_000);
    let mid_before = msgs.clone();
    let report_b = fold_old_tool_outputs_aligned_with_tunables(
        "task-align-a",
        &spill_dir,
        2,
        &mut msgs,
        &ctx,
        &mut cache_state,
    );
    assert_eq!(report_b.folded_count, 0);
    assert_eq!(msgs, mid_before);
    assert_eq!(cache_state.sealed_block_tokens(), 32_768);

    // Scenario D: reset clears anchors and sealed_block_tokens.
    cache_state.reset();
    assert_eq!(cache_state.sealed_block_tokens(), 0);
    assert_eq!(cache_state.anchor_count(), 0);

    // Scenario C: align = 0 falls back to legacy unaligned fold (early message IS folded once batch hits 28k).
    msgs.push(assistant_calls(&["after-c-1"]));
    msgs.push(tool_msg("after-c-1", "C".repeat(16_000)));
    msgs.push(assistant_calls(&["after-c-2"]));
    msgs.push(tool_msg("after-c-2", "D".repeat(4_000)));
    msgs.push(assistant_calls(&["after-c-3"]));
    msgs.push(tool_msg("after-c-3", "E".repeat(4_000)));
    msgs.push(assistant_calls(&["after-c-4"]));
    msgs.push(tool_msg("after-c-4", "F".repeat(4_000)));
    msgs.push(assistant_calls(&["after-c-5"]));
    msgs.push(tool_msg("after-c-5", "G".repeat(4_000)));
    let legacy_ctx = ContextTunables {
        tool_fold_cache_block_align_tokens: 0,
        tool_fold_min_context_tokens: 0,
        ..ContextTunables::default()
    };
    let report_c = fold_old_tool_outputs_aligned_with_tunables(
        "task-align-c",
        &spill_dir,
        2,
        &mut msgs,
        &legacy_ctx,
        &mut cache_state,
    );
    assert!(report_c.folded_count >= 2);
    assert!(msgs[early_idx].content.starts_with("[folded tool output "));
}

#[test]
fn aligned_tool_fold_skips_when_anchors_empty_and_align_nonzero() {
    let tmp = TempDirGuard::new("tool-fold-empty-anchors");
    let spill_dir = tmp.0.join(".ha-tmp").join("spills");
    let ctx = ContextTunables {
        tool_fold_cache_block_align_tokens: 8_192,
        tool_fold_min_context_tokens: 60_000,
        ..ContextTunables::default()
    };

    let mut msgs = vec![
        ModelMessage {
            role: MessageRole::System,
            content: "sys".into(),
            tool_call_id: None,
            tool_calls: Vec::new(),
            images: Vec::new(),
        },
        ModelMessage {
            role: MessageRole::User,
            content: "dir".into(),
            tool_call_id: None,
            tool_calls: Vec::new(),
            images: Vec::new(),
        },
    ];
    for i in 0..10usize {
        let cid = format!("ea-{i}");
        msgs.push(assistant_calls(&[cid.as_str()]));
        msgs.push(tool_msg(&cid, "Z".repeat(26_000)));
    }
    for i in 0..4usize {
        let cid = format!("er-{i}");
        msgs.push(assistant_calls(&[cid.as_str()]));
        msgs.push(tool_msg(&cid, "R".repeat(500)));
    }
    let before = msgs.clone();
    let mut empty_anchors = ToolFoldCacheAnchorState::default();
    assert_eq!(empty_anchors.anchor_count(), 0);

    let report = fold_old_tool_outputs_aligned_with_tunables(
        "task-empty-anchors",
        &spill_dir,
        2,
        &mut msgs,
        &ctx,
        &mut empty_anchors,
    );
    assert_eq!(
        report.folded_count, 0,
        "must skip folding when align > 0 and no server anchors are recorded"
    );
    assert_eq!(msgs, before, "messages must stay untouched when anchors are empty");
}
