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

use crate::fsm::table_engine::{declare_ontology_transitions, TransitionRule};
use ha_types::{normalize_goal_short_tag, GoalPatchEntry, GoalPatchMode, JournalEntry};
use pipeline_runtime::operators::parse_gate;
use serde::Serialize;
use serde_json::Value;

const MAX_ROOT_GOAL_PREVIEW_CHARS: usize = 360;
const MAX_PATCH_PREVIEW_CHARS: usize = 160;
const MAX_STEERING_PREVIEW_CHARS: usize = 160;
const MAX_VISIBLE_STEERING_STEPS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortfolioGoalItem {
    pub goal_id: String,
    pub status: String,
    pub primary_text: String,
    pub details: Vec<(u64, String, String)>,
    pub linked_task_ids: Vec<String>,
    pub last_patch_seq: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PortfolioGoalLifecycleState {
    Active,
    Waiting,
    Terminal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PortfolioGoalLifecycleOp {
    ActivateOrReopen,
    MarkWaiting,
    MarkTerminal,
}

// @table:transitions object=PortfolioGoal module=goal_patch_op initial=Active
pub(crate) const PORTFOLIO_GOAL_TRANSITIONS: &[TransitionRule<
    PortfolioGoalLifecycleState,
    PortfolioGoalLifecycleOp,
>] = &[
    TransitionRule::new(
        PortfolioGoalLifecycleState::Active,
        PortfolioGoalLifecycleOp::ActivateOrReopen,
        PortfolioGoalLifecycleState::Active,
    ),
    TransitionRule::new(
        PortfolioGoalLifecycleState::Active,
        PortfolioGoalLifecycleOp::MarkWaiting,
        PortfolioGoalLifecycleState::Waiting,
    ),
    TransitionRule::new(
        PortfolioGoalLifecycleState::Active,
        PortfolioGoalLifecycleOp::MarkTerminal,
        PortfolioGoalLifecycleState::Terminal,
    ),
    TransitionRule::new(
        PortfolioGoalLifecycleState::Waiting,
        PortfolioGoalLifecycleOp::ActivateOrReopen,
        PortfolioGoalLifecycleState::Active,
    ),
    TransitionRule::new(
        PortfolioGoalLifecycleState::Waiting,
        PortfolioGoalLifecycleOp::MarkWaiting,
        PortfolioGoalLifecycleState::Waiting,
    ),
    TransitionRule::new(
        PortfolioGoalLifecycleState::Waiting,
        PortfolioGoalLifecycleOp::MarkTerminal,
        PortfolioGoalLifecycleState::Terminal,
    ),
    TransitionRule::new(
        PortfolioGoalLifecycleState::Terminal,
        PortfolioGoalLifecycleOp::ActivateOrReopen,
        PortfolioGoalLifecycleState::Active,
    ),
    TransitionRule::new(
        PortfolioGoalLifecycleState::Terminal,
        PortfolioGoalLifecycleOp::MarkWaiting,
        PortfolioGoalLifecycleState::Waiting,
    ),
    TransitionRule::new(
        PortfolioGoalLifecycleState::Terminal,
        PortfolioGoalLifecycleOp::MarkTerminal,
        PortfolioGoalLifecycleState::Terminal,
    ),
];

declare_ontology_transitions!(
    pub(crate) fn portfolio_goal_transitions(
        "Task",
        PORTFOLIO_GOAL_TRANSITIONS: TransitionRule<PortfolioGoalLifecycleState, PortfolioGoalLifecycleOp>
    )
);

// @table:protocols id=ha_operators.portfolio_goal_terminal_status object=PortfolioGoalTerminalStatus module=goal_patch_op direction=inbound protocol=portfolio-goal-terminal-status
pub const PORTFOLIO_GOAL_TERMINAL_STATUS_WIRE_TABLE: &[(&str, bool)] = &[
    ("done", true),
    ("succeeded", true),
    ("completed", true),
    ("closed", true),
    ("cancelled", true),
    ("canceled", true),
    ("dropped", true),
];

fn is_terminal_portfolio_goal_status(status: &str) -> bool {
    let trimmed = status.trim();
    appsdk_table_engine::find_rule(PORTFOLIO_GOAL_TERMINAL_STATUS_WIRE_TABLE, |r| {
        r.0.eq_ignore_ascii_case(trimmed)
    })
    .expect("PORTFOLIO_GOAL_TERMINAL_STATUS_WIRE_TABLE must have unique keys")
    .is_some_and(|r| r.1)
}

fn classify_portfolio_goal_state(status: &str) -> PortfolioGoalLifecycleState {
    if is_terminal_portfolio_goal_status(status) {
        PortfolioGoalLifecycleState::Terminal
    } else if status.trim().eq_ignore_ascii_case("waiting") {
        PortfolioGoalLifecycleState::Waiting
    } else {
        PortfolioGoalLifecycleState::Active
    }
}

fn apply_portfolio_goal_patch_status(
    current_status: &str,
    explicit_next: Option<String>,
    mode: GoalPatchMode,
) -> String {
    let cur = classify_portfolio_goal_state(current_status);
    if let Some(st) = explicit_next {
        if st.eq_ignore_ascii_case("reopened") {
            portfolio_goal_transitions()
                .transition(cur, PortfolioGoalLifecycleOp::ActivateOrReopen, &())
                .expect("PORTFOLIO_GOAL_TRANSITIONS covers all state-op pairs");
            return "active".to_string();
        }
        let op = match classify_portfolio_goal_state(&st) {
            PortfolioGoalLifecycleState::Terminal => PortfolioGoalLifecycleOp::MarkTerminal,
            PortfolioGoalLifecycleState::Waiting => PortfolioGoalLifecycleOp::MarkWaiting,
            PortfolioGoalLifecycleState::Active => PortfolioGoalLifecycleOp::ActivateOrReopen,
        };
        portfolio_goal_transitions()
            .transition(cur, op, &())
            .expect("PORTFOLIO_GOAL_TRANSITIONS covers all state-op pairs");
        return st;
    }
    if cur == PortfolioGoalLifecycleState::Terminal && mode == GoalPatchMode::Append {
        portfolio_goal_transitions()
            .transition(cur, PortfolioGoalLifecycleOp::ActivateOrReopen, &())
            .expect("PORTFOLIO_GOAL_TRANSITIONS covers all state-op pairs");
        return "active".to_string();
    }
    current_status.to_string()
}

/// Folds multi-goal portfolio state from ordered patches up to `through_seq` (or all patches when `None`).
pub fn fold_portfolio_goals(
    patches: &[GoalPatchEntry],
    through_seq: Option<u64>,
) -> (Option<(u64, String)>, Vec<(u64, String, String)>, Vec<PortfolioGoalItem>) {
    let mut selected: Vec<&GoalPatchEntry> = patches
        .iter()
        .filter(|p| through_seq.is_none_or(|max_seq| p.patch_seq <= max_seq))
        .collect();
    selected.sort_by_key(|p| p.patch_seq);

    let mut global_replace: Option<(u64, String)> = None;
    let mut global_appends: Vec<(u64, String, String)> = Vec::new();
    let mut items: Vec<PortfolioGoalItem> = Vec::new();

    for p in selected {
        let gid = p
            .goal_id
            .as_deref()
            .map(normalize_goal_short_tag)
            .filter(|s| !s.is_empty());
        match gid {
            None => match p.mode {
                GoalPatchMode::Replace => {
                    global_replace = Some((p.patch_seq, p.text.clone()));
                    global_appends.clear();
                    items.retain(|it| !is_terminal_portfolio_goal_status(&it.status));
                }
                GoalPatchMode::Append => {
                    global_appends.push((p.patch_seq, p.ts.clone(), p.text.clone()));
                }
            },
            Some(goal_id) => {
                let next_status = p
                    .goal_status
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                if let Some(existing) = items
                    .iter_mut()
                    .find(|it| it.goal_id.eq_ignore_ascii_case(&goal_id))
                {
                    existing.last_patch_seq = p.patch_seq;
                    existing.status = apply_portfolio_goal_patch_status(
                        &existing.status,
                        next_status,
                        p.mode,
                    );
                    for lid in &p.linked_task_ids {
                        let clean = lid.trim();
                        if !clean.is_empty() && !existing.linked_task_ids.iter().any(|x| x == clean) {
                            existing.linked_task_ids.push(clean.to_string());
                        }
                    }
                    match p.mode {
                        GoalPatchMode::Replace => {
                            existing.primary_text = p.text.clone();
                            existing.details.clear();
                        }
                        GoalPatchMode::Append => {
                            existing.details.push((p.patch_seq, p.ts.clone(), p.text.clone()));
                        }
                    }
                } else {
                    let mut linked = Vec::new();
                    for lid in &p.linked_task_ids {
                        let clean = lid.trim();
                        if !clean.is_empty() && !linked.iter().any(|x| x == clean) {
                            linked.push(clean.to_string());
                        }
                    }
                    items.push(PortfolioGoalItem {
                        goal_id,
                        status: next_status.unwrap_or_else(|| "active".to_string()),
                        primary_text: p.text.clone(),
                        details: Vec::new(),
                        linked_task_ids: linked,
                        last_patch_seq: p.patch_seq,
                    });
                }
            }
        }
    }
    (global_replace, global_appends, items)
}

    /// Returns all non-terminal portfolio goal short tags (e.g. `["goal:A", "goal:B"]`) in order.
pub fn active_portfolio_goal_ids(patches: &[GoalPatchEntry]) -> Vec<String> {
    let (_, _, items) = fold_portfolio_goals(patches, None);
    items
        .into_iter()
        .filter(|it| !is_terminal_portfolio_goal_status(&it.status))
        .map(|it| it.goal_id)
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentGoalCatalogItem {
    pub task_id: String,
    pub goal_tags: Vec<String>,
    pub title: String,
    pub outcome: String,
    pub final_checkpoint_id: String,
}

/// Renders a compact read-only `<recent-goals-catalog>` for discontinuous follow-up edits on
/// previously closed tasks without mixing their context into the active goal.
pub fn format_recent_goals_catalog(
    entries: &[RecentGoalCatalogItem],
    limit: usize,
) -> Option<String> {
    if entries.is_empty() || limit == 0 {
        return None;
    }
    let mut lines = Vec::with_capacity(entries.len().min(limit) + 2);
    lines.push("<recent-goals-catalog>".to_string());
    for item in entries.iter().take(limit) {
        let tags = if item.goal_tags.is_empty() {
            "untagged".to_string()
        } else {
            item.goal_tags.join(",")
        };
        let title_clean = item.title.replace('\n', " ");
        let (title_preview, _) = parse_gate::truncate_chars(title_clean.trim(), 80, "...");
        lines.push(format!(
            "- [{} | {} | {}] {} (finalCheckpoint={})",
            item.task_id, tags, item.outcome, title_preview, item.final_checkpoint_id
        ));
    }
    lines.push("如需追改以上历史目标，先调用 checkpoint.read(taskId=\"...\", checkpointId=\"...\") 按需展开上下文，再调用 task.update_goal(goalId=\"goal:...\", mode=\"reopen_append\", baseCheckpointId=\"...\", goal=\"...\") 重新挂回活跃账本。".to_string());
    lines.push("</recent-goals-catalog>".to_string());
    Some(lines.join("\n"))
}

fn format_live_portfolio_mapping_summary(items: &[PortfolioGoalItem]) -> String {
    let active: Vec<String> = items
        .iter()
        .filter(|it| !is_terminal_portfolio_goal_status(&it.status))
        .map(|it| {
            let links = if it.linked_task_ids.is_empty() {
                "none".to_string()
            } else {
                it.linked_task_ids.join(",")
            };
            format!("{}[status={}, linked={}]", it.goal_id, it.status, links)
        })
        .collect();
    if active.is_empty() {
        "none".to_string()
    } else {
        active.join("; ")
    }
}

/// Validates that `target_task_id` is consistent with `goal_id` in the caller's `<task-portfolio-ledger>`.
pub fn validate_portfolio_goal_task_binding(
    patches: &[GoalPatchEntry],
    goal_id: &str,
    target_task_id: &str,
) -> Result<(), String> {
    let norm_goal = normalize_goal_short_tag(goal_id);
    let clean_tid = target_task_id.trim();
    if norm_goal.is_empty() || clean_tid.is_empty() {
        return Ok(());
    }
    let (_, _, items) = fold_portfolio_goals(patches, None);
    if let Some(item) = items
        .iter()
        .find(|it| it.goal_id.eq_ignore_ascii_case(&norm_goal))
    {
        if !item.linked_task_ids.is_empty()
            && !item.linked_task_ids.iter().any(|x| x == clean_tid)
        {
            return Err(format!(
                "多任务路由一致性校验拒绝：目标任务 `{clean_tid}` 未绑定在 `{norm_goal}` 下（`{norm_goal}` 当前关联任务：`{}`）。当前活跃 <task-portfolio-ledger> 映射：{}",
                item.linked_task_ids.join(","),
                format_live_portfolio_mapping_summary(&items)
            ));
        }
    }
    for sibling in &items {
        if !is_terminal_portfolio_goal_status(&sibling.status)
            && !sibling.goal_id.eq_ignore_ascii_case(&norm_goal)
            && sibling.linked_task_ids.iter().any(|x| x == clean_tid)
        {
            return Err(format!(
                "多任务路由一致性校验拒绝：目标任务 `{clean_tid}` 实际归属于活跃兄弟目标 `{}`，与传入的 `{norm_goal}` 冲突。当前活跃 <task-portfolio-ledger> 映射：{}",
                sibling.goal_id,
                format_live_portfolio_mapping_summary(&items)
            ));
        }
    }
    Ok(())
}

/// Validates that `linked_task_ids` passed to `task.update_goal(goalId=...)` do not hijack tasks
/// already actively bound to a sibling active `goal:Y` unless `confirm_full_pivot == true`.
pub fn validate_portfolio_goal_patch_links(
    patches: &[GoalPatchEntry],
    goal_id: Option<&str>,
    linked_task_ids: &[String],
    confirm_full_pivot: bool,
) -> Result<(), String> {
    if confirm_full_pivot || linked_task_ids.is_empty() {
        return Ok(());
    }
    let Some(norm_goal) = goal_id
        .map(normalize_goal_short_tag)
        .filter(|s| !s.is_empty())
    else {
        return Ok(());
    };
    let (_, _, items) = fold_portfolio_goals(patches, None);
    for raw_tid in linked_task_ids {
        let clean_tid = raw_tid.trim();
        if clean_tid.is_empty() {
            continue;
        }
        if let Some(conflict) = items.iter().find(|it| {
            !is_terminal_portfolio_goal_status(&it.status)
                && !it.goal_id.eq_ignore_ascii_case(&norm_goal)
                && it.linked_task_ids.iter().any(|x| x == clean_tid)
        }) {
            return Err(format!(
                "多任务目标栏绑定冲突：任务 `{clean_tid}` 已绑定在活跃目标 `{}` 下，拒绝静默跨目标串绑到 `{norm_goal}`（确需迁移请显式传 confirmFullGoalPivot=true）。当前活跃 <task-portfolio-ledger> 映射：{}",
                conflict.goal_id,
                format_live_portfolio_mapping_summary(&items)
            ));
        }
    }
    Ok(())
}

fn format_portfolio_item_line(it: &PortfolioGoalItem) -> String {
    let linked_part = if it.linked_task_ids.is_empty() {
        String::new()
    } else {
        format!(" | linked={}", it.linked_task_ids.join(","))
    };
    let mut out = format!(
        "- [{} | status={}{}] {}",
        it.goal_id, it.status, linked_part, it.primary_text
    );
    for (seq, ts, det) in &it.details {
        out.push_str(&format!("\n  * [Sub-patch #{seq} @ {ts}] {det}"));
    }
    out
}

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

    let has_portfolio_goals = selected.iter().any(|p| {
        p.goal_id
            .as_deref()
            .is_some_and(|g| !g.trim().is_empty())
    });
    if has_portfolio_goals {
        let (global_replace, global_appends, items) =
            fold_portfolio_goals(patches, Some(through_seq));
        let mut sections: Vec<String> = Vec::new();
        if let Some((_, rep_text)) = global_replace {
            sections.push(format!(
                "<effective-goal patch-seq=\"{through_seq}\" mode=\"replace\">\n{rep_text}\n</effective-goal>"
            ));
        } else if !base_directive.trim().is_empty() {
            sections.push(base_directive.to_owned());
        }
        let active_items: Vec<&PortfolioGoalItem> = items
            .iter()
            .filter(|it| !is_terminal_portfolio_goal_status(&it.status))
            .collect();
        if !active_items.is_empty() {
            let mut ledger = format!(
                "<task-portfolio-ledger through-seq=\"{through_seq}\" goal-count=\"{}\">\n当前并行多目标任务栏（收到用户新指令须先核对归属哪一个 goal，不明确时先 ask.user；更新单个 goal 时传 goalId 避免误覆盖兄弟目标）：",
                active_items.len()
            );
            for it in &active_items {
                ledger.push('\n');
                ledger.push_str(&format_portfolio_item_line(it));
            }
            ledger.push_str("\n</task-portfolio-ledger>");
            sections.push(ledger);
        }
        if !global_appends.is_empty() {
            let mut block = format!(
                "<folded-goal-patches through-seq=\"{through_seq}\">\n以下全局补充细节已合入当前主干："
            );
            for (seq, ts, txt) in &global_appends {
                block.push_str(&format!("\n- [Patch #{seq} @ {ts}] {txt}"));
            }
            block.push_str("\n</folded-goal-patches>");
            sections.push(block);
        }
        return sections.join("\n\n");
    }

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

    let has_portfolio_goals = patches.iter().any(|p| {
        p.goal_id
            .as_deref()
            .is_some_and(|g| !g.trim().is_empty())
    });
    if has_portfolio_goals {
        let (_, _, all_items) = fold_portfolio_goals(patches, None);
        let portfolio_summary = all_items
            .iter()
            .map(|it| {
                if it.linked_task_ids.is_empty() {
                    format!("{}({})", it.goal_id, it.status)
                } else {
                    format!(
                        "{}({};linked={})",
                        it.goal_id,
                        it.status,
                        it.linked_task_ids.join(",")
                    )
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        let mut ptr = format!(
            "<goal-patch-pointer task-id=\"{task_id}\" base-folded-seq=\"{folded_goal_patch_seq}\" active-patch-seq=\"{active_goal_patch_seq}\" patch-count=\"{}\" portfolio-mode=\"multi_goal\" active-portfolio=\"{portfolio_summary}\" cache-mode=\"warm_tail_patch\">\n多目标任务栏动态浮标更新（热缓存前缀 BP1-BP4 保持冻结未改写，将在压缩或冷重建时折叠进 <task-portfolio-ledger>）：",
            unseen.len()
        );
        for p in unseen {
            let gid = p
                .goal_id
                .as_deref()
                .map(normalize_goal_short_tag)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "global".to_string());
            let status_part = p
                .goal_status
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(|s| format!(" | status={}", s.trim()))
                .unwrap_or_default();
            let linked_part = if p.linked_task_ids.is_empty() {
                String::new()
            } else {
                format!(" | linked={}", p.linked_task_ids.join(","))
            };
            ptr.push_str(&format!(
                "\n- [Delta #{} @ {} | {} | mode={}{}{}] {}",
                p.patch_seq,
                p.ts,
                gid,
                p.mode.as_str(),
                status_part,
                linked_part,
                p.text
            ));
        }
        ptr.push_str("\n</goal-patch-pointer>");
        return Some(ptr);
    }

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

fn clean_human_task_input_text(entry: &JournalEntry) -> Option<String> {
    if entry.kind != "task.input" {
        return None;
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
        return None;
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
    (!clean.is_empty()).then(|| clean.to_string())
}

fn entry_updates_active_goal_anchor(entry: &JournalEntry) -> bool {
    if entry.kind != "task.input" {
        return false;
    }
    if let Ok(spec) = crate::subjects::s5_turn_context_plan::task_input_spec(entry) {
        if spec.updates_active_goal_anchor {
            return true;
        }
        if spec.source != "legacy_untagged" {
            return false;
        }
    }
    let is_human = entry
        .data
        .get("isHumanOrigin")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let is_answer = entry
        .data
        .get("isAnswer")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || entry
            .data
            .get("source")
            .and_then(Value::as_str)
            .is_some_and(|s| s.trim() == "answer");
    is_human && !is_answer
}

/// Resolves the active round's overarching Root Goal without leaking pre-close directives
/// on reused shared main sessions or letting mid-task `source="answer"` replies replace it.
pub fn resolve_active_round_root_goal(
    base_directive: &str,
    entries: &[JournalEntry],
    last_close_seq: Option<u64>,
) -> String {
    if let Some(close_seq) = last_close_seq {
        return entries
            .iter()
            .filter(|e| e.seq > close_seq && entry_updates_active_goal_anchor(e))
            .find_map(clean_human_task_input_text)
            .unwrap_or_default();
    }
    let trimmed = base_directive.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }
    entries
        .iter()
        .filter(|e| entry_updates_active_goal_anchor(e))
        .find_map(clean_human_task_input_text)
        .unwrap_or_default()
}

/// Extracts the chronological chain of human follow-up / steering messages across the full task journal
/// (even across checkpoint compactions), preserving the full path from the Root Goal to the latest input.
pub fn extract_human_steering_trajectory(entries: &[JournalEntry]) -> Vec<String> {
    let mut out = Vec::new();
    for entry in entries {
        if entry.kind != "task.input" {
            continue;
        }
        let spec_opt = crate::subjects::s5_turn_context_plan::task_input_spec(entry).ok();
        let is_human = spec_opt.is_some_and(|s| s.is_human_origin)
            || entry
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
        let Some(clean) = clean_human_task_input_text(entry) else {
            continue;
        };
        let is_answer = spec_opt.is_some_and(|s| s.source == "answer")
            || entry
                .data
                .get("isAnswer")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let snippet = single_line_snippet(&clean, MAX_STEERING_PREVIEW_CHARS);
        if is_answer {
            out.push(format!("[回答/验证，非改目标] {snippet}"));
        } else {
            out.push(snippet);
        }
    }
    out
}

/// Renders a concise `<active-round-root-goal>` reminder block for dynamic tails
/// (especially after mid-task `source="answer"` verification replies or pre-target-spec checkpoints).
pub fn format_active_round_root_goal_anchor(
    root_goal: &str,
    is_answer_turn: bool,
) -> Option<String> {
    let trimmed = root_goal.trim();
    if trimmed.is_empty() {
        return None;
    }
    let goal_text = single_line_snippet(trimmed, 800);
    let body = if is_answer_turn {
        format!(
            "当前本轮原始大目标锚点（Primary Clause，未完成前严禁提前关单）：\n{goal_text}\n说明：用户刚才的消息是对你中途提问/验证的回答，并不是缩小或替换总目标。消费完该回答后，必须回归并完成上述大目标的全部剩余交付物，才能以 `outcome=\"succeeded\"` 结案。"
        )
    } else {
        format!(
            "当前本轮原始大目标锚点（Primary Clause，仅允许局部 append/update，未经用户二次确认严禁 replace 覆盖）：\n{goal_text}"
        )
    };
    Some(format!("<active-round-root-goal>\n{body}\n</active-round-root-goal>"))
}

/// Formats the structured Task Execution Detail anchor (`<task-target-spec>`) embedded at
/// the tail of each checkpoint so updates ride checkpoint compaction without busting KV cache.
pub fn format_checkpoint_tail_task_target_spec(
    root_goal: &str,
    patches: &[GoalPatchEntry],
    plan_steps: &[ha_types::PlanStep],
    latest_next_goal: Option<&str>,
    checkpoint_id: Option<&str>,
    is_answer_turn: bool,
) -> Option<String> {
    let trimmed_root = root_goal.trim();
    if trimmed_root.is_empty() && patches.is_empty() && plan_steps.is_empty() {
        return None;
    }
    let mut ordered: Vec<&GoalPatchEntry> = patches.iter().collect();
    ordered.sort_by_key(|p| p.patch_seq);
    let confirmed_replace = ordered
        .iter()
        .rposition(|p| p.goal_id.is_none() && p.mode == GoalPatchMode::Replace)
        .map(|idx| ordered[idx]);
    let primary_text = confirmed_replace
        .map(|p| single_line_snippet(&p.text, 800))
        .unwrap_or_else(|| {
            if trimmed_root.is_empty() {
                "(空)".to_string()
            } else {
                single_line_snippet(trimmed_root, 800)
            }
        });
    let append_start = ordered
        .iter()
        .rposition(|p| p.goal_id.is_none() && p.mode == GoalPatchMode::Replace)
        .map(|idx| idx + 1)
        .unwrap_or(0);
    let append_patches: Vec<&GoalPatchEntry> = ordered[append_start..]
        .iter()
        .copied()
        .filter(|p| p.goal_id.is_none() && p.mode == GoalPatchMode::Append)
        .collect();
    let (_, _, portfolio_items) = fold_portfolio_goals(patches, None);
    let active_portfolio: Vec<&PortfolioGoalItem> = portfolio_items
        .iter()
        .filter(|it| !is_terminal_portfolio_goal_status(&it.status))
        .collect();

    let open_tag = match checkpoint_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(cid) => format!("<task-target-spec checkpoint=\"{cid}\">"),
        None => "<task-target-spec>".to_string(),
    };
    let mut sections = vec![
        open_tag,
        format!("### 主条款（Primary Clause，正常仅可 append/update 不可覆盖）\n{primary_text}"),
    ];
    if !plan_steps.is_empty() || !active_portfolio.is_empty() {
        let mut clause_lines = Vec::new();
        for step in plan_steps {
            let mark = match step.status {
                ha_types::PlanStepStatus::Done | ha_types::PlanStepStatus::Skipped => "✓",
                ha_types::PlanStepStatus::InProgress | ha_types::PlanStepStatus::Edited => "▶",
                ha_types::PlanStepStatus::Failed => "✗",
                ha_types::PlanStepStatus::Removed => continue,
                ha_types::PlanStepStatus::Pending => "○",
            };
            clause_lines.push(format!("- [{mark}] {}", single_line_snippet(&step.title, 120)));
        }
        for item in &active_portfolio {
            clause_lines.push(format_portfolio_item_line(item));
        }
        sections.push(format!(
            "### 执行条款与进度（Execution Clauses）\n{}",
            clause_lines.join("\n")
        ));
    }
    if !append_patches.is_empty() {
        let adj_lines: Vec<String> = append_patches
            .iter()
            .map(|p| {
                format!(
                    "- [Patch #{}] {}",
                    p.patch_seq,
                    single_line_snippet(&p.text, MAX_PATCH_PREVIEW_CHARS)
                )
            })
            .collect();
        sections.push(format!(
            "### 用户局部调整链（Append-Only Adjustments）\n{}",
            adj_lines.join("\n")
        ));
    }
    if let Some(next_g) = latest_next_goal.map(str::trim).filter(|s| !s.is_empty()) {
        sections.push(format!(
            "### 当前接续焦点（Next Focus）\n{}",
            single_line_snippet(next_g, 240)
        ));
    }
    if is_answer_turn {
        sections.push(
            "<active-round-root-goal>\n用户刚才的消息是对中途提问/验证的回答，并未缩小或替换主条款；消费完验证结果后必须回归并完成全部剩余执行条款，再以 `outcome=\"succeeded\"` 结案。\n</active-round-root-goal>".to_string()
        );
    }
    sections.push("</task-target-spec>".to_string());
    Some(sections.join("\n\n"))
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
        "<goal-update-check>\n{prefix}【Steering 比对与任务表原子更新铁律】收到用户输入/Steering 后必须按以下三步连贯处理（不看标题、保持历史 KV Cache 命中且不丢失并发任务）：\n1. 先对比归属：将当前用户输入与上方 `<task-portfolio-ledger>` 任务表（主任务与子任务）及【主条款（Root Goal）+ 已生效条款 + 历次 Steering】逐项比对，判断它是对既有 `goal:X` 的补充/变更/取消关闭，还是新增并行话题 `goal:Y`。\n2. 先更新任务表，再触发原子保存（Update Task Table First -> Atomic Checkpoint Save -> Post-Compaction Review & Continue）：\n   - 需要更新任务表时，必须先调内建工具 `task.op(action=\"update_goal\", goalId=\"goal:X\"|\"goal:Y\", mode=\"append\", goalStatus=\"active\"|\"waiting\"|\"done\", goal=\"...\")` 更新（取消/关闭必须显式调用内建工具，严禁靠改标题代替），随后调用 `checkpoint.op(action=\"save\", title=\"...\", conclusion=\"...\", verifiedFacts=[...], nextGoal=\"...\", goalId=\"goal:...\")` 或由内核自动挂起原子保存；若途中连续到来新 steering，系统会自动合并更新并在收敛后只执行 1 次压缩。\n   - 新的 checkpoint 返回后，内核会把最新任务表重新组装在 `Checkpoints` 后面；开始下一轮推理前必须先 Review 最新 `<task-portfolio-ledger>`，确认无误再继续（若有歧义先用 `ask.user` 确认，其余在途 `goal:*` 保持 `active`/`waiting`，严禁无 `goalId` 清空账本）。\n3. 重大方向变更（必须二次确认）：仅当确认用户要求推翻/大幅转向主条款时，必须先用 `ask.user` 向用户二次确认；获得明确确认后才允许传 `task.op(action=\"update_goal\", mode=\"replace\", confirmFullGoalPivot=true, goal=\"...\", title=\"...\")` 改写主条款（未传 `confirmFullGoalPivot=true` 时内核自动降级为 `append` 以保护主条款）。\n</goal-update-check>"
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
            goal_id: None,
            goal_status: None,
            linked_task_ids: Vec::new(),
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
        assert!(check.contains("【Steering 比对与任务表原子更新铁律】"));
        assert!(check.contains("confirmFullGoalPivot=true"));
    }

    #[test]
    fn multi_goal_portfolio_buoy_preserves_siblings_and_folds_ledger() {
        let patches = vec![
            GoalPatchEntry {
                patch_seq: 1,
                mode: GoalPatchMode::Append,
                text: "重构认证模块登录态".into(),
                ts: "2026-12-28T01:00:00Z".into(),
                delivery_event_id: None,
                goal_id: Some("goal:A".into()),
                goal_status: Some("active".into()),
                linked_task_ids: vec!["ticket-auth-1".into()],
            },
            GoalPatchEntry {
                patch_seq: 2,
                mode: GoalPatchMode::Append,
                text: "排查结算网关超时".into(),
                ts: "2026-12-28T01:05:00Z".into(),
                delivery_event_id: None,
                goal_id: Some("goal:B".into()),
                goal_status: Some("waiting".into()),
                linked_task_ids: vec!["ticket-pay-2".into()],
            },
            GoalPatchEntry {
                patch_seq: 3,
                mode: GoalPatchMode::Replace,
                text: "排查结算网关超时并补齐幂等重试".into(),
                ts: "2026-12-28T01:10:00Z".into(),
                delivery_event_id: None,
                goal_id: Some("goal:B".into()),
                goal_status: Some("active".into()),
                linked_task_ids: vec!["task-pay-worker".into()],
            },
            GoalPatchEntry {
                patch_seq: 4,
                mode: GoalPatchMode::Append,
                text: "认证模块回归通过".into(),
                ts: "2026-12-28T01:15:00Z".into(),
                delivery_event_id: None,
                goal_id: Some("goal:A".into()),
                goal_status: Some("done".into()),
                linked_task_ids: Vec::new(),
            },
        ];

        assert_eq!(
            active_portfolio_goal_ids(&patches),
            vec!["goal:B".to_string()],
            "done goal:A must be excluded from active_portfolio_goal_ids"
        );

        let buoy = format_warm_tail_goal_patch_pointer("task-ceo-1", 0, 4, &patches, 2)
            .expect("warm buoy emitted for unseen seq 3..=4");
        assert!(buoy.contains("portfolio-mode=\"multi_goal\""));
        assert!(buoy.contains("goal:A(done;linked=ticket-auth-1)"));
        assert!(buoy.contains("goal:B(active;linked=ticket-pay-2,task-pay-worker)"));
        assert!(buoy.contains("[Delta #3") && buoy.contains("[Delta #4"));
        assert!(!buoy.contains("[Delta #1"), "seen patches must not re-emit in warm buoy");

        let folded = format_folded_directive("全局多项目统筹入口", &patches, 4);
        assert!(folded.starts_with("全局多项目统筹入口\n\n<task-portfolio-ledger"));
        assert!(folded.contains("goal-count=\"1\""));
        assert!(
            !folded.contains("goal:A"),
            "terminal done goal:A must be removed from folded <task-portfolio-ledger>: {folded}"
        );
        assert!(folded.contains("[goal:B | status=active | linked=ticket-pay-2,task-pay-worker] 排查结算网关超时并补齐幂等重试"));
    }

    #[test]
    fn all_done_portfolio_goals_drop_ledger_from_folded_directive() {
        let patches = vec![
            GoalPatchEntry {
                patch_seq: 1,
                mode: GoalPatchMode::Append,
                text: "重构认证模块".into(),
                ts: "2026-12-28T01:00:00Z".into(),
                delivery_event_id: None,
                goal_id: Some("goal:A".into()),
                goal_status: Some("active".into()),
                linked_task_ids: Vec::new(),
            },
            GoalPatchEntry {
                patch_seq: 2,
                mode: GoalPatchMode::Append,
                text: "认证模块已完成".into(),
                ts: "2026-12-28T01:05:00Z".into(),
                delivery_event_id: None,
                goal_id: Some("goal:A".into()),
                goal_status: Some("done".into()),
                linked_task_ids: Vec::new(),
            },
        ];
        let folded = format_folded_directive("全局多项目统筹入口", &patches, 2);
        assert_eq!(folded, "全局多项目统筹入口");
        assert!(!folded.contains("<task-portfolio-ledger"));
    }
}
