//! Pure Table-Driven & Typed-Chip Checkpoint Tree Operations (`checkpoint.save` / `checkpoint.load` / `checkpoint.tree`).
//!
//! Models checkpoints as a single unified branching tree stored inside `TaskSnapshot.checkpoints`
//! (zero redundant `failed_attempts` or `sessions/error-slots` shadow lists):
//! - `CHECKPOINT_CURSOR_TRANSITIONS` (`TransitionRule`) governs cursor state evolution.
//! - `CHECKPOINT_LOAD_ADMISSION_TABLE` (`appsdk_table_engine::find_rule`, Mode::Unique) adjudicates `checkpoint.load` via the direct pure function `evaluate_checkpoint_load_verdict`.
//! - `resolve_active_checkpoint_lineage` walks `root -> ... -> activeCheckpointId` strictly append-only.
//! - `diff_workspace_fingerprints` compares saved vs current workspace fingerprints respecting `writeScope`.

use crate::fsm::table_engine::{declare_ontology_transitions, TransitionRule};
use ha_types::{
    CheckpointBranchStatus, CheckpointData, WorkspaceFileFingerprint, WorkspaceFingerprint,
};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

pub const MAX_CHECKPOINT_LOADS_PER_TURN: u8 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum CheckpointCursorState {
    #[default]
    Active,
    LoadAdmit,
    ReclaimingChildren,
    Reloading,
    Unknown,
}


#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointCursorOp {
    Save,
    InspectTree,
    AdmitLoad,
    ReclaimChildren,
    CommitBranch,
    Deny,
}

// @table:transitions object=CheckpointCursor module=checkpoint_tree_op initial=Active,Unknown terminal=
pub(crate) const CHECKPOINT_CURSOR_TRANSITIONS: &[TransitionRule<
    CheckpointCursorState,
    CheckpointCursorOp,
>] = &[
    TransitionRule::new(
        CheckpointCursorState::Active,
        CheckpointCursorOp::InspectTree,
        CheckpointCursorState::Active,
    ),
    TransitionRule::new(
        CheckpointCursorState::Active,
        CheckpointCursorOp::Save,
        CheckpointCursorState::Active,
    ),
    TransitionRule::new(
        CheckpointCursorState::Active,
        CheckpointCursorOp::AdmitLoad,
        CheckpointCursorState::LoadAdmit,
    ),
    TransitionRule::new(
        CheckpointCursorState::LoadAdmit,
        CheckpointCursorOp::Deny,
        CheckpointCursorState::Active,
    ),
    TransitionRule::new(
        CheckpointCursorState::LoadAdmit,
        CheckpointCursorOp::ReclaimChildren,
        CheckpointCursorState::ReclaimingChildren,
    ),
    TransitionRule::new(
        CheckpointCursorState::LoadAdmit,
        CheckpointCursorOp::CommitBranch,
        CheckpointCursorState::Reloading,
    ),
    TransitionRule::new(
        CheckpointCursorState::ReclaimingChildren,
        CheckpointCursorOp::Deny,
        CheckpointCursorState::Active,
    ),
    TransitionRule::new(
        CheckpointCursorState::ReclaimingChildren,
        CheckpointCursorOp::CommitBranch,
        CheckpointCursorState::Reloading,
    ),
    TransitionRule::new(
        CheckpointCursorState::Reloading,
        CheckpointCursorOp::CommitBranch,
        CheckpointCursorState::Active,
    ),
];

declare_ontology_transitions!(
    pub(crate) fn checkpoint_cursor_transitions(
        "Task",
        CHECKPOINT_CURSOR_TRANSITIONS: TransitionRule<CheckpointCursorState, CheckpointCursorOp>
    )
);

pub fn is_checkpoint_cursor_op_enabled(
    state: CheckpointCursorState,
    op: CheckpointCursorOp,
) -> bool {
    checkpoint_cursor_transitions()
        .transition(state, op, &())
        .is_ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointLoadVerdict {
    AdmitDirect,
    AdmitReclaimChildrenFirst,
    DenyTaskClosed,
    DenyMissingReasonOrLesson,
    DenyLoadCapExceeded,
    DenyTargetMissing,
    DenyTargetAbandoned,
    DenyLiveChildrenRequireReclaimConfirm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckpointLoadAdmissionRequest {
    pub task_is_closed: bool,
    pub target_exists: bool,
    pub target_is_active: bool,
    pub has_reason: bool,
    pub has_lesson: bool,
    pub loads_under_cap: bool,
    pub has_live_children: bool,
    pub reclaim_children: bool,
}

#[derive(Clone, Copy)]
pub struct CheckpointLoadAdmissionRule {
    pub id: &'static str,
    pub task_is_closed: Option<bool>,
    pub has_reason_and_lesson: Option<bool>,
    pub loads_under_cap: Option<bool>,
    pub target_exists: Option<bool>,
    pub target_is_active: Option<bool>,
    pub has_live_children: Option<bool>,
    pub reclaim_children: Option<bool>,
    pub verdict: CheckpointLoadVerdict,
}

// @table:decisions object=CheckpointLoadAdmission module=checkpoint_tree_op
// Mutually-exclusive partition evaluated via `appsdk_table_engine::find_rule` (Mode::Unique).
pub const CHECKPOINT_LOAD_ADMISSION_TABLE: &[CheckpointLoadAdmissionRule] = &[
    CheckpointLoadAdmissionRule {
        id: "deny_task_closed",
        task_is_closed: Some(true),
        has_reason_and_lesson: None,
        loads_under_cap: None,
        target_exists: None,
        target_is_active: None,
        has_live_children: None,
        reclaim_children: None,
        verdict: CheckpointLoadVerdict::DenyTaskClosed,
    },
    CheckpointLoadAdmissionRule {
        id: "deny_missing_reason_or_lesson",
        task_is_closed: Some(false),
        has_reason_and_lesson: Some(false),
        loads_under_cap: None,
        target_exists: None,
        target_is_active: None,
        has_live_children: None,
        reclaim_children: None,
        verdict: CheckpointLoadVerdict::DenyMissingReasonOrLesson,
    },
    CheckpointLoadAdmissionRule {
        id: "deny_load_cap_exceeded",
        task_is_closed: Some(false),
        has_reason_and_lesson: Some(true),
        loads_under_cap: Some(false),
        target_exists: None,
        target_is_active: None,
        has_live_children: None,
        reclaim_children: None,
        verdict: CheckpointLoadVerdict::DenyLoadCapExceeded,
    },
    CheckpointLoadAdmissionRule {
        id: "deny_target_missing",
        task_is_closed: Some(false),
        has_reason_and_lesson: Some(true),
        loads_under_cap: Some(true),
        target_exists: Some(false),
        target_is_active: None,
        has_live_children: None,
        reclaim_children: None,
        verdict: CheckpointLoadVerdict::DenyTargetMissing,
    },
    CheckpointLoadAdmissionRule {
        id: "deny_target_abandoned",
        task_is_closed: Some(false),
        has_reason_and_lesson: Some(true),
        loads_under_cap: Some(true),
        target_exists: Some(true),
        target_is_active: Some(false),
        has_live_children: None,
        reclaim_children: None,
        verdict: CheckpointLoadVerdict::DenyTargetAbandoned,
    },
    CheckpointLoadAdmissionRule {
        id: "deny_live_children_need_reclaim_confirm",
        task_is_closed: Some(false),
        has_reason_and_lesson: Some(true),
        loads_under_cap: Some(true),
        target_exists: Some(true),
        target_is_active: Some(true),
        has_live_children: Some(true),
        reclaim_children: Some(false),
        verdict: CheckpointLoadVerdict::DenyLiveChildrenRequireReclaimConfirm,
    },
    CheckpointLoadAdmissionRule {
        id: "admit_reclaim_children_first",
        task_is_closed: Some(false),
        has_reason_and_lesson: Some(true),
        loads_under_cap: Some(true),
        target_exists: Some(true),
        target_is_active: Some(true),
        has_live_children: Some(true),
        reclaim_children: Some(true),
        verdict: CheckpointLoadVerdict::AdmitReclaimChildrenFirst,
    },
    CheckpointLoadAdmissionRule {
        id: "admit_direct",
        task_is_closed: Some(false),
        has_reason_and_lesson: Some(true),
        loads_under_cap: Some(true),
        target_exists: Some(true),
        target_is_active: Some(true),
        has_live_children: Some(false),
        reclaim_children: None,
        verdict: CheckpointLoadVerdict::AdmitDirect,
    },
];

pub fn evaluate_checkpoint_load_verdict(
    req: CheckpointLoadAdmissionRequest,
) -> Result<CheckpointLoadVerdict, String> {
    let has_reason_and_lesson = req.has_reason && req.has_lesson;
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let rule = appsdk_table_engine::find_rule(CHECKPOINT_LOAD_ADMISSION_TABLE, |r| {
        m(r.task_is_closed, req.task_is_closed)
            && m(r.has_reason_and_lesson, has_reason_and_lesson)
            && m(r.loads_under_cap, req.loads_under_cap)
            && m(r.target_exists, req.target_exists)
            && m(r.target_is_active, req.target_is_active)
            && m(r.has_live_children, req.has_live_children)
            && m(r.reclaim_children, req.reclaim_children)
    })
    .map_err(|e| format!("CHECKPOINT_LOAD_ADMISSION_TABLE conflict: {e}"))?
    .ok_or_else(|| "CHECKPOINT_LOAD_ADMISSION_TABLE missing matching rule".to_string())?;
    Ok(rule.verdict)
}

#[derive(Debug, Clone)]
pub struct CheckpointLineageProjection<'a> {
    pub active_checkpoint_id: Option<&'a str>,
    pub active_spine: Vec<&'a CheckpointData>,
    pub abandoned_by_anchor: BTreeMap<String, Vec<&'a CheckpointData>>,
    pub abandoned_orphans: Vec<&'a CheckpointData>,
}

/// Walks the unified `TaskSnapshot.checkpoints` tree to project:
/// 1) `active_spine` in strict chronological ancestor order (`root -> ... -> active_checkpoint_id`),
/// 2) `abandoned_by_anchor` anchored under each node of `active_spine`,
/// 3) `abandoned_orphans` for legacy records lacking a live parent anchor.
pub fn resolve_active_checkpoint_lineage<'a>(
    checkpoints: &'a [CheckpointData],
    active_id: Option<&'a str>,
) -> CheckpointLineageProjection<'a> {
    let by_id: HashMap<&'a str, &'a CheckpointData> = checkpoints
        .iter()
        .map(|c| (c.checkpoint_id.as_str(), c))
        .collect();
    let uses_tree_links = checkpoints.iter().any(|c| {
        c.parent_checkpoint_id.is_some()
            || c.branch_status == CheckpointBranchStatus::Abandoned
            || c.outcome == "rollback"
    });

    let active_nodes: Vec<&'a CheckpointData> = checkpoints
        .iter()
        .filter(|c| c.branch_status == CheckpointBranchStatus::Active && c.outcome != "rollback")
        .collect();

    let resolved_active = active_id
        .and_then(|id| by_id.get(id).copied())
        .filter(|c| c.branch_status == CheckpointBranchStatus::Active && c.outcome != "rollback")
        .or_else(|| active_nodes.last().copied());

    let active_spine: Vec<&'a CheckpointData> = if !uses_tree_links {
        if let Some(active) = resolved_active {
            if let Some(pos) = active_nodes
                .iter()
                .position(|c| c.checkpoint_id == active.checkpoint_id)
            {
                active_nodes[..=pos].to_vec()
            } else {
                active_nodes
            }
        } else {
            active_nodes
        }
    } else if let Some(start) = resolved_active {
        let mut chain_rev = Vec::new();
        let mut seen = HashSet::new();
        let mut cursor = Some(start);
        while let Some(node) = cursor {
            if !seen.insert(node.checkpoint_id.as_str()) {
                break;
            }
            chain_rev.push(node);
            cursor = node
                .parent_checkpoint_id
                .as_deref()
                .and_then(|pid| by_id.get(pid).copied())
                .filter(|p| {
                    p.branch_status == CheckpointBranchStatus::Active && p.outcome != "rollback"
                });
        }
        chain_rev.reverse();
        chain_rev
    } else {
        Vec::new()
    };

    let spine_ids: HashSet<&'a str> = active_spine
        .iter()
        .map(|c| c.checkpoint_id.as_str())
        .collect();
    let mut abandoned_by_anchor: BTreeMap<String, Vec<&'a CheckpointData>> = BTreeMap::new();
    let mut abandoned_orphans: Vec<&'a CheckpointData> = Vec::new();

    for ckpt in checkpoints {
        if ckpt.branch_status != CheckpointBranchStatus::Abandoned && ckpt.outcome != "rollback" {
            continue;
        }
        // Walk upward from this abandoned node until hitting an anchor on `active_spine` so
        // multi-step abandoned chains (e.g. ckpt-3 -> ckpt-4 under ckpt-2) group under `ckpt-2`.
        let mut cur = Some(ckpt);
        let mut visited = HashSet::new();
        let mut anchor_found: Option<&str> = None;
        while let Some(n) = cur {
            if !visited.insert(n.checkpoint_id.as_str()) {
                break;
            }
            if let Some(pid) = n.parent_checkpoint_id.as_deref() {
                if spine_ids.contains(pid) {
                    anchor_found = Some(pid);
                    break;
                }
                cur = by_id.get(pid).copied();
            } else {
                break;
            }
        }
        if let Some(anchor) = anchor_found {
            abandoned_by_anchor
                .entry(anchor.to_string())
                .or_default()
                .push(ckpt);
        } else {
            abandoned_orphans.push(ckpt);
        }
    }

    CheckpointLineageProjection {
        active_checkpoint_id: resolved_active.map(|c| c.checkpoint_id.as_str()),
        active_spine,
        abandoned_by_anchor,
        abandoned_orphans,
    }
}

/// Returns checkpoint IDs along the active branch strictly after `target_id` up to `active_id`.
pub fn collect_branch_suffix_to_abandon(
    checkpoints: &[CheckpointData],
    active_id: Option<&str>,
    target_id: &str,
) -> Vec<String> {
    let lineage = resolve_active_checkpoint_lineage(checkpoints, active_id);
    if let Some(pos) = lineage
        .active_spine
        .iter()
        .position(|c| c.checkpoint_id == target_id)
    {
        return lineage.active_spine[pos + 1..]
            .iter()
            .map(|c| c.checkpoint_id.clone())
            .collect();
    }
    Vec::new()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceDiffLine {
    pub status: &'static str,
    pub path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFingerprintDiff {
    pub git_head_changed: Option<(Option<String>, Option<String>)>,
    pub in_scope_changes: Vec<WorkspaceDiffLine>,
    pub other_workspace_changes: Vec<WorkspaceDiffLine>,
    pub git_numstat_summary: Option<String>,
}

impl WorkspaceFingerprintDiff {
    pub fn is_clean(&self) -> bool {
        self.git_head_changed.is_none()
            && self.in_scope_changes.is_empty()
            && self.other_workspace_changes.is_empty()
            && self
                .git_numstat_summary
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
    }
}

pub fn path_matches_write_scope(path: &str, write_scope: &[String]) -> bool {
    pipeline_runtime::operators::parse_gate::path_within_prefixes(path, write_scope, true)
}

struct WorkspaceDiffStatusRule {
    kind: pipeline_runtime::operators::fold::KeyedDiffKind,
    current_deleted: Option<bool>,
    status: &'static str,
}

// @table:decisions object=WorkspaceDiffStatusRule module=checkpoint_tree_op
const WORKSPACE_DIFF_STATUS_TABLE: &[WorkspaceDiffStatusRule] = &[
    WorkspaceDiffStatusRule {
        kind: pipeline_runtime::operators::fold::KeyedDiffKind::Removed,
        current_deleted: None,
        status: "R",
    },
    WorkspaceDiffStatusRule {
        kind: pipeline_runtime::operators::fold::KeyedDiffKind::Added,
        current_deleted: Some(false),
        status: "A",
    },
    WorkspaceDiffStatusRule {
        kind: pipeline_runtime::operators::fold::KeyedDiffKind::Added,
        current_deleted: Some(true),
        status: "D",
    },
    WorkspaceDiffStatusRule {
        kind: pipeline_runtime::operators::fold::KeyedDiffKind::Modified,
        current_deleted: Some(false),
        status: "M",
    },
    WorkspaceDiffStatusRule {
        kind: pipeline_runtime::operators::fold::KeyedDiffKind::Modified,
        current_deleted: Some(true),
        status: "D",
    },
];

pub fn workspace_diff_status_for(
    kind: pipeline_runtime::operators::fold::KeyedDiffKind,
    current_deleted: bool,
) -> &'static str {
    appsdk_table_engine::find_rule(WORKSPACE_DIFF_STATUS_TABLE, |rule| {
        rule.kind == kind
            && rule
                .current_deleted
                .is_none_or(|deleted| deleted == current_deleted)
    })
    .expect("WORKSPACE_DIFF_STATUS_TABLE must match every diff kind/deleted combination uniquely")
    .expect("WORKSPACE_DIFF_STATUS_TABLE covers every keyed diff kind")
    .status
}

pub fn diff_workspace_fingerprints(
    saved: Option<&WorkspaceFingerprint>,
    current: &WorkspaceFingerprint,
    write_scope: &[String],
    git_numstat_summary: Option<String>,
) -> WorkspaceFingerprintDiff {
    let git_head_changed = match saved {
        Some(prev) if prev.git_head != current.git_head => {
            Some((prev.git_head.clone(), current.git_head.clone()))
        }
        _ => None,
    };

    let before: Vec<(String, WorkspaceFileFingerprint)> = saved
        .map(|prev| {
            prev.dirty_files
                .iter()
                .map(|(path, fingerprint)| (path.clone(), fingerprint.clone()))
                .collect()
        })
        .unwrap_or_default();
    let after: Vec<(String, WorkspaceFileFingerprint)> = current
        .dirty_files
        .iter()
        .map(|(path, fingerprint)| (path.clone(), fingerprint.clone()))
        .collect();
    let diffs = pipeline_runtime::operators::fold::diff_keyed_snapshots(&before, &after);

    let mut in_scope_changes = Vec::new();
    let mut other_workspace_changes = Vec::new();
    for entry in diffs {
        let current_deleted = current
            .dirty_files
            .get(&entry.key)
            .is_some_and(|cur| cur.status.starts_with('D'));
        let status = workspace_diff_status_for(entry.kind, current_deleted);
        let line = WorkspaceDiffLine {
            status,
            path: entry.key.clone(),
        };
        if path_matches_write_scope(&entry.key, write_scope) {
            in_scope_changes.push(line);
        } else {
            other_workspace_changes.push(line);
        }
    }

    WorkspaceFingerprintDiff {
        git_head_changed,
        in_scope_changes,
        other_workspace_changes,
        git_numstat_summary: git_numstat_summary.filter(|s| !s.trim().is_empty()),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn format_checkpoint_load_reminder(
    from_checkpoint_id: Option<&str>,
    target_checkpoint_id: &str,
    reason: &str,
    lesson_learned: &str,
    reclaimed_children: &[String],
    cancelled_exec_jobs: usize,
    abandoned_branch_id: Option<&str>,
    abandoned_seq_range: Option<(u64, u64)>,
    abandoned_notes: &[&CheckpointData],
    diff: &WorkspaceFingerprintDiff,
) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let from_label = from_checkpoint_id.unwrap_or("当前未存档分支");
    writeln!(
        out,
        "<checkpoint-load-reminder target=\"{target_checkpoint_id}\" from=\"{from_label}\">"
    )
    .unwrap();
    writeln!(
        out,
        "你已执行 `checkpoint.load`，推理主线已从 `{from_label}` 倒回并分叉到存档点 `{target_checkpoint_id}`。"
    )
    .unwrap();
    writeln!(out, "- 本次回退原因：{reason}").unwrap();
    writeln!(out, "- 本次废弃分支结论：{lesson_learned}").unwrap();
    if !reclaimed_children.is_empty() || cancelled_exec_jobs > 0 {
        writeln!(
            out,
            "- 已自动停机并围栏旧分支执行单元：子任务 {} 个{}，本任务异步命令 {} 个。",
            reclaimed_children.len(),
            if reclaimed_children.is_empty() {
                String::new()
            } else {
                format!("（{}）", reclaimed_children.join(", "))
            },
            cancelled_exec_jobs
        )
        .unwrap();
    }
    if let Some(bid) = abandoned_branch_id {
        let seq_hint = abandoned_seq_range
            .map(|(a, b)| format!("（journal seq {a}..={b}）"))
            .unwrap_or_default();
        writeln!(
            out,
            "- 如需核查刚放弃分支的原始报错或工具输出，可按需调用 `checkpoint.read(checkpointId=\"{bid}\", includeTrace=true)`{seq_hint}。"
        )
        .unwrap();
    }

    if !abandoned_notes.is_empty() {
        writeln!(out, "\n<abandoned-branches>").unwrap();
        for node in abandoned_notes {
            let lesson = node
                .abandoned_lesson
                .as_deref()
                .or(node.abandoned_reason.as_deref())
                .unwrap_or(&node.summary);
            let seq_info = match (node.journal_from_seq, node.journal_to_seq) {
                (Some(a), Some(b)) => format!(" · trace seq {a}..={b}"),
                _ => String::new(),
            };
            writeln!(
                out,
                "- [已废弃 {} | ref:{}{}]: {}",
                node.title, node.checkpoint_id, seq_info, lesson
            )
            .unwrap();
        }
        writeln!(out, "</abandoned-branches>").unwrap();
    }

    writeln!(out, "\n<workspace-diff>").unwrap();
    writeln!(
        out,
        "注意：`checkpoint.load` 仅回退你的推理上下文与分叉指针，不会自动回滚磁盘文件！请先核对下方变更文件并自行用 `file.read` / `git diff` 对齐状态再继续修改："
    )
    .unwrap();
    if diff.is_clean() {
        writeln!(out, "- 自 `{target_checkpoint_id}` 存档以来工作区无文件变更。").unwrap();
    } else {
        if let Some((ref old_head, ref new_head)) = diff.git_head_changed {
            writeln!(
                out,
                "- Git HEAD 变化：{} -> {}",
                old_head.as_deref().unwrap_or("none"),
                new_head.as_deref().unwrap_or("none")
            )
            .unwrap();
        }
        if !diff.in_scope_changes.is_empty() {
            writeln!(out, "- 本任务作用域内变更文件清单：").unwrap();
            for item in &diff.in_scope_changes {
                writeln!(out, "  - [{}] {}", item.status, item.path).unwrap();
            }
        }
        if !diff.other_workspace_changes.is_empty() {
            writeln!(
                out,
                "- 共享工作区其他变更文件（可能是并行任务改动，切勿擅自覆盖或回滚）："
            )
            .unwrap();
            for item in &diff.other_workspace_changes {
                writeln!(out, "  - [{}] {}", item.status, item.path).unwrap();
            }
        }
        if let Some(ref numstat) = diff.git_numstat_summary {
            writeln!(out, "- git diff 统计：\n{numstat}").unwrap();
        }
    }
    writeln!(out, "</workspace-diff>").unwrap();
    write!(out, "</checkpoint-load-reminder>").unwrap();
    out
}

/// Projects abandoned checkpoint branches from `TaskSnapshot.checkpoints` (single source of truth,
/// replacing legacy `failed_attempts` and `sessions/error-slots`).
pub fn project_abandoned_branches_json(checkpoints: &[CheckpointData]) -> Vec<Value> {
    checkpoints
        .iter()
        .filter(|c| c.branch_status == CheckpointBranchStatus::Abandoned || c.outcome == "rollback")
        .map(|c| {
            json!({
                "checkpointId": c.checkpoint_id,
                "parentCheckpointId": c.parent_checkpoint_id,
                "title": c.title,
                "reason": c.abandoned_reason.as_deref().unwrap_or(&c.detail),
                "lessonLearned": c.abandoned_lesson.as_deref().unwrap_or(&c.summary),
                "journalFromSeq": c.journal_from_seq,
                "journalToSeq": c.journal_to_seq,
                "createdAt": c.created_at,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::CheckpointKind;

    fn mk_ckpt(id: &str, parent: Option<&str>, status: CheckpointBranchStatus) -> CheckpointData {
        CheckpointData {
            checkpoint_id: id.into(),
            outcome: "continued".into(),
            title: format!("Title {id}"),
            summary: format!("Summary {id}"),
            detail: format!("Detail {id}"),
            created_at: "2026-12-18T00:00:00Z".into(),
            turn_count: 1,
            parent_checkpoint_id: parent.map(ToString::to_string),
            kind: CheckpointKind::AgentSave,
            branch_status: status,
            ..Default::default()
        }
    }

    #[test]
    fn admission_table_and_chip_cover_all_verdicts_uniquely() {
        assert!(std::mem::size_of::<CheckpointLoadAdmissionRequest>() <= 64);
        let run = |req| evaluate_checkpoint_load_verdict(req).unwrap();

        assert_eq!(
            run(CheckpointLoadAdmissionRequest {
                task_is_closed: true,
                target_exists: true,
                target_is_active: true,
                has_reason: true,
                has_lesson: true,
                loads_under_cap: true,
                has_live_children: false,
                reclaim_children: false,
            }),
            CheckpointLoadVerdict::DenyTaskClosed
        );
        assert_eq!(
            run(CheckpointLoadAdmissionRequest {
                task_is_closed: false,
                target_exists: true,
                target_is_active: true,
                has_reason: false,
                has_lesson: true,
                loads_under_cap: true,
                has_live_children: false,
                reclaim_children: false,
            }),
            CheckpointLoadVerdict::DenyMissingReasonOrLesson
        );
        assert_eq!(
            run(CheckpointLoadAdmissionRequest {
                task_is_closed: false,
                target_exists: true,
                target_is_active: true,
                has_reason: true,
                has_lesson: true,
                loads_under_cap: false,
                has_live_children: false,
                reclaim_children: false,
            }),
            CheckpointLoadVerdict::DenyLoadCapExceeded
        );
        assert_eq!(
            run(CheckpointLoadAdmissionRequest {
                task_is_closed: false,
                target_exists: false,
                target_is_active: false,
                has_reason: true,
                has_lesson: true,
                loads_under_cap: true,
                has_live_children: false,
                reclaim_children: false,
            }),
            CheckpointLoadVerdict::DenyTargetMissing
        );
        assert_eq!(
            run(CheckpointLoadAdmissionRequest {
                task_is_closed: false,
                target_exists: true,
                target_is_active: false,
                has_reason: true,
                has_lesson: true,
                loads_under_cap: true,
                has_live_children: false,
                reclaim_children: false,
            }),
            CheckpointLoadVerdict::DenyTargetAbandoned
        );
        assert_eq!(
            run(CheckpointLoadAdmissionRequest {
                task_is_closed: false,
                target_exists: true,
                target_is_active: true,
                has_reason: true,
                has_lesson: true,
                loads_under_cap: true,
                has_live_children: true,
                reclaim_children: false,
            }),
            CheckpointLoadVerdict::DenyLiveChildrenRequireReclaimConfirm
        );
        assert_eq!(
            run(CheckpointLoadAdmissionRequest {
                task_is_closed: false,
                target_exists: true,
                target_is_active: true,
                has_reason: true,
                has_lesson: true,
                loads_under_cap: true,
                has_live_children: true,
                reclaim_children: true,
            }),
            CheckpointLoadVerdict::AdmitReclaimChildrenFirst
        );
        assert_eq!(
            run(CheckpointLoadAdmissionRequest {
                task_is_closed: false,
                target_exists: true,
                target_is_active: true,
                has_reason: true,
                has_lesson: true,
                loads_under_cap: true,
                has_live_children: false,
                reclaim_children: false,
            }),
            CheckpointLoadVerdict::AdmitDirect
        );
    }

    #[test]
    fn tree_lineage_separates_active_spine_and_abandoned_branches() {
        let mut c3 = mk_ckpt("ckpt-3", Some("ckpt-2"), CheckpointBranchStatus::Abandoned);
        c3.abandoned_lesson = Some("Scheme A deadlocks on lock".into());
        let mut c4 = mk_ckpt("ckpt-4", Some("ckpt-3"), CheckpointBranchStatus::Abandoned);
        c4.abandoned_lesson = Some("Retry confirmed deadlock".into());
        let checkpoints = vec![
            mk_ckpt("ckpt-1", None, CheckpointBranchStatus::Active),
            mk_ckpt("ckpt-2", Some("ckpt-1"), CheckpointBranchStatus::Active),
            c3,
            c4,
            mk_ckpt("ckpt-5", Some("ckpt-2"), CheckpointBranchStatus::Active),
        ];

        let lin = resolve_active_checkpoint_lineage(&checkpoints, Some("ckpt-5"));
        assert_eq!(
            lin.active_spine
                .iter()
                .map(|c| c.checkpoint_id.as_str())
                .collect::<Vec<_>>(),
            vec!["ckpt-1", "ckpt-2", "ckpt-5"]
        );
        let ckpt2_abandoned = lin.abandoned_by_anchor.get("ckpt-2").expect("anchored to ckpt-2");
        assert_eq!(
            ckpt2_abandoned
                .iter()
                .map(|c| c.checkpoint_id.as_str())
                .collect::<Vec<_>>(),
            vec!["ckpt-3", "ckpt-4"]
        );
        assert_eq!(
            collect_branch_suffix_to_abandon(&checkpoints, Some("ckpt-5"), "ckpt-1"),
            vec!["ckpt-2", "ckpt-5"]
        );
    }

    #[test]
    fn fingerprint_diff_splits_in_scope_vs_sibling_worktree_changes() {
        use ha_types::WorkspaceFileFingerprint;
        let saved = WorkspaceFingerprint {
            git_head: Some("aaa111".into()),
            is_git_repo: true,
            dirty_files: BTreeMap::from([(
                "src/a.rs".into(),
                WorkspaceFileFingerprint {
                    status: "M".into(),
                    mtime_ns: 1,
                    size_bytes: 10,
                },
            )]),
        };
        let current = WorkspaceFingerprint {
            git_head: Some("aaa111".into()),
            is_git_repo: true,
            dirty_files: BTreeMap::from([
                (
                    "src/a.rs".into(),
                    WorkspaceFileFingerprint {
                        status: "M".into(),
                        mtime_ns: 2,
                        size_bytes: 20,
                    },
                ),
                (
                    "src/sibling.rs".into(),
                    WorkspaceFileFingerprint {
                        status: "M".into(),
                        mtime_ns: 99,
                        size_bytes: 40,
                    },
                ),
            ]),
        };
        let diff = diff_workspace_fingerprints(
            Some(&saved),
            &current,
            &["src/a.rs".into()],
            Some("2 files changed".into()),
        );
        assert_eq!(diff.in_scope_changes.len(), 1);
        assert_eq!(diff.in_scope_changes[0].path, "src/a.rs");
        assert_eq!(diff.other_workspace_changes.len(), 1);
        assert_eq!(diff.other_workspace_changes[0].path, "src/sibling.rs");
    }

    #[test]
    fn cursor_transitions_bind_to_task_ontology_and_gate_ops() {
        assert!(is_checkpoint_cursor_op_enabled(
            CheckpointCursorState::Active,
            CheckpointCursorOp::InspectTree
        ));
        assert!(is_checkpoint_cursor_op_enabled(
            CheckpointCursorState::Active,
            CheckpointCursorOp::Save
        ));
        assert!(is_checkpoint_cursor_op_enabled(
            CheckpointCursorState::Active,
            CheckpointCursorOp::AdmitLoad
        ));
        assert!(!is_checkpoint_cursor_op_enabled(
            CheckpointCursorState::LoadAdmit,
            CheckpointCursorOp::Save
        ));
    }
}
