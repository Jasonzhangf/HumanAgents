// @chip:circuit-pure
use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use pipeline_runtime::ontology::Effect;
use super::*;
use pipeline_runtime::operators::{cmp, logic, mux};

/// Compact hot input port (`1` byte `<= 64` bytes) for `S11ProjectBoard`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProjectBoardRequest {
    pub include_board: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexedBoardScope {
    pub include_board: bool,
    pub total_tasks: usize,
}

#[derive(Debug, Clone)]
pub struct AdmittedProjectBoard {
    pub board: Option<Value>,
    pub leaders: Vec<Value>,
}

fn index_project_board_scope(
    ctx: &ProjectCenterReadContext,
    req: ProjectBoardRequest,
) -> Result<IndexedBoardScope, String> {
    ctx.indexed_topology();
    Ok(IndexedBoardScope {
        include_board: req.include_board,
        total_tasks: ctx.tasks.len(),
    })
}

fn adjudicate_project_board(
    ctx: &ProjectCenterReadContext,
    scope: IndexedBoardScope,
) -> Result<AdmittedProjectBoard, String> {
    let topo = ctx.indexed_topology();
    let board = scope
        .include_board
        .then(|| build_project_board_json(ctx, topo));
    Ok(AdmittedProjectBoard {
        board,
        leaders: topo.leaders_json.clone(),
    })
}

fn build_project_board_json(
    ctx: &ProjectCenterReadContext,
    topo: &IndexedProjectTopology,
) -> Value {
    let fallback_leader = topo
        .active_root_indices
        .first()
        .and_then(|&ridx| {
            topo.leader_by_root
                .get(&ctx.tasks[ridx].snapshot.task_id)
                .map(|(l, _)| l.clone())
        })
        .unwrap_or_else(|| ctx.default_explicit.clone());

    let has_root_filter = ctx.root_filter.is_some();
    let (board_scope, board_goal_title, board_leader) = ctx
        .root_filter
        .as_ref()
        .and_then(|rid| {
            topo.index_by_id.get(rid).map(|&ridx| {
                let rsnap = &ctx.tasks[ridx].snapshot;
                let leader = topo
                    .leader_by_root
                    .get(rid)
                    .map(|(l, _)| l.clone())
                    .unwrap_or_else(|| {
                        resolve_leader_in_context(
                            rsnap,
                            &ctx.default_explicit,
                            &topo.children_by_parent,
                            &topo.index_by_id,
                            &ctx.tasks,
                        )
                    });
                ("task", Some(rsnap.title.clone()), leader)
            })
        })
        .unwrap_or_else(|| {
            (
                mux::mux2(has_root_filter, "task", "project"),
                None,
                fallback_leader,
            )
        });

    let build_board_item = |pt: &ProjectCenterTaskEntry,
                            terminal_outcome: Option<&'static str>,
                            terminal_status_label: Option<&'static str>|
     -> Value {
        let s = &pt.snapshot;
        let cf = &topo.computed[&s.task_id];
        let owner = s
            .current_owner
            .as_deref()
            .or(s.agent_key.as_deref())
            .unwrap_or(&ctx.default_implicit);
        let issuer = s
            .creator_id
            .as_deref()
            .or(s.manager_id.as_deref())
            .unwrap_or("user");
        let dependents = topo
            .dependents_by_dep
            .get(&s.task_id)
            .cloned()
            .unwrap_or_default();
        let (deliverable_content, full_content_available) = ctx
            .deliverables_by_task_id
            .get(&s.task_id)
            .cloned()
            .unwrap_or((None, false));
        let deliverable_summary = s
            .checkpoint
            .as_ref()
            .map(|c| c.summary.trim().to_string())
            .filter(|v| !v.is_empty())
            .or_else(|| deliverable_content.clone());
        let attr = resolve_task_source_attribution(ctx, s, Some(owner));
        let display_title = clean_display_title(&s.title);
        let is_pending_review = cf.board_col == ProjectCenterBoardColumn::PendingReview;
        let is_failed_unclosed = shared_task_lifecycle_flags(s.status).is_failed_or_cancelled
            && s.stage != Some(TaskStage::Closed);
        let is_completed = cf.board_col == ProjectCenterBoardColumn::Done
            && !shared_task_lifecycle_flags(s.status).is_failed_or_cancelled;
        let priority_tier = evaluate_overview_priority_tier(OverviewPriorityTierFacts {
            needs_attention: false,
            dead_upstream_blocked: cf.dead_producer,
            is_pending_review,
            is_failed_unclosed,
            is_completed,
        })
        .map(|t| t.as_str())
        .unwrap_or("running");
        let mut item = json!({
            "taskId": s.task_id,
            "title": s.title,
            "owner": owner,
            "issuer": issuer,
            "role": shared_task_card_summary(s).role_label,
            "status": s.status,
            "boardLane": cf.board_col.as_str(),
            "terminalOutcome": terminal_outcome,
            "terminalStatusLabel": terminal_status_label,
            "businessStatus": cf.business_status,
            "runtimeStatus": cf.runtime_status,
            "waitingReason": cf.waiting_reason,
            "deadProducer": cf.dead_producer,
            "recoveryOwner": cf.recovery_owner,
            "currentProgress": pt.current_progress(),
            "writeScope": s.write_scope,
            "dependsOn": s.depends_on,
            "dependents": dependents,
            "deliveryOutcome": s.delivery_outcome,
            "reportPath": cf.report_path,
            "directive": s.directive,
            "deliverableSummary": deliverable_summary,
            "deliverableContent": deliverable_content,
            "fullContentAvailable": full_content_available,
            "activityFeed": build_activity_feed(s),
            "technicalDetails": {
                "taskId": s.task_id,
                "parentTaskId": s.parent_task_id,
                "ticketId": s.ticket_id,
                "bugIds": s.bug_ids,
                "ownerEpoch": s.owner_epoch,
                "turnCount": s.turn_count,
                "deliveryVersion": s.delivery_version,
                "deliveryEventId": s.checkpoint.as_ref().map(|c| c.checkpoint_id.as_str()),
                "providerId": pt.provider_id,
                "model": pt.model,
                "totalTokens": pt.total_tokens,
                "workspaceCwd": s.workspace_cwd,
                "reviewReceiptsCount": s.review_receipts.len(),
            },
            "availableOperations": pt.available_operations,
            "liveStats": pt.live_stats,
            "updatedAt": s.updated_at,
        });
        let Some(obj) = item.as_object_mut() else {
            return item;
        };
        obj.insert("displayTitle".into(), Value::String(display_title));
        obj.insert("sourceMachine".into(), Value::String(attr.source_machine));
        obj.insert(
            "sourceProjectId".into(),
            Value::String(attr.source_project_id),
        );
        obj.insert(
            "sourceProjectName".into(),
            Value::String(attr.source_project_name),
        );
        obj.insert(
            "sourceRole".into(),
            Value::String(attr.source_role.to_string()),
        );
        obj.insert(
            "sourceActorLabel".into(),
            Value::String(attr.source_actor_label),
        );
        obj.insert(
            "priorityTier".into(),
            Value::String(priority_tier.to_string()),
        );
        item
    };

    let mut col_pending: Vec<Value> = Vec::new();
    let mut col_in_progress: Vec<Value> = Vec::new();
    let mut col_pending_review: Vec<Value> = Vec::new();
    let mut done_candidates: Vec<(
        &ProjectCenterTaskEntry,
        Option<&'static str>,
        Option<&'static str>,
    )> = Vec::new();
    let mut mine_count = 0usize;
    let mut succeeded_count = 0usize;
    let mut failed_count = 0usize;
    let mut stopped_count = 0usize;

    for &idx in &topo.scoped_indices {
        let pt = &ctx.tasks[idx];
        let s = &pt.snapshot;
        let cf = &topo.computed[&s.task_id];
        let owner = s
            .current_owner
            .as_deref()
            .or(s.agent_key.as_deref())
            .unwrap_or(&ctx.default_implicit);
        let issuer = s
            .creator_id
            .as_deref()
            .or(s.manager_id.as_deref())
            .unwrap_or("user");
        mine_count += usize::from(logic::or(
            cmp::eq(owner, ctx.viewer_agent_key.as_str()),
            cmp::eq(issuer, ctx.viewer_agent_key.as_str()),
        ));
        let is_done = cmp::eq(cf.board_col, ProjectCenterBoardColumn::Done);
        is_done
            .then(|| {
                let is_failed = cmp::eq(s.status, TaskStatus::Failed);
                let is_stopped = cmp::eq(s.status, TaskStatus::Stopped);
                let is_succeeded = cmp::eq(s.status, TaskStatus::Succeeded);
                failed_count += usize::from(is_failed);
                stopped_count += usize::from(is_stopped);
                succeeded_count += usize::from(is_succeeded);
                let terminal_outcome = mux::mux2(
                    is_failed,
                    "failed",
                    mux::mux2(
                        is_stopped,
                        "stopped",
                        mux::mux2(is_succeeded, "succeeded", "closed"),
                    ),
                );
                let terminal_status_label = mux::mux2(
                    is_failed,
                    "失败",
                    mux::mux2(
                        is_stopped,
                        "已停止",
                        mux::mux2(is_succeeded, "成功", "已结束"),
                    ),
                );
                done_candidates.push((pt, Some(terminal_outcome), Some(terminal_status_label)));
            })
            .unwrap_or(());
        cmp::eq(cf.board_col, ProjectCenterBoardColumn::Pending)
            .then(|| col_pending.push(build_board_item(pt, None, None)))
            .unwrap_or(());
        cmp::eq(cf.board_col, ProjectCenterBoardColumn::InProgress)
            .then(|| col_in_progress.push(build_board_item(pt, None, None)))
            .unwrap_or(());
        cmp::eq(cf.board_col, ProjectCenterBoardColumn::PendingReview)
            .then(|| col_pending_review.push(build_board_item(pt, None, None)))
            .unwrap_or(());
    }

    let done_total = done_candidates.len();
    done_candidates.sort_by(|(a, _, _), (b, _, _)| {
        let a_ts = a
            .snapshot
            .closed_at
            .as_deref()
            .unwrap_or(&a.snapshot.updated_at);
        let b_ts = b
            .snapshot
            .closed_at
            .as_deref()
            .unwrap_or(&b.snapshot.updated_at);
        b_ts.cmp(a_ts)
            .then_with(|| a.snapshot.task_id.cmp(&b.snapshot.task_id))
    });
    let col_done: Vec<Value> = done_candidates
        .into_iter()
        .skip(ctx.done_offset)
        .take(ctx.done_limit)
        .map(|(pt, to, tsl)| build_board_item(pt, to, tsl))
        .collect();
    let done_has_more = ctx.done_offset.saturating_add(col_done.len()) < done_total;

    json!({
        "scope": board_scope,
        "rootTaskId": ctx.root_filter,
        "goalTitle": board_goal_title,
        "leader": board_leader,
        "doneTotal": done_total,
        "doneHasMore": done_has_more,
        "counts": {
            "all": topo.scoped_indices.len(),
            "mine": mine_count,
            "pendingReview": col_pending_review.len(),
            "done": succeeded_count,
            "ended": done_total,
            "failed": failed_count,
            "stopped": stopped_count,
        },
        "columns": {
            "pending": col_pending,
            "in_progress": col_in_progress,
            "pending_review": col_pending_review,
            "done": col_done,
        },
    })
}

pub const CHIP_CHAIN_S11_PROJECT_BOARD: ChipChainSpec<2> = ChipChainSpec::new(
    "S11ProjectBoard",
    "project_board_request",
    "admitted_project_board",
    [
        ChipStepSpec::new("IndexProjectBoardScope", "project_board_request", "indexed_board_scope", Effect::Pure),
        ChipStepSpec::new("AdjudicateProjectBoard", "indexed_board_scope", "admitted_project_board", Effect::Pure),
    ],
);

/// Compile-time wired S11 Project Center Board read-model chip (`S11ProjectBoard`).

pub fn s11_project_board(
) -> impl CompositeChip<ProjectCenterReadContext, ProjectBoardRequest, AdmittedProjectBoard> {
    Chain2::new(
        &CHIP_CHAIN_S11_PROJECT_BOARD,
        index_project_board_scope,
        adjudicate_project_board,
    )
}
