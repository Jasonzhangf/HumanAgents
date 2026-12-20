//! Tier-0 Operator `O11 task_fsm_gate_op`: Direct `TaskSnapshot` Status, Lane & Action Gate Operator.
//!
//! Directly consumes `ha_types::{TaskSnapshot, TaskStatus}` in Rust so the frontend never guesses
//! task status strings, board swimlanes, or enabled action chips.

use crate::icons::{DotSemantic, IconId};
use ha_types::{SubagentRole, TaskSnapshot, TaskStatus};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Declarative display mapping row for agent roles evaluated via `appsdk_table_engine::find_rule`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentRoleDisplayRow {
    pub role_key: &'static str,
    pub display_label: &'static str,
    pub short_badge: &'static str,
    pub always_visible_in_tree: bool,
    pub sort_rank: u8,
    pub icon_id: IconId,
}

/// Single authoritative role-display table for UI V2 trees, role strips, and badges.
pub const AGENT_ROLE_DISPLAY_TABLE: &[AgentRoleDisplayRow] = &[
    AgentRoleDisplayRow {
        role_key: "ceo",
        display_label: "CEO 全局总控",
        short_badge: "CEO",
        always_visible_in_tree: true,
        sort_rank: 0,
        icon_id: IconId::CeoHome,
    },
    AgentRoleDisplayRow {
        role_key: "explicit",
        display_label: "交互 Agent",
        short_badge: "交互",
        always_visible_in_tree: true,
        sort_rank: 1,
        icon_id: IconId::ToolSubagent,
    },
    AgentRoleDisplayRow {
        role_key: "tech_master",
        display_label: "技术大师",
        short_badge: "技术大师",
        always_visible_in_tree: true,
        sort_rank: 2,
        icon_id: IconId::ToolBash,
    },
    AgentRoleDisplayRow {
        role_key: "implicit",
        display_label: "隐式编排",
        short_badge: "编排",
        always_visible_in_tree: false,
        sort_rank: 3,
        icon_id: IconId::ToolSubagent,
    },
    AgentRoleDisplayRow {
        role_key: "worker",
        display_label: "执行 Worker",
        short_badge: "Worker",
        always_visible_in_tree: false,
        sort_rank: 4,
        icon_id: IconId::ToolBash,
    },
    AgentRoleDisplayRow {
        role_key: "reviewer",
        display_label: "独立 Reviewer",
        short_badge: "审阅",
        always_visible_in_tree: false,
        sort_rank: 5,
        icon_id: IconId::ToolAudit,
    },
    AgentRoleDisplayRow {
        role_key: "auditor",
        display_label: "深度审计",
        short_badge: "审计",
        always_visible_in_tree: false,
        sort_rank: 6,
        icon_id: IconId::ToolAudit,
    },
    AgentRoleDisplayRow {
        role_key: "design",
        display_label: "协同设计",
        short_badge: "设计",
        always_visible_in_tree: false,
        sort_rank: 7,
        icon_id: IconId::PanelDesign,
    },
];

/// Four-bucket timeline classification separating live runtime work from completed history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskTimelineBucket {
    Attention,
    Active,
    History,
    Archived,
}

impl TaskTimelineBucket {
    const fn sort_rank(self) -> u8 {
        match self {
            Self::Attention => 0,
            Self::Active => 1,
            Self::History => 2,
            Self::Archived => 3,
        }
    }
}

/// Cycle-safe hierarchical task tree node ordered by timeline bucket and recency.
#[derive(Debug, Clone)]
pub struct TaskTreeNode<'a> {
    pub task: &'a TaskSnapshot,
    pub children: Vec<TaskTreeNode<'a>>,
}

/// Classifies `TaskSnapshot` into `Attention | Active | History | Archived`.
pub fn classify_task_timeline_bucket(snap: &TaskSnapshot) -> TaskTimelineBucket {
    if snap.archived {
        return TaskTimelineBucket::Archived;
    }
    if snap.pending_approval.is_some()
        || snap.pending_ask.is_some()
        || (snap.status == TaskStatus::Waiting && snap.waiting_question.is_some())
        || matches!(
            snap.status,
            TaskStatus::ReadyForReview | TaskStatus::Blocked | TaskStatus::Failed
        )
    {
        return TaskTimelineBucket::Attention;
    }
    match snap.status {
        TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created | TaskStatus::Waiting => {
            TaskTimelineBucket::Active
        }
        TaskStatus::Succeeded | TaskStatus::Stopped => TaskTimelineBucket::History,
        TaskStatus::ReadyForReview | TaskStatus::Blocked | TaskStatus::Failed => {
            TaskTimelineBucket::Attention
        }
    }
}

/// Returns `true` iff `snap` belongs to `Attention` or `Active`.
pub fn is_task_currently_active(snap: &TaskSnapshot) -> bool {
    matches!(
        classify_task_timeline_bucket(snap),
        TaskTimelineBucket::Attention | TaskTimelineBucket::Active
    )
}

/// Looks up `AGENT_ROLE_DISPLAY_TABLE` by role name or agent key suffix via `appsdk_table_engine::find_rule`.
pub fn resolve_role_display_row(raw_role_or_key: &str) -> Option<&'static AgentRoleDisplayRow> {
    let trimmed = raw_role_or_key.trim();
    if trimmed.is_empty() {
        return None;
    }
    let suffix = match trimmed.rsplit_once(':') {
        Some((_, role_part)) => role_part.trim(),
        None => trimmed,
    };
    let normalized = suffix.to_ascii_lowercase();
    appsdk_table_engine::find_rule(AGENT_ROLE_DISPLAY_TABLE, |r| r.role_key == normalized)
        .ok()
        .flatten()
}

/// Resolves human-readable role display label without leaking raw agent keys.
pub fn resolve_role_display_label(raw_role_or_key: &str) -> &'static str {
    resolve_role_display_row(raw_role_or_key)
        .map(|r| r.display_label)
        .unwrap_or("协作成员")
}

/// Returns whether `role` should always remain visible in the Space Index tree.
pub fn is_role_always_visible(role: &str) -> bool {
    resolve_role_display_row(role).is_some_and(|r| r.always_visible_in_tree)
}

/// Resolves `(IconId, short_badge)` for a task from `subagent_role`, design membership, or `agent_key`.
pub fn resolve_task_role_badge(snap: &TaskSnapshot) -> (IconId, &'static str) {
    let role_key = match snap.subagent_role {
        Some(SubagentRole::Reviewer) => Some("reviewer"),
        Some(SubagentRole::Auditor) => Some("auditor"),
        Some(SubagentRole::Worker) => Some("worker"),
        Some(SubagentRole::TechMaster) => Some("tech_master"),
        None if snap.is_design_member() => Some("design"),
        None => None,
    };
    if let Some(rk) = role_key {
        if let Some(row) = resolve_role_display_row(rk) {
            return (row.icon_id, row.short_badge);
        }
    }
    if let Some(ak) = snap.agent_key.as_deref() {
        if let Some(row) = resolve_role_display_row(ak) {
            return (row.icon_id, row.short_badge);
        }
    }
    (IconId::ToolSubagent, "任务")
}

/// Maps `TaskSnapshot` to monochrome tree connector edge class.
pub fn task_edge_css_class(snap: &TaskSnapshot) -> &'static str {
    match classify_task_timeline_bucket(snap) {
        TaskTimelineBucket::Attention => "edge-alert",
        TaskTimelineBucket::Active => {
            if snap.status == TaskStatus::Running {
                "edge-live"
            } else {
                "edge-wait"
            }
        }
        TaskTimelineBucket::History | TaskTimelineBucket::Archived => "edge-done",
    }
}

/// Maps `TaskSnapshot` to monochrome/semantic dot class.
pub fn task_dot_css_class(snap: &TaskSnapshot) -> &'static str {
    match classify_task_timeline_bucket(snap) {
        TaskTimelineBucket::Attention => "alert",
        TaskTimelineBucket::Active => {
            if snap.status == TaskStatus::Running {
                "live"
            } else {
                "wait"
            }
        }
        TaskTimelineBucket::History | TaskTimelineBucket::Archived => "done",
    }
}

/// Concise user-facing status label for `TaskSnapshot`.
pub fn task_status_short_label(snap: &TaskSnapshot) -> &'static str {
    if snap.pending_approval.is_some() {
        return "待审批";
    }
    if snap.pending_ask.is_some() {
        return "待你确认";
    }
    match snap.status {
        TaskStatus::Waiting if snap.waiting_question.is_some() => "待你确认",
        TaskStatus::ReadyForReview => "待验收",
        TaskStatus::Blocked => "阻塞",
        TaskStatus::Failed => "失败",
        TaskStatus::Running => "运行中",
        TaskStatus::Queued | TaskStatus::Created => "排队中",
        TaskStatus::Waiting => "等待中",
        TaskStatus::Succeeded => "已完成",
        TaskStatus::Stopped => "已停止",
    }
}

fn task_sort_timestamp(snap: &TaskSnapshot) -> &str {
    let upd = snap.updated_at.trim();
    if !upd.is_empty() {
        upd
    } else {
        snap.created_at.trim()
    }
}

fn cmp_task_priority(a: &TaskSnapshot, b: &TaskSnapshot) -> std::cmp::Ordering {
    let rank_cmp = classify_task_timeline_bucket(a)
        .sort_rank()
        .cmp(&classify_task_timeline_bucket(b).sort_rank());
    if rank_cmp != std::cmp::Ordering::Equal {
        return rank_cmp;
    }
    let ts_cmp = task_sort_timestamp(b).cmp(task_sort_timestamp(a));
    if ts_cmp != std::cmp::Ordering::Equal {
        return ts_cmp;
    }
    a.task_id.cmp(&b.task_id)
}

fn build_tree_node<'a>(
    task: &'a TaskSnapshot,
    children_map: &BTreeMap<&'a str, Vec<&'a TaskSnapshot>>,
    visited: &mut BTreeSet<&'a str>,
) -> TaskTreeNode<'a> {
    visited.insert(task.task_id.as_str());
    let mut children = Vec::new();
    if let Some(child_list) = children_map.get(task.task_id.as_str()) {
        for &child in child_list {
            if !visited.contains(child.task_id.as_str()) {
                children.push(build_tree_node(child, children_map, visited));
            }
        }
    }
    TaskTreeNode { task, children }
}

/// Builds a cycle-safe, bucket/recency-sorted forest from a flat `TaskSnapshot` slice.
pub fn build_task_tree_nodes<'a>(tasks: &[&'a TaskSnapshot]) -> Vec<TaskTreeNode<'a>> {
    let mut present: BTreeMap<&'a str, &'a TaskSnapshot> = BTreeMap::new();
    for &t in tasks {
        let tid = t.task_id.as_str();
        if !tid.trim().is_empty() {
            present.insert(tid, t);
        }
    }

    let mut children_map: BTreeMap<&'a str, Vec<&'a TaskSnapshot>> = BTreeMap::new();
    let mut roots: Vec<&'a TaskSnapshot> = Vec::new();
    for (&tid, &t) in &present {
        let parent_in_set = t
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|pid| !pid.is_empty() && *pid != tid)
            .and_then(|pid| present.get_key_value(pid).map(|(&k, _)| k));
        if let Some(pid_key) = parent_in_set {
            children_map.entry(pid_key).or_default().push(t);
        } else {
            roots.push(t);
        }
    }

    roots.sort_by(|a, b| cmp_task_priority(a, b));
    for list in children_map.values_mut() {
        list.sort_by(|a, b| cmp_task_priority(a, b));
    }

    let mut visited: BTreeSet<&'a str> = BTreeSet::new();
    let mut forest = Vec::with_capacity(roots.len());
    for root in roots {
        if !visited.contains(root.task_id.as_str()) {
            forest.push(build_tree_node(root, &children_map, &mut visited));
        }
    }

    // Break pure cycles (e.g. A -> B -> A with no external root) deterministically.
    if visited.len() < present.len() {
        let mut remaining: Vec<&'a TaskSnapshot> = present
            .iter()
            .filter(|(&tid, _)| !visited.contains(tid))
            .map(|(_, &t)| t)
            .collect();
        remaining.sort_by(|a, b| cmp_task_priority(a, b));
        for task in remaining {
            if !visited.contains(task.task_id.as_str()) {
                forest.push(build_tree_node(task, &children_map, &mut visited));
            }
        }
        forest.sort_by(|a, b| cmp_task_priority(a.task, b.task));
    }

    forest
}

/// Five canonical Project Board lanes matching `board-view.js` & `board-projection-chips.js`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardLaneId {
    Running,
    ReadyForReview,
    Waiting,
    Completed,
    Archived,
}

impl BoardLaneId {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Running => "执行中",
            Self::ReadyForReview => "待验收",
            Self::Waiting => "等待 / 阻塞",
            Self::Completed => "已完成",
            Self::Archived => "已归档",
        }
    }
}

/// Canonical task actions rendered uniformly across live delegated strip, Board cards, Overview, and Tickets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiTaskAction {
    AskInteract,
    InstructSteer,
    InspectSession,
    JumpOwnerSession,
    OpenGraph,
    StopTask,
    ResumeTask,
    AcceptClose,
    ResolveApproval,
    AnswerPendingAsk,
    ViewReviewReceipt,
}

impl UiTaskAction {
    pub const fn label(self) -> &'static str {
        match self {
            Self::AskInteract => "询问交互",
            Self::InstructSteer => "指示处理",
            Self::InspectSession => "任务详情",
            Self::JumpOwnerSession => "进入会话",
            Self::OpenGraph => "拓扑图",
            Self::StopTask => "停止",
            Self::ResumeTask => "恢复执行",
            Self::AcceptClose => "验收关闭",
            Self::ResolveApproval => "审批裁决",
            Self::AnswerPendingAsk => "回答提问",
            Self::ViewReviewReceipt => "查看 Review 留痕",
        }
    }
}

/// Projects `TaskSnapshot` onto one of the 5 Board lanes with zero ad-hoc string heuristics.
pub fn project_task_board_lane(snap: &TaskSnapshot) -> BoardLaneId {
    if snap.archived {
        return BoardLaneId::Archived;
    }
    match snap.status {
        TaskStatus::Running => BoardLaneId::Running,
        TaskStatus::ReadyForReview => BoardLaneId::ReadyForReview,
        TaskStatus::Created | TaskStatus::Queued | TaskStatus::Waiting | TaskStatus::Blocked => {
            BoardLaneId::Waiting
        }
        TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed => BoardLaneId::Completed,
    }
}

/// Derives the UI V2 green-normal / red-abnormal / neutral micro-dot for `TaskSnapshot`.
pub fn derive_task_semantic_dot(snap: &TaskSnapshot) -> DotSemantic {
    if snap.pending_approval.is_some()
        || snap.pending_ask.is_some()
        || matches!(
            snap.status,
            TaskStatus::Failed | TaskStatus::Blocked | TaskStatus::ReadyForReview
        )
    {
        return DotSemantic::Abnormal;
    }
    if snap.archived {
        return DotSemantic::None;
    }
    match snap.status {
        TaskStatus::Running | TaskStatus::Succeeded => DotSemantic::Normal,
        TaskStatus::Waiting if snap.waiting_question.is_some() => DotSemantic::Abnormal,
        TaskStatus::Created | TaskStatus::Queued | TaskStatus::Waiting | TaskStatus::Stopped => {
            DotSemantic::None
        }
        TaskStatus::Failed | TaskStatus::Blocked | TaskStatus::ReadyForReview => {
            DotSemantic::Abnormal
        }
    }
}

/// Derives the ordered list of permitted `UiTaskAction` chips for `TaskSnapshot`.
pub fn derive_task_actions(snap: &TaskSnapshot) -> Vec<UiTaskAction> {
    let mut actions = Vec::with_capacity(8);
    if snap.pending_approval.is_some() {
        actions.push(UiTaskAction::ResolveApproval);
    }
    if snap.pending_ask.is_some() {
        actions.push(UiTaskAction::AnswerPendingAsk);
    }
    if snap.status.is_live() {
        actions.push(UiTaskAction::AskInteract);
        actions.push(UiTaskAction::InstructSteer);
    }
    actions.push(UiTaskAction::InspectSession);
    if snap.agent_key.as_deref().is_some_and(|k| !k.trim().is_empty()) {
        actions.push(UiTaskAction::JumpOwnerSession);
    }
    actions.push(UiTaskAction::OpenGraph);
    if !snap.review_receipts.is_empty() {
        actions.push(UiTaskAction::ViewReviewReceipt);
    }
    if snap.status == TaskStatus::ReadyForReview
        || (snap.requires_manager_acceptance
            && snap.status == TaskStatus::Succeeded
            && snap.closed_at.is_none())
    {
        actions.push(UiTaskAction::AcceptClose);
    }
    if matches!(
        snap.status,
        TaskStatus::Created
            | TaskStatus::Queued
            | TaskStatus::Running
            | TaskStatus::Waiting
            | TaskStatus::Blocked
    ) {
        actions.push(UiTaskAction::StopTask);
    } else if !snap.archived && matches!(snap.status, TaskStatus::Stopped | TaskStatus::Failed) {
        actions.push(UiTaskAction::ResumeTask);
    }
    actions
}

/// Aggregates global CEO floating orb pulse state across all visible tasks (`green` = healthy, `red` = needs decision).
pub fn aggregate_ceo_pulse<'a, I>(tasks: I, global_paused: bool) -> (DotSemantic, u32)
where
    I: IntoIterator<Item = &'a TaskSnapshot>,
{
    let mut attention_count: u32 = 0;
    for t in tasks {
        if t.archived {
            continue;
        }
        if t.pending_approval.is_some()
            || t.pending_ask.is_some()
            || matches!(
                t.status,
                TaskStatus::Blocked | TaskStatus::ReadyForReview | TaskStatus::Failed
            )
        {
            attention_count = attention_count.saturating_add(1);
        }
    }
    if attention_count > 0 {
        (DotSemantic::Abnormal, attention_count)
    } else if global_paused {
        (DotSemantic::None, 0)
    } else {
        (DotSemantic::Normal, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_task(status: &str, pending_ask: bool, ready_receipt: bool) -> TaskSnapshot {
        let mut val = json!({
            "taskId": "task-1",
            "title": "WASM 算子测试",
            "directive": "run",
            "agentKey": "proj-1:explicit",
            "ownerEpoch": 1,
            "status": status,
            "createdAt": "2026-12-19T00:00:00Z",
            "updatedAt": "2026-12-19T00:00:00Z"
        });
        if pending_ask {
            val["pendingAsk"] = json!({ "question": "内嵌单二进制？", "options": [] });
        }
        if ready_receipt {
            val["reviewReceipts"] = json!([{
                "receiptId": "rcpt-1",
                "reviewerTaskId": "rev-1",
                "reviewerAgentKey": "sub:reviewer",
                "verdict": "pass",
                "summary": "ok",
                "issuedAt": "2026-12-19T00:00:00Z"
            }]);
        }
        serde_json::from_value(val).unwrap()
    }

    #[test]
    fn derives_green_normal_and_red_abnormal_dots_lanes_and_actions_from_task_snapshot() {
        let running = sample_task("running", false, false);
        assert_eq!(project_task_board_lane(&running), BoardLaneId::Running);
        assert_eq!(derive_task_semantic_dot(&running), DotSemantic::Normal);
        assert!(derive_task_actions(&running).contains(&UiTaskAction::StopTask));
        assert!(derive_task_actions(&running).contains(&UiTaskAction::JumpOwnerSession));
        assert!(!derive_task_actions(&running).contains(&UiTaskAction::AcceptClose));

        let review = sample_task("ready_for_review", false, true);
        assert_eq!(project_task_board_lane(&review), BoardLaneId::ReadyForReview);
        assert_eq!(derive_task_semantic_dot(&review), DotSemantic::Abnormal);
        let acts = derive_task_actions(&review);
        assert!(acts.contains(&UiTaskAction::AcceptClose));
        assert!(acts.contains(&UiTaskAction::ViewReviewReceipt));

        let stopped = sample_task("stopped", false, false);
        assert!(derive_task_actions(&stopped).contains(&UiTaskAction::ResumeTask));

        let asking = sample_task("waiting", true, false);
        let (ceo_dot, cnt) = aggregate_ceo_pulse([&running, &asking], false);
        assert_eq!(ceo_dot, DotSemantic::Abnormal);
        assert_eq!(cnt, 1);
    }

    fn sample_tree_task(
        id: &str,
        parent: Option<&str>,
        status: &str,
        role: Option<&str>,
        agent_key: &str,
        updated_at: &str,
        waiting_question: Option<&str>,
    ) -> TaskSnapshot {
        let mut val = json!({
            "taskId": id,
            "title": id,
            "directive": "run",
            "agentKey": agent_key,
            "ownerEpoch": 1,
            "status": status,
            "createdAt": updated_at,
            "updatedAt": updated_at
        });
        if let Some(p) = parent {
            val["parentTaskId"] = json!(p);
        }
        if let Some(r) = role {
            val["subagentRole"] = json!(r);
        }
        if let Some(q) = waiting_question {
            val["waitingQuestion"] = json!(q);
        }
        serde_json::from_value(val).unwrap()
    }

    #[test]
    fn resolves_role_display_table_buckets_edges_and_cycle_safe_task_tree() {
        assert_eq!(resolve_role_display_label("global:ceo"), "CEO 全局总控");
        assert_eq!(
            resolve_role_display_label("proj-43ed7fd5:explicit"),
            "交互 Agent"
        );
        assert_eq!(resolve_role_display_label("tech_master"), "技术大师");
        assert_eq!(resolve_role_display_label("proj-1:implicit"), "隐式编排");
        assert_eq!(resolve_role_display_label("sub:reviewer"), "独立 Reviewer");
        assert!(is_role_always_visible("ceo"));
        assert!(is_role_always_visible("explicit"));
        assert!(is_role_always_visible("tech_master"));
        assert!(!is_role_always_visible("implicit"));
        assert!(!is_role_always_visible("worker"));

        let ask = sample_tree_task(
            "t-ask",
            None,
            "waiting",
            None,
            "humanagent:explicit",
            "2026-12-20T01:00:00Z",
            Some("是否确认方案？"),
        );
        let run_old = sample_tree_task(
            "t-run-old",
            None,
            "running",
            None,
            "proj-1:implicit",
            "2026-12-20T01:00:00Z",
            None,
        );
        let run_new = sample_tree_task(
            "t-run-new",
            None,
            "running",
            Some("worker"),
            "proj-1:implicit",
            "2026-12-20T02:00:00Z",
            None,
        );
        let queued = sample_tree_task(
            "t-queued",
            Some("t-run-new"),
            "queued",
            Some("reviewer"),
            "proj-1:implicit",
            "2026-12-20T02:05:00Z",
            None,
        );
        let orphan = sample_tree_task(
            "t-orphan",
            Some("missing-parent"),
            "succeeded",
            None,
            "unknown:custom",
            "2026-12-19T00:00:00Z",
            None,
        );

        assert_eq!(classify_task_timeline_bucket(&ask), TaskTimelineBucket::Attention);
        assert!(is_task_currently_active(&ask));
        assert_eq!(task_edge_css_class(&ask), "edge-alert");
        assert_eq!(task_dot_css_class(&ask), "alert");
        assert_eq!(task_status_short_label(&ask), "待你确认");

        assert_eq!(task_edge_css_class(&run_new), "edge-live");
        assert_eq!(task_dot_css_class(&run_new), "live");
        assert_eq!(task_status_short_label(&run_new), "运行中");
        assert_eq!(resolve_task_role_badge(&run_new).1, "Worker");

        assert_eq!(task_edge_css_class(&queued), "edge-wait");
        assert_eq!(task_dot_css_class(&queued), "wait");
        assert_eq!(task_status_short_label(&queued), "排队中");
        assert_eq!(resolve_task_role_badge(&queued).1, "审阅");

        assert_eq!(classify_task_timeline_bucket(&orphan), TaskTimelineBucket::History);
        assert!(!is_task_currently_active(&orphan));
        assert_eq!(task_edge_css_class(&orphan), "edge-done");
        assert_eq!(task_dot_css_class(&orphan), "done");
        assert_eq!(resolve_task_role_badge(&orphan).1, "任务");

        let forest = build_task_tree_nodes(&[&orphan, &run_old, &queued, &run_new, &ask]);
        let root_ids: Vec<&str> = forest.iter().map(|n| n.task.task_id.as_str()).collect();
        assert_eq!(root_ids, vec!["t-ask", "t-run-new", "t-run-old", "t-orphan"]);
        assert_eq!(forest[1].children.len(), 1);
        assert_eq!(forest[1].children[0].task.task_id, "t-queued");

        let cyc_a = sample_tree_task(
            "cyc-a",
            Some("cyc-b"),
            "running",
            None,
            "proj-1:implicit",
            "2026-12-20T03:00:00Z",
            None,
        );
        let cyc_b = sample_tree_task(
            "cyc-b",
            Some("cyc-a"),
            "running",
            None,
            "proj-1:implicit",
            "2026-12-20T02:00:00Z",
            None,
        );
        let cyc_self = sample_tree_task(
            "cyc-self",
            Some("cyc-self"),
            "running",
            None,
            "proj-1:implicit",
            "2026-12-20T01:00:00Z",
            None,
        );
        let cyc_forest = build_task_tree_nodes(&[&cyc_a, &cyc_b, &cyc_self]);
        assert_eq!(cyc_forest.len(), 2);
        assert_eq!(cyc_forest[0].task.task_id, "cyc-a");
        assert_eq!(cyc_forest[0].children.len(), 1);
        assert_eq!(cyc_forest[0].children[0].task.task_id, "cyc-b");
        assert_eq!(cyc_forest[1].task.task_id, "cyc-self");
        assert!(cyc_forest[1].children.is_empty());
    }
}
