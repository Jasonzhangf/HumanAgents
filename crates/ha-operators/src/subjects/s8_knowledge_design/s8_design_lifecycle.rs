// @chip:circuit-pure
//! S8 Collaborative Design Lifecycle & Deliverable Planner (`S8_DESIGN_DELIVERABLE_PLAN` &
//! `S8_DESIGN_ROUND_SETTLEMENT`): pure `#[appsdk_chip_compiler::compile_chips(typed)]`
//! `CompositeChip` circuits for Design turn journal folding, round countersignature settlement,
//! final deliverable composition, and Design -> Bug/Feature ledger conversion planning.
//!
//! Zero IO, zero `std::fs`, zero `RwLock`, zero wall-clock or RNG calls, and zero handwritten
//! `if` / `match` branches (`@chip:circuit-pure`).

use crate::design_op::{
    build_human_readable_changelog, is_round_unanimously_approved, normalize_round_budget,
    select_round_author_index,
};
use crate::fsm::{evaluate_design_round_transition, DesignOp, DesignRoundOp, EnabledOp};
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
use pipeline_runtime::operators::{arith, cmp, logic, lut, mux, parse_gate};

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

fn has_non_empty_str(raw: Option<&str>) -> bool {
    cmp::is_some(&parse_gate::first_non_empty(&[raw]))
}

fn reduce_design_tool_boundary(acc: &mut DesignTurnFoldAcc, _e: &JournalEntry) {
    let has_current = has_non_empty_str(Some(acc.current_turn_text.as_str()));
    mux::mux2_lazy(
        has_current,
        acc,
        |a| {
            a.last_non_empty_turn_text = a.current_turn_text.clone();
            a.current_turn_text.clear();
        },
        |a| a.current_turn_text.clear(),
    );
}

fn reduce_design_model_text(acc: &mut DesignTurnFoldAcc, e: &JournalEntry) {
    e.data
        .get("text")
        .and_then(|v| v.as_str())
        .into_iter()
        .for_each(|t| acc.current_turn_text.push_str(t));
}

fn reduce_design_turn_end(acc: &mut DesignTurnFoldAcc, e: &JournalEntry) {
    let raw_opt = e.data.get("summary").and_then(|v| v.as_str());
    let keep = has_non_empty_str(raw_opt);
    raw_opt
        .filter(|_| keep)
        .into_iter()
        .for_each(|s| acc.last_turn_summary = s.to_string());
}

fn reduce_design_task_closed(acc: &mut DesignTurnFoldAcc, e: &JournalEntry) {
    let raw_opt = e.data.get("summary").and_then(|v| v.as_str());
    let keep = has_non_empty_str(raw_opt);
    raw_opt
        .filter(|_| keep)
        .into_iter()
        .for_each(|s| acc.last_closed_summary = s.to_string());
}

fn reduce_design_checkpoint(acc: &mut DesignTurnFoldAcc, e: &JournalEntry) {
    let raw_opt = e
        .data
        .get("compressed")
        .and_then(|c| c.get("result"))
        .and_then(|v| v.as_str());
    let keep = logic::and(
        has_non_empty_str(raw_opt),
        acc.last_closed_summary.is_empty(),
    );
    raw_opt
        .filter(|_| keep)
        .into_iter()
        .for_each(|s| acc.last_closed_summary = s.to_string());
}

fn reduce_design_task_error(acc: &mut DesignTurnFoldAcc, e: &JournalEntry) {
    let raw_opt = e
        .data
        .get("message")
        .or_else(|| e.data.get("reason"))
        .and_then(|v| v.as_str());
    let keep = has_non_empty_str(raw_opt);
    raw_opt
        .filter(|_| keep)
        .into_iter()
        .for_each(|m| acc.last_error = Some(m.to_string()));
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
        lut::lookup_unique(DESIGN_TURN_JOURNAL_REDUCER_TABLE, |r| {
            cmp::eq(r.kind, e.kind.as_str())
        })
        .ok()
        .into_iter()
        .for_each(|row| (row.apply)(&mut acc, e));
    }
    let has_trailing = has_non_empty_str(Some(acc.current_turn_text.as_str()));
    acc.last_non_empty_turn_text = mux::mux2_owned(
        has_trailing,
        acc.current_turn_text,
        acc.last_non_empty_turn_text,
    );
    let has_turn_text = has_non_empty_str(Some(acc.last_non_empty_turn_text.as_str()));
    let has_closed = has_non_empty_str(Some(acc.last_closed_summary.as_str()));
    let combined_out = mux::priority_mux_owned(
        [
            (has_turn_text, acc.last_non_empty_turn_text),
            (has_closed, acc.last_closed_summary),
        ],
        acc.last_turn_summary,
    );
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
    last_error.map_or(Ok(()), Err)?;
    mux::require(logic::not(task_failed_or_stopped), "DESIGN_TASK_FAILED")
        .map_err(|_| format!("Design 推理任务 {task_id} 执行失败"))?;
    let has_output = has_non_empty_str(Some(combined_out.as_str()));
    mux::require(has_output, "DESIGN_EMPTY_OUTPUT")
        .map_err(|_| format!("{participant_name} ({participant_model}) 返回了空内容"))?;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DesignBudgetContinueMode {
    ReadyOverrideOrKeep,
    FailedAtLeastNextRound,
    AddExtraToCompleted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DesignContinuePolicyRow {
    status: DesignSessionStatus,
    budget_mode: DesignBudgetContinueMode,
    design_op: DesignOp,
    was_approved: bool,
    should_apply_transition: bool,
}

// @table:decisions module=design object=DesignContinuePolicy
const DESIGN_CONTINUE_POLICY_TABLE: &[DesignContinuePolicyRow] = &[
    DesignContinuePolicyRow {
        status: DesignSessionStatus::Ready,
        budget_mode: DesignBudgetContinueMode::ReadyOverrideOrKeep,
        design_op: DesignOp::Start,
        was_approved: false,
        should_apply_transition: true,
    },
    DesignContinuePolicyRow {
        status: DesignSessionStatus::Failed,
        budget_mode: DesignBudgetContinueMode::FailedAtLeastNextRound,
        design_op: DesignOp::Resume,
        was_approved: false,
        should_apply_transition: true,
    },
    DesignContinuePolicyRow {
        status: DesignSessionStatus::Approved,
        budget_mode: DesignBudgetContinueMode::AddExtraToCompleted,
        design_op: DesignOp::Revise,
        was_approved: true,
        should_apply_transition: true,
    },
    DesignContinuePolicyRow {
        status: DesignSessionStatus::Running,
        budget_mode: DesignBudgetContinueMode::AddExtraToCompleted,
        design_op: DesignOp::Resume,
        was_approved: false,
        should_apply_transition: false,
    },
    DesignContinuePolicyRow {
        status: DesignSessionStatus::PausedForHuman,
        budget_mode: DesignBudgetContinueMode::AddExtraToCompleted,
        design_op: DesignOp::Resume,
        was_approved: false,
        should_apply_transition: true,
    },
    DesignContinuePolicyRow {
        status: DesignSessionStatus::Stopped,
        budget_mode: DesignBudgetContinueMode::AddExtraToCompleted,
        design_op: DesignOp::Resume,
        was_approved: false,
        should_apply_transition: true,
    },
];

/// Pure round-budget & transition planner for `continue_design_session`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignContinuePlan {
    pub next_current_round: u32,
    pub next_round_budget: u32,
    pub design_op: DesignOp,
    pub was_approved: bool,
    pub should_apply_transition: bool,
    pub status_message: String,
}

pub fn plan_design_continue(
    session: &DesignSession,
    extra_rounds: Option<u32>,
) -> DesignContinuePlan {
    let completed_count = session
        .rounds
        .iter()
        .filter(|r| cmp::eq(r.status, DesignRoundStatus::Completed))
        .count() as u32;
    let next_current_round = completed_count + 1;
    let policy = lut::lookup_unique(DESIGN_CONTINUE_POLICY_TABLE, |r| {
        cmp::eq(r.status, session.status)
    })
    .expect("DESIGN_CONTINUE_POLICY_TABLE covers every DesignSessionStatus");

    let ready_budget = extra_rounds.map_or(session.round_budget, |req_rounds| {
        normalize_round_budget(Some(req_rounds))
    });
    let failed_budget = arith::max_u32(session.round_budget, next_current_round);
    let added_budget = completed_count.saturating_add(normalize_round_budget(extra_rounds));
    let next_round_budget = mux::priority_mux(
        [
            (
                cmp::eq(
                    policy.budget_mode,
                    DesignBudgetContinueMode::ReadyOverrideOrKeep,
                ),
                ready_budget,
            ),
            (
                cmp::eq(
                    policy.budget_mode,
                    DesignBudgetContinueMode::FailedAtLeastNextRound,
                ),
                failed_budget,
            ),
        ],
        added_budget,
    );
    let status_message = mux::mux2_lazy(
        policy.was_approved,
        next_current_round,
        |round| {
            format!(
                "已基于用户新反馈重新开启第 {} 轮评审（定稿后若已关联 Feature/Bug 将自动同步更新）…",
                round
            )
        },
        |round| format!("已启动，正在进入第 {} 轮设计…", round),
    );
    DesignContinuePlan {
        next_current_round,
        next_round_budget,
        design_op: policy.design_op,
        was_approved: policy.was_approved,
        should_apply_transition: policy.should_apply_transition,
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

#[derive(Debug, Clone, PartialEq, Eq)]
struct DesignDeliverableBugKindRow {
    wire_kind: &'static str,
    kind: BugKind,
    kind_label: &'static str,
    title_prefix: &'static str,
}

// @table:decisions module=design object=DesignDeliverableKind
const DESIGN_DELIVERABLE_BUG_KIND_TABLE: &[DesignDeliverableBugKindRow] = &[
    DesignDeliverableBugKindRow {
        wire_kind: "bug",
        kind: BugKind::Bug,
        kind_label: "bug",
        title_prefix: "[Design Bug]",
    },
    DesignDeliverableBugKindRow {
        wire_kind: "feature",
        kind: BugKind::Feature,
        kind_label: "feature",
        title_prefix: "[Design Feature]",
    },
];

const DESIGN_EXCERPT_TRUNCATE_SUFFIX: &str =
    "\n\n（摘要已截断，完整设计方案请直接查阅上方独立文档文件。）";

fn resolve_design_draft_and_scope(
    ctx: &DesignDeliverableContext<'_>,
    req: DesignDeliverablePlanRequest,
) -> Result<ValidatedDesignDeliverableDraft, String> {
    let is_deliver_to_bug = cmp::eq(req.mode, DesignDeliverableMode::DeliverToBug);
    let target_bug_kind = mux::mux2_lazy(
        is_deliver_to_bug,
        ctx.kind_raw,
        |kind_raw| {
            let normalized = kind_raw.unwrap_or("").trim().to_ascii_lowercase();
            lut::lookup_unique(DESIGN_DELIVERABLE_BUG_KIND_TABLE, |r| {
                cmp::eq(r.wire_kind, normalized.as_str())
            })
            .map(|row| Some((row.kind.clone(), row.kind_label)))
            .map_err(|_| {
                format!("不支持的转化类型 `{normalized}`：仅允许 `bug` 或 `feature`")
            })
        },
        |_| Ok(None),
    )?;

    let shared_disk = ctx
        .shared_doc_disk_body
        .filter(|s| has_non_empty_str(Some(s)))
        .map(ToString::to_string);
    let latest_round_draft = || {
        ctx.session
            .rounds
            .iter()
            .rev()
            .find(|r| has_non_empty_str(Some(r.draft_markdown.as_str())))
            .map(|r| r.draft_markdown.clone())
    };

    let draft_markdown = mux::mux2_lazy(
        is_deliver_to_bug,
        (ctx, shared_disk, latest_round_draft),
        |(c, disk, round_fn)| {
            c.session
                .final_design_markdown
                .clone()
                .filter(|s| has_non_empty_str(Some(s.as_str())))
                .or(disk)
                .or_else(round_fn)
                .ok_or_else(|| "尚无设计方案内容可转化为 Bug / Feature 需求。".to_string())
        },
        |(_, disk, round_fn)| {
            disk.or_else(round_fn)
                .ok_or_else(|| "当前尚无已生成的设计方案草稿，无法定稿。".to_string())
        },
    )?;

    let project = ProjectScopeId::parse(&ctx.session.project_id)?;
    let session_ref = DesignSessionRef::new(&ctx.session.design_id, project)?;

    Ok(ValidatedDesignDeliverableDraft {
        mode: req.mode,
        session_ref,
        draft_markdown,
        target_bug_kind,
    })
}

fn build_design_bug_action(
    ctx: &DesignDeliverableContext<'_>,
    session_ref: &DesignSessionRef,
    draft_markdown: &str,
    kind: BugKind,
    kind_label: &'static str,
) -> DesignBugDeliverableAction {
    let doc_path = ctx.final_doc_path_display;
    let title_prefix = lut::lookup_unique(DESIGN_DELIVERABLE_BUG_KIND_TABLE, |r| {
        cmp::eq(r.kind_label, kind_label)
    })
    .map_or("[Design Feature]", |r| r.title_prefix);
    let bug_title = mux::mux2_lazy(
        ctx.session.title.starts_with("[Design"),
        (&ctx.session.title, title_prefix),
        |(title, _)| title.clone(),
        |(title, prefix)| format!("{prefix} {title}"),
    );
    let (truncated_body, _) =
        parse_gate::truncate_chars(draft_markdown, 1600, DESIGN_EXCERPT_TRUNCATE_SUFFIX);
    let bug_desc = format!(
        "来自多模型群聊会审 `{session_ref}`（共 {} 轮，{} 位模型成员）。\n\
         引用设计文档：{doc_path}\n\n\
         ## 原始目标\n{}\n\n\
         ## 最终方案摘要\n{truncated_body}",
        ctx.session.rounds.len(),
        ctx.session.participants.len(),
        ctx.session.goal,
    );

    let update_existing = ctx
        .existing_bug_exists
        .then(|| {
            ctx.session
                .delivered_bug_id
                .as_deref()
                .and_then(|bid| BugArchiveRef::new(bid, session_ref.project().clone()).ok())
        })
        .flatten();

    let has_existing = cmp::is_some(&update_existing);
    mux::mux2_lazy(
        has_existing,
        (update_existing, bug_title, bug_desc),
        |(bug_opt, title, desc)| {
            let bug_ref = bug_opt.expect("has_existing guarantees Some(bug_ref)");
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
            DesignBugDeliverableAction::UpdateExistingBug {
                bug_ref,
                bug_title: title,
                bug_desc: desc,
                version_note,
                explicit_agent_key,
                comm_subject: "关联设计方案已更新版本",
                comm_body,
            }
        },
        |(_, title, desc)| {
            let tags = vec![
                "design-deliverable".to_string(),
                kind_label.to_string(),
                session_ref.to_string(),
            ];
            let evidence = mux::mux2_lazy(
                has_non_empty_str(Some(doc_path)),
                doc_path,
                |p| vec![p.to_string()],
                |_| Vec::new(),
            );
            DesignBugDeliverableAction::CreateNewBug {
                kind,
                kind_label,
                bug_title: title,
                bug_desc: desc,
                severity: ctx.severity.map(ToString::to_string),
                tags,
                evidence,
            }
        },
    )
}

fn synthesize_design_deliverable_plan(
    ctx: &DesignDeliverableContext<'_>,
    validated: ValidatedDesignDeliverableDraft,
) -> Result<AdmittedDesignDeliverablePlan, String> {
    let (changelog_markdown, final_doc_markdown) =
        compose_final_design_deliverable_markdown(ctx.session, &validated.draft_markdown);

    let needs_approve = logic::and(
        cmp::eq(validated.mode, DesignDeliverableMode::FinalizeOnly),
        cmp::ne(ctx.session.status, DesignSessionStatus::Approved),
    );
    let approve_transition = mux::mux2_lazy(
        needs_approve,
        ctx.session,
        |sess| {
            s8_design_admission()
                .run(
                    &DEFAULT_S8_DESIGN_ADMISSION_POLICY_TABLE,
                    DesignAdmissionRequest {
                        design_id: sess.design_id.clone(),
                        project_id: sess.project_id.clone(),
                        current_status: sess.status,
                        op: DesignOp::Approve,
                        has_draft: true,
                    },
                )
                .map(Some)
        },
        |_| Ok(None),
    )?;

    let bug_action = validated.target_bug_kind.map(|(kind, kind_label)| {
        build_design_bug_action(
            ctx,
            &validated.session_ref,
            &validated.draft_markdown,
            kind,
            kind_label,
        )
    });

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
) -> impl CompositeChip<DesignDeliverableContext<'a>, DesignDeliverablePlanRequest, AdmittedDesignDeliverablePlan> + 'a
{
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DesignRoundNextStepKind {
    RoundFailed,
    UnanimousApproved,
    PauseBudgetExhausted,
    AdvanceToNextRound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DesignRoundNextStepRule {
    has_failure: bool,
    unanimous: Option<bool>,
    budget_exceeded: Option<bool>,
    kind: DesignRoundNextStepKind,
}

// @table:decisions module=design object=DesignRoundNextStep
const DESIGN_ROUND_NEXT_STEP_TABLE: &[DesignRoundNextStepRule] = &[
    DesignRoundNextStepRule {
        has_failure: true,
        unanimous: None,
        budget_exceeded: None,
        kind: DesignRoundNextStepKind::RoundFailed,
    },
    DesignRoundNextStepRule {
        has_failure: false,
        unanimous: Some(true),
        budget_exceeded: None,
        kind: DesignRoundNextStepKind::UnanimousApproved,
    },
    DesignRoundNextStepRule {
        has_failure: false,
        unanimous: Some(false),
        budget_exceeded: Some(true),
        kind: DesignRoundNextStepKind::PauseBudgetExhausted,
    },
    DesignRoundNextStepRule {
        has_failure: false,
        unanimous: Some(false),
        budget_exceeded: Some(false),
        kind: DesignRoundNextStepKind::AdvanceToNextRound,
    },
];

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

    let has_failed_entries = logic::not(failed_reviewers.is_empty());
    let has_failure = logic::or(
        has_failed_entries,
        cmp::lt(ctx.reviews.len(), expected_reviewers),
    );
    mux::mux2_lazy(
        has_failure,
        (ctx, req, expected_reviewers, failed_reviewers, has_failed_entries),
        |(c, r, expected, failed, has_entries)| {
            let err_summary = mux::mux2_lazy(
                has_entries,
                (failed, expected, c.reviews.len()),
                |(list, _, _)| list.join("；"),
                |(_, exp, actual)| {
                    format!("期望 {} 位评审员返回结果，实际仅收到 {} 位", exp, actual)
                },
            );
            Ok(EvaluatedDesignRoundReviews {
                req: r,
                failure_summary: Some(err_summary),
                unanimous: false,
            })
        },
        |(c, r, expected, _, _)| {
            let unanimous = is_round_unanimously_approved(c.reviews, expected);
            Ok(EvaluatedDesignRoundReviews {
                req: r,
                failure_summary: None,
                unanimous,
            })
        },
    )
}

fn adjudicate_design_round_next_step(
    ctx: &DesignRoundSettlementContext<'_>,
    ev: EvaluatedDesignRoundReviews,
) -> Result<AdmittedDesignRoundOutcome, String> {
    let round_num = ev.req.round_num;
    let next_round = round_num + 1;
    let has_failure = cmp::is_some(&ev.failure_summary);
    let budget_exceeded = cmp::gt(next_round, ev.req.round_budget);
    let step_kind = lut::pla_unique(
        DESIGN_ROUND_NEXT_STEP_TABLE,
        |r| {
            logic::and3(
                cmp::eq(r.has_failure, has_failure),
                lut::cell_eq(r.unanimous, ev.unanimous),
                lut::cell_eq(r.budget_exceeded, budget_exceeded),
            )
        },
        |r| Ok(r.kind),
    )
    .map_err(str::to_string)?;

    mux::mux2_lazy(
        cmp::eq(step_kind, DesignRoundNextStepKind::RoundFailed),
        (ctx, ev, step_kind, round_num, next_round),
        |(_, ev_in, _, rnum, _)| {
            let err_summary = ev_in.failure_summary.unwrap_or_default();
            let next_round_status = evaluate_design_round_transition(
                ev_in.req.current_round_status,
                DesignRoundOp::Fail,
            )
            .unwrap_or(ev_in.req.current_round_status);
            Ok(AdmittedDesignRoundOutcome::RoundFailed {
                next_round_status,
                session_fail_message: format!(
                    "第 {} 轮评审失败（已自动停机）：{}",
                    rnum, err_summary
                ),
                err_summary,
            })
        },
        |(c, ev_in, kind, rnum, nround)| {
            let next_round_status = evaluate_design_round_transition(
                ev_in.req.current_round_status,
                DesignRoundOp::Complete,
            )
            .unwrap_or(ev_in.req.current_round_status);
            mux::mux2_lazy(
                cmp::eq(kind, DesignRoundNextStepKind::UnanimousApproved),
                (c, kind, next_round_status, rnum, nround),
                |(c_in, _, status, rn, _)| {
                    let final_doc_body = c_in
                        .shared_doc_disk_body
                        .filter(|s| has_non_empty_str(Some(s)))
                        .unwrap_or(c_in.round_summary)
                        .to_string();
                    Ok(AdmittedDesignRoundOutcome::UnanimousApproved {
                        next_round_status: status,
                        final_doc_body,
                        session_approve_message: format!(
                            "全部 {} 位成员已在第 {} 轮全票会签通过！已生成最终共享文档与人类可读变更单。",
                            c_in.participants.len(),
                            rn
                        ),
                    })
                },
                |(c_in, k, status, rn, nr)| {
                    mux::mux2_lazy(
                        cmp::eq(k, DesignRoundNextStepKind::PauseBudgetExhausted),
                        (c_in, status, rn, nr),
                        |(_, st, r_curr, r_next)| {
                            Ok(AdmittedDesignRoundOutcome::PauseBudgetExhausted {
                                next_round_status: st,
                                next_round: r_next,
                                session_pause_message: format!(
                                    "已完成 {} 轮讨论，尚未全票通过；可换模型或补充人类意见后继续讨论，或直接定稿。",
                                    r_curr
                                ),
                            })
                        },
                        |(c_adv, st, r_curr, r_next)| {
                            let next_author_idx =
                                select_round_author_index(r_next, c_adv.participants.len());
                            let next_author = &c_adv.participants[next_author_idx];
                            Ok(AdmittedDesignRoundOutcome::AdvanceToNextRound {
                                next_round_status: st,
                                next_round: r_next,
                                next_status_message: format!(
                                    "第 {} 轮未全票通过，构建权移交至 {} ({})，准备第 {} 轮补丁修订…",
                                    r_curr, next_author.name, next_author.model, r_next
                                ),
                            })
                        },
                    )
                },
            )
        },
    )
}

/// Compile-time wired 2-stage S8 Design Round Settlement planner (`S8DesignRoundSettlement`).
#[compile_chips(typed)]
pub fn s8_design_round_settlement<'a>(
) -> impl CompositeChip<DesignRoundSettlementContext<'a>, DesignRoundSettlementRequest, AdmittedDesignRoundOutcome> + 'a
{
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
    lut::lookup_unique(ops, |entry| cmp::eq(entry.op, target)).is_ok_and(|entry| entry.enabled)
}

/// Pure table-driven projection of Design UI control bar capabilities.
pub fn project_design_control(
    session: &DesignSession,
    ops: &[EnabledOp<DesignOp>],
) -> serde_json::Value {
    let row = lut::lookup_unique(DESIGN_CONTROL_PROJECTION_TABLE, |r| {
        cmp::eq(r.status, session.status)
    })
    .expect("DESIGN_CONTROL_PROJECTION_TABLE must cover every DesignSessionStatus");

    let can_continue = logic::or(
        is_design_op_enabled(ops, DesignOp::Start),
        is_design_op_enabled(ops, DesignOp::Resume),
    );
    let can_revise = is_design_op_enabled(ops, DesignOp::Revise);
    let can_edit_models = logic::and(row.can_edit_models, can_continue);
    let ready_fallback = mux::gate_opt(
        cmp::eq(row.bar_mode, "ready"),
        arith::max_u32(session.round_budget, 1),
    );
    let default_continue_rounds = row.default_continue_rounds.or(ready_fallback);
    let hide_revise_target = logic::and(
        cmp::eq(row.message_submit_target, "revise"),
        logic::not(can_revise),
    );
    let message_submit_target = mux::mux2_lazy(
        hide_revise_target,
        row.message_submit_target,
        |_| serde_json::Value::Null,
        |target| serde_json::json!(target),
    );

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
    let round_num = arith::max_u32(session.current_round, 1);
    let budget_exhausted = cmp::gt(round_num, session.round_budget);
    let existing_round = session.rounds.iter().find(|r| cmp::eq(r.round, round_num));
    let has_preserved_author = existing_round.is_some_and(|r| {
        logic::or(
            has_non_empty_str(Some(r.draft_markdown.as_str())),
            has_non_empty_str(r.revision_summary.as_deref()),
        )
    });

    let row = lut::lookup_unique(DESIGN_ROUND_LOOP_DECISION_TABLE, |r| {
        logic::and(
            cmp::eq(r.budget_exhausted, budget_exhausted),
            lut::cell_eq(r.has_preserved_author, has_preserved_author),
        )
    })
    .expect("DESIGN_ROUND_LOOP_DECISION_TABLE must cover all round loop states");

    let author_idx = select_round_author_index(round_num, session.participants.len());
    let is_pause = cmp::eq(row.action, DesignRoundLoopAction::PauseBudgetExhausted);
    let is_resume = cmp::eq(
        row.action,
        DesignRoundLoopAction::ResumeReviewFromCheckpoint,
    );
    let status_message = mux::mux2_lazy(
        is_pause,
        (session, round_num, author_idx, is_resume),
        |(sess, _, _, _)| {
            format!(
                "已完成 {} 轮讨论，尚未全票通过；可补充意见后继续讨论，或直接定稿。",
                sess.rounds.len()
            )
        },
        |(sess, rnum, aidx, resume)| {
            mux::mux2_lazy(
                resume,
                (sess, rnum, aidx),
                |_| String::new(),
                |(s, rn, idx)| {
                    let author = &s.participants[idx];
                    format!(
                        "第 {} 轮：构建权已交由主笔 {} ({}) 编辑共享文档 design.md（其余成员静默等待）…",
                        rn, author.name, author.model
                    )
                },
            )
        },
    );

    let legacy_draft_fallback = session
        .rounds
        .iter()
        .rev()
        .find(|r| has_non_empty_str(Some(r.draft_markdown.as_str())))
        .map(|r| r.draft_markdown.clone());

    let preserved_reviews = existing_round
        .map(|r| {
            r.reviews
                .iter()
                .filter(|rev| cmp::is_none(&rev.error))
                .cloned()
                .collect()
        })
        .unwrap_or_default();

    let (preserved_author_summary, preserved_diff_path, preserved_diff_preview) = mux::mux2_lazy(
        is_resume,
        existing_round,
        |er_opt| {
            let er = er_opt.expect("ResumeReviewFromCheckpoint requires existing_round");
            (
                Some(
                    er.revision_summary
                        .clone()
                        .unwrap_or_else(|| er.draft_markdown.clone()),
                ),
                er.diff_path.clone(),
                er.diff_preview.clone(),
            )
        },
        |_| (None, None, None),
    );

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
    lut::lookup_unique(DESIGN_DOC_MATERIALIZE_POLICY_TABLE, |r| {
        logic::and3(
            cmp::eq(r.phase, phase),
            cmp::eq(r.doc_is_empty_or_missing, doc_is_empty_or_missing),
            cmp::eq(r.fallback_non_empty, fallback_non_empty),
        )
    })
    .expect("DESIGN_DOC_MATERIALIZE_POLICY_TABLE must cover all combinations")
    .action
}

// ---------------------------------------------------------------------------
// 6. Design participant model-change impact plan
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
    ParticipantImpactRule {
        provider_changed: Some(false),
        model_changed: Some(false),
        reset: false,
    },
    ParticipantImpactRule {
        provider_changed: None,
        model_changed: Some(true),
        reset: true,
    },
    ParticipantImpactRule {
        provider_changed: Some(true),
        model_changed: None,
        reset: true,
    },
];

/// Computes which existing participants require their conversation/backend sessions cleared.
pub fn plan_design_participant_impacts(
    existing: &[DesignParticipant],
    next: &[DesignParticipant],
) -> Vec<DesignParticipantImpact> {
    next.iter()
        .filter_map(|participant| {
            existing
                .iter()
                .find(|p| cmp::eq(&p.id, &participant.id))
                .map(|previous| {
                    let provider_changed = cmp::ne(&previous.provider_id, &participant.provider_id);
                    let model_changed = cmp::ne(&previous.model, &participant.model);
                    let reset = appsdk_table_engine::find_rule(
                        DESIGN_PARTICIPANT_IMPACT_TABLE,
                        |r| {
                            logic::and(
                                lut::cell_eq(r.provider_changed, provider_changed),
                                lut::cell_eq(r.model_changed, model_changed),
                            )
                        },
                    )
                    .expect("DESIGN_PARTICIPANT_IMPACT_TABLE must be conflict free")
                    .is_some_and(|r| r.reset);
                    DesignParticipantImpact {
                        participant_id: participant.id.clone(),
                        provider_changed,
                        model_changed,
                        reset_conversation: reset,
                        reset_agy_session: reset,
                        reset_pi_session: reset,
                    }
                })
        })
        .collect()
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
        assert_eq!(
            p_resume.preserved_author_summary.as_deref(),
            Some("Summary")
        );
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
