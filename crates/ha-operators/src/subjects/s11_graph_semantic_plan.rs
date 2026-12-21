// @chip:circuit-pure
//! S11 Project Center Graph Semantic, Upstream Readiness & Critical Path Planner
//! (`S11_GRAPH_SEMANTIC_PLAN`):
//! pure `#[appsdk_chip_compiler::compile_chips(typed)]` `CompositeChip` circuits and cold
//! policy tables separating upstream dependency edge readiness, dead-producer audit entry
//! projection, semantic title/badge/summary abstraction, and cycle-safe DAG longest-weighted
//! critical path computation from `project_center_op.rs`.
//!
//! Compiled `Effect::Pure` circuits:
//! 1. `S11UpstreamDepReadinessPlan`:
//!    `EvaluateUpstreamDependencyEdges -> SynthesizeDeadProducerRecovery`
//! 2. `S11GraphSemanticAbstractionPlan`:
//!    `ExtractSemanticTitleAndRecordBadges -> SynthesizeOneLineNodeSemanticSummary`
//! 3. `S11GraphCriticalPathPlan`:
//!    `TopologicalOrderCycleSafeGraph -> RelaxLongestWeightedCriticalPath`

use crate::l0_shared::{L0DagCascade, l0_dag_cascade};
use crate::dag_sched_op::{
    evaluate_dependency_wait_edge_in_scope, resolve_dependency_recovery_owner, DependencyReadiness,
    DependencyWaitReason,
};
use crate::project_center_op::{
    downstream_awaits_upstream_in_scope, evaluate_dead_upstream_audit_phase,
    DeadUpstreamAuditPhaseFacts, DEAD_UPSTREAM_CLEANUP_MARKER_PREFIX,
};
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    is_global_project, project_id_from_agent_key, DeadUpstreamAuditProjection,
    DeadUpstreamAuditProjectionBody, DeliveryOutcome, DispatchPurposeKind, TaskSnapshot,
    TaskStage, TaskStatus,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::{cmp, logic, mux, parse_gate};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

/// Cold tunable parameters for Graph semantic title/badge/summary abstraction and dead-audit text slicing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphSemanticPolicyTable {
    pub max_badges: usize,
    pub title_max_chars: usize,
    pub summary_max_chars: usize,
    pub directive_preview_chars: usize,
    pub dead_audit_summary_chars: usize,
    pub strip_title_prefixes: &'static [&'static str],
    pub kept_bracket_tags: &'static [&'static str],
}

// Policy defaults for GraphSemanticPolicy (single constant struct; not a row table).
pub const DEFAULT_GRAPH_SEMANTIC_POLICY_TABLE: GraphSemanticPolicyTable = GraphSemanticPolicyTable {
    max_badges: 3,
    title_max_chars: 48,
    summary_max_chars: 68,
    directive_preview_chars: 40,
    dead_audit_summary_chars: 320,
    strip_title_prefixes: &["Ticket ", "收到消息唤醒："],
    kept_bracket_tags: &["巡检", "巡检发现问题", "P0", "P1", "P2"],
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DependencyWaitReasonLabelRow {
    pub reason: DependencyWaitReason,
    pub label_zh: Option<&'static str>,
}

// @table:decisions object=DependencyWaitReasonLabel module=s11_graph_semantic_plan
pub const DEPENDENCY_WAIT_REASON_LABEL_TABLE: &[DependencyWaitReasonLabelRow] = &[
    DependencyWaitReasonLabelRow {
        reason: DependencyWaitReason::None,
        label_zh: None,
    },
    DependencyWaitReasonLabelRow {
        reason: DependencyWaitReason::AwaitingUpstreamSubmission,
        label_zh: Some("等待前置任务提交结果"),
    },
    DependencyWaitReasonLabelRow {
        reason: DependencyWaitReason::AwaitingManagerAcceptance,
        label_zh: Some("等待前置任务通过验收"),
    },
    DependencyWaitReasonLabelRow {
        reason: DependencyWaitReason::AwaitingVerifiedClosure,
        label_zh: Some("等待前置任务完成独立审查并结案"),
    },
    DependencyWaitReasonLabelRow {
        reason: DependencyWaitReason::UpstreamFailedOrStopped,
        label_zh: Some("前置任务已失败或停止，需恢复处理"),
    },
    DependencyWaitReasonLabelRow {
        reason: DependencyWaitReason::UpstreamTerminalWithoutProducer,
        label_zh: Some("前置任务已结束但无有效产出（无存活生产者）"),
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeliveryOutcomeSummaryLabelRow {
    pub outcome: DeliveryOutcome,
    pub label_zh: &'static str,
}

// @table:decisions object=DeliveryOutcomeSummaryLabel module=s11_graph_semantic_plan
pub const DELIVERY_OUTCOME_SUMMARY_LABEL_TABLE: &[DeliveryOutcomeSummaryLabelRow] = &[
    DeliveryOutcomeSummaryLabelRow {
        outcome: DeliveryOutcome::InvestigatedOnly,
        label_zh: "已完成只读调查",
    },
    DeliveryOutcomeSummaryLabelRow {
        outcome: DeliveryOutcome::PlanProposed,
        label_zh: "已形成方案规划",
    },
    DeliveryOutcomeSummaryLabelRow {
        outcome: DeliveryOutcome::ExecutedPendingReview,
        label_zh: "已实施，等待独立审查",
    },
    DeliveryOutcomeSummaryLabelRow {
        outcome: DeliveryOutcome::VerifiedDelivered,
        label_zh: "已通过独立审查并交付",
    },
    DeliveryOutcomeSummaryLabelRow {
        outcome: DeliveryOutcome::Rejected,
        label_zh: "复审退回待返工",
    },
    DeliveryOutcomeSummaryLabelRow {
        outcome: DeliveryOutcome::HandedOff,
        label_zh: "已移交下游推进",
    },
];

pub fn lookup_wait_reason_label_zh(reason: DependencyWaitReason) -> Option<&'static str> {
    appsdk_table_engine::find_rule(DEPENDENCY_WAIT_REASON_LABEL_TABLE, |r| r.reason == reason)
        .ok()
        .flatten()
        .and_then(|r| r.label_zh)
}

pub fn lookup_delivery_outcome_summary_label(outcome: DeliveryOutcome) -> &'static str {
    appsdk_table_engine::find_rule(DELIVERY_OUTCOME_SUMMARY_LABEL_TABLE, |r| {
        r.outcome == outcome
    })
    .ok()
    .flatten()
    .map(|r| r.label_zh)
    .unwrap_or("任务执行中")
}

// ---------------------------------------------------------------------------
// 1. Upstream Dependency Readiness & Dead-Producer Audit Circuit
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct EvaluatedTaskUpstreamDeps {
    pub has_unsatisfied_dep: bool,
    pub waiting_reason: Option<String>,
    pub dead_producer: bool,
    pub recovery_owner: Option<String>,
    pub dead_dep_ids: Vec<String>,
    pub edge_meta: Vec<(String, bool, Option<String>)>,
}

pub struct UpstreamDepReadinessContext<'a> {
    pub task: &'a TaskSnapshot,
    pub snaps_by_id: &'a HashMap<String, TaskSnapshot>,
}

/// Compact hot request (`<= 64` bytes) for `s11_upstream_dep_readiness_plan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpstreamDepReadinessRequest {
    pub has_live_non_reviewer_child: bool,
    pub boot_check: bool,
}

#[derive(Debug, Clone)]
struct RawEvaluatedUpstreamEdges {
    awaits_upstream: bool,
    has_live_non_reviewer_child: bool,
    raw_edges: Vec<(String, bool, Option<String>, bool)>,
}

fn evaluate_upstream_dependency_edges(
    ctx: &UpstreamDepReadinessContext<'_>,
    req: UpstreamDepReadinessRequest,
) -> Result<RawEvaluatedUpstreamEdges, String> {
    let awaits_upstream = downstream_awaits_upstream_in_scope(ctx.task, ctx.snaps_by_id);
    let mut raw_edges = Vec::with_capacity(ctx.task.depends_on.len());
    for dep_id in &ctx.task.depends_on {
        let dep_req = ctx
            .task
            .dependency_requirements
            .get(dep_id)
            .copied()
            .unwrap_or_default();
        let dep_snap = ctx.snaps_by_id.get(dep_id);
        let evaluated = evaluate_dependency_wait_edge_in_scope(dep_snap, dep_req, ctx.snaps_by_id);
        let is_ok = evaluated.is_ok();
        let edge = mux::mux2_lazy(
            is_ok,
            evaluated,
            |ok| {
                let p = ok.expect("checked ok");
                let sat = p.readiness == DependencyReadiness::Satisfied;
                let reason_str = lookup_wait_reason_label_zh(p.wait_reason).map(ToString::to_string);
                (sat, reason_str, p.requires_explicit_failure_recovery)
            },
            |err| {
                let msg = mux::mux2_owned(
                    req.boot_check,
                    "依赖状态异常".to_owned(),
                    format!("依赖状态异常：{}", err.expect_err("checked err")),
                );
                (false, Some(msg), true)
            },
        );
        raw_edges.push((dep_id.clone(), edge.0, edge.1, edge.2));
    }
    Ok(RawEvaluatedUpstreamEdges {
        awaits_upstream,
        has_live_non_reviewer_child: req.has_live_non_reviewer_child,
        raw_edges,
    })
}

fn synthesize_dead_producer_recovery(
    ctx: &UpstreamDepReadinessContext<'_>,
    mid: RawEvaluatedUpstreamEdges,
) -> Result<EvaluatedTaskUpstreamDeps, String> {
    let mut has_unsatisfied_dep = mid.has_live_non_reviewer_child;
    let mut waiting_reason: Option<String> = None;
    let mut dead_producer = false;
    let mut recovery_owner: Option<String> = None;
    let mut dead_dep_ids = Vec::new();
    let mut edge_meta = Vec::with_capacity(mid.raw_edges.len());

    for (dep_id, sat, reason_str, needs_failure_recovery) in mid.raw_edges {
        edge_meta.push((dep_id.clone(), sat, reason_str.clone()));
        let unsatisfied = logic::and(mid.awaits_upstream, logic::not(sat));
        has_unsatisfied_dep = logic::or(has_unsatisfied_dep, unsatisfied);
        let set_waiting_reason = logic::and(unsatisfied, cmp::is_none(&waiting_reason));
        waiting_reason = mux::mux2_owned(set_waiting_reason, reason_str, waiting_reason);

        let failure_recovery = logic::and(mid.awaits_upstream, needs_failure_recovery);
        dead_producer = logic::or(dead_producer, failure_recovery);
        let should_resolve_owner = logic::and(failure_recovery, cmp::is_none(&recovery_owner));
        mux::mux2_lazy(
            should_resolve_owner,
            (),
            |_| {
                let dep_snap = ctx.snaps_by_id.get(&dep_id);
                let Ok((_, owner)) = resolve_dependency_recovery_owner(dep_snap, ctx.task) else {
                    return;
                };
                recovery_owner = Some(owner);
            },
            |_| {},
        );
        mux::mux2_lazy(
            failure_recovery,
            (),
            |_| dead_dep_ids.push(dep_id),
            |_| {},
        );
    }

    Ok(EvaluatedTaskUpstreamDeps {
        has_unsatisfied_dep,
        waiting_reason,
        dead_producer,
        recovery_owner,
        dead_dep_ids,
        edge_meta,
    })
}

/// Compile-time wired S11 upstream dependency readiness & dead-producer recovery chip.
#[compile_chips(typed)]
pub fn s11_upstream_dep_readiness_plan<'a>() -> impl CompositeChip<UpstreamDepReadinessContext<'a>, UpstreamDepReadinessRequest, EvaluatedTaskUpstreamDeps, > {
    StaticChain::bind_chips(
        "S11UpstreamDepReadinessPlan",
        "upstream_dep_readiness_request",
        "evaluated_task_upstream_deps",
        [
            Chip::new(
                "EvaluateUpstreamDependencyEdges",
                "upstream_dep_readiness_request",
                "raw_evaluated_upstream_edges",
                Effect::Pure,
                evaluate_upstream_dependency_edges,
            ),
            Chip::new(
                "SynthesizeDeadProducerRecovery",
                "raw_evaluated_upstream_edges",
                "evaluated_task_upstream_deps",
                Effect::Pure,
                synthesize_dead_producer_recovery,
            ),
        ],
    )
}

pub fn format_dead_upstream_cleanup_event_id(audit_task_id: &str) -> String {
    format!("{DEAD_UPSTREAM_CLEANUP_MARKER_PREFIX}{}", audit_task_id.trim())
}

pub fn summarize_dead_upstream_task_text(
    snap: &TaskSnapshot,
    prefer_compressed_result: bool,
    max_chars: usize,
) -> String {
    let compressed = mux::mux2_lazy(
        prefer_compressed_result,
        (),
        |_| {
            snap.checkpoint
                .as_ref()
                .and_then(|c| c.compressed.as_ref())
                .and_then(|cc| cc.result.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        },
        |_| None,
    );
    let raw = compressed
        .or_else(|| {
            snap.checkpoint
                .as_ref()
                .map(|c| c.summary.trim())
                .filter(|s| !s.is_empty())
        })
        .or_else(|| (!snap.output.trim().is_empty()).then_some(snap.output.trim()))
        .unwrap_or("");
    parse_gate::truncate_chars(raw, max_chars, "…").0
}

pub fn find_cleanup_task_for_dead_audit<'a>(
    tasks: &'a HashMap<String, TaskSnapshot>,
    audit_task_id: &str,
) -> Option<&'a TaskSnapshot> {
    let cleanup_event_id = format_dead_upstream_cleanup_event_id(audit_task_id);
    tasks
        .values()
        .filter(|t| {
            !t.archived
                && (t.dispatch_purpose.as_ref().is_some_and(|dp| {
                    dp.kind == DispatchPurposeKind::DeadUpstreamCleanup
                        && dp.source_task_id.as_deref() == Some(audit_task_id)
                }) || t.consumed_delivery_ids.iter().any(|x| x == &cleanup_event_id))
        })
        .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
}

pub fn project_dead_upstream_audit_entry_with_policy(
    audit_snap: &TaskSnapshot,
    cleanup_snap: Option<&TaskSnapshot>,
    active_ids: &HashSet<String>,
    covered_task_ids: &[String],
    policy: &GraphSemanticPolicyTable,
) -> Result<DeadUpstreamAuditProjection, String> {
    let audit_live =
        audit_snap.stage != Some(TaskStage::Closed) && !audit_snap.status.is_terminal();
    let audit_running = audit_live
        && (active_ids.contains(&audit_snap.task_id) || audit_snap.status == TaskStatus::Running);
    let audit_succeeded = !audit_live && audit_snap.status == TaskStatus::Succeeded;
    let cleanup_live =
        cleanup_snap.is_some_and(|c| c.stage != Some(TaskStage::Closed) && !c.status.is_terminal());
    let cleanup_succeeded =
        cleanup_snap.is_some_and(|c| !cleanup_live && c.status == TaskStatus::Succeeded);
    let cleanup_failed = cleanup_snap.is_some_and(|c| {
        logic::and(
            !cleanup_live,
            logic::or(
                cmp::eq(c.status, TaskStatus::Failed),
                cmp::eq(c.status, TaskStatus::Stopped),
            ),
        )
    });

    let dec = evaluate_dead_upstream_audit_phase(DeadUpstreamAuditPhaseFacts {
        has_audit: true,
        audit_live,
        audit_running,
        audit_succeeded,
        cleanup_live,
        cleanup_succeeded,
        cleanup_failed,
    })?;

    let audit_agent_key = audit_snap
        .agent_key
        .as_deref()
        .or(audit_snap.current_owner.as_deref())
        .unwrap_or("")
        .to_string();
    let cleanup_agent_key = cleanup_snap.and_then(|c| {
        c.agent_key
            .as_deref()
            .or(c.current_owner.as_deref())
            .map(ToString::to_string)
    });
    let cleanup_owner_label = cleanup_agent_key.as_deref().map(|key| {
        mux::mux2(
            is_global_project(project_id_from_agent_key(key)),
            "总控 CEO",
            "交互 Agent",
        )
    });

    let summary_cap = policy.dead_audit_summary_chars;
    Ok(DeadUpstreamAuditProjection::new(
        DeadUpstreamAuditProjectionBody {
            audit_task_id: audit_snap.task_id.clone(),
            audit_agent_key,
            audit_owner_label: "深度审计 Auditor",
            audit_status: audit_snap.status,
            audit_summary: summarize_dead_upstream_task_text(audit_snap, false, summary_cap),
            phase: dec.phase.as_str(),
            phase_label: dec.label,
            badge_cls: dec.badge_cls,
            cta_label: dec.cta_label,
            step1_cls: dec.step1_cls,
            step2_cls: dec.step2_cls,
            is_live: dec.is_live,
            covered_dead_task_ids: covered_task_ids.to_vec(),
            cleanup_task_id: cleanup_snap.map(|c| c.task_id.clone()),
            cleanup_agent_key,
            cleanup_owner_label,
            cleanup_status: cleanup_snap.map(|c| c.status),
            cleanup_summary: cleanup_snap
                .map(|c| summarize_dead_upstream_task_text(c, false, summary_cap)),
            updated_at: cleanup_snap
                .map(|c| c.updated_at.clone())
                .unwrap_or_else(|| audit_snap.updated_at.clone()),
        },
    ))
}

// ---------------------------------------------------------------------------
// 2. Graph Semantic Title, Record Badges & One-Line Summary Abstraction Circuit
// ---------------------------------------------------------------------------

pub struct GraphSemanticAbstractionContext<'a> {
    pub raw_title: &'a str,
    pub bug_ids: &'a [String],
    pub waiting_reason: Option<&'a str>,
    pub checkpoint_summary: Option<&'a str>,
    pub directive: &'a str,
    pub policy: &'a GraphSemanticPolicyTable,
}

/// Compact hot request (`<= 64` bytes) for `s11_graph_semantic_abstraction_plan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphSemanticAbstractionRequest {
    pub delivery_outcome: Option<DeliveryOutcome>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ExtractedTitleAndBadges {
    semantic_title: String,
    record_badges: Vec<String>,
    delivery_outcome: Option<DeliveryOutcome>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphSemanticAbstractionOutput {
    pub semantic_title: String,
    pub record_badges: Vec<String>,
    pub semantic_summary: String,
}

fn shorten_record_badge(raw: &str) -> Option<String> {
    let clean = raw.trim();
    mux::mux2_lazy(
        clean.is_empty(),
        (),
        |_| None,
        |_| {
            let upper = clean.to_ascii_uppercase();
            let is_record = logic::or(upper.starts_with("BUG-"), upper.starts_with("FEAT-"));
            mux::mux2_lazy(
                is_record,
                (),
                |_| {
                    let mut parts = clean.split('-');
                    let prefix = parts.next().unwrap_or("");
                    let tail = clean.rsplit('-').next().unwrap_or("");
                    let compact = logic::and3(
                        logic::not(prefix.is_empty()),
                        logic::not(tail.is_empty()),
                        cmp::ne(tail, prefix),
                    );
                    mux::mux2_owned(
                        compact,
                        Some(format!("{}-{}", prefix.to_ascii_uppercase(), tail)),
                        Some(clean.to_string()),
                    )
                },
                |_| {
                    let is_ticket = clean.to_ascii_lowercase().starts_with("tkt-");
                    mux::mux2_lazy(
                        is_ticket,
                        (),
                        |_| {
                            let tail = clean.rsplit('-').next().unwrap_or("");
                            let has_tail = logic::not(tail.is_empty());
                            mux::mux2_owned(has_tail, Some(format!("TKT-{tail}")), None)
                        },
                        |_| None,
                    )
                },
            )
        },
    )
}

fn truncate_semantic_chars(s: &str, max_chars: usize) -> String {
    let trimmed = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let fits = cmp::le(trimmed.chars().count(), max_chars);
    mux::mux2_lazy(
        fits,
        trimmed,
        |t| t,
        |t| {
            let head_trimmed_len = t
                .chars()
                .take(max_chars.saturating_sub(1))
                .collect::<String>()
                .trim_end()
                .chars()
                .count();
            crate::projection_op::truncate_chars_with_suffix(&t, head_trimmed_len, "…")
        },
    )
}

fn strip_graph_title_once(
    rest: &str,
    policy: &GraphSemanticPolicyTable,
    push_badge: &mut impl FnMut(String),
) -> Option<String> {
    let after_prefix = policy
        .strip_title_prefixes
        .iter()
        .find_map(|prefix| rest.strip_prefix(prefix))
        .map(|after| after.trim_start());
    let had_prefix = cmp::is_some(&after_prefix);
    let base = after_prefix.unwrap_or(rest);
    let bracket = base.strip_prefix('[').and_then(|tail| {
        tail.find(']')
            .map(|end_idx| (tail[..end_idx].trim(), tail[end_idx + 1..].trim_start()))
    });
    let had_bracket = cmp::is_some(&bracket);
    let next = bracket
        .map(|(tag, rest_after)| {
            let short = shorten_record_badge(tag);
            let kept = logic::and(
                cmp::is_none(&short),
                policy.kept_bracket_tags.contains(&tag),
            );
            let badge = mux::mux2_owned(
                cmp::is_some(&short),
                short,
                kept.then(|| tag.to_string()),
            );
            mux::mux2_lazy(
                cmp::is_some(&badge),
                badge,
                |b| {
                    push_badge(b.expect("checked some"));
                    rest_after.to_string()
                },
                |_| rest_after.to_string(),
            )
        })
        .unwrap_or_else(|| base.to_string());
    mux::mux2_owned(
        logic::and(logic::or(had_prefix, had_bracket), cmp::ne(next.as_str(), rest)),
        Some(next),
        None,
    )
}

fn abstract_graph_semantic_title_with_policy(
    raw_title: &str,
    bug_ids: &[String],
    policy: &GraphSemanticPolicyTable,
) -> (String, Vec<String>) {
    let mut badges: Vec<String> = Vec::new();
    let mut push_badge = |b: String| {
        let has_capacity = cmp::lt(badges.len(), policy.max_badges);
        let is_new = cmp::eq(badges.iter().any(|existing| existing == &b), false);
        mux::mux2_lazy(
            logic::and(has_capacity, is_new),
            (),
            |_| badges.push(b),
            |_| {},
        );
    };
    for id in bug_ids {
        let Some(short) = shorten_record_badge(id) else {
            continue;
        };
        push_badge(short);
    }

    let mut rest = raw_title.trim().to_string();
    while let Some(next) = strip_graph_title_once(&rest, policy, &mut push_badge) {
        rest = next;
    }

    let chosen = mux::mux2_owned(
        rest.is_empty(),
        raw_title.trim().to_string(),
        rest,
    );
    (truncate_semantic_chars(&chosen, policy.title_max_chars), badges)
}

fn abstract_graph_semantic_summary_with_policy(
    waiting_reason: Option<&str>,
    checkpoint_summary: Option<&str>,
    delivery_outcome: Option<DeliveryOutcome>,
    directive: &str,
    policy: &GraphSemanticPolicyTable,
) -> String {
    let waiting = waiting_reason
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|w| truncate_semantic_chars(w, policy.summary_max_chars));
    let checkpoint = checkpoint_summary
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|c| {
            let first_line = c
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty() && !l.starts_with('#'))
                .unwrap_or(c);
            truncate_semantic_chars(first_line, policy.summary_max_chars)
        });
    let outcome_summary = delivery_outcome.map(|outcome| {
        let label = lookup_delivery_outcome_summary_label(outcome);
        let clean_dir = truncate_semantic_chars(
            directive.lines().next().unwrap_or(""),
            policy.directive_preview_chars,
        );
        let with_directive = truncate_semantic_chars(
            &format!("{label} · {clean_dir}"),
            policy.summary_max_chars,
        );
        mux::mux2_owned(
            logic::not(directive.trim().is_empty()),
            with_directive,
            label.to_string(),
        )
    });
    let clean_dir = directive
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .unwrap_or("");
    let fallback = truncate_semantic_chars(clean_dir, policy.summary_max_chars);
    waiting.or(checkpoint).or(outcome_summary).unwrap_or(fallback)
}

fn extract_semantic_title_and_record_badges(
    ctx: &GraphSemanticAbstractionContext<'_>,
    req: GraphSemanticAbstractionRequest,
) -> Result<ExtractedTitleAndBadges, String> {
    let (semantic_title, record_badges) =
        abstract_graph_semantic_title_with_policy(ctx.raw_title, ctx.bug_ids, ctx.policy);
    Ok(ExtractedTitleAndBadges {
        semantic_title,
        record_badges,
        delivery_outcome: req.delivery_outcome,
    })
}

fn synthesize_one_line_node_semantic_summary(
    ctx: &GraphSemanticAbstractionContext<'_>,
    mid: ExtractedTitleAndBadges,
) -> Result<GraphSemanticAbstractionOutput, String> {
    let semantic_summary = abstract_graph_semantic_summary_with_policy(
        ctx.waiting_reason,
        ctx.checkpoint_summary,
        mid.delivery_outcome,
        ctx.directive,
        ctx.policy,
    );
    Ok(GraphSemanticAbstractionOutput {
        semantic_title: mid.semantic_title,
        record_badges: mid.record_badges,
        semantic_summary,
    })
}

/// Compile-time wired S11 graph node semantic title, badge & summary abstraction chip.
#[compile_chips(typed)]
pub fn s11_graph_semantic_abstraction_plan<'a>() -> impl CompositeChip<GraphSemanticAbstractionContext<'a>, GraphSemanticAbstractionRequest, GraphSemanticAbstractionOutput, > {
    StaticChain::bind_chips(
        "S11GraphSemanticAbstractionPlan",
        "graph_semantic_abstraction_request",
        "graph_semantic_abstraction_output",
        [
            Chip::new(
                "ExtractSemanticTitleAndRecordBadges",
                "graph_semantic_abstraction_request",
                "extracted_title_and_badges",
                Effect::Pure,
                extract_semantic_title_and_record_badges,
            ),
            Chip::new(
                "SynthesizeOneLineNodeSemanticSummary",
                "extracted_title_and_badges",
                "graph_semantic_abstraction_output",
                Effect::Pure,
                synthesize_one_line_node_semantic_summary,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 3. Cycle-Safe DAG Longest-Weighted Critical Path Circuit
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct GraphCriticalNodeInput {
    pub task_id: String,
    pub weight: u32,
    pub finished: bool,
}

#[derive(Debug, Clone)]
pub struct GraphCriticalEdgeInput {
    pub from: String,
    pub to: String,
    pub is_dependency: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GraphCriticalPathResult {
    pub node_ids: Vec<String>,
    pub edge_keys: Vec<String>,
    pub bottleneck_task_id: Option<String>,
}

pub struct GraphCriticalPathContext<'a> {
    pub nodes: &'a [GraphCriticalNodeInput],
    pub edges: &'a [GraphCriticalEdgeInput],
}

/// Compact hot request (`<= 64` bytes) for `s11_graph_critical_path_plan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphCriticalPathRequest {
    pub include_bottleneck: bool,
}

pub struct TopologicalCycleSafeOrder<'a> {
    include_bottleneck: bool,
    weight_by_id: BTreeMap<&'a str, u32>,
    finished_by_id: BTreeMap<&'a str, bool>,
    adj: BTreeMap<&'a str, Vec<&'a str>>,
    topo: Vec<&'a str>,
}

impl<'a> L0DagCascade<GraphCriticalPathContext<'a>> for GraphCriticalPathRequest {
    type Output = TopologicalCycleSafeOrder<'a>;
    fn order(ctx: &GraphCriticalPathContext<'a>, req: Self) -> Result<Self::Output, String> {
    let mut weight_by_id: BTreeMap<&'a str, u32> = BTreeMap::new();
    let mut finished_by_id: BTreeMap<&'a str, bool> = BTreeMap::new();
    let mut adj: BTreeMap<&'a str, Vec<&'a str>> = BTreeMap::new();
    let mut indeg: BTreeMap<&'a str, usize> = BTreeMap::new();

    for n in ctx.nodes {
        weight_by_id.insert(n.task_id.as_str(), n.weight);
        finished_by_id.insert(n.task_id.as_str(), n.finished);
        adj.insert(n.task_id.as_str(), Vec::new());
        indeg.insert(n.task_id.as_str(), 0);
    }

    let mut seen_pairs: BTreeSet<(&'a str, &'a str)> = BTreeSet::new();
    for e in ctx.edges {
        let f = e.from.as_str();
        let t = e.to.as_str();
        let inserted = seen_pairs.insert((f, t));
        let valid_edge = logic::and4(
            cmp::ne(f, t),
            weight_by_id.contains_key(f),
            weight_by_id.contains_key(t),
            inserted,
        );
        mux::mux2_lazy(
            valid_edge,
            (),
            |_| {
                adj.get_mut(f).expect("present").push(t);
                *indeg.get_mut(t).expect("present") += 1;
            },
            |_| {},
        );
    }

    let mut q: VecDeque<&'a str> = indeg
        .iter()
        .filter_map(|(&id, &deg)| cmp::eq(deg, 0).then_some(id))
        .collect();
    let mut topo: Vec<&'a str> = Vec::with_capacity(ctx.nodes.len());
    while let Some(u) = q.pop_front() {
        topo.push(u);
        for &v in adj.get(u).into_iter().flatten() {
            let Some(d) = indeg.get_mut(v) else {
                continue;
            };
            *d = d.saturating_sub(1);
            mux::mux2_lazy(
                cmp::eq(*d, 0),
                (),
                |_| q.push_back(v),
                |_| {},
            );
        }
    }
    let topo_set: BTreeSet<&'a str> = topo.iter().copied().collect();
    for &id in weight_by_id.keys() {
        mux::mux2_lazy(
            topo_set.contains(id),
            (),
            |_| {},
            |_| topo.push(id),
        );
    }

    Ok(TopologicalCycleSafeOrder {
        include_bottleneck: req.include_bottleneck,
        weight_by_id,
        finished_by_id,
        adj,
        topo,
    })
}
}

fn relax_longest_weighted_critical_path<'a>(
    ctx: &GraphCriticalPathContext<'a>,
    mid: TopologicalCycleSafeOrder<'a>,
) -> Result<GraphCriticalPathResult, String> {
    let empty_graph = logic::or(ctx.nodes.is_empty(), mid.topo.is_empty());
    mux::mux2_lazy(
        empty_graph,
        (),
        |_| Ok(GraphCriticalPathResult::default()),
        |_| {
            let mut dp: BTreeMap<&'a str, u64> = BTreeMap::new();
            let mut prev: BTreeMap<&'a str, Option<&'a str>> = BTreeMap::new();
            let mut pos: BTreeMap<&'a str, usize> = BTreeMap::new();
            for (idx, &id) in mid.topo.iter().enumerate() {
                pos.insert(id, idx);
                dp.insert(id, u64::from(*mid.weight_by_id.get(id).unwrap_or(&1)));
                prev.insert(id, None);
            }

            for &u in &mid.topo {
                let base = *dp.get(u).unwrap_or(&1);
                let u_pos = pos[u];
                for &v in mid.adj.get(u).into_iter().flatten() {
                    let forward = cmp::gt(pos[v], u_pos);
                    let cand =
                        base.saturating_add(u64::from(*mid.weight_by_id.get(v).unwrap_or(&1)));
                    let cur = *dp.get(v).unwrap_or(&0);
                    let better = logic::and(forward, cmp::gt(cand, cur));
                    mux::mux2_lazy(
                        better,
                        (),
                        |_| {
                            dp.insert(v, cand);
                            prev.insert(v, Some(u));
                        },
                        |_| {},
                    );
                }
            }

            let best_end = mid
                .topo
                .iter()
                .copied()
                .max_by(|a, b| dp[a].cmp(&dp[b]).then_with(|| b.cmp(a)));
            let Some(end_id) = best_end else {
                return Ok(GraphCriticalPathResult::default());
            };

            let mut rev_nodes: Vec<String> = Vec::new();
            let mut edge_keys: Vec<String> = Vec::new();
            let mut cur: Option<&'a str> = Some(end_id);
            for _ in 0..=ctx.nodes.len() {
                let Some(u) = cur else {
                    break;
                };
                rev_nodes.push(u.to_string());
                let next = prev.get(u).copied().flatten();
                let parent = mux::mux2_lazy(
                    cmp::is_some(&next),
                    next,
                    |p| p,
                    |_| None,
                );
                mux::mux2_lazy(
                    cmp::is_some(&parent),
                    parent,
                    |p| edge_keys.push(format!("{}->{}", p.expect("checked some"), u)),
                    |_| {},
                );
                cur = parent;
            }
            rev_nodes.reverse();
            edge_keys.reverse();

            let bottleneck_task_id = mux::mux2_lazy(
                mid.include_bottleneck,
                (),
                |_| {
                    rev_nodes
                        .iter()
                        .filter(|id| !mid.finished_by_id.get(id.as_str()).copied().unwrap_or(false))
                        .max_by(|a, b| {
                            let wa = mid.weight_by_id.get(a.as_str()).copied().unwrap_or(0);
                            let wb = mid.weight_by_id.get(b.as_str()).copied().unwrap_or(0);
                            wa.cmp(&wb).then_with(|| a.cmp(b))
                        })
                        .cloned()
                },
                |_| None,
            );

            Ok(GraphCriticalPathResult {
                node_ids: rev_nodes,
                edge_keys,
                bottleneck_task_id,
            })
        },
    )
}

/// Compile-time wired S11 cycle-safe DAG longest-weighted critical path chip.
#[compile_chips(typed)]
pub fn s11_graph_critical_path_plan<'a>() -> impl CompositeChip<GraphCriticalPathContext<'a>, GraphCriticalPathRequest, GraphCriticalPathResult, > {
    StaticChain::bind_chips(
        "S11GraphCriticalPathPlan",
        "graph_critical_path_request",
        "graph_critical_path_result",
        [
            Chip::new("L0DagCascade",
                "graph_critical_path_request",
                "topological_cycle_safe_order",
                Effect::Pure,
                l0_dag_cascade,
            ),
            Chip::new(
                "RelaxLongestWeightedCriticalPath",
                "topological_cycle_safe_order",
                "graph_critical_path_result",
                Effect::Pure,
                relax_longest_weighted_critical_path,
            ),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_semantic_abstraction_chip_respects_cold_policy_override() {
        let custom_policy = GraphSemanticPolicyTable {
            max_badges: 1,
            title_max_chars: 14,
            summary_max_chars: 24,
            directive_preview_chars: 10,
            dead_audit_summary_chars: 64,
            strip_title_prefixes: &["[自定义唤醒] "],
            kept_bracket_tags: &["URGENT"],
        };
        let bug_ids = vec!["BUG-proj-0099".to_string()];
        let ctx = GraphSemanticAbstractionContext {
            raw_title: "[自定义唤醒] [URGENT] 重构项目中心图布局与状态汇总算子",
            bug_ids: &bug_ids,
            waiting_reason: None,
            checkpoint_summary: None,
            directive: "提取纯芯片并验证冷表替换",
            policy: &custom_policy,
        };
        let out = s11_graph_semantic_abstraction_plan()
            .run(
                &ctx,
                GraphSemanticAbstractionRequest {
                    delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                },
            )
            .expect("pure chip succeeds");
        // max_badges=1 keeps only BUG-0099 and drops URGENT
        assert_eq!(out.record_badges, vec!["BUG-0099".to_string()]);
        assert!(out.semantic_title.chars().count() <= 14);
        assert!(out.semantic_summary.starts_with("已通过独立审查并交付"));
        assert!(out.semantic_summary.chars().count() <= 24);
    }

    #[test]
    fn graph_critical_path_chip_handles_cycles_and_picks_bottleneck() {
        let nodes = vec![
            GraphCriticalNodeInput {
                task_id: "root".into(),
                weight: 10,
                finished: true,
            },
            GraphCriticalNodeInput {
                task_id: "mid".into(),
                weight: 100,
                finished: false,
            },
            GraphCriticalNodeInput {
                task_id: "leaf".into(),
                weight: 25,
                finished: false,
            },
        ];
        let edges = vec![
            GraphCriticalEdgeInput {
                from: "root".into(),
                to: "mid".into(),
                is_dependency: false,
            },
            GraphCriticalEdgeInput {
                from: "mid".into(),
                to: "leaf".into(),
                is_dependency: true,
            },
            // Back-edge cycle mid <-> leaf must not hang or panic
            GraphCriticalEdgeInput {
                from: "leaf".into(),
                to: "mid".into(),
                is_dependency: true,
            },
        ];
        let ctx = GraphCriticalPathContext {
            nodes: &nodes,
            edges: &edges,
        };
        let res = s11_graph_critical_path_plan()
            .run(&ctx, GraphCriticalPathRequest { include_bottleneck: true })
            .expect("critical path chip succeeds");
        assert_eq!(res.node_ids, vec!["leaf", "mid"]);
        assert_eq!(res.bottleneck_task_id.as_deref(), Some("mid"));
    }
}
