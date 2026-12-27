// @chip:circuit-pure
//! Pure zero-I/O goal patch folding & warm KV-cache tail pointer formatting.
//!
//! Warm turns keep `Layer::Directive` byte-identical for KV-cache hits and emit
//! only unseen deltas inside tail `Layer::GoalPatchPointer`. Cold rebuilds and
//! checkpoint compactions fold the dispersed patches back into one contiguous
//! `Layer::Directive` block:
//! - Only `Append` patches: keep `base_directive` followed by ordered patch bullets.
//! - One or more `Replace` patches: discard stale `base_directive` and earlier
//!   patches, emit the latest `Replace` text as `<effective-goal>`, and append
//!   any subsequent `Append` details right after it.

use ha_types::{GoalPatchEntry, GoalPatchMode};
use pipeline_runtime::operators::{cmp, logic, lut, mux};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GoalPatchBulletSpec {
    bullet_label: &'static str,
    patch_mode_attr: &'static str,
    warm_header: &'static str,
}

// @table:decisions object=GoalPatchRenderMode module=goal_patch_op
const GOAL_PATCH_RENDER_MODE_TABLE: &[(GoalPatchMode, GoalPatchBulletSpec)] = &[
    (
        GoalPatchMode::Replace,
        GoalPatchBulletSpec {
            bullet_label: "Detail",
            patch_mode_attr: "replace",
            warm_header: "任务目标已更新（热缓存前缀保持冻结未改写；以下综合理解后的完整目标替代此前目标，将在下次压缩或冷重建时折叠进主目标）：",
        },
    ),
    (
        GoalPatchMode::Append,
        GoalPatchBulletSpec {
            bullet_label: "Patch",
            patch_mode_attr: "append",
            warm_header: "当前任务目标已收到补充细节（同一任务，热缓存前缀保持冻结，以下补丁指针指向最新生效细节，与原目标冲突处以最新补丁为准）：",
        },
    ),
];

fn render_spec(mode: GoalPatchMode) -> GoalPatchBulletSpec {
    lut::lookup_value(GOAL_PATCH_RENDER_MODE_TABLE, &mode)
        .expect("GOAL_PATCH_RENDER_MODE_TABLE must stay unique")
        .expect("GOAL_PATCH_RENDER_MODE_TABLE must cover all GoalPatchMode variants")
}

fn format_patch_bullets(patches: &[&GoalPatchEntry], label: &str) -> String {
    patches.iter().fold(String::new(), |mut acc, p| {
        acc.push_str(&format!("\n- [{label} #{} @ {}] {}", p.patch_seq, p.ts, p.text));
        acc
    })
}

fn sorted_patches_matching<'a>(
    patches: &'a [GoalPatchEntry],
    pred: impl Fn(&GoalPatchEntry) -> bool,
) -> Vec<&'a GoalPatchEntry> {
    let mut selected: Vec<&'a GoalPatchEntry> = patches.iter().filter(|p| pred(p)).collect();
    selected.sort_by_key(|p| p.patch_seq);
    selected
}

/// Folds goal patches through `through_seq` into a single contiguous `Layer::Directive` body.
pub fn format_folded_directive(
    base_directive: &str,
    patches: &[GoalPatchEntry],
    through_seq: u64,
) -> String {
    let selected = sorted_patches_matching(patches, |p| cmp::le(p.patch_seq, through_seq));
    let passthrough = logic::or(cmp::eq(through_seq, 0), selected.is_empty());
    mux::mux2_lazy(
        passthrough,
        (base_directive, selected),
        |(base, _)| base.to_owned(),
        |(base, sel)| {
            let replace_idx = sel.iter().rposition(|p| cmp::eq(p.mode, GoalPatchMode::Replace));
            replace_idx.map_or_else(
                || {
                    let spec = render_spec(GoalPatchMode::Append);
                    let bullets = format_patch_bullets(&sel, spec.bullet_label);
                    let block = format!(
                        "<folded-goal-patches through-seq=\"{through_seq}\">\n以下补充/变更已合入本任务目标（与原目标冲突处以编号更大的补充为准）：{bullets}\n</folded-goal-patches>"
                    );
                    mux::mux2_lazy(
                        base.trim().is_empty(),
                        (base, block),
                        |(_, blk)| blk,
                        |(b, blk)| format!("{b}\n\n{blk}"),
                    )
                },
                |idx| {
                    let spec = render_spec(GoalPatchMode::Replace);
                    let replacement = sel[idx];
                    let head = format!(
                        "<effective-goal patch-seq=\"{through_seq}\" mode=\"{}\">\n{}\n</effective-goal>",
                        spec.patch_mode_attr, replacement.text
                    );
                    let trailing = &sel[idx + 1..];
                    mux::mux2_lazy(
                        trailing.is_empty(),
                        (head, trailing),
                        |(h, _)| h,
                        |(h, rest)| {
                            let bullets = format_patch_bullets(rest, spec.bullet_label);
                            format!(
                                "{h}\n\n<folded-goal-patches through-seq=\"{through_seq}\">\n以下补充细节已合入当前目标：{bullets}\n</folded-goal-patches>"
                            )
                        },
                    )
                },
            )
        },
    )
}

/// Renders the warm KV-cache tail `<goal-patch-pointer>` for unseen patches (`patch_seq > seen_goal_patch_seq`).
/// Returns `None` when no unseen patches exist.
pub fn format_warm_tail_goal_patch_pointer(
    task_id: &str,
    folded_goal_patch_seq: u64,
    active_goal_patch_seq: u64,
    patches: &[GoalPatchEntry],
    seen_goal_patch_seq: u64,
) -> Option<String> {
    let unseen = sorted_patches_matching(patches, |p| cmp::gt(p.patch_seq, seen_goal_patch_seq));
    logic::not(unseen.is_empty()).then(|| {
        let replace_idx = unseen
            .iter()
            .rposition(|p| cmp::eq(p.mode, GoalPatchMode::Replace));
        replace_idx.map_or_else(
            || {
                let spec = render_spec(GoalPatchMode::Append);
                let bullets = format_patch_bullets(&unseen, spec.bullet_label);
                format!(
                    "<goal-patch-pointer task-id=\"{task_id}\" base-folded-seq=\"{folded_goal_patch_seq}\" active-patch-seq=\"{active_goal_patch_seq}\" patch-count=\"{}\" patch-mode=\"{}\" cache-mode=\"warm_tail_patch\">\n{}{bullets}\n</goal-patch-pointer>",
                    unseen.len(),
                    spec.patch_mode_attr,
                    spec.warm_header
                )
            },
            |idx| {
                let spec = render_spec(GoalPatchMode::Replace);
                let replacement = unseen[idx];
                let trailing = &unseen[idx + 1..];
                let count = 1 + trailing.len();
                let bullets = format_patch_bullets(trailing, spec.bullet_label);
                format!(
                    "<goal-patch-pointer task-id=\"{task_id}\" base-folded-seq=\"{folded_goal_patch_seq}\" active-patch-seq=\"{active_goal_patch_seq}\" patch-count=\"{count}\" patch-mode=\"{}\" cache-mode=\"warm_tail_patch\">\n{}\n- [Goal #{} @ {}] {}{bullets}\n</goal-patch-pointer>",
                    spec.patch_mode_attr,
                    spec.warm_header,
                    replacement.patch_seq,
                    replacement.ts,
                    replacement.text
                )
            },
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patch(seq: u64, mode: GoalPatchMode, text: &str) -> GoalPatchEntry {
        GoalPatchEntry {
            patch_seq: seq,
            mode,
            text: text.into(),
            ts: format!("2026-12-26T00:0{seq}:00Z"),
            delivery_event_id: None,
        }
    }

    #[test]
    fn append_only_fold_preserves_base_directive() {
        let patches = vec![
            patch(2, GoalPatchMode::Append, "keep backward compat"),
            patch(1, GoalPatchMode::Append, "add unit test"),
        ];
        let out = format_folded_directive("Original goal", &patches, 2);
        assert!(out.starts_with("Original goal\n\n<folded-goal-patches through-seq=\"2\">"));
        let p1 = out.find("[Patch #1").unwrap();
        let p2 = out.find("[Patch #2").unwrap();
        assert!(p1 < p2, "patches must be ordered by patch_seq");
    }

    #[test]
    fn replace_fold_discards_stale_directive_and_earlier_patches() {
        let patches = vec![
            patch(1, GoalPatchMode::Append, "stale detail"),
            patch(2, GoalPatchMode::Replace, "Synthesized new full goal"),
        ];
        let out = format_folded_directive("Stale original goal", &patches, 2);
        assert!(!out.contains("Stale original goal"));
        assert!(!out.contains("stale detail"));
        assert!(out.contains("<effective-goal patch-seq=\"2\" mode=\"replace\">"));
        assert!(out.contains("Synthesized new full goal"));
        assert!(!out.contains("<folded-goal-patches"));
    }

    #[test]
    fn replace_followed_by_append_folds_contiguously() {
        let patches = vec![
            patch(1, GoalPatchMode::Append, "old detail"),
            patch(2, GoalPatchMode::Replace, "Updated understood goal"),
            patch(3, GoalPatchMode::Append, "new constraint A"),
            patch(4, GoalPatchMode::Append, "new constraint B"),
        ];
        let out = format_folded_directive("Very old goal", &patches, 4);
        assert!(!out.contains("Very old goal"));
        assert!(!out.contains("old detail"));
        let g = out.find("Updated understood goal").unwrap();
        let a = out.find("[Detail #3").unwrap();
        let b = out.find("[Detail #4").unwrap();
        assert!(g < a && a < b);
    }

    #[test]
    fn warm_tail_pointer_distinguishes_append_and_replace_and_noop() {
        let patches = vec![
            patch(1, GoalPatchMode::Append, "detail 1"),
            patch(2, GoalPatchMode::Replace, "full goal v2"),
            patch(3, GoalPatchMode::Append, "detail 3"),
        ];
        assert_eq!(
            format_warm_tail_goal_patch_pointer("t1", 3, 3, &patches, 3),
            None
        );

        let append_only = format_warm_tail_goal_patch_pointer("t1", 0, 1, &patches[..1], 0).unwrap();
        assert!(append_only.contains("patch-mode=\"append\""));
        assert!(append_only.contains("detail 1"));

        let replaced = format_warm_tail_goal_patch_pointer("t1", 0, 3, &patches, 0).unwrap();
        assert!(replaced.contains("patch-mode=\"replace\""));
        assert!(replaced.contains("patch-count=\"2\""));
        assert!(!replaced.contains("detail 1"));
        assert!(replaced.contains("[Goal #2"));
        assert!(replaced.contains("full goal v2"));
        assert!(replaced.contains("[Detail #3"));
    }
}
