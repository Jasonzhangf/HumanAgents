//! S2 Bug Automation & Deep Audit Planner (`S2_BUG_AUTO_DISPATCH_PLAN` & `S2_AUDIT_TASK_PLAN`):
//! pure `#[appsdk_chip_compiler::compile_chips(typed)]` `CompositeChip` circuits for per-project
//! Bug/Feature auto-dispatch gating, candidate selection, and read-only audit/rework task planning.
//!
//! Zero IO, zero `RwLock`, zero wall-clock or RNG calls.

use crate::fsm::bug_fsm_op::{
    evaluate_bug_dispatch_gate, is_bug_op_enabled, BugDispatchGateFacts, BugDispatchGatePhase,
    BugOp,
};
use crate::fsm::{format_agent_error, is_ticket_terminal, AgentErrorCode};
use crate::provider_health_op::ProviderPoolHealthTier;
use crate::task_ops::TaskCreateInput;
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    agent_key_for_project, canonical_project_id, reviewer_agent_for_project, BugKind, BugRecord,
    BugStatus, ConsoleAgentRole, SubagentRole, TaskCategory, TaskKind, TaskSnapshot, TicketRecord,
     TicketStatus, DEFAULT_GLOBAL_PROJECT_ID,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};

/// Persisted per-project auto-dispatch cooldown ledger entry (`auto-dispatch-state.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoDispatchProjectState {
    pub last_dispatched_at_ms: i64,
    pub last_dispatched_count: usize,
    #[serde(default)]
    pub ticket_ids: Vec<String>,
}

/// Pure read-only project automation configuration and runtime facts snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoDispatchProjectSpec {
    pub id: String,
    pub name: String,
    pub cwd: String,
    pub resolved_cwd: Option<String>,
    pub is_paused: bool,
    pub auto_audit_enabled: bool,
    pub auto_audit_bug_threshold: usize,
    pub has_live_audit: bool,
    pub audit_within_cooldown: bool,
    pub auto_dispatch_bugs_enabled: bool,
    pub auto_dispatch_idle_threshold: usize,
    pub auto_dispatch_cooldown_secs: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DispatchPoolHealthTierRule {
    pub global_is_outage: Option<bool>,
    pub explicit_role_tier: Option<ProviderPoolHealthTier>,
    pub effective_tier: ProviderPoolHealthTier,
}

// @table:decisions object=DispatchPoolHealthTier module=s2_bug_automation
pub const DISPATCH_POOL_HEALTH_TIER_TABLE: &[DispatchPoolHealthTierRule] = &[
    DispatchPoolHealthTierRule {
        global_is_outage: Some(true),
        explicit_role_tier: None,
        effective_tier: ProviderPoolHealthTier::Outage,
    },
    DispatchPoolHealthTierRule {
        global_is_outage: Some(false),
        explicit_role_tier: Some(ProviderPoolHealthTier::Healthy),
        effective_tier: ProviderPoolHealthTier::Healthy,
    },
    DispatchPoolHealthTierRule {
        global_is_outage: Some(false),
        explicit_role_tier: Some(ProviderPoolHealthTier::Degraded),
        effective_tier: ProviderPoolHealthTier::Degraded,
    },
    DispatchPoolHealthTierRule {
        global_is_outage: Some(false),
        explicit_role_tier: Some(ProviderPoolHealthTier::Outage),
        effective_tier: ProviderPoolHealthTier::Outage,
    },
];

// @table:decisions object=PoolHealthTierLabel module=s2_bug_automation
pub const POOL_HEALTH_TIER_LABEL_TABLE: &[(ProviderPoolHealthTier, &'static str)] = &[
    (ProviderPoolHealthTier::Healthy, "healthy"),
    (ProviderPoolHealthTier::Degraded, "degraded"),
    (ProviderPoolHealthTier::Outage, "outage"),
];

/// Pure effective dispatch pool health tier resolver via `DISPATCH_POOL_HEALTH_TIER_TABLE`.
pub fn resolve_effective_dispatch_pool_tier(
    global_pool_tier: ProviderPoolHealthTier,
    explicit_role_tier: ProviderPoolHealthTier,
) -> ProviderPoolHealthTier {
    let global_is_outage = global_pool_tier == ProviderPoolHealthTier::Outage;
    appsdk_table_engine::find_rule(DISPATCH_POOL_HEALTH_TIER_TABLE, |r| {
        r.global_is_outage.is_none_or(|v| v == global_is_outage)
            && r.explicit_role_tier
                .is_none_or(|v| v == explicit_role_tier)
    })
    .expect("DISPATCH_POOL_HEALTH_TIER_TABLE rules must be disjoint")
    .expect("DISPATCH_POOL_HEALTH_TIER_TABLE must be exhaustive")
    .effective_tier
}

pub fn pool_health_tier_label(tier: ProviderPoolHealthTier) -> &'static str {
    appsdk_table_engine::find_rule(POOL_HEALTH_TIER_LABEL_TABLE, |(t, _)| *t == tier)
        .expect("POOL_HEALTH_TIER_LABEL_TABLE rules must be disjoint")
        .expect("POOL_HEALTH_TIER_LABEL_TABLE must be exhaustive")
        .1
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoAuditTriggerRule {
    pub evaluate_automations: Option<bool>,
    pub is_paused: Option<bool>,
    pub auto_audit_enabled: Option<bool>,
    pub within_bug_threshold: Option<bool>,
    pub has_live_audit: Option<bool>,
    pub audit_within_cooldown: Option<bool>,
    pub should_schedule: bool,
}

// @table:decisions object=AutoAuditTriggerDecision module=s2_bug_automation
pub const AUTO_AUDIT_TRIGGER_DECISION_TABLE: &[AutoAuditTriggerRule] = &[
    AutoAuditTriggerRule {
        evaluate_automations: Some(true),
        is_paused: Some(false),
        auto_audit_enabled: Some(true),
        within_bug_threshold: Some(true),
        has_live_audit: Some(false),
        audit_within_cooldown: Some(false),
        should_schedule: true,
    },
];

fn should_schedule_project_auto_audit(
    evaluate_automations: bool,
    proj: &AutoDispatchProjectSpec,
    active_bug_only_count: usize,
) -> bool {
    let within_threshold = active_bug_only_count <= proj.auto_audit_bug_threshold;
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::find_rule(AUTO_AUDIT_TRIGGER_DECISION_TABLE, |r| {
        m(r.evaluate_automations, evaluate_automations)
            && m(r.is_paused, proj.is_paused)
            && m(r.auto_audit_enabled, proj.auto_audit_enabled)
            && m(r.within_bug_threshold, within_threshold)
            && m(r.has_live_audit, proj.has_live_audit)
            && m(r.audit_within_cooldown, proj.audit_within_cooldown)
    })
    .expect("AUTO_AUDIT_TRIGGER_DECISION_TABLE rules must be disjoint")
    .is_some_and(|r| r.should_schedule)
}

fn build_planned_auto_audit_task(
    proj: &AutoDispatchProjectSpec,
    active_bug_only_count: usize,
) -> PlannedAutoAuditTask {
    let base_title = format!("{} 框架架构与功能合规自动审计", proj.name);
    let directive = format!(
        "你是项目「{}」（{}）的独立只读审计员（触发原因：当前活跃 Bug 数为 {}，已低于/等于自动审计阈值 {}）。\n\
         请对本项目执行框架架构合规性审计与核心功能缺陷审计：\n\
         1. 检查是否违反项目 AGENTS.md 硬红线、唯一 owner、分层收口、状态机不变量及控制面/业务面隔离；\n\
         2. 检查核心功能路径是否存在真实 Bug、竞态、静默吞错或资源泄漏；\n\
         3. 对每项有源码/日志实证确认的违规或缺陷，直接调用 `bug.create`（projectId=\"{}\"）入账登记，严禁猜测或空报；\n\
         4. 仅做只读排查与建单，不直接改代码，最后通过 `turn.end` 汇总本轮审计结论。",
        proj.name, proj.id, active_bug_only_count, proj.auto_audit_bug_threshold, proj.id
    );
    let canonical_pid = canonical_project_id(&proj.id).to_string();
    let resolved_cwd = (!proj.cwd.trim().is_empty())
        .then(|| proj.cwd.trim().to_string())
        .or_else(|| proj.resolved_cwd.clone());
    PlannedAutoAuditTask {
        project_id: proj.id.clone(),
        canonical_project_id: canonical_pid,
        title: format!("[深度审计] {base_title}"),
        directive,
        workspace_cwd: resolved_cwd,
        auditor_agent_key: resolve_auditor_agent_key(Some(&proj.id)),
        active_bug_count: active_bug_only_count,
        threshold: proj.auto_audit_bug_threshold,
    }
}

pub fn resolve_auditor_agent_key(project_id: Option<&str>) -> String {
    let pid = project_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
    agent_key_for_project(pid, ConsoleAgentRole::Auditor)
}

fn format_opt_focus(focus: Option<&str>, prefix: &str) -> String {
    focus
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("{prefix}{s}"))
        .unwrap_or_default()
}

/// Pure Bug/Feature ancestry resolver across a pre-collected up-to-8-hop `task_ancestry` chain,
/// structured `tickets`, and `all_bugs`.
pub fn resolve_bug_ids_for_task_ancestry(
    task_ancestry: &[TaskSnapshot],
    tickets: &[TicketRecord],
    all_bugs: &[BugRecord],
) -> Vec<String> {
    let mut collected_tasks: Vec<String> = Vec::with_capacity(task_ancestry.len());
    let mut collected_tickets: HashSet<String> = HashSet::new();
    let mut bug_ids: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for snap in task_ancestry {
        if collected_tasks.contains(&snap.task_id) {
            break;
        }
        collected_tasks.push(snap.task_id.clone());
        for bid in &snap.bug_ids {
            let clean = bid.trim();
            if !clean.is_empty() && seen.insert(clean.to_ascii_lowercase()) {
                bug_ids.push(clean.to_string());
            }
        }
        if let Some(ref tkid) = snap.ticket_id {
            let clean = tkid.trim();
            if !clean.is_empty() {
                collected_tickets.insert(clean.to_string());
            }
        }
    }

    for tk in tickets {
        let task_matched = tk
            .linked_task_id
            .as_deref()
            .is_some_and(|lt| collected_tasks.iter().any(|t| t == lt))
            || tk
                .from_task_id
                .as_deref()
                .is_some_and(|ft| collected_tasks.iter().any(|t| t == ft));
        if task_matched {
            collected_tickets.insert(tk.ticket_id.clone());
        }
        if task_matched || collected_tickets.contains(&tk.ticket_id) {
            for bid in &tk.bug_ids {
                let clean = bid.trim();
                if !clean.is_empty() && seen.insert(clean.to_ascii_lowercase()) {
                    bug_ids.push(clean.to_string());
                }
            }
        }
    }

    if !collected_tickets.is_empty() {
        for b in all_bugs {
            if b.linked_ticket_ids
                .iter()
                .any(|tid| collected_tickets.contains(tid))
                && seen.insert(b.bug_id.to_ascii_lowercase())
            {
                bug_ids.push(b.bug_id.clone());
            }
        }
    }
    bug_ids
}

/// Pure grouping helper for `batch_review_completed_tasks`.
pub fn group_batch_review_targets(
    task_ids: &[String],
    resolve_bugs: impl Fn(&str) -> Vec<String>,
) -> Result<(BTreeMap<String, Vec<String>>, Vec<String>), String> {
    let mut clean_ids: Vec<String> = Vec::new();
    let mut seen_tids: HashSet<String> = HashSet::new();
    for raw in task_ids {
        let tid = raw.trim();
        if !tid.is_empty() && seen_tids.insert(tid.to_string()) {
            clean_ids.push(tid.to_string());
        }
    }
    if clean_ids.is_empty() {
        return Err("请至少选择一项已完成任务".to_string());
    }

    let mut bug_groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut unlinked_ids: Vec<String> = Vec::new();
    for tid in &clean_ids {
        let linked = resolve_bugs(tid);
        if linked.is_empty() {
            unlinked_ids.push(tid.clone());
        } else {
            for bid in linked {
                bug_groups.entry(bid).or_default().push(tid.clone());
            }
        }
    }
    Ok((bug_groups, unlinked_ids))
}

// ---------------------------------------------------------------------------
// 1. S2BugAutoDispatchPlan:
//    EvaluateAutoDispatchGates -> SelectAutoDispatchCandidates
// ---------------------------------------------------------------------------

/// Read-only context passed as `&BugAutoDispatchContext` to `S2BugAutoDispatchPlan`.
pub struct BugAutoDispatchContext<'a> {
    pub projects: &'a [AutoDispatchProjectSpec],
    pub active_bugs: &'a [BugRecord],
    pub tickets: &'a [TicketRecord],
    pub in_flight_ticket_ids: &'a HashSet<String>,
    pub persisted_states: &'a BTreeMap<String, AutoDispatchProjectState>,
}

/// Compact hot-port input (`32B` <= `64B`) for `S2BugAutoDispatchPlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BugAutoDispatchPlanRequest {
    pub now_ms: i64,
    pub pool_tier: ProviderPoolHealthTier,
    pub dispatch_cooldown_env: Option<u64>,
    pub evaluate_automations: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedAutoAuditTask {
    pub project_id: String,
    pub canonical_project_id: String,
    pub title: String,
    pub directive: String,
    pub workspace_cwd: Option<String>,
    pub auditor_agent_key: String,
    pub active_bug_count: usize,
    pub threshold: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedProjectBugDispatch {
    pub project_id: String,
    pub candidate_bug_ids: Vec<String>,
    pub in_progress_bugs: usize,
    pub target_in_progress: usize,
    pub cooldown_secs: u64,
}

#[derive(Debug, Clone)]
struct ReadyDispatchSlot {
    project_id: String,
    slots: usize,
    in_progress_bugs: usize,
    target_in_progress: usize,
    cooldown_secs: u64,
}

#[derive(Debug, Clone)]
pub struct EvaluatedAutoDispatchGates {
    pub status_map: Value,
    pub auto_audit_plans: Vec<PlannedAutoAuditTask>,
    file_ready_slots: Vec<ReadyDispatchSlot>,
}

#[derive(Debug, Clone)]
pub struct BugAutoDispatchPlanBody {
    pub status_map: Value,
    pub auto_audit_plans: Vec<PlannedAutoAuditTask>,
    pub auto_dispatch_plans: Vec<PlannedProjectBugDispatch>,
}

#[derive(Debug, Clone)]
pub struct AdmittedBugAutoDispatchPlan(pub Box<BugAutoDispatchPlanBody>);

/// Single Source of Truth evaluating a project's auto-dispatch gate state via `BUG_DISPATCH_GATE_TABLE`.
#[allow(clippy::too_many_arguments)]
pub fn compute_project_dispatch_gate_pure(
    auto_dispatch_bugs_enabled: bool,
    auto_dispatch_idle_threshold: usize,
    auto_dispatch_cooldown_secs: u64,
    _pool_tier: ProviderPoolHealthTier,
    in_progress: usize,
    open_count: usize,
    pending_triage: usize,
    dispatch_cooldown_env: Option<u64>,
    last_rec: Option<&AutoDispatchProjectState>,
    now_ms: i64,
) -> (&'static str, String, usize, u64, u64, Option<i64>) {
    let effective_target = auto_dispatch_idle_threshold;
    let cooldown_secs = dispatch_cooldown_env.unwrap_or(auto_dispatch_cooldown_secs);
    let cooldown_remaining_secs = last_rec
        .map(|rec| {
            let elapsed_secs = ((now_ms - rec.last_dispatched_at_ms).max(0) / 1000) as u64;
            cooldown_secs.saturating_sub(elapsed_secs)
        })
        .unwrap_or(0);
    let next_eligible_at_ms = if cooldown_remaining_secs > 0 {
        Some(now_ms + (cooldown_remaining_secs as i64) * 1000)
    } else {
        None
    };

    let (phase_enum, label) = evaluate_bug_dispatch_gate(&BugDispatchGateFacts {
        enabled: auto_dispatch_bugs_enabled,
        in_progress,
        effective_target,
        pending_triage,
        open_count,
        cooldown_remaining_secs,
    });
    (
        phase_enum.as_str(),
        label,
        effective_target,
        cooldown_secs,
        cooldown_remaining_secs,
        next_eligible_at_ms,
    )
}

fn evaluate_auto_dispatch_gates(
    ctx: &BugAutoDispatchContext<'_>,
    req: BugAutoDispatchPlanRequest,
) -> Result<EvaluatedAutoDispatchGates, String> {
    let pool_tier_str = pool_health_tier_label(req.pool_tier);
    let mut status_out = Map::new();
    let mut auto_audit_plans = Vec::new();
    let mut ready_slots = Vec::new();

    for proj in ctx.projects {
        let mut in_progress = 0usize;
        let mut open_count = 0usize;
        let mut active_bug_only_count = 0usize;
        for b in ctx.active_bugs {
            if b.project_id == proj.id {
                if b.kind == BugKind::Bug {
                    active_bug_only_count += 1;
                }
                if b.status == BugStatus::InProgress {
                    in_progress += 1;
                } else if is_bug_op_enabled(b.status, BugOp::StartProgress) {
                    open_count += 1;
                }
            }
        }
        let pending_triage = ctx
            .tickets
            .iter()
            .filter(|t| {
                t.project_id == proj.id
                    && t.status == TicketStatus::Open
                    && t.linked_task_id
                        .as_deref()
                        .map(str::trim)
                        .unwrap_or("")
                        .is_empty()
                    && ctx.in_flight_ticket_ids.contains(&t.ticket_id)
            })
            .count();

        let rec = ctx.persisted_states.get(&proj.id);
        let (
            phase,
            label,
            effective_target,
            cooldown_secs,
            cooldown_remaining_secs,
            next_eligible_at_ms,
        ) = compute_project_dispatch_gate_pure(
            proj.auto_dispatch_bugs_enabled,
            proj.auto_dispatch_idle_threshold,
            proj.auto_dispatch_cooldown_secs,
            req.pool_tier,
            in_progress,
            open_count,
            pending_triage,
            req.dispatch_cooldown_env,
            rec,
            req.now_ms,
        );

        status_out.insert(
            proj.id.clone(),
            json!({
                "enabled": proj.auto_dispatch_bugs_enabled,
                "inProgressCount": in_progress,
                "openCount": open_count,
                "pendingTriageCount": pending_triage,
                "configuredThreshold": proj.auto_dispatch_idle_threshold,
                "effectiveThreshold": effective_target,
                "cooldownSecs": cooldown_secs,
                "cooldownRemainingSecs": cooldown_remaining_secs,
                "nextEligibleAtMs": next_eligible_at_ms,
                "lastDispatchedAtMs": rec.map(|r| r.last_dispatched_at_ms),
                "lastDispatchedCount": rec.map(|r| r.last_dispatched_count).unwrap_or(0),
                "poolHealthTier": pool_tier_str,
                "phase": phase,
                "label": label,
            }),
        );

        if !req.evaluate_automations || proj.is_paused {
            continue;
        }

        if should_schedule_project_auto_audit(
            req.evaluate_automations,
            proj,
            active_bug_only_count,
        ) {
            auto_audit_plans.push(build_planned_auto_audit_task(proj, active_bug_only_count));
        }

        if proj.auto_dispatch_bugs_enabled
            && phase == BugDispatchGatePhase::Ready.as_str()
            && in_progress < effective_target
        {
            ready_slots.push(ReadyDispatchSlot {
                project_id: proj.id.clone(),
                slots: effective_target - in_progress,
                in_progress_bugs: in_progress,
                target_in_progress: effective_target,
                cooldown_secs,
            });
        }
    }

    Ok(EvaluatedAutoDispatchGates {
        status_map: Value::Object(status_out),
        auto_audit_plans,
        file_ready_slots: ready_slots,
    })
}

fn select_auto_dispatch_candidates(
    ctx: &BugAutoDispatchContext<'_>,
    evaluated: EvaluatedAutoDispatchGates,
) -> Result<AdmittedBugAutoDispatchPlan, String> {
    let mut auto_dispatch_plans = Vec::with_capacity(evaluated.file_ready_slots.len());

    for slot in evaluated.file_ready_slots {
        let active_ticket_bug_ids: HashSet<String> = ctx
            .tickets
            .iter()
            .filter(|t| t.project_id == slot.project_id && !is_ticket_terminal(t.status))
            .flat_map(|t| t.bug_ids.iter().map(|b| b.to_ascii_lowercase()))
            .collect();
        let open_bugs: Vec<&BugRecord> = ctx
            .active_bugs
            .iter()
            .filter(|b| {
                b.project_id == slot.project_id
                    && is_bug_op_enabled(b.status, BugOp::StartProgress)
            })
            .collect();

        let mut candidate_bug_ids: Vec<String> = Vec::with_capacity(slot.slots);
        // Priority 1: Bugs already holding an unclosed persistent Ticket
        for b in &open_bugs {
            if candidate_bug_ids.len() >= slot.slots {
                break;
            }
            if active_ticket_bug_ids.contains(&b.bug_id.to_ascii_lowercase()) {
                candidate_bug_ids.push(b.bug_id.clone());
            }
        }
        // Priority 2: Remaining Open/Reopened Bugs without an active Ticket
        for b in &open_bugs {
            if candidate_bug_ids.len() >= slot.slots {
                break;
            }
            if !active_ticket_bug_ids.contains(&b.bug_id.to_ascii_lowercase()) {
                candidate_bug_ids.push(b.bug_id.clone());
            }
        }

        if !candidate_bug_ids.is_empty() {
            auto_dispatch_plans.push(PlannedProjectBugDispatch {
                project_id: slot.project_id,
                candidate_bug_ids,
                in_progress_bugs: slot.in_progress_bugs,
                target_in_progress: slot.target_in_progress,
                cooldown_secs: slot.cooldown_secs,
            });
        }
    }

    Ok(AdmittedBugAutoDispatchPlan(Box::new(
        BugAutoDispatchPlanBody {
            status_map: evaluated.status_map,
            auto_audit_plans: evaluated.auto_audit_plans,
            auto_dispatch_plans,
        },
    )))
}

/// Compile-time wired 2-stage S2 Bug Auto-Dispatch & Auto-Audit planner (`S2BugAutoDispatchPlan`).
#[compile_chips(typed)]
pub fn s2_bug_auto_dispatch_plan<'a>(
) -> impl CompositeChip<
    BugAutoDispatchContext<'a>,
    BugAutoDispatchPlanRequest,
    AdmittedBugAutoDispatchPlan,
> + 'a {
    StaticChain::bind_chips(
        "S2BugAutoDispatchPlan",
        "bug_auto_dispatch_plan_request",
        "admitted_bug_auto_dispatch_plan",
        [
            Chip::new(
                "EvaluateAutoDispatchGates",
                "bug_auto_dispatch_plan_request",
                "evaluated_auto_dispatch_gates",
                Effect::Pure,
                evaluate_auto_dispatch_gates,
            ),
            Chip::new(
                "SelectAutoDispatchCandidates",
                "evaluated_auto_dispatch_gates",
                "admitted_bug_auto_dispatch_plan",
                Effect::Pure,
                select_auto_dispatch_candidates,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 2. S2AuditTaskPlan:
//    ValidateAuditPlanTarget -> SynthesizeAuditTaskCreateInput
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditPlanKind {
    BugReview,
    ProjectCodeReview,
    StandaloneTaskAudit,
    TicketAudit,
    AuditRework,
}

/// Compact hot-port input (`1B` <= `64B`) for `S2AuditTaskPlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuditTaskPlanRequest {
    pub kind: AuditPlanKind,
}

/// Read-only context passed as `&AuditTaskPlanContext` to `S2AuditTaskPlan`.
pub struct AuditTaskPlanContext<'a> {
    pub bug: Option<&'a BugRecord>,
    pub task: Option<&'a TaskSnapshot>,
    pub ticket: Option<&'a TicketRecord>,
    pub project_id: Option<&'a str>,
    pub workspace_cwd: Option<&'a str>,
    pub focus_or_note: Option<&'a str>,
    pub linked_bugs: &'a [String],
    pub linked_bug_records: &'a [BugRecord],
    pub active_ticket_id: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidatedAuditPlanTarget {
    pub kind: AuditPlanKind,
}

#[derive(Debug, Clone)]
pub struct AdmittedAuditTaskPlan {
    pub task_input: TaskCreateInput,
    pub allocate_audit_task_id: bool,
    pub bug_ids_to_reopen: Vec<String>,
}

fn validate_audit_plan_target(
    ctx: &AuditTaskPlanContext<'_>,
    req: AuditTaskPlanRequest,
) -> Result<ValidatedAuditPlanTarget, String> {
    match req.kind {
        AuditPlanKind::BugReview => {
            if ctx.bug.is_none() {
                return Err("未找到目标 Bug 记录".to_string());
            }
        }
        AuditPlanKind::ProjectCodeReview => {
            let pid = ctx.project_id.map(str::trim).unwrap_or("");
            if pid.is_empty() {
                return Err("projectId 不能为空".to_string());
            }
            if ctx.workspace_cwd.map(str::trim).unwrap_or("").is_empty() {
                return Err(format!("未找到项目 {pid} 的有效工作目录"));
            }
        }
        AuditPlanKind::StandaloneTaskAudit => {
            if ctx.task.is_none() {
                return Err("未找到目标任务".to_string());
            }
        }
        AuditPlanKind::TicketAudit => {
            if ctx.ticket.is_none() {
                return Err("未找到目标 Ticket".to_string());
            }
        }
        AuditPlanKind::AuditRework => {
            if ctx.task.is_none() {
                return Err(format_agent_error(
                    AgentErrorCode::ResourceNotFound,
                    "未找到审计任务",
                ));
            }
        }
    }
    Ok(ValidatedAuditPlanTarget { kind: req.kind })
}

fn make_deep_audit_input(
    title: String,
    directive: String,
    project_id: Option<String>,
    ticket_id: Option<String>,
    workspace_cwd: Option<String>,
    agent_key: String,
) -> TaskCreateInput {
    TaskCreateInput {
        title,
        directive,
        project_id,
        parent_task_id: None,
        ticket_id,
        creator_id: Some("user".to_string()),
        initial_owner: Some(agent_key.clone()),
        agent_key: Some(agent_key),
        workspace_cwd,
        subagent_role: Some(SubagentRole::Auditor),
        task_kind: Some(TaskKind::Search),
        task_category: Some(TaskCategory::DeepAudit),
        ..Default::default()
    }
}

fn synthesize_audit_task_create_input(
    ctx: &AuditTaskPlanContext<'_>,
    target: ValidatedAuditPlanTarget,
) -> Result<AdmittedAuditTaskPlan, String> {
    match target.kind {
        AuditPlanKind::BugReview => {
            let bug = ctx.bug.expect("validated bug");
            let target_proj = bug.project_id.clone();
            let auditor_key = resolve_auditor_agent_key(Some(&target_proj));
            let focus_line = format_opt_focus(ctx.focus_or_note, "\n- 用户重点关注：");
            let evidence_block = if bug.evidence.is_empty() {
                "（无）".to_string()
            } else {
                bug.evidence
                    .iter()
                    .rev()
                    .take(5)
                    .map(|e| format!("  - {e}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let tickets_line = if bug.linked_ticket_ids.is_empty() {
                "（无）".to_string()
            } else {
                bug.linked_ticket_ids.join(", ")
            };
            let directive = format!(
                "[Bug 深度审计 · 只读 Auditor]\n请作为独立只读深度审计 Agent（Auditor），对照当前仓库真实源码与提交历史，深度审计以下已解决/已关闭 Bug 的修复效果与真实闭合情况（严禁修改代码或工单）：\n- Bug ID：{}\n- 标题：{}\n- 当前状态：{:?}\n- 关联 Ticket：{}\n- 结案说明：{}\n- 原始描述：\n{}\n- 最近证据记录：\n{}{}\n\n深度审计要求：\n1. 使用内置 `code.search` / `code.symbols` / `read_file` 或只读 `git log` / `git show` 核实源码中该缺陷是否已从根因真正修复（或确已过时不存在），绝不盲信结案说明。\n2. 核查是否存在遗漏入口、旁路补丁、未合入主干、回归风险或未验证的问题。\n3. 结束时调用 `turn.end(outcome=\"succeeded\", verdict=\"ok\"|\"rejected\", summary=\"...\")`：审计通过则明确写明「审计通过，无需打回，可保持关闭」；若存在缺陷或伪闭合则写明「审计不通过，建议打回显式 Agent 整改」并列出具体 file:line 缺陷与整改建议。",
                bug.bug_id,
                bug.title,
                bug.status,
                tickets_line,
                bug.resolution.as_deref().unwrap_or("（未填写）"),
                bug.description,
                evidence_block,
                focus_line,
            );
            Ok(AdmittedAuditTaskPlan {
                task_input: make_deep_audit_input(
                    format!("[深度审计] {} {}", bug.bug_id, bug.title),
                    directive,
                    Some(target_proj),
                    None,
                    ctx.workspace_cwd.map(ToString::to_string),
                    auditor_key,
                ),
                allocate_audit_task_id: false,
                bug_ids_to_reopen: Vec::new(),
            })
        }
        AuditPlanKind::ProjectCodeReview => {
            let pid = ctx.project_id.expect("validated project_id").trim();
            let cwd = ctx.workspace_cwd.expect("validated cwd").to_string();
            let reviewer_key = reviewer_agent_for_project(pid);
            let focus_line = format_opt_focus(ctx.focus_or_note, "\n- 用户重点关注：");
            let directive = format!(
                "[项目最新提交架构与冗余 Review · 独立只读 Reviewer]\n请作为独立只读架构审查者（Reviewer），审查项目 `{pid}`（工作目录：`{cwd}`）的最新提交代码（严禁修改任何文件或提交代码）：{focus_line}\n\n审查步骤：\n1. 在 `{cwd}` 下先执行只读 `git log -n 10 --oneline` 与 `git show --stat` / `git diff` 核查最近提交（默认重点审查最新 5 次提交及变更文件），并对照项目 `AGENTS.md` 核对架构边界。\n2. 围绕以下三项输出结构化报告：\n   - **一、架构一致性核查**：是否遵守单一入口/单一出口、唯一 owner、分层边界与控制面/业务隔离；是否存在越层穿透、旁路补丁、静默吞错或状态漂移。\n   - **二、代码冗余与消融审查**：是否存在同义重复实现、冗余包装/转发层、死代码、无消费的历史字段或可合并算子。\n   - **三、分级整改建议（P0 / P1 / P2）**：每条必须给出确切 `file:line` 锚点、问题根因与最小可执行消融/修复建议。\n3. 结束时调用 `turn.end(outcome=\"succeeded\", verdict=\"ok\"|\"rejected\", summary=\"...\")` 返回完整 Markdown 审查报告与建议。"
            );
            Ok(AdmittedAuditTaskPlan {
                task_input: TaskCreateInput {
                    title: format!("[项目代码 Review] {pid} 最新提交架构与冗余审查"),
                    directive,
                    project_id: Some(pid.to_string()),
                    creator_id: Some("user".to_string()),
                    initial_owner: Some(reviewer_key.clone()),
                    agent_key: Some(reviewer_key),
                    workspace_cwd: Some(cwd),
                    subagent_role: Some(SubagentRole::Reviewer),
                    task_kind: Some(TaskKind::Search),
                    ..Default::default()
                },
                allocate_audit_task_id: false,
                bug_ids_to_reopen: Vec::new(),
            })
        }
        AuditPlanKind::StandaloneTaskAudit => {
            let snap = ctx.task.expect("validated task");
            let project_id = snap.project_id.clone();
            let audit_agent_key = resolve_auditor_agent_key(project_id.as_deref());
            let summary_text = snap
                .checkpoint
                .as_ref()
                .map(|c| c.summary.as_str())
                .or_else(|| (!snap.output.trim().is_empty()).then_some(snap.output.as_str()))
                .unwrap_or("（无交付摘要）");
            let changed_files: Vec<String> = snap
                .checkpoint
                .as_ref()
                .and_then(|c| c.compressed.as_ref())
                .map(|comp| {
                    comp.file_changes
                        .iter()
                        .map(|f| f.path.clone())
                        .take(24)
                        .collect()
                })
                .unwrap_or_default();
            let files_block = if changed_files.is_empty() {
                "（Checkpoint 未列出具体变更文件，请结合 git log / git diff / task.inspect 自行核查）"
                    .to_string()
            } else {
                changed_files
                    .iter()
                    .map(|p| format!("- {p}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let extra_focus = format_opt_focus(ctx.focus_or_note, "\n\n## 用户补充审计关注点\n");
            let clean_title: String = snap.title.chars().take(72).collect();
            let audit_title = format!("[独立 Review · 无关联 Bug/Feature] {clean_title}");
            let directive = format!(
                "你是独立的只读深度审计 Agent（Auditor），请使用独立视角对已完成任务进行严格、基于真实代码与运行证据的深度审查（严禁修改生产代码）。\n\n\
## 锚点说明（无关联 Bug / Feature）\n\
- 该任务未关联任何 Bug 或 Feature 记录，本次独立按该任务自身的交付目标、摘要与代码变更进行 Review。\n\
- 若该任务属于开发/修复/调试类工作（coding / develop / debug / feature）却未挂接 Bug 或 Feature，请在报告中明确指出以便验收把关。\n\n\
## 被审计任务信息\n\
- 任务 ID：{task_id}\n\
- 标题：{title}\n\
- 项目 ID：{proj}\n\
- 工作目录：{cwd}\n\
- 原始任务描述：\n{orig_directive}\n\n\
- 交付摘要：\n{summary}\n\n\
- 记录的变更文件：\n{files_block}{extra_focus}\n\n\
## 必查审计维度（逐项给出真实文件:行号或命令实测证据）\n\
1. 架构符合度：是否符合本项目的架构边界、唯一 owner、分层收口与「骨架 + 算子 + 配置」原则。\n\
2. 硬编码与补丁排查：是否存在硬编码、魔法字符串、临时兜底、静默吞错或绕过式补丁。\n\
3. 真实完成度核验：对照原始任务描述与源码/git 证据核实是否真实完成。\n\
4. 潜在风险评估：给出明确结论（通过 / 有风险需关注 / 必须返工）与最小修复建议。\n\n\
完成后直接通过 `turn.end(outcome=\"succeeded\", summary=\"...\")` 输出结构化中文审计报告。",
                task_id = snap.task_id,
                title = snap.title,
                proj = project_id.as_deref().unwrap_or(DEFAULT_GLOBAL_PROJECT_ID),
                cwd = snap.workspace_cwd.as_deref().unwrap_or("（未指定）"),
                orig_directive = snap.directive.chars().take(2400).collect::<String>(),
                summary = summary_text.chars().take(1600).collect::<String>(),
                files_block = files_block,
                extra_focus = extra_focus,
            );
            Ok(AdmittedAuditTaskPlan {
                task_input: make_deep_audit_input(
                    audit_title,
                    directive,
                    project_id,
                    None,
                    snap.workspace_cwd.clone(),
                    audit_agent_key,
                ),
                allocate_audit_task_id: true,
                bug_ids_to_reopen: Vec::new(),
            })
        }
        AuditPlanKind::TicketAudit => {
            let ticket = ctx.ticket.expect("validated ticket");
            let project_id = ticket.project_id.clone();
            let audit_agent_key = resolve_auditor_agent_key(Some(&project_id));
            let extra_focus = format_opt_focus(ctx.focus_or_note, "\n\n## 用户补充审计关注点\n");
            let clean_title: String = ticket.title.chars().take(72).collect();
            let audit_title = format!("[深度审计] [{}] {clean_title}", ticket.ticket_id);
            let directive = format!(
                "你是独立的只读深度审计 Agent（Auditor），请使用独立视角对已结案协作单及其代码交付进行严格审查（严禁修改生产代码）。\n\n\
## 被审计 Ticket 信息\n\
- Ticket ID：{ticket_id}\n\
- 标题：{title}\n\
- 状态：{status}\n\
- 项目 ID：{proj}\n\
- 工作目录：{cwd}\n\
- 原始需求描述：\n{desc}\n\n\
- 结案 / 交付摘要：\n{resolution}{extra_focus}\n\n\
完成后直接通过 `turn.end(outcome=\"succeeded\", summary=\"...\")` 输出结构化中文审计报告。",
                ticket_id = ticket.ticket_id,
                title = ticket.title,
                status = format!("{:?}", ticket.status),
                proj = if project_id.is_empty() {
                    DEFAULT_GLOBAL_PROJECT_ID
                } else {
                    project_id.as_str()
                },
                cwd = ctx.workspace_cwd.unwrap_or("（未指定）"),
                desc = ticket.description.chars().take(2400).collect::<String>(),
                resolution = ticket
                    .resolution
                    .as_deref()
                    .unwrap_or("（无结案摘要）")
                    .chars()
                    .take(2000)
                    .collect::<String>(),
                extra_focus = extra_focus,
            );
            Ok(AdmittedAuditTaskPlan {
                task_input: make_deep_audit_input(
                    audit_title,
                    directive,
                    (!project_id.is_empty()).then_some(project_id),
                    Some(ticket.ticket_id.clone()),
                    ctx.workspace_cwd.map(ToString::to_string),
                    audit_agent_key,
                ),
                allocate_audit_task_id: true,
                bug_ids_to_reopen: Vec::new(),
            })
        }
        AuditPlanKind::AuditRework => {
            let snap = ctx.task.expect("validated audit task");
            let project_id = snap.project_id.clone();
            let proj_str = project_id.as_deref().unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
            let owner_agent_key = agent_key_for_project(proj_str, ConsoleAgentRole::Explicit);
            let bug_ids_to_reopen: Vec<String> = ctx
                .linked_bug_records
                .iter()
                .filter(|b| b.status.is_closed_like())
                .map(|b| b.bug_id.clone())
                .collect();
            let bug_anchor_line = if ctx.linked_bugs.is_empty() {
                "（原任务未挂接 Bug/Feature，整改派发给隐式 Agent 前请先调用 bug.search / bug.create 建立有效单号并传入 bugIds）".to_string()
            } else {
                format!(
                    "关联单号（已确保处于活跃态，可直接作为 bugIds 派发）：{}",
                    ctx.linked_bugs.join(", ")
                )
            };
            let audit_report = snap
                .checkpoint
                .as_ref()
                .map(|c| c.summary.as_str())
                .filter(|s| !s.trim().is_empty())
                .or_else(|| (!snap.output.trim().is_empty()).then_some(snap.output.as_str()))
                .unwrap_or("（审计任务未生成摘要，请查看原审计会话详情）");
            let user_note = format_opt_focus(ctx.focus_or_note, "\n\n## 用户补充打回意见\n");
            let clean_title: String = snap.title.chars().take(68).collect();
            let rework_title = format!("[审计打回整改] {clean_title}");
            let directive = format!(
                "用户已审阅独立深度审计报告（审计任务 `{audit_id}`），决定将任务打回项目负责人继续整改。\n\n\
## 原审计任务标题\n{orig_title}\n- {bug_anchor_line}\n\n\
## 独立深度审计结论与意见\n{report}{user_note}\n\n\
## 整改要求\n\
1. 作为项目负责人，请立即逐条核查上述审计发现；\n\
2. 携带有效 `bugIds` 调用 `task.create(taskKind=\"debug\"|\"dev\", bugIds=[...])` 派发具体修复任务给隐式编排与 worker，在独占 worktree 中完成根因修复与真实入口验证；\n\
3. 通过独立复核并按项目标准流程完成 commit / push 后，再回报用户并关闭本整改任务。",
                audit_id = snap.task_id,
                orig_title = snap.title,
                bug_anchor_line = bug_anchor_line,
                report = audit_report.chars().take(4000).collect::<String>(),
                user_note = user_note,
            );
            Ok(AdmittedAuditTaskPlan {
                task_input: TaskCreateInput {
                    title: rework_title,
                    directive,
                    project_id,
                    ticket_id: ctx.active_ticket_id.map(ToString::to_string),
                    agent_key: Some(owner_agent_key),
                    workspace_cwd: snap.workspace_cwd.clone(),
                    creator_id: Some("user".to_string()),
                    ..Default::default()
                },
                allocate_audit_task_id: false,
                bug_ids_to_reopen,
            })
        }
    }
}

/// Compile-time wired 2-stage S2 Deep Audit & Rework Task planner (`S2AuditTaskPlan`).
#[compile_chips(typed)]
pub fn s2_audit_task_plan<'a>(
) -> impl CompositeChip<AuditTaskPlanContext<'a>, AuditTaskPlanRequest, AdmittedAuditTaskPlan> + 'a
{
    StaticChain::bind_chips(
        "S2AuditTaskPlan",
        "audit_task_plan_request",
        "admitted_audit_task_plan",
        [
            Chip::new(
                "ValidateAuditPlanTarget",
                "audit_task_plan_request",
                "validated_audit_plan_target",
                Effect::Pure,
                validate_audit_plan_target,
            ),
            Chip::new(
                "SynthesizeAuditTaskCreateInput",
                "validated_audit_plan_target",
                "admitted_audit_task_plan",
                Effect::Pure,
                synthesize_audit_task_create_input,
            ),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample_bug(id: &str, status: BugStatus) -> BugRecord {
        serde_json::from_value(json!({
            "bugId": id,
            "projectId": "proj-a",
            "kind": "bug",
            "title": format!("Bug {id}"),
            "description": "desc",
            "status": status,
            "severity": "p1",
            "source": "user",
            "createdBy": "user",
            "createdAt": "2026-12-15T00:00:00Z",
            "updatedAt": "2026-12-15T00:00:00Z"
        }))
        .expect("valid BugRecord")
    }

    #[test]
    fn s2_bug_auto_dispatch_plan_prioritizes_active_ticket_bugs_and_respects_cooldown() {
        let proj = AutoDispatchProjectSpec {
            id: "proj-a".into(),
            name: "Proj A".into(),
            cwd: "/tmp/proj-a".into(),
            resolved_cwd: Some("/tmp/proj-a".into()),
            is_paused: false,
            auto_audit_enabled: true,
            auto_audit_bug_threshold: 5,
            has_live_audit: false,
            audit_within_cooldown: false,
            auto_dispatch_bugs_enabled: true,
            auto_dispatch_idle_threshold: 2,
            auto_dispatch_cooldown_secs: 120,
        };
        let bugs = vec![
            sample_bug("bug_0001", BugStatus::InProgress),
            sample_bug("bug_0002", BugStatus::Open),
            sample_bug("bug_0003", BugStatus::Open),
        ];
        let tickets: Vec<TicketRecord> = vec![serde_json::from_value(json!({
            "ticketId": "tkt_0003",
            "projectId": "proj-a",
            "kind": "bug",
            "title": "Active ticket for bug_0003",
            "description": "desc",
            "status": "triaged",
            "fromAgentKey": "ceo",
            "assigneeAgentKey": "proj-a-exp",
            "bugIds": ["bug_0003"],
            "createdAt": "2026-12-15T00:00:00Z",
            "updatedAt": "2026-12-15T00:00:00Z"
        }))
        .expect("valid TicketRecord")];
        let in_flight = HashSet::new();
        let persisted = BTreeMap::new();
        let ctx = BugAutoDispatchContext {
            projects: std::slice::from_ref(&proj),
            active_bugs: &bugs,
            tickets: &tickets,
            in_flight_ticket_ids: &in_flight,
            persisted_states: &persisted,
        };

        let out = s2_bug_auto_dispatch_plan()
            .run(
                &ctx,
                BugAutoDispatchPlanRequest {
                    now_ms: 500_000,
                    pool_tier: ProviderPoolHealthTier::Healthy,
                    dispatch_cooldown_env: None,
                    evaluate_automations: true,
                },
            )
            .expect("chip succeeds");
        assert_eq!(out.0.auto_audit_plans.len(), 1);
        assert_eq!(out.0.auto_dispatch_plans.len(), 1);
        assert_eq!(
            out.0.auto_dispatch_plans[0].candidate_bug_ids,
            vec!["bug_0003".to_string()]
        );
        assert_eq!(out.0.status_map["proj-a"]["phase"], "ready");
    }

    #[test]
    fn s2_audit_task_plan_builds_bug_review_and_rework_plans_purely() {
        let mut closed_bug = sample_bug("bug_0009", BugStatus::Closed);
        closed_bug.resolution = Some("fixed".into());
        let ctx = AuditTaskPlanContext {
            bug: Some(&closed_bug),
            task: None,
            ticket: None,
            project_id: Some("proj-a"),
            workspace_cwd: Some("/tmp/proj-a"),
            focus_or_note: Some("check edge cases"),
            linked_bugs: &[],
            linked_bug_records: &[],
            active_ticket_id: None,
        };
        let plan = s2_audit_task_plan()
            .run(
                &ctx,
                AuditTaskPlanRequest {
                    kind: AuditPlanKind::BugReview,
                },
            )
            .expect("bug review plan");
        assert_eq!(plan.task_input.subagent_role, Some(SubagentRole::Auditor));
        assert_eq!(plan.task_input.task_category, Some(TaskCategory::DeepAudit));
        assert!(plan.task_input.directive.contains("bug_0009"));
        assert!(plan.task_input.directive.contains("check edge cases"));
    }
}
