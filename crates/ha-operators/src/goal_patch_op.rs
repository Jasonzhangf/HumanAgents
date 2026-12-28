//! Pure zero-I/O goal patch folding, full steering-trajectory projection & warm KV-cache tail pointer formatting.
//!
//! Warm turns keep `Layer::Directive` byte-identical for KV-cache hits and emit
//! only unseen deltas inside tail `Layer::GoalPatchPointer`. Cold rebuilds and
//! checkpoint compactions fold the dispersed patches back into one contiguous
//! `Layer::Directive` block:
//! - Only `Append` patches: keep `base_directive` anchored as the overarching Root Goal
//!   followed by ordered steering/detail bullets (returning to complete the Root Goal after local fixes).
//! - Verified `Replace` patches (`confirmFullGoalPivot=true`): discard superseded `base_directive`
//!   and earlier patches, emit the latest `Replace` text as `<effective-goal>`, and append
//!   any subsequent `Append` details right after it.

use ha_types::{GoalPatchEntry, GoalPatchMode, JournalEntry};
use pipeline_runtime::operators::parse_gate;
use serde_json::Value;

const MAX_ROOT_GOAL_PREVIEW_CHARS: usize = 360;
const MAX_PATCH_PREVIEW_CHARS: usize = 160;
const MAX_STEERING_PREVIEW_CHARS: usize = 160;
const MAX_VISIBLE_STEERING_STEPS: usize = 8;

/// Folds goal patches through `through_seq` into a single contiguous `Layer::Directive` body.
pub fn format_folded_directive(
    base_directive: &str,
    patches: &[GoalPatchEntry],
    through_seq: u64,
) -> String {
    if through_seq == 0 || patches.is_empty() {
        return base_directive.to_owned();
    }
    let mut selected: Vec<&GoalPatchEntry> = patches
        .iter()
        .filter(|p| p.patch_seq <= through_seq)
        .collect();
    if selected.is_empty() {
        return base_directive.to_owned();
    }
    selected.sort_by_key(|p| p.patch_seq);

    if let Some(replace_idx) = selected
        .iter()
        .rposition(|p| p.mode == GoalPatchMode::Replace)
    {
        let replacement = selected[replace_idx];
        let mut out = format!(
            "<effective-goal patch-seq=\"{through_seq}\" mode=\"replace\">\n{}\n</effective-goal>",
            replacement.text
        );
        let trailing = &selected[replace_idx + 1..];
        if !trailing.is_empty() {
            out.push_str(&format!(
                "\n\n<folded-goal-patches through-seq=\"{through_seq}\">\n以下局部补充细节已合入当前主干总目标（完成局部调整后须继续推进直至当前总目标全部完成）："
            ));
            for p in trailing {
                out.push_str(&format!("\n- [Detail #{} @ {}] {}", p.patch_seq, p.ts, p.text));
            }
            out.push_str("\n</folded-goal-patches>");
        }
        return out;
    }

    let mut block = format!(
        "<folded-goal-patches through-seq=\"{through_seq}\">\n以下局部补充/Steering 已合入本任务（原始主干大目标保持不变，局部冲突处以编号更大的补充为准；处理完局部纠偏后必须回归并继续推进上述原始主干大目标直至全部收口）："
    );
    for p in selected {
        block.push_str(&format!("\n- [Patch #{} @ {}] {}", p.patch_seq, p.ts, p.text));
    }
    block.push_str("\n</folded-goal-patches>");
    if base_directive.trim().is_empty() {
        block
    } else {
        format!("{base_directive}\n\n{block}")
    }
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
    let mut unseen: Vec<&GoalPatchEntry> = patches
        .iter()
        .filter(|p| p.patch_seq > seen_goal_patch_seq)
        .collect();
    if unseen.is_empty() {
        return None;
    }
    unseen.sort_by_key(|p| p.patch_seq);

    if let Some(replace_idx) = unseen
        .iter()
        .rposition(|p| p.mode == GoalPatchMode::Replace)
    {
        let replacement = unseen[replace_idx];
        let trailing = &unseen[replace_idx + 1..];
        let count = 1 + trailing.len();
        let mut ptr = format!(
            "<goal-patch-pointer task-id=\"{task_id}\" base-folded-seq=\"{folded_goal_patch_seq}\" active-patch-seq=\"{active_goal_patch_seq}\" patch-count=\"{count}\" patch-mode=\"replace\" cache-mode=\"warm_tail_patch\">\n任务总目标已确认整体切换（热缓存前缀保持冻结未改写；以下经全路径复核后的完整新总目标替代此前目标，将在下次压缩或冷重建时折叠进主目标）：\n- [Goal #{} @ {}] {}",
            replacement.patch_seq, replacement.ts, replacement.text
        );
        for p in trailing {
            ptr.push_str(&format!("\n- [Detail #{} @ {}] {}", p.patch_seq, p.ts, p.text));
        }
        ptr.push_str("\n</goal-patch-pointer>");
        return Some(ptr);
    }

    let mut ptr = format!(
        "<goal-patch-pointer task-id=\"{task_id}\" base-folded-seq=\"{folded_goal_patch_seq}\" active-patch-seq=\"{active_goal_patch_seq}\" patch-count=\"{}\" patch-mode=\"append\" cache-mode=\"warm_tail_patch\">\n当前任务收到局部补充细节 / Steering（同一原始大目标保持不变，热缓存前缀保持冻结；处理完局部微调/纠偏后必须回归并继续推进原始主干大目标直至全部完成，局部冲突处以最新补丁为准）：",
        unseen.len()
    );
    for p in unseen {
        ptr.push_str(&format!("\n- [Patch #{} @ {}] {}", p.patch_seq, p.ts, p.text));
    }
    ptr.push_str("\n</goal-patch-pointer>");
    Some(ptr)
}

fn single_line_snippet(raw: &str, max_chars: usize) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    parse_gate::truncate_chars(&collapsed, max_chars, "...").0
}

/// Extracts the chronological chain of human follow-up / steering messages across the full task journal
/// (even across checkpoint compactions), preserving the full path from the Root Goal to the latest input.
pub fn extract_human_steering_trajectory(entries: &[JournalEntry]) -> Vec<String> {
    let mut out = Vec::new();
    for entry in entries {
        if entry.kind != "task.input" {
            continue;
        }
        let is_human = entry
            .data
            .get("isHumanOrigin")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || entry
                .data
                .get("source")
                .and_then(Value::as_str)
                .is_some_and(|s| s == "user");
        if !is_human {
            continue;
        }
        let raw = entry
            .data
            .get("rawUserText")
            .or_else(|| entry.data.get("text"))
            .or_else(|| entry.data.get("directive"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if raw.is_empty() {
            continue;
        }
        let clean = raw
            .split("<user-triggered-skills>")
            .next()
            .unwrap_or(raw)
            .split("<inflight-project-tasks")
            .next()
            .unwrap_or(raw)
            .split("<goal-update-check>")
            .next()
            .unwrap_or(raw)
            .trim();
        if !clean.is_empty() {
            out.push(single_line_snippet(clean, MAX_STEERING_PREVIEW_CHARS));
        }
    }
    out
}

/// Formats `[Original Root Goal -> Applied Goal Patches -> Chronological Human Steering Path]`
/// so the Leader always reviews the entire arc from the Big Goal to the present before considering `update_goal`.
pub fn format_goal_trajectory_context(
    root_directive: &str,
    patches: &[GoalPatchEntry],
    human_steerings: &[String],
) -> String {
    let root_preview = if root_directive.trim().is_empty() {
        "(空)".to_string()
    } else {
        single_line_snippet(root_directive, MAX_ROOT_GOAL_PREVIEW_CHARS)
    };

    let mut ordered_patches: Vec<&GoalPatchEntry> = patches.iter().collect();
    ordered_patches.sort_by_key(|p| p.patch_seq);
    let patch_summary = if ordered_patches.is_empty() {
        "无（原始大目标从未被改写）".to_string()
    } else {
        let total = ordered_patches.len();
        let skip = total.saturating_sub(MAX_VISIBLE_STEERING_STEPS);
        let mut lines = Vec::new();
        if skip > 0 {
            lines.push(format!("  ... (前序省略 {skip} 条历史补丁)"));
        }
        for p in ordered_patches.into_iter().skip(skip) {
            lines.push(format!(
                "  - Patch #{} [{}]: {}",
                p.patch_seq,
                p.mode.as_str(),
                single_line_snippet(&p.text, MAX_PATCH_PREVIEW_CHARS)
            ));
        }
        format!("\n{}", lines.join("\n"))
    };

    let steering_summary = if human_steerings.is_empty() {
        "无历史追问".to_string()
    } else {
        let total = human_steerings.len();
        let mut lines = Vec::new();
        if total <= MAX_VISIBLE_STEERING_STEPS {
            for (idx, item) in human_steerings.iter().enumerate() {
                lines.push(format!("  {}. {}", idx + 1, item));
            }
        } else {
            lines.push(format!("  1. {}", human_steerings[0]));
            let tail_keep = MAX_VISIBLE_STEERING_STEPS - 1;
            let omitted = total - 1 - tail_keep;
            lines.push(format!("  ... (中间省略 {omitted} 条局部追问/Steering)"));
            let start_idx = total - tail_keep;
            for (offset, item) in human_steerings[start_idx..].iter().enumerate() {
                lines.push(format!("  {}. {}", start_idx + offset + 1, item));
            }
        }
        format!("\n{}", lines.join("\n"))
    };

    format!(
        "【任务目标演进全路径（调用 update_goal 前必须通盘核对，严禁只看最近一条消息）】\n- 原始大目标锚点 (Root Goal): {root_preview}\n- 已生效目标补丁链: {patch_summary}\n- 历次用户 Steering 全路径 (#1 -> 当前): {steering_summary}"
    )
}

/// Renders the `<goal-update-check>` reminder block, embedding the task's `[Root Goal -> Steering Path]`
/// when available and enforcing the "Think Thrice" (`三思`) Root-Goal protection discipline.
pub fn format_goal_update_check_block(trajectory_context: Option<&str>) -> String {
    let trimmed_ctx = trajectory_context.map(str::trim).unwrap_or("");
    let prefix = if trimmed_ctx.is_empty() { String::new() } else { format!("{trimmed_ctx}\n") };
    format!(
        "<goal-update-check>\n{prefix}【目标更新三思铁律】通常用户的追问 / Steering 只是在当前大目标下做局部微调或子分支纠偏，并未改变原始大目标：\n1. 大目标未变时严禁覆盖总目标：普通局部纠偏/答疑无需调用 update_goal，直接在原始大目标下修好局部问题后必须继续推进原始大目标直至全部收口；确需持久化局部子约束时仅用 task.op(action=\"update_goal\", mode=\"append\", goal=\"...\")（保留原任务总标题）。\n2. 每次考虑 update_goal 前必须三思：通盘审视上方【原始大目标锚点 -> 已生效目标补丁链 -> 历次用户 Steering 全路径 -> 本次最新输入】的整体路径，严禁只看最近一条输入就把整个大目标丢掉或替换成局部小目标！\n3. 仅当通盘复核全路径后确认用户确实要推翻/切换整个大目标（吃不准时先 ask.user 确认）时，才允许传 task.op(action=\"update_goal\", mode=\"replace\", confirmFullGoalPivot=true, goal=\"...\", title=\"...\")；更新后会自动返回在途任务与活跃资源供你协调停留。\n</goal-update-check>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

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
    fn append_only_fold_preserves_base_directive_and_requires_returning_to_root_goal() {
        let patches = vec![
            patch(2, GoalPatchMode::Append, "keep backward compat"),
            patch(1, GoalPatchMode::Append, "add unit test"),
        ];
        let out = format_folded_directive("Original goal", &patches, 2);
        assert!(out.starts_with("Original goal\n\n<folded-goal-patches through-seq=\"2\">"));
        assert!(out.contains("原始主干大目标保持不变"));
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
        assert!(append_only.contains("同一原始大目标保持不变"));
        assert!(append_only.contains("detail 1"));

        let replaced = format_warm_tail_goal_patch_pointer("t1", 0, 3, &patches, 0).unwrap();
        assert!(replaced.contains("patch-mode=\"replace\""));
        assert!(replaced.contains("patch-count=\"2\""));
        assert!(!replaced.contains("detail 1"));
        assert!(replaced.contains("[Goal #2"));
        assert!(replaced.contains("full goal v2"));
        assert!(replaced.contains("[Detail #3"));
    }

    #[test]
    fn goal_trajectory_context_extracts_full_human_steering_arc_and_strips_tail_hints() {
        let entries = vec![
            JournalEntry {
                seq: 1,
                ts: "2026-12-28T00:00:00Z".into(),
                kind: "task.input".into(),
                data: BTreeMap::from([
                    ("isHumanOrigin".into(), Value::Bool(true)),
                    ("text".into(), Value::String("先修一下参数缩进\n\n<goal-update-check>old</goal-update-check>".into())),
                ]),
            },
            JournalEntry {
                seq: 2,
                ts: "2026-12-28T00:01:00Z".into(),
                kind: "task.input".into(),
                data: BTreeMap::from([
                    ("isHumanOrigin".into(), Value::Bool(false)),
                    ("source".into(), Value::String("swarm_directed".into())),
                    ("text".into(), Value::String("internal worker message".into())),
                ]),
            },
            JournalEntry {
                seq: 3,
                ts: "2026-12-28T00:02:00Z".into(),
                kind: "task.input".into(),
                data: BTreeMap::from([
                    ("source".into(), Value::String("user".into())),
                    ("rawUserText".into(), Value::String("顺便把日志报错也消掉，然后继续完成主干迁移".into())),
                ]),
            },
        ];
        let steerings = extract_human_steering_trajectory(&entries);
        assert_eq!(
            steerings,
            vec![
                "先修一下参数缩进".to_string(),
                "顺便把日志报错也消掉，然后继续完成主干迁移".to_string(),
            ]
        );
        let ctx = format_goal_trajectory_context(
            "完成全仓 7500 条治理并合入主分支",
            &[patch(1, GoalPatchMode::Append, "参数缩进按 4 空格规范")],
            &steerings,
        );
        assert!(ctx.contains("完成全仓 7500 条治理并合入主分支"));
        assert!(ctx.contains("Patch #1 [append]: 参数缩进按 4 空格规范"));
        assert!(ctx.contains("1. 先修一下参数缩进"));
        assert!(ctx.contains("2. 顺便把日志报错也消掉，然后继续完成主干迁移"));

        let check = format_goal_update_check_block(Some(&ctx));
        assert!(check.contains("<goal-update-check>"));
        assert!(check.contains("【目标更新三思铁律】"));
        assert!(check.contains("confirmFullGoalPivot=true"));
    }
}
