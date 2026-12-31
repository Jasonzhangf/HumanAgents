// @chip:circuit-pure
//! Pure table-driven Shared Main Session directive projection and post-close goal patch slicing.
//! Zero I/O, zero hand-written `if`/`else`/`match`/`for`/`while`.

use ha_types::circuit_ops::mux2_lazy;
use ha_types::{GoalPatchEntry, ImageAttachment, JournalEntry, TaskSnapshot};
use pipeline_runtime::operators::flag_lut::{FlagRow, FlagRowPolicy, ANY, IS, NOT};
use pipeline_runtime::operators::{cmp, logic, mux};
use serde_json::Value;
use std::collections::HashSet;

pub const SHARED_MAIN_SESSION_IDLE_DIRECTIVE: &str =
    "主会话待命容器：当前无置顶进行中任务，请仅处理下方最新会话输入或回调通知。";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SharedMainDirectiveProjection {
    pub directive_override: Option<String>,
    pub goal_patches_override: Option<(Vec<GoalPatchEntry>, u64)>,
    pub clear_directive_images: bool,
    pub trailing_inquiry: Option<(String, Vec<ImageAttachment>)>,
    pub last_close_seq: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharedMainDirectiveProjectionKind {
    PassThrough,
    IdleWithPostClosePatches,
    IdleWithInitialTrailingInquiry,
    IdleWithoutTrailingInquiry,
}

// @table:decisions id=shared_main_projection_op.directive object=SharedMainDirectiveProjection hit=unique
// Fact vector: [is_shared_main, has_last_close_seq, emit_trailing_inquiry]
pub const SHARED_MAIN_DIRECTIVE_PROJECTION_TABLE: &[FlagRow<SharedMainDirectiveProjectionKind, 3>] = &[
    FlagRow {
        when: [NOT, ANY, ANY],
        out: SharedMainDirectiveProjectionKind::PassThrough,
    },
    FlagRow {
        when: [IS, IS, ANY],
        out: SharedMainDirectiveProjectionKind::IdleWithPostClosePatches,
    },
    FlagRow {
        when: [IS, NOT, IS],
        out: SharedMainDirectiveProjectionKind::IdleWithInitialTrailingInquiry,
    },
    FlagRow {
        when: [IS, NOT, NOT],
        out: SharedMainDirectiveProjectionKind::IdleWithoutTrailingInquiry,
    },
];

/// Single authoritative pure helper returning `(last_close_seq, active_patches_after_close, active_patch_seq)`.
/// Filters out goal patches whose `patch_seq` or `delivery_event_id` was recorded at or before the
/// latest `task.closed` journal entry.
pub fn extract_active_goal_patches_after_last_close(
    goal_patches: &[GoalPatchEntry],
    journal_entries: &[JournalEntry],
) -> (Option<u64>, Vec<GoalPatchEntry>, u64) {
    let last_close_seq = journal_entries
        .iter()
        .rev()
        .find(|e| cmp::eq(e.kind.as_str(), "task.closed"))
        .map(|e| e.seq);

    let (active_patches, active_patch_seq) = last_close_seq.map_or_else(
        || {
            let active_seq = goal_patches.iter().map(|p| p.patch_seq).max().unwrap_or(0);
            (goal_patches.to_vec(), active_seq)
        },
        |close_seq| {
            let (_, pre_close_patch_seqs, pre_close_delivery_ids) = journal_entries
                .iter()
                .filter(|e| {
                    logic::and(
                        cmp::le(e.seq, close_seq),
                        cmp::eq(e.kind.as_str(), "task.goal_amended"),
                    )
                })
                .fold(
                    (0u64, HashSet::<u64>::new(), HashSet::<&str>::new()),
                    |(running_seq, mut patch_seqs, mut delivery_ids), entry| {
                        let explicit_ps = entry
                            .data
                            .get("patchSeq")
                            .and_then(Value::as_u64)
                            .filter(|s| cmp::gt(*s, 0));
                        let next_ps =
                            explicit_ps.unwrap_or_else(|| running_seq.saturating_add(1));
                        let next_running_seq = mux::mux2(
                            explicit_ps.is_some(),
                            running_seq.max(next_ps),
                            next_ps,
                        );
                        patch_seqs.insert(next_ps);
                        entry
                            .data
                            .get("deliveryEventId")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .into_iter()
                            .for_each(|did| {
                                delivery_ids.insert(did);
                            });
                        (next_running_seq, patch_seqs, delivery_ids)
                    },
                );

            let active_patches: Vec<GoalPatchEntry> = goal_patches
                .iter()
                .filter(|p| {
                    logic::and(
                        !pre_close_patch_seqs.contains(&p.patch_seq),
                        p.delivery_event_id
                            .as_deref()
                            .is_none_or(|id| !pre_close_delivery_ids.contains(id)),
                    )
                })
                .cloned()
                .collect();
            let active_patch_seq = active_patches
                .iter()
                .map(|p| p.patch_seq)
                .max()
                .unwrap_or(0);
            (active_patches, active_patch_seq)
        },
    );

    (last_close_seq, active_patches, active_patch_seq)
}

/// Projects the effective directive, directive images, trailing inquiry, and post-close goal
/// patches for a task snapshot via `SHARED_MAIN_DIRECTIVE_PROJECTION_TABLE`.
pub fn project_shared_main_session_directive_pure(
    snap: &TaskSnapshot,
    journal_entries: &[JournalEntry],
) -> SharedMainDirectiveProjection {
    let is_shared_main = crate::shared_chips::shared_main_session_classifier(snap);
    let last_close_seq = is_shared_main
        .then(|| {
            journal_entries
                .iter()
                .rev()
                .find(|e| cmp::eq(e.kind.as_str(), "task.closed"))
                .map(|e| e.seq)
        })
        .flatten();
    let trimmed_directive = snap.directive.trim();
    let emit_trailing_inquiry = is_shared_main
        .then(|| {
            logic::and(
                logic::and(last_close_seq.is_none(), !trimmed_directive.is_empty()),
                snap.checkpoints.is_empty(),
            )
            .then(|| {
                !journal_entries.iter().any(|e| {
                    logic::and(
                        cmp::eq(e.kind.as_str(), "task.input"),
                        e.data
                            .get("text")
                            .and_then(Value::as_str)
                            .is_some_and(|t| cmp::eq(t.trim(), trimmed_directive)),
                    )
                })
            })
            .unwrap_or(false)
        })
        .unwrap_or(false);

    let kind = FlagRowPolicy {
        rules: SHARED_MAIN_DIRECTIVE_PROJECTION_TABLE,
    }
    .decide([
        is_shared_main,
        last_close_seq.is_some(),
        emit_trailing_inquiry,
    ])
    .expect("exhaustive unique SharedMainDirectiveProjection table");

    mux2_lazy(
        cmp::eq(kind, SharedMainDirectiveProjectionKind::PassThrough),
        SharedMainDirectiveProjection::default,
        || {
            mux2_lazy(
                cmp::eq(
                    kind,
                    SharedMainDirectiveProjectionKind::IdleWithPostClosePatches,
                ),
                || {
                    let (close_seq, active_patches, active_patch_seq) =
                        extract_active_goal_patches_after_last_close(
                            &snap.goal_patches,
                            journal_entries,
                        );
                    SharedMainDirectiveProjection {
                        directive_override: Some(SHARED_MAIN_SESSION_IDLE_DIRECTIVE.to_string()),
                        goal_patches_override: Some((active_patches, active_patch_seq)),
                        clear_directive_images: true,
                        trailing_inquiry: None,
                        last_close_seq: close_seq,
                    }
                },
                || {
                    mux2_lazy(
                        cmp::eq(
                            kind,
                            SharedMainDirectiveProjectionKind::IdleWithInitialTrailingInquiry,
                        ),
                        || SharedMainDirectiveProjection {
                            directive_override: Some(
                                SHARED_MAIN_SESSION_IDLE_DIRECTIVE.to_string(),
                            ),
                            goal_patches_override: None,
                            clear_directive_images: true,
                            trailing_inquiry: Some((snap.directive.clone(), snap.images.clone())),
                            last_close_seq: None,
                        },
                        || SharedMainDirectiveProjection {
                            directive_override: Some(
                                SHARED_MAIN_SESSION_IDLE_DIRECTIVE.to_string(),
                            ),
                            goal_patches_override: None,
                            clear_directive_images: true,
                            trailing_inquiry: None,
                            last_close_seq: None,
                        },
                    )
                },
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::{CheckpointData, GoalPatchMode};
    use std::collections::BTreeMap;

    fn make_entry(seq: u64, kind: &str, pairs: &[(&str, Value)]) -> JournalEntry {
        let data: BTreeMap<String, Value> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), v.clone()))
            .collect();
        JournalEntry {
            seq,
            ts: "2026-12-31T00:00:00Z".to_string(),
            kind: kind.to_string(),
            data,
        }
    }

    fn make_patch(patch_seq: u64, text: &str, delivery_event_id: Option<&str>) -> GoalPatchEntry {
        GoalPatchEntry {
            patch_seq,
            mode: GoalPatchMode::Append,
            text: text.to_string(),
            ts: "2026-12-31T00:00:00Z".to_string(),
            delivery_event_id: delivery_event_id.map(ToString::to_string),
            goal_id: None,
            goal_status: None,
            linked_task_ids: Vec::new(),
        }
    }

    fn make_base_snap(agent_key: &str, directive: &str) -> TaskSnapshot {
        serde_json::from_value(serde_json::json!({
            "taskId": "task-shared-main-test",
            "title": "Shared Main Test",
            "directive": directive,
            "agentKey": agent_key,
            "currentOwner": agent_key,
            "ownerEpoch": 1,
            "status": "running",
            "createdAt": "2026-12-31T00:00:00Z",
            "updatedAt": "2026-12-31T00:00:00Z",
        }))
        .expect("build TaskSnapshot fixture")
    }

    fn make_shared_main_snap(directive: &str) -> TaskSnapshot {
        make_base_snap("proj-a:explicit", directive)
    }

    #[test]
    fn directive_projection_table_covers_all_8_combinations() {
        let policy = FlagRowPolicy {
            rules: SHARED_MAIN_DIRECTIVE_PROJECTION_TABLE,
        };
        for has_close in [false, true] {
            for emit_inquiry in [false, true] {
                assert_eq!(
                    policy.decide([false, has_close, emit_inquiry]),
                    Ok(SharedMainDirectiveProjectionKind::PassThrough)
                );
            }
        }
        for emit_inquiry in [false, true] {
            assert_eq!(
                policy.decide([true, true, emit_inquiry]),
                Ok(SharedMainDirectiveProjectionKind::IdleWithPostClosePatches)
            );
        }
        assert_eq!(
            policy.decide([true, false, true]),
            Ok(SharedMainDirectiveProjectionKind::IdleWithInitialTrailingInquiry)
        );
        assert_eq!(
            policy.decide([true, false, false]),
            Ok(SharedMainDirectiveProjectionKind::IdleWithoutTrailingInquiry)
        );
    }

    #[test]
    fn non_shared_main_passes_through_without_override() {
        let mut snap = make_base_snap("proj-a:worker", "do work");
        snap.parent_task_id = Some("parent-1".to_string());
        snap.goal_patches = vec![make_patch(1, "p1", None)];
        let entries = vec![make_entry(5, "task.closed", &[])];
        let proj = project_shared_main_session_directive_pure(&snap, &entries);
        assert_eq!(proj, SharedMainDirectiveProjection::default());
    }

    #[test]
    fn extract_active_patches_handles_no_close_seq() {
        let patches = vec![make_patch(2, "p2", None), make_patch(5, "p5", None)];
        let entries = vec![make_entry(1, "task.input", &[("text", Value::from("hi"))])];
        let (close_seq, active, active_seq) =
            extract_active_goal_patches_after_last_close(&patches, &entries);
        assert_eq!(close_seq, None);
        assert_eq!(active, patches);
        assert_eq!(active_seq, 5);
    }

    #[test]
    fn extract_active_patches_filters_explicit_fallback_and_delivery_id() {
        let patches = vec![
            make_patch(1, "pre-fallback", None),
            make_patch(3, "pre-explicit", None),
            make_patch(4, "pre-fallback-after-explicit", None),
            make_patch(9, "pre-delivery-id", Some("ev-dup")),
            make_patch(10, "post-close-ok", Some("ev-new")),
            make_patch(12, "post-close-plain", None),
        ];
        let entries = vec![
            make_entry(1, "task.goal_amended", &[("text", Value::from("a"))]), // running -> 1
            make_entry(
                2,
                "task.goal_amended",
                &[("patchSeq", Value::from(3u64))],
            ), // explicit -> 3, running -> 3
            make_entry(3, "task.goal_amended", &[("patchSeq", Value::from(0u64))]), // 0 treated as missing -> 4
            make_entry(
                4,
                "task.goal_amended",
                &[
                    ("patchSeq", Value::from(88u64)),
                    ("deliveryEventId", Value::from("  ev-dup  ")),
                ],
            ),
            make_entry(5, "task.closed", &[]),
            make_entry(
                6,
                "task.goal_amended",
                &[("patchSeq", Value::from(10u64))],
            ),
            make_entry(
                7,
                "task.goal_amended",
                &[("patchSeq", Value::from(12u64))],
            ),
        ];

        let (close_seq, active, active_seq) =
            extract_active_goal_patches_after_last_close(&patches, &entries);
        assert_eq!(close_seq, Some(5));
        assert_eq!(
            active.iter().map(|p| p.patch_seq).collect::<Vec<_>>(),
            vec![10, 12]
        );
        assert_eq!(active_seq, 12);
    }

    #[test]
    fn shared_main_with_close_seq_projects_idle_and_post_close_patches() {
        let mut snap = make_shared_main_snap("initial request");
        snap.images = vec![ImageAttachment {
            id: Some("img-1".to_string()),
            name: Some("a.png".to_string()),
            mime_type: "image/png".to_string(),
            data_url: "data:image/png;base64,AAAA".to_string(),
            local_path: None,
            size_bytes: Some(3),
        }];
        snap.goal_patches = vec![
            make_patch(1, "old", None),
            make_patch(2, "fresh", None),
        ];
        let entries = vec![
            make_entry(1, "task.goal_amended", &[("patchSeq", Value::from(1u64))]),
            make_entry(2, "task.closed", &[]),
            make_entry(3, "task.goal_amended", &[("patchSeq", Value::from(2u64))]),
        ];
        let proj = project_shared_main_session_directive_pure(&snap, &entries);
        assert_eq!(
            proj.directive_override.as_deref(),
            Some(SHARED_MAIN_SESSION_IDLE_DIRECTIVE)
        );
        assert!(proj.clear_directive_images);
        assert_eq!(proj.trailing_inquiry, None);
        assert_eq!(proj.last_close_seq, Some(2));
        let (active, active_seq) = proj.goal_patches_override.expect("post-close override");
        assert_eq!(active.iter().map(|p| p.patch_seq).collect::<Vec<_>>(), vec![2]);
        assert_eq!(active_seq, 2);
    }

    #[test]
    fn shared_main_without_close_emits_trailing_inquiry_only_when_initial_and_unseen() {
        let mut snap = make_shared_main_snap("  hello world  ");
        snap.images = vec![ImageAttachment {
            id: Some("img-1".to_string()),
            name: None,
            mime_type: "image/png".to_string(),
            data_url: "data:image/png;base64,AAAA".to_string(),
            local_path: None,
            size_bytes: Some(3),
        }];

        // Unseen directive, no checkpoints -> emits trailing inquiry.
        let proj = project_shared_main_session_directive_pure(&snap, &[]);
        assert_eq!(
            proj.directive_override.as_deref(),
            Some(SHARED_MAIN_SESSION_IDLE_DIRECTIVE)
        );
        assert_eq!(proj.goal_patches_override, None);
        assert!(proj.clear_directive_images);
        assert_eq!(proj.last_close_seq, None);
        assert_eq!(
            proj.trailing_inquiry,
            Some((snap.directive.clone(), snap.images.clone()))
        );

        // Already present in task.input (trimmed match) -> suppressed.
        let seen_entries = vec![make_entry(
            1,
            "task.input",
            &[("text", Value::from("hello world"))],
        )];
        let proj_seen = project_shared_main_session_directive_pure(&snap, &seen_entries);
        assert_eq!(proj_seen.trailing_inquiry, None);

        // Has checkpoint -> suppressed.
        let mut snap_cp = snap.clone();
        snap_cp.checkpoints.push(CheckpointData::default());
        let proj_cp = project_shared_main_session_directive_pure(&snap_cp, &[]);
        assert_eq!(proj_cp.trailing_inquiry, None);

        // Blank directive -> suppressed.
        let snap_blank = make_shared_main_snap("   ");
        let proj_blank = project_shared_main_session_directive_pure(&snap_blank, &[]);
        assert_eq!(proj_blank.trailing_inquiry, None);
    }
}
