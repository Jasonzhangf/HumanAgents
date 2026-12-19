//! S8 Collaborative Design Lifecycle & Deliverable Planner (`S8_DESIGN_DELIVERABLE_PLAN` &
//! `S8_DESIGN_ROUND_SETTLEMENT`): pure `#[appsdk_chip_compiler::compile_chips(typed)]`
//! `CompositeChip` circuits for Design turn journal folding, round countersignature settlement,
//! final deliverable composition, and Design -> Bug/Feature ledger conversion planning.
//!
//! Zero IO, zero `std::fs`, zero `RwLock`, and zero wall-clock or RNG calls.

use crate::design_op::{
    build_human_readable_changelog, is_round_unanimously_approved, normalize_round_budget,
    select_round_author_index,
};
use crate::fsm::{
    evaluate_design_round_transition, DesignOp, DesignRoundOp, EnabledOp,
};
use crate::subjects::s8_knowledge_design::{
    s8_design_admission, DesignAdmissionRequest, DEFAULT_S8_DESIGN_ADMISSION_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    default_explicit_agent_for_project, AdmittedDesignTransition, BugArchiveRef, BugKind,
    DesignParticipant, DesignReviewEntry, DesignRoundStatus, DesignSession, DesignSessionRef,
    DesignSessionStatus, JournalEntry, ProjectScopeId,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

// ---------------------------------------------------------------------------
// 1. Declarative Design Member Turn Journal Reducer Table
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct DesignTurnFoldAcc {
    current_turn_text: String,
    last_non_empty_turn_text: String,
    last_turn_summary: String,
    last_closed_summary: String,
    last_error: Option<String>,
}

struct DesignJournalReducerRow {
    kind: &'static str,
    apply: fn(&mut DesignTurnFoldAcc, &JournalEntry),
}

fn reduce_design_tool_boundary(acc: &mut DesignTurnFoldAcc, _e: &JournalEntry) {
    if !acc.current_turn_text.trim().is_empty() {
        acc.last_non_empty_turn_text = acc.current_turn_text.clone();
    }
    acc.current_turn_text.clear();
}

fn reduce_design_model_text(acc: &mut DesignTurnFoldAcc, e: &JournalEntry) {
    if let Some(t) = e.data.get("text").and_then(|v| v.as_str()) {
        acc.current_turn_text.push_str(t);
    }
}

fn reduce_design_turn_end(acc: &mut DesignTurnFoldAcc, e: &JournalEntry) {
    if let Some(s) = e.data.get("summary").and_then(|v| v.as_str()) {
        if !s.trim().is_empty() {
            acc.last_turn_summary = s.to_string();
        }
    }
}

fn reduce_design_task_closed(acc: &mut DesignTurnFoldAcc, e: &JournalEntry) {
    if let Some(s) = e.data.get("summary").and_then(|v| v.as_str()) {
        if !s.trim().is_empty() {
            acc.last_closed_summary = s.to_string();
        }
    }
}

fn reduce_design_checkpoint(acc: &mut DesignTurnFoldAcc, e: &JournalEntry) {
    if let Some(s) = e
        .data
        .get("compressed")
        .and_then(|c| c.get("result"))
        .and_then(|v| v.as_str())
    {
        if !s.trim().is_empty() && acc.last_closed_summary.is_empty() {
            acc.last_closed_summary = s.to_string();
        }
    }
}

fn reduce_design_task_error(acc: &mut DesignTurnFoldAcc, e: &JournalEntry) {
    if let Some(m) = e
        .data
        .get("message")
        .or_else(|| e.data.get("reason"))
        .and_then(|v| v.as_str())
    {
        if !m.trim().is_empty() {
            acc.last_error = Some(m.to_string());
        }
    }
}

// @table:protocols module=design object=DesignTurnOutput
static DESIGN_TURN_JOURNAL_REDUCER_TABLE: &[DesignJournalReducerRow] = &[
    DesignJournalReducerRow {
        kind: "tool.call",
        apply: reduce_design_tool_boundary,
    },
    DesignJournalReducerRow {
        kind: "tool.result",
        apply: reduce_design_tool_boundary,
    },
    DesignJournalReducerRow {
        kind: "model.text",
        apply: reduce_design_model_text,
    },
    DesignJournalReducerRow {
        kind: "tool.turn_end",
        apply: reduce_design_turn_end,
    },
    DesignJournalReducerRow {
        kind: "task.closed",
        apply: reduce_design_task_closed,
    },
    DesignJournalReducerRow {
        kind: "checkpoint",
        apply: reduce_design_checkpoint,
    },
    DesignJournalReducerRow {
        kind: "task.error",
        apply: reduce_design_task_error,
    },
    DesignJournalReducerRow {
        kind: "task.failed",
        apply: reduce_design_task_error,
    },
];

/// Pure single-pass fold over a Design member task's `JournalEntry` log.
pub fn fold_design_turn_journal(entries: &[JournalEntry]) -> (String, Option<String>) {
    let mut acc = DesignTurnFoldAcc::default();
    for e in entries {
        if let Some(row) = appsdk_table_engine::find_rule(DESIGN_TURN_JOURNAL_REDUCER_TABLE, |r| {
            r.kind == e.kind.as_str()
        })
        .expect("DESIGN_TURN_JOURNAL_REDUCER_TABLE must have unique kinds")
        {
            (row.apply)(&mut acc, e);
        }
    }
    if !acc.current_turn_text.trim().is_empty() {
        acc.last_non_empty_turn_text = acc.current_turn_text;
    }
    let combined_out = if !acc.last_non_empty_turn_text.trim().is_empty() {
        acc.last_non_empty_turn_text
    } else if !acc.last_closed_summary.trim().is_empty() {
        acc.last_closed_summary
    } else {
        acc.last_turn_summary
    };
    (combined_out, acc.last_error)
}

/// Adjudicates a completed Design member kernel task output from its folded journal + status.
pub fn adjudicate_design_member_turn_output(
    task_id: &str,
    participant_name: &str,
    participant_model: &str,
    task_failed_or_stopped: bool,
    entries: &[JournalEntry],
) -> Result<String, String> {
    let (combined_out, last_error) = fold_design_turn_journal(entries);
    if let Some(err) = last_error {
        return Err(err);
    }
    if task_failed_or_stopped {
        return Err(format!("Design 推理任务 {task_id} 执行失败"));
    }
    if combined_out.trim().is_empty() {
        return Err(format!("{participant_name} ({participant_model}) 返回了空内容"));
    }
    Ok(combined_out)
}

/// Composes `(changelog_markdown, final_deliverable_markdown)` for a Design session purely.
pub fn compose_final_design_deliverable_markdown(
    session: &DesignSession,
    final_body: &str,
) -> (String, String) {
    let changelog = build_human_readable_changelog(session);
    let mut doc = String::with_capacity(changelog.len() + final_body.len() + 16);
    doc.push_str(&changelog);
    doc.push_str("\n---\n\n");
    doc.push_str(final_body.trim());
    doc.push('\n');
    (changelog, doc)
}

/// Pure round-budget & transition planner for `continue_design_session`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignContinuePlan {
    pub next_current_round: u32,
    pub next_round_budget: u32,
    pub design_op: DesignOp,
    pub was_approved: bool,
    pub status_message: String,
}

pub fn plan_design_continue(
    session: &DesignSession,
    extra_rounds: Option<u32>,
) -> DesignContinuePlan {
    let completed_count = session
        .rounds
        .iter()
        .filter(|r| r.status == DesignRoundStatus::Completed)
        .count() as u32;
    let next_current_round = completed_count + 1;
    let next_round_budget = if session.status == DesignSessionStatus::Ready {
        match extra_rounds {
            Some(req_rounds) => normalize_round_budget(Some(req_rounds)),
            None => session.round_budget,
        }
    } else if session.status == DesignSessionStatus::Failed {
        session.round_budget.max(next_current_round)
    } else {
        let add = normalize_round_budget(extra_rounds);
        completed_count.saturating_add(add)
    };
    let was_approved = session.status == DesignSessionStatus::Approved;
    let design_op = match session.status {
        DesignSessionStatus::Ready => DesignOp::Start,
        DesignSessionStatus::Approved => DesignOp::Revise,
        _ => DesignOp::Resume,
    };
    let status_message = if was_approved {
        format!(
            "已基于用户新反馈重新开启第 {} 轮评审（定稿后若已关联 Feature/Bug 将自动同步更新）…",
            next_current_round
        )
    } else {
        format!("已启动，正在进入第 {} 轮设计…", next_current_round)
    };
    DesignContinuePlan {
        next_current_round,
        next_round_budget,
        design_op,
        was_approved,
        status_message,
    }
}

// ---------------------------------------------------------------------------
// 2. S8DesignDeliverablePlan:
//    ResolveDesignDraftAndScope -> SynthesizeDesignDeliverablePlan
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignDeliverableMode {
    FinalizeOnly,
    DeliverToBug,
}

/// Compact hot-port input (`1B` <= `64B`) for `S8DesignDeliverablePlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesignDeliverablePlanRequest {
    pub mode: DesignDeliverableMode,
}

/// Read-only context passed as `&DesignDeliverableContext` to `S8DesignDeliverablePlan`.
pub struct DesignDeliverableContext<'a> {
    pub session: &'a DesignSession,
    pub shared_doc_disk_body: Option<&'a str>,
    pub kind_raw: Option<&'a str>,
    pub severity: Option<&'a str>,
    pub existing_bug_exists: bool,
    pub final_doc_path_display: &'a str,
}

#[derive(Debug, Clone)]
pub enum DesignBugDeliverableAction {
    UpdateExistingBug {
        bug_ref: BugArchiveRef,
        bug_title: String,
        bug_desc: String,
        version_note: String,
        explicit_agent_key: String,
        comm_subject: &'static str,
        comm_body: String,
    },
    CreateNewBug {
        kind: BugKind,
        kind_label: &'static str,
        bug_title: String,
        bug_desc: String,
        severity: Option<String>,
        tags: Vec<String>,
        evidence: Vec<String>,
    },
}

#[derive(Debug, Clone)]
pub struct ValidatedDesignDeliverableDraft {
    pub mode: DesignDeliverableMode,
    pub session_ref: DesignSessionRef,
    pub draft_markdown: String,
    pub target_bug_kind: Option<(BugKind, &'static str)>,
}

#[derive(Debug, Clone)]
pub struct DesignDeliverablePlanBody {
    pub session_ref: DesignSessionRef,
    pub draft_markdown: String,
    pub changelog_markdown: String,
    pub final_doc_markdown: String,
    pub approve_transition: Option<AdmittedDesignTransition>,
    pub bug_action: Option<DesignBugDeliverableAction>,
}

#[derive(Debug, Clone)]
pub struct AdmittedDesignDeliverablePlan(pub Box<DesignDeliverablePlanBody>);

fn resolve_design_draft_and_scope(
    ctx: &DesignDeliverableContext<'_>,
    req: DesignDeliverablePlanRequest,
) -> Result<ValidatedDesignDeliverableDraft, String> {
    let target_bug_kind = match req.mode {
        DesignDeliverableMode::FinalizeOnly => None,
        DesignDeliverableMode::DeliverToBug => {
            let raw = ctx.kind_raw.unwrap_or("").trim().to_ascii_lowercase();
            let pair = match raw.as_str() {
                "bug" => (BugKind::Bug, "bug"),
                "feature" => (BugKind::Feature, "feature"),
                other => {
                    return Err(format!(
                        "不支持的转化类型 `{other}`：仅允许 `bug` 或 `feature`"
                    ));
                }
            };
            Some(pair)
        }
    };

    let shared_disk = ctx
        .shared_doc_disk_body
        .filter(|s| !s.trim().is_empty())
        .map(ToString::to_string);
    let latest_round_draft = || {
        ctx.session
            .rounds
            .iter()
            .rev()
            .find(|r| !r.draft_markdown.trim().is_empty())
            .map(|r| r.draft_markdown.clone())
    };

    let draft_markdown = match req.mode {
        DesignDeliverableMode::FinalizeOnly => shared_disk
            .or_else(latest_round_draft)
            .ok_or_else(|| "当前尚无已生成的设计方案草稿，无法定稿。".to_string())?,
        DesignDeliverableMode::DeliverToBug => ctx
            .session
            .final_design_markdown
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or(shared_disk)
            .or_else(latest_round_draft)
            .ok_or_else(|| "尚无设计方案内容可转化为 Bug / Feature 需求。".to_string())?,
    };

    let project = ProjectScopeId::parse(&ctx.session.project_id)?;
    let session_ref = DesignSessionRef::new(&ctx.session.design_id, project)?;

    Ok(ValidatedDesignDeliverableDraft {
        mode: req.mode,
        session_ref,
        draft_markdown,
        target_bug_kind,
    })
}

fn synthesize_design_deliverable_plan(
    ctx: &DesignDeliverableContext<'_>,
    validated: ValidatedDesignDeliverableDraft,
) -> Result<AdmittedDesignDeliverablePlan, String> {
    let (changelog_markdown, final_doc_markdown) =
        compose_final_design_deliverable_markdown(ctx.session, &validated.draft_markdown);

    let approve_transition = if validated.mode == DesignDeliverableMode::FinalizeOnly
        && ctx.session.status != DesignSessionStatus::Approved
    {
        Some(
            s8_design_admission().run(
                &DEFAULT_S8_DESIGN_ADMISSION_POLICY_TABLE,
                DesignAdmissionRequest {
                    design_id: ctx.session.design_id.clone(),
                    project_id: ctx.session.project_id.clone(),
                    current_status: ctx.session.status,
                    op: DesignOp::Approve,
                    has_draft: true,
                },
            )?,
        )
    } else {
        None
    };

    let bug_action = if let Some((kind, kind_label)) = validated.target_bug_kind {
        let doc_path = ctx.final_doc_path_display;
        let title_prefix = if kind_label == "bug" {
            "[Design Bug]"
        } else {
            "[Design Feature]"
        };
        let bug_title = if ctx.session.title.starts_with("[Design") {
            ctx.session.title.clone()
        } else {
            format!("{title_prefix} {}", ctx.session.title)
        };
        let excerpt: String = validated.draft_markdown.chars().take(1600).collect();
        let suffix = if validated.draft_markdown.chars().count() > 1600 {
            "\n\n（摘要已截断，完整设计方案请直接查阅上方独立文档文件。）"
        } else {
            ""
        };
        let session_ref = &validated.session_ref;
        let bug_desc = format!(
            "来自多模型群聊会审 `{session_ref}`（共 {} 轮，{} 位模型成员）。\n\
             引用设计文档：{doc_path}\n\n\
             ## 原始目标\n{}\n\n\
             ## 最终方案摘要\n{excerpt}{suffix}",
            ctx.session.rounds.len(),
            ctx.session.participants.len(),
            ctx.session.goal,
        );

        let update_existing = if ctx.existing_bug_exists {
            ctx.session
                .delivered_bug_id
                .as_deref()
                .and_then(|bid| BugArchiveRef::new(bid, session_ref.project().clone()).ok())
        } else {
            None
        };

        if let Some(bug_ref) = update_existing {
            let version_note = format!(
                "设计方案 `{session_ref}` 已修订至第 {} 轮新版本，关联文档已同步更新：{doc_path}",
                ctx.session.rounds.len(),
            );
            let explicit_agent_key =
                default_explicit_agent_for_project(session_ref.project().as_str());
            let comm_body = format!(
                "需求 {bug_ref} 关联的设计方案 `{session_ref}` 已更新至第 {} 轮新版本，最新文档路径：{doc_path}。若已有在途开发任务，请按最新设计同步调整。",
                ctx.session.rounds.len(),
            );
            Some(DesignBugDeliverableAction::UpdateExistingBug {
                bug_ref,
                bug_title,
                bug_desc,
                version_note,
                explicit_agent_key,
                comm_subject: "关联设计方案已更新版本",
                comm_body,
            })
        } else {
            let tags = vec![
                "design-deliverable".to_string(),
                kind_label.to_string(),
                session_ref.to_string(),
            ];
            let evidence = if doc_path.trim().is_empty() {
                Vec::new()
            } else {
                vec![doc_path.to_string()]
            };
            Some(DesignBugDeliverableAction::CreateNewBug {
                kind,
                kind_label,
                bug_title,
                bug_desc,
                severity: ctx.severity.map(ToString::to_string),
                tags,
                evidence,
            })
        }
    } else {
        None
    };

    Ok(AdmittedDesignDeliverablePlan(Box::new(
        DesignDeliverablePlanBody {
            session_ref: validated.session_ref,
            draft_markdown: validated.draft_markdown,
            changelog_markdown,
            final_doc_markdown,
            approve_transition,
            bug_action,
        },
    )))
}

/// Compile-time wired 2-stage S8 Design Deliverable & Bug Conversion planner (`S8DesignDeliverablePlan`).
#[compile_chips(typed)]
pub fn s8_design_deliverable_plan<'a>(
) -> impl CompositeChip<
    DesignDeliverableContext<'a>,
    DesignDeliverablePlanRequest,
    AdmittedDesignDeliverablePlan,
> + 'a {
    StaticChain::bind_chips(
        "S8DesignDeliverablePlan",
        "design_deliverable_plan_request",
        "admitted_design_deliverable_plan",
        [
            Chip::new(
                "ResolveDesignDraftAndScope",
                "design_deliverable_plan_request",
                "validated_design_deliverable_draft",
                Effect::Pure,
                resolve_design_draft_and_scope,
            ),
            Chip::new(
                "SynthesizeDesignDeliverablePlan",
                "validated_design_deliverable_draft",
                "admitted_design_deliverable_plan",
                Effect::Pure,
                synthesize_design_deliverable_plan,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 3. S8DesignRoundSettlement:
//    EvaluateDesignRoundReviews -> AdjudicateDesignRoundNextStep
// ---------------------------------------------------------------------------

/// Compact hot-port input (`12B` <= `64B`) for `S8DesignRoundSettlement`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesignRoundSettlementRequest {
    pub round_num: u32,
    pub round_budget: u32,
    pub current_round_status: DesignRoundStatus,
}

/// Read-only context passed as `&DesignRoundSettlementContext` to `S8DesignRoundSettlement`.
pub struct DesignRoundSettlementContext<'a> {
    pub participants: &'a [DesignParticipant],
    pub reviews: &'a [DesignReviewEntry],
    pub shared_doc_disk_body: Option<&'a str>,
    pub round_summary: &'a str,
}

#[derive(Debug, Clone)]
pub struct EvaluatedDesignRoundReviews {
    pub req: DesignRoundSettlementRequest,
    pub failure_summary: Option<String>,
    pub unanimous: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmittedDesignRoundOutcome {
    RoundFailed {
        next_round_status: DesignRoundStatus,
        err_summary: String,
        session_fail_message: String,
    },
    UnanimousApproved {
        next_round_status: DesignRoundStatus,
        final_doc_body: String,
        session_approve_message: String,
    },
    PauseBudgetExhausted {
        next_round_status: DesignRoundStatus,
        next_round: u32,
        session_pause_message: String,
    },
    AdvanceToNextRound {
        next_round_status: DesignRoundStatus,
        next_round: u32,
        next_status_message: String,
    },
}

fn evaluate_design_round_reviews(
    ctx: &DesignRoundSettlementContext<'_>,
    req: DesignRoundSettlementRequest,
) -> Result<EvaluatedDesignRoundReviews, String> {
    let expected_reviewers = ctx.participants.len().saturating_sub(1);
    let failed_reviewers: Vec<String> = ctx
        .reviews
        .iter()
        .filter_map(|r| {
            r.error
                .as_ref()
                .map(|e| format!("{} ({}): {}", r.reviewer_name, r.model, e))
        })
        .collect();

    if !failed_reviewers.is_empty() || ctx.reviews.len() < expected_reviewers {
        let err_summary = if failed_reviewers.is_empty() {
            format!(
                "期望 {} 位评审员返回结果，实际仅收到 {} 位",
                expected_reviewers,
                ctx.reviews.len()
            )
        } else {
            failed_reviewers.join("；")
        };
        return Ok(EvaluatedDesignRoundReviews {
            req,
            failure_summary: Some(err_summary),
            unanimous: false,
        });
    }

    let unanimous = is_round_unanimously_approved(ctx.reviews, expected_reviewers);
    Ok(EvaluatedDesignRoundReviews {
        req,
        failure_summary: None,
        unanimous,
    })
}

fn adjudicate_design_round_next_step(
    ctx: &DesignRoundSettlementContext<'_>,
    ev: EvaluatedDesignRoundReviews,
) -> Result<AdmittedDesignRoundOutcome, String> {
    let round_num = ev.req.round_num;
    if let Some(err_summary) = ev.failure_summary {
        let next_round_status =
            evaluate_design_round_transition(ev.req.current_round_status, DesignRoundOp::Fail)
                .unwrap_or(ev.req.current_round_status);
        return Ok(AdmittedDesignRoundOutcome::RoundFailed {
            next_round_status,
            session_fail_message: format!(
                "第 {} 轮评审失败（已自动停机）：{}",
                round_num, err_summary
            ),
            err_summary,
        });
    }

    let next_round_status =
        evaluate_design_round_transition(ev.req.current_round_status, DesignRoundOp::Complete)
            .unwrap_or(ev.req.current_round_status);

    if ev.unanimous {
        let final_doc_body = ctx
            .shared_doc_disk_body
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(ctx.round_summary)
            .to_string();
        return Ok(AdmittedDesignRoundOutcome::UnanimousApproved {
            next_round_status,
            final_doc_body,
            session_approve_message: format!(
                "全部 {} 位成员已在第 {} 轮全票会签通过！已生成最终共享文档与人类可读变更单。",
                ctx.participants.len(),
                round_num
            ),
        });
    }

    let next_round = round_num + 1;
    if next_round > ev.req.round_budget {
        return Ok(AdmittedDesignRoundOutcome::PauseBudgetExhausted {
            next_round_status,
            next_round,
            session_pause_message: format!(
                "已完成 {} 轮讨论，尚未全票通过；可换模型或补充人类意见后继续讨论，或直接定稿。",
                round_num
            ),
        });
    }

    let next_author_idx = select_round_author_index(next_round, ctx.participants.len());
    let next_author = &ctx.participants[next_author_idx];
    Ok(AdmittedDesignRoundOutcome::AdvanceToNextRound {
        next_round_status,
        next_round,
        next_status_message: format!(
            "第 {} 轮未全票通过，构建权移交至 {} ({})，准备第 {} 轮补丁修订…",
            round_num, next_author.name, next_author.model, next_round
        ),
    })
}

/// Compile-time wired 2-stage S8 Design Round Settlement planner (`S8DesignRoundSettlement`).
#[compile_chips(typed)]
pub fn s8_design_round_settlement<'a>(
) -> impl CompositeChip<
    DesignRoundSettlementContext<'a>,
    DesignRoundSettlementRequest,
    AdmittedDesignRoundOutcome,
> + 'a {
    StaticChain::bind_chips(
        "S8DesignRoundSettlement",
        "design_round_settlement_request",
        "admitted_design_round_outcome",
        [
            Chip::new(
                "EvaluateDesignRoundReviews",
                "design_round_settlement_request",
                "evaluated_design_round_reviews",
                Effect::Pure,
                evaluate_design_round_reviews,
            ),
            Chip::new(
                "AdjudicateDesignRoundNextStep",
                "evaluated_design_round_reviews",
                "admitted_design_round_outcome",
                Effect::Pure,
                adjudicate_design_round_next_step,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 4. Declarative Design Control Projection Table
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesignControlProjectionRow {
    pub status: DesignSessionStatus,
    pub bar_mode: &'static str,
    pub can_edit_models: bool,
    pub message_submit_target: &'static str,
    pub default_continue_rounds: Option<u32>,
}

// @table:decisions module=design object=DesignSession
pub const DESIGN_CONTROL_PROJECTION_TABLE: &[DesignControlProjectionRow] = &[
    DesignControlProjectionRow {
        status: DesignSessionStatus::Ready,
        bar_mode: "ready",
        can_edit_models: true,
        message_submit_target: "interject",
        default_continue_rounds: None,
    },
    DesignControlProjectionRow {
        status: DesignSessionStatus::Running,
        bar_mode: "running",
        can_edit_models: false,
        message_submit_target: "interject",
        default_continue_rounds: None,
    },
    DesignControlProjectionRow {
        status: DesignSessionStatus::PausedForHuman,
        bar_mode: "paused",
        can_edit_models: true,
        message_submit_target: "interject",
        default_continue_rounds: Some(3),
    },
    DesignControlProjectionRow {
        status: DesignSessionStatus::Stopped,
        bar_mode: "paused",
        can_edit_models: true,
        message_submit_target: "interject",
        default_continue_rounds: Some(3),
    },
    DesignControlProjectionRow {
        status: DesignSessionStatus::Failed,
        bar_mode: "failed",
        can_edit_models: true,
        message_submit_target: "interject",
        default_continue_rounds: None,
    },
    DesignControlProjectionRow {
        status: DesignSessionStatus::Approved,
        bar_mode: "none",
        can_edit_models: false,
        message_submit_target: "revise",
        default_continue_rounds: Some(6),
    },
];

fn is_design_op_enabled(ops: &[EnabledOp<DesignOp>], target: DesignOp) -> bool {
    matches!(
        appsdk_table_engine::find_rule(ops, |entry| entry.op == target),
        Ok(Some(entry)) if entry.enabled
    )
}

/// Pure table-driven projection of Design UI control bar capabilities.
pub fn project_design_control(
    session: &DesignSession,
    ops: &[EnabledOp<DesignOp>],
) -> serde_json::Value {
    let row = appsdk_table_engine::find_rule(DESIGN_CONTROL_PROJECTION_TABLE, |r| {
        r.status == session.status
    })
    .expect("DESIGN_CONTROL_PROJECTION_TABLE must be conflict-free")
    .expect("DESIGN_CONTROL_PROJECTION_TABLE must cover every DesignSessionStatus");

    let can_continue = is_design_op_enabled(ops, DesignOp::Start)
        || is_design_op_enabled(ops, DesignOp::Resume);
    let can_revise = is_design_op_enabled(ops, DesignOp::Revise);
    let can_edit_models = row.can_edit_models && can_continue;
    let default_continue_rounds = match row.default_continue_rounds {
        Some(n) => Some(n),
        None if row.bar_mode == "ready" => Some(session.round_budget.max(1)),
        None => None,
    };
    let message_submit_target = if row.message_submit_target == "revise" && !can_revise {
        serde_json::Value::Null
    } else {
        serde_json::json!(row.message_submit_target)
    };

    serde_json::json!({
        "barMode": row.bar_mode,
        "canEditModels": can_edit_models,
        "messageSubmitTarget": message_submit_target,
        "defaultContinueRounds": default_continue_rounds,
    })
}

// ---------------------------------------------------------------------------
// 5. Declarative Design Round Loop & Doc Materialization Policy Tables
// ---------------------------------------------------------------------------

fn opt_eq_bool(rule: Option<bool>, actual: bool) -> bool {
    rule.map_or(true, |expected| expected == actual)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignRoundLoopAction {
    PauseBudgetExhausted,
    ResumeReviewFromCheckpoint,
    RunAuthoringPhase,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesignRoundLoopDecisionRow {
    pub budget_exhausted: bool,
    pub has_preserved_author: Option<bool>,
    pub action: DesignRoundLoopAction,
}

// @table:decisions module=design object=DesignRoundLoop
pub static DESIGN_ROUND_LOOP_DECISION_TABLE: &[DesignRoundLoopDecisionRow] = &[
    DesignRoundLoopDecisionRow {
        budget_exhausted: true,
        has_preserved_author: None,
        action: DesignRoundLoopAction::PauseBudgetExhausted,
    },
    DesignRoundLoopDecisionRow {
        budget_exhausted: false,
        has_preserved_author: Some(true),
        action: DesignRoundLoopAction::ResumeReviewFromCheckpoint,
    },
    DesignRoundLoopDecisionRow {
        budget_exhausted: false,
        has_preserved_author: Some(false),
        action: DesignRoundLoopAction::RunAuthoringPhase,
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignRoundLoopPlan {
    pub round_num: u32,
    pub action: DesignRoundLoopAction,
    pub author_idx: usize,
    pub status_message: String,
    pub legacy_draft_fallback: Option<String>,
    pub preserved_author_summary: Option<String>,
    pub preserved_diff_path: Option<String>,
    pub preserved_diff_preview: Option<String>,
    pub preserved_reviews: Vec<DesignReviewEntry>,
}

/// Pure table-driven round-loop orchestration planner for `run_design_session_loop`.
pub fn plan_design_round_loop_step(session: &DesignSession) -> DesignRoundLoopPlan {
    let round_num = session.current_round.max(1);
    let budget_exhausted = round_num > session.round_budget;
    let existing_round = session.rounds.iter().find(|r| r.round == round_num);
    let has_preserved_author = existing_round
        .map(|r| {
            !r.draft_markdown.trim().is_empty()
                || r.revision_summary
                    .as_deref()
                    .map(|s| !s.trim().is_empty())
                    .unwrap_or(false)
        })
        .unwrap_or(false);

    let row = appsdk_table_engine::find_rule(DESIGN_ROUND_LOOP_DECISION_TABLE, |r| {
        r.budget_exhausted == budget_exhausted
            && opt_eq_bool(r.has_preserved_author, has_preserved_author)
    })
    .expect("DESIGN_ROUND_LOOP_DECISION_TABLE must be conflict-free")
    .expect("DESIGN_ROUND_LOOP_DECISION_TABLE must cover all round loop states");

    let author_idx = select_round_author_index(round_num, session.participants.len());
    let status_message = match row.action {
        DesignRoundLoopAction::PauseBudgetExhausted => format!(
            "已完成 {} 轮讨论，尚未全票通过；可补充意见后继续讨论，或直接定稿。",
            session.rounds.len()
        ),
        DesignRoundLoopAction::ResumeReviewFromCheckpoint => String::new(),
        DesignRoundLoopAction::RunAuthoringPhase => {
            let author = &session.participants[author_idx];
            format!(
                "第 {} 轮：构建权已交由主笔 {} ({}) 编辑共享文档 design.md（其余成员静默等待）…",
                round_num, author.name, author.model
            )
        }
    };

    let legacy_draft_fallback = session
        .rounds
        .iter()
        .rev()
        .find(|r| !r.draft_markdown.trim().is_empty())
        .map(|r| r.draft_markdown.clone());

    let preserved_reviews = existing_round
        .map(|r| {
            r.reviews
                .iter()
                .filter(|rev| rev.error.is_none())
                .cloned()
                .collect()
        })
        .unwrap_or_default();

    let (preserved_author_summary, preserved_diff_path, preserved_diff_preview) =
        if row.action == DesignRoundLoopAction::ResumeReviewFromCheckpoint {
            let er = existing_round.expect("ResumeReviewFromCheckpoint requires existing_round");
            (
                Some(
                    er.revision_summary
                        .clone()
                        .unwrap_or_else(|| er.draft_markdown.clone()),
                ),
                er.diff_path.clone(),
                er.diff_preview.clone(),
            )
        } else {
            (None, None, None)
        };

    DesignRoundLoopPlan {
        round_num,
        action: row.action,
        author_idx,
        status_message,
        legacy_draft_fallback,
        preserved_author_summary,
        preserved_diff_path,
        preserved_diff_preview,
        preserved_reviews,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignDocMaterializePhase {
    LegacyPreRound,
    AuthorPostTurnFailSafe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignDocMaterializeAction {
    Skip,
    WriteContent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesignDocMaterializeRow {
    pub phase: DesignDocMaterializePhase,
    pub doc_is_empty_or_missing: bool,
    pub fallback_non_empty: bool,
    pub action: DesignDocMaterializeAction,
}

// @table:decisions module=design object=DesignDocMaterialize
pub static DESIGN_DOC_MATERIALIZE_POLICY_TABLE: &[DesignDocMaterializeRow] = &[
    DesignDocMaterializeRow {
        phase: DesignDocMaterializePhase::LegacyPreRound,
        doc_is_empty_or_missing: true,
        fallback_non_empty: true,
        action: DesignDocMaterializeAction::WriteContent,
    },
    DesignDocMaterializeRow {
        phase: DesignDocMaterializePhase::LegacyPreRound,
        doc_is_empty_or_missing: false,
        fallback_non_empty: true,
        action: DesignDocMaterializeAction::Skip,
    },
    DesignDocMaterializeRow {
        phase: DesignDocMaterializePhase::LegacyPreRound,
        doc_is_empty_or_missing: true,
        fallback_non_empty: false,
        action: DesignDocMaterializeAction::Skip,
    },
    DesignDocMaterializeRow {
        phase: DesignDocMaterializePhase::LegacyPreRound,
        doc_is_empty_or_missing: false,
        fallback_non_empty: false,
        action: DesignDocMaterializeAction::Skip,
    },
    DesignDocMaterializeRow {
        phase: DesignDocMaterializePhase::AuthorPostTurnFailSafe,
        doc_is_empty_or_missing: true,
        fallback_non_empty: true,
        action: DesignDocMaterializeAction::WriteContent,
    },
    DesignDocMaterializeRow {
        phase: DesignDocMaterializePhase::AuthorPostTurnFailSafe,
        doc_is_empty_or_missing: false,
        fallback_non_empty: true,
        action: DesignDocMaterializeAction::Skip,
    },
    DesignDocMaterializeRow {
        phase: DesignDocMaterializePhase::AuthorPostTurnFailSafe,
        doc_is_empty_or_missing: true,
        fallback_non_empty: false,
        action: DesignDocMaterializeAction::Skip,
    },
    DesignDocMaterializeRow {
        phase: DesignDocMaterializePhase::AuthorPostTurnFailSafe,
        doc_is_empty_or_missing: false,
        fallback_non_empty: false,
        action: DesignDocMaterializeAction::Skip,
    },
];

/// Pure table-driven decision for materializing legacy drafts or empty-doc author fail-safes.
pub fn decide_design_doc_materialize(
    phase: DesignDocMaterializePhase,
    doc_is_empty_or_missing: bool,
    fallback_non_empty: bool,
) -> DesignDocMaterializeAction {
    appsdk_table_engine::find_rule(DESIGN_DOC_MATERIALIZE_POLICY_TABLE, |r| {
        r.phase == phase
            && r.doc_is_empty_or_missing == doc_is_empty_or_missing
            && r.fallback_non_empty == fallback_non_empty
    })
    .expect("DESIGN_DOC_MATERIALIZE_POLICY_TABLE must be conflict-free")
    .expect("DESIGN_DOC_MATERIALIZE_POLICY_TABLE must cover all combinations")
    .action
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::DesignVerdict;
    use serde_json::json;
    use std::collections::BTreeMap;

    fn sample_session() -> DesignSession {
        DesignSession {
            design_id: "design-12345678".into(),
            project_id: "proj-a".into(),
            workspace_cwd: Some("/tmp/proj-a".into()),
            title: "Unified Chip Spec".into(),
            goal: "Eliminate runtime god closures".into(),
            participants: vec![
                DesignParticipant {
                    id: "p1".into(),
                    name: "Architect".into(),
                    provider_id: "fake".into(),
                    model: "m1".into(),
                    effort: None,
                },
                DesignParticipant {
                    id: "p2".into(),
                    name: "Reviewer".into(),
                    provider_id: "fake".into(),
                    model: "m2".into(),
                    effort: None,
                },
            ],
            current_round: 1,
            round_budget: 3,
            status: DesignSessionStatus::Running,
            active_ticket_holder_id: None,
            active_task_id: None,
            doc_path: Some("/tmp/design.md".into()),
            seed_docs: Vec::new(),
            status_message: None,
            rounds: Vec::new(),
            human_messages: Vec::new(),
            final_design_markdown: None,
            final_design_path: None,
            delivered_ticket_id: None,
            delivered_bug_id: None,
            delivered_bug_kind: None,
            participant_conversations: BTreeMap::new(),
            created_at: "2026-12-15T00:00:00Z".into(),
            updated_at: "2026-12-15T00:00:00Z".into(),
        }
    }

    #[test]
    fn fold_design_turn_journal_prefers_post_tool_text_and_captures_errors() {
        let entries = vec![
            JournalEntry {
                seq: 1,
                ts: "t1".into(),
                kind: "model.text".into(),
                data: serde_json::from_value(json!({ "text": "pre-tool draft" })).unwrap(),
            },
            JournalEntry {
                seq: 2,
                ts: "t2".into(),
                kind: "tool.call".into(),
                data: serde_json::from_value(json!({ "name": "write_file" })).unwrap(),
            },
            JournalEntry {
                seq: 3,
                ts: "t3".into(),
                kind: "model.text".into(),
                data: serde_json::from_value(json!({ "text": "final summary" })).unwrap(),
            },
        ];
        let (out, err) = fold_design_turn_journal(&entries);
        assert_eq!(out, "final summary");
        assert_eq!(err, None);
    }

    #[test]
    fn s8_design_deliverable_and_round_settlement_chips_adjudicate_purely() {
        let sess = sample_session();
        let ctx = DesignDeliverableContext {
            session: &sess,
            shared_doc_disk_body: Some("# Final Spec\nAll pure chips."),
            kind_raw: Some("feature"),
            severity: Some("p1"),
            existing_bug_exists: false,
            final_doc_path_display: "/tmp/design-12345678-final.md",
        };
        let plan = s8_design_deliverable_plan()
            .run(
                &ctx,
                DesignDeliverablePlanRequest {
                    mode: DesignDeliverableMode::DeliverToBug,
                },
            )
            .expect("deliver plan");
        assert!(plan.0.final_doc_markdown.contains("# Final Spec"));
        match plan.0.bug_action.expect("bug action") {
            DesignBugDeliverableAction::CreateNewBug {
                kind, bug_title, ..
            } => {
                assert_eq!(kind, BugKind::Feature);
                assert_eq!(bug_title, "[Design Feature] Unified Chip Spec");
            }
            other => panic!("unexpected action: {other:?}"),
        }

        let reviews = vec![DesignReviewEntry {
            round: 1,
            reviewer_id: "p2".into(),
            reviewer_name: "Reviewer".into(),
            provider_id: "fake".into(),
            model: "m2".into(),
            verdict: DesignVerdict::Approve,
            pros: "Clean".into(),
            cons: String::new(),
            alternative_proposal: String::new(),
            raw_markdown: "VERDICT: APPROVE".into(),
            error: None,
            task_id: Some("t-rev".into()),
            created_at: "2026-12-15T00:01:00Z".into(),
        }];
        let round_ctx = DesignRoundSettlementContext {
            participants: &sess.participants,
            reviews: &reviews,
            shared_doc_disk_body: Some("# Approved Spec"),
            round_summary: "fallback",
        };
        let outcome = s8_design_round_settlement()
            .run(
                &round_ctx,
                DesignRoundSettlementRequest {
                    round_num: 1,
                    round_budget: 3,
                    current_round_status: DesignRoundStatus::Reviewing,
                },
            )
            .expect("round settlement");
        assert!(matches!(
            outcome,
            AdmittedDesignRoundOutcome::UnanimousApproved {
                next_round_status: DesignRoundStatus::Completed,
                ..
            }
        ));
    }

    #[test]
    fn round_loop_and_doc_materialize_tables_cover_budget_resume_and_failsafe() {
        let mut sess = sample_session();
        sess.current_round = 4;
        sess.round_budget = 3;
        let p_pause = plan_design_round_loop_step(&sess);
        assert_eq!(p_pause.action, DesignRoundLoopAction::PauseBudgetExhausted);
        assert!(p_pause.status_message.contains("尚未全票通过"));

        sess.current_round = 1;
        let p_author = plan_design_round_loop_step(&sess);
        assert_eq!(p_author.action, DesignRoundLoopAction::RunAuthoringPhase);
        assert!(p_author.status_message.contains("第 1 轮"));

        sess.rounds.push(ha_types::DesignRound {
            round: 1,
            author_id: "p1".into(),
            author_name: "Architect".into(),
            author_provider_id: "fake".into(),
            author_model: "m1".into(),
            author_task_id: None,
            draft_markdown: "# Draft".into(),
            revision_summary: Some("Summary".into()),
            diff_path: None,
            diff_preview: None,
            diff_added: 0,
            diff_removed: 0,
            reviews: vec![DesignReviewEntry {
                round: 1,
                reviewer_id: "p2".into(),
                reviewer_name: "Reviewer".into(),
                provider_id: "fake".into(),
                model: "m2".into(),
                verdict: DesignVerdict::Approve,
                pros: "ok".into(),
                cons: String::new(),
                alternative_proposal: String::new(),
                raw_markdown: "ok".into(),
                error: None,
                task_id: None,
                created_at: "t".into(),
            }],
            unanimous_approved: false,
            status: DesignRoundStatus::Authoring,
            error: None,
            started_at: "t".into(),
            finished_at: None,
        });
        let p_resume = plan_design_round_loop_step(&sess);
        assert_eq!(
            p_resume.action,
            DesignRoundLoopAction::ResumeReviewFromCheckpoint
        );
        assert_eq!(p_resume.preserved_author_summary.as_deref(), Some("Summary"));
        assert_eq!(p_resume.preserved_reviews.len(), 1);

        assert_eq!(
            decide_design_doc_materialize(DesignDocMaterializePhase::LegacyPreRound, true, true),
            DesignDocMaterializeAction::WriteContent
        );
        assert_eq!(
            decide_design_doc_materialize(DesignDocMaterializePhase::LegacyPreRound, false, true),
            DesignDocMaterializeAction::Skip
        );
        assert_eq!(
            decide_design_doc_materialize(
                DesignDocMaterializePhase::AuthorPostTurnFailSafe,
                true,
                true
            ),
            DesignDocMaterializeAction::WriteContent
        );
        assert_eq!(
            decide_design_doc_materialize(
                DesignDocMaterializePhase::AuthorPostTurnFailSafe,
                true,
                false
            ),
            DesignDocMaterializeAction::Skip
        );
    }
}

// ---------------------------------------------------------------------------
// Design participant model-change impact plan
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignParticipantImpact {
    pub participant_id: String,
    pub provider_changed: bool,
    pub model_changed: bool,
    pub reset_conversation: bool,
    pub reset_agy_session: bool,
    pub reset_pi_session: bool,
}

#[derive(Debug, Clone, Copy)]
struct ParticipantImpactRule {
    provider_changed: Option<bool>,
    model_changed: Option<bool>,
    reset: bool,
}

// @table:decisions object=DesignParticipantImpact module=s8_design_lifecycle
const DESIGN_PARTICIPANT_IMPACT_TABLE: &[ParticipantImpactRule] = &[
    ParticipantImpactRule { provider_changed: Some(false), model_changed: Some(false), reset: false },
    ParticipantImpactRule { provider_changed: None, model_changed: Some(true), reset: true },
    ParticipantImpactRule { provider_changed: Some(true), model_changed: None, reset: true },
];

/// Computes which existing participants require their conversation/backend sessions cleared.
pub fn plan_design_participant_impacts(
    existing: &[DesignParticipant],
    next: &[DesignParticipant],
) -> Vec<DesignParticipantImpact> {
    let mut impacts = Vec::new();
    for participant in next {
        let Some(previous) = existing.iter().find(|p| p.id == participant.id) else {
            continue;
        };
        let provider_changed = previous.provider_id != participant.provider_id;
        let model_changed = previous.model != participant.model;
        let reset = appsdk_table_engine::find_rule(DESIGN_PARTICIPANT_IMPACT_TABLE, |r| {
            r.provider_changed.is_none_or(|v| v == provider_changed)
                && r.model_changed.is_none_or(|v| v == model_changed)
        })
        .expect("DESIGN_PARTICIPANT_IMPACT_TABLE must be conflict free")
        .is_some_and(|r| r.reset);
        impacts.push(DesignParticipantImpact {
            participant_id: participant.id.clone(),
            provider_changed,
            model_changed,
            reset_conversation: reset,
            reset_agy_session: reset,
            reset_pi_session: reset,
        });
    }
    impacts
}
