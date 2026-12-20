use super::*;

// ---------------------------------------------------------------------------
// 7. Semantic Graph Tables: Tree Global Status, Local Dependency Status,
//    Semantic Role, Critical Path Weights, Edge Visual Kind & Sockets
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphTreeGlobalStatus {
    CriticalBlocked,
    WaitingDependency,
    InReview,
    Executing,
    Completed,
    Stopped,
}

impl GraphTreeGlobalStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CriticalBlocked => "critical_blocked",
            Self::WaitingDependency => "waiting_dependency",
            Self::InReview => "in_review",
            Self::Executing => "executing",
            Self::Completed => "completed",
            Self::Stopped => "stopped",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphTreeGlobalStatusFacts {
    pub has_dead_nodes: bool,
    pub has_waiting_nodes: bool,
    pub has_review_nodes: bool,
    pub has_active_nodes: bool,
    pub all_succeeded: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphTreeGlobalStatusDecision {
    pub status: GraphTreeGlobalStatus,
    pub label: &'static str,
    pub badge_cls: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphTreeGlobalStatusRule {
    pub has_dead_nodes: Option<bool>,
    pub has_waiting_nodes: Option<bool>,
    pub has_review_nodes: Option<bool>,
    pub has_active_nodes: Option<bool>,
    pub all_succeeded: Option<bool>,
    pub decision: GraphTreeGlobalStatusDecision,
}

// @table:decisions object=GraphTreeGlobalStatus module=project_center_op
pub const GRAPH_TREE_GLOBAL_STATUS_TABLE: &[GraphTreeGlobalStatusRule] = &[
    GraphTreeGlobalStatusRule {
        has_dead_nodes: Some(true),
        has_waiting_nodes: None,
        has_review_nodes: None,
        has_active_nodes: None,
        all_succeeded: None,
        decision: GraphTreeGlobalStatusDecision {
            status: GraphTreeGlobalStatus::CriticalBlocked,
            label: "死上游阻断",
            badge_cls: "pc-biz-failed",
        },
    },
    GraphTreeGlobalStatusRule {
        has_dead_nodes: Some(false),
        has_waiting_nodes: Some(true),
        has_review_nodes: None,
        has_active_nodes: None,
        all_succeeded: None,
        decision: GraphTreeGlobalStatusDecision {
            status: GraphTreeGlobalStatus::WaitingDependency,
            label: "等待依赖推进",
            badge_cls: "pc-biz-waiting",
        },
    },
    GraphTreeGlobalStatusRule {
        has_dead_nodes: Some(false),
        has_waiting_nodes: Some(false),
        has_review_nodes: Some(true),
        has_active_nodes: None,
        all_succeeded: None,
        decision: GraphTreeGlobalStatusDecision {
            status: GraphTreeGlobalStatus::InReview,
            label: "待独立审查",
            badge_cls: "pc-biz-review",
        },
    },
    GraphTreeGlobalStatusRule {
        has_dead_nodes: Some(false),
        has_waiting_nodes: Some(false),
        has_review_nodes: Some(false),
        has_active_nodes: Some(true),
        all_succeeded: None,
        decision: GraphTreeGlobalStatusDecision {
            status: GraphTreeGlobalStatus::Executing,
            label: "正在推进",
            badge_cls: "pc-biz-executing",
        },
    },
    GraphTreeGlobalStatusRule {
        has_dead_nodes: Some(false),
        has_waiting_nodes: Some(false),
        has_review_nodes: Some(false),
        has_active_nodes: Some(false),
        all_succeeded: Some(true),
        decision: GraphTreeGlobalStatusDecision {
            status: GraphTreeGlobalStatus::Completed,
            label: "已闭环完成",
            badge_cls: "pc-biz-completed",
        },
    },
    GraphTreeGlobalStatusRule {
        has_dead_nodes: Some(false),
        has_waiting_nodes: Some(false),
        has_review_nodes: Some(false),
        has_active_nodes: Some(false),
        all_succeeded: Some(false),
        decision: GraphTreeGlobalStatusDecision {
            status: GraphTreeGlobalStatus::Stopped,
            label: "已终止/未完成",
            badge_cls: "pc-biz-idle",
        },
    },
];

pub fn evaluate_graph_tree_global_status(
    facts: GraphTreeGlobalStatusFacts,
) -> Result<GraphTreeGlobalStatusDecision, String> {
    let row = appsdk_table_engine::find_rule(GRAPH_TREE_GLOBAL_STATUS_TABLE, |r| {
        opt_eq(r.has_dead_nodes, facts.has_dead_nodes)
            && opt_eq(r.has_waiting_nodes, facts.has_waiting_nodes)
            && opt_eq(r.has_review_nodes, facts.has_review_nodes)
            && opt_eq(r.has_active_nodes, facts.has_active_nodes)
            && opt_eq(r.all_succeeded, facts.all_succeeded)
    })
    .map_err(|code| format!("GRAPH_TREE_GLOBAL_STATUS_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("GRAPH_TREE_GLOBAL_STATUS_TABLE missing rule for {:?}", facts))?;
    Ok(row.decision)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphLocalDepStatus {
    NoDependencies,
    BlockedDeadUpstream,
    WaitingUpstream,
    AllSatisfied,
}

impl GraphLocalDepStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoDependencies => "no_dependencies",
            Self::BlockedDeadUpstream => "blocked_dead_upstream",
            Self::WaitingUpstream => "waiting_upstream",
            Self::AllSatisfied => "all_satisfied",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphLocalDepStatusFacts {
    pub has_upstream: bool,
    pub has_dead_upstream: bool,
    pub all_satisfied: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphLocalDepStatusDecision {
    pub status: GraphLocalDepStatus,
    pub label: &'static str,
    pub badge_cls: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphLocalDepStatusRule {
    pub has_upstream: bool,
    pub has_dead_upstream: Option<bool>,
    pub all_satisfied: Option<bool>,
    pub decision: GraphLocalDepStatusDecision,
}

// @table:decisions object=GraphLocalDepStatus module=project_center_op
pub const GRAPH_LOCAL_DEP_STATUS_TABLE: &[GraphLocalDepStatusRule] = &[
    GraphLocalDepStatusRule {
        has_upstream: false,
        has_dead_upstream: None,
        all_satisfied: None,
        decision: GraphLocalDepStatusDecision {
            status: GraphLocalDepStatus::NoDependencies,
            label: "无前置依赖",
            badge_cls: "pc-dep-none",
        },
    },
    GraphLocalDepStatusRule {
        has_upstream: true,
        has_dead_upstream: Some(true),
        all_satisfied: None,
        decision: GraphLocalDepStatusDecision {
            status: GraphLocalDepStatus::BlockedDeadUpstream,
            label: "上游已终止阻断",
            badge_cls: "pc-dep-dead",
        },
    },
    GraphLocalDepStatusRule {
        has_upstream: true,
        has_dead_upstream: Some(false),
        all_satisfied: Some(false),
        decision: GraphLocalDepStatusDecision {
            status: GraphLocalDepStatus::WaitingUpstream,
            label: "等待前置完成",
            badge_cls: "pc-dep-wait",
        },
    },
    GraphLocalDepStatusRule {
        has_upstream: true,
        has_dead_upstream: Some(false),
        all_satisfied: Some(true),
        decision: GraphLocalDepStatusDecision {
            status: GraphLocalDepStatus::AllSatisfied,
            label: "前置已全部就绪",
            badge_cls: "pc-dep-ok",
        },
    },
];

pub fn evaluate_graph_local_dep_status(
    facts: GraphLocalDepStatusFacts,
) -> Result<GraphLocalDepStatusDecision, String> {
    let row = appsdk_table_engine::find_rule(GRAPH_LOCAL_DEP_STATUS_TABLE, |r| {
        r.has_upstream == facts.has_upstream
            && opt_eq(r.has_dead_upstream, facts.has_dead_upstream)
            && opt_eq(r.all_satisfied, facts.all_satisfied)
    })
    .map_err(|code| format!("GRAPH_LOCAL_DEP_STATUS_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("GRAPH_LOCAL_DEP_STATUS_TABLE missing rule for {:?}", facts))?;
    Ok(row.decision)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphSocketState {
    None,
    CriticalDead,
    CriticalWaiting,
    CriticalActive,
    DepDead,
    DepWaiting,
    DepSatisfied,
    TreeLink,
}

impl GraphSocketState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::CriticalDead => "critical_dead",
            Self::CriticalWaiting => "critical_waiting",
            Self::CriticalActive => "critical_active",
            Self::DepDead => "dep_dead",
            Self::DepWaiting => "dep_waiting",
            Self::DepSatisfied => "dep_satisfied",
            Self::TreeLink => "tree_link",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphSocketStateFacts {
    pub has_links: bool,
    pub on_critical_path: bool,
    pub has_dead_link: bool,
    pub has_waiting_link: bool,
    pub has_dependency_link: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphSocketStateRule {
    pub has_links: bool,
    pub on_critical_path: Option<bool>,
    pub has_dead_link: Option<bool>,
    pub has_waiting_link: Option<bool>,
    pub has_dependency_link: Option<bool>,
    pub state: GraphSocketState,
}

// @table:decisions object=GraphSocketState module=project_center_op
pub const GRAPH_SOCKET_STATE_TABLE: &[GraphSocketStateRule] = &[
    GraphSocketStateRule {
        has_links: false,
        on_critical_path: None,
        has_dead_link: None,
        has_waiting_link: None,
        has_dependency_link: None,
        state: GraphSocketState::None,
    },
    GraphSocketStateRule {
        has_links: true,
        on_critical_path: Some(true),
        has_dead_link: Some(true),
        has_waiting_link: None,
        has_dependency_link: None,
        state: GraphSocketState::CriticalDead,
    },
    GraphSocketStateRule {
        has_links: true,
        on_critical_path: Some(true),
        has_dead_link: Some(false),
        has_waiting_link: Some(true),
        has_dependency_link: None,
        state: GraphSocketState::CriticalWaiting,
    },
    GraphSocketStateRule {
        has_links: true,
        on_critical_path: Some(true),
        has_dead_link: Some(false),
        has_waiting_link: Some(false),
        has_dependency_link: None,
        state: GraphSocketState::CriticalActive,
    },
    GraphSocketStateRule {
        has_links: true,
        on_critical_path: Some(false),
        has_dead_link: Some(true),
        has_waiting_link: None,
        has_dependency_link: None,
        state: GraphSocketState::DepDead,
    },
    GraphSocketStateRule {
        has_links: true,
        on_critical_path: Some(false),
        has_dead_link: Some(false),
        has_waiting_link: Some(true),
        has_dependency_link: None,
        state: GraphSocketState::DepWaiting,
    },
    GraphSocketStateRule {
        has_links: true,
        on_critical_path: Some(false),
        has_dead_link: Some(false),
        has_waiting_link: Some(false),
        has_dependency_link: Some(true),
        state: GraphSocketState::DepSatisfied,
    },
    GraphSocketStateRule {
        has_links: true,
        on_critical_path: Some(false),
        has_dead_link: Some(false),
        has_waiting_link: Some(false),
        has_dependency_link: Some(false),
        state: GraphSocketState::TreeLink,
    },
];

pub fn evaluate_graph_socket_state(
    facts: GraphSocketStateFacts,
) -> Result<GraphSocketState, String> {
    let row = appsdk_table_engine::find_rule(GRAPH_SOCKET_STATE_TABLE, |r| {
        r.has_links == facts.has_links
            && opt_eq(r.on_critical_path, facts.on_critical_path)
            && opt_eq(r.has_dead_link, facts.has_dead_link)
            && opt_eq(r.has_waiting_link, facts.has_waiting_link)
            && opt_eq(r.has_dependency_link, facts.has_dependency_link)
    })
    .map_err(|code| format!("GRAPH_SOCKET_STATE_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("GRAPH_SOCKET_STATE_TABLE missing rule for {:?}", facts))?;
    Ok(row.state)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DownstreamAwaitsUpstreamFacts {
    pub archived: bool,
    pub is_closed: bool,
    pub is_terminal: bool,
    pub is_upstream_dep_failure: bool,
    pub ancestor_closed_or_terminal: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DownstreamAwaitsUpstreamRule {
    pub archived: Option<bool>,
    pub is_closed: Option<bool>,
    pub is_terminal: Option<bool>,
    pub is_upstream_dep_failure: Option<bool>,
    pub ancestor_closed_or_terminal: Option<bool>,
    pub awaits: bool,
}

// @table:decisions object=DownstreamAwaitsUpstream module=project_center_op
// Mutually-exclusive exhaustive partition evaluated via appsdk_table_engine::find_rule.
pub const DOWNSTREAM_AWAITS_UPSTREAM_TABLE: &[DownstreamAwaitsUpstreamRule] = &[
    DownstreamAwaitsUpstreamRule {
        archived: Some(true),
        is_closed: None,
        is_terminal: None,
        is_upstream_dep_failure: None,
        ancestor_closed_or_terminal: None,
        awaits: false,
    },
    DownstreamAwaitsUpstreamRule {
        archived: Some(false),
        is_closed: Some(true),
        is_terminal: None,
        is_upstream_dep_failure: None,
        ancestor_closed_or_terminal: None,
        awaits: false,
    },
    DownstreamAwaitsUpstreamRule {
        archived: Some(false),
        is_closed: Some(false),
        is_terminal: Some(false),
        is_upstream_dep_failure: None,
        ancestor_closed_or_terminal: None,
        awaits: true,
    },
    DownstreamAwaitsUpstreamRule {
        archived: Some(false),
        is_closed: Some(false),
        is_terminal: Some(true),
        is_upstream_dep_failure: Some(true),
        ancestor_closed_or_terminal: Some(false),
        awaits: true,
    },
    DownstreamAwaitsUpstreamRule {
        archived: Some(false),
        is_closed: Some(false),
        is_terminal: Some(true),
        is_upstream_dep_failure: Some(true),
        ancestor_closed_or_terminal: Some(true),
        awaits: false,
    },
    DownstreamAwaitsUpstreamRule {
        archived: Some(false),
        is_closed: Some(false),
        is_terminal: Some(true),
        is_upstream_dep_failure: Some(false),
        ancestor_closed_or_terminal: None,
        awaits: false,
    },
];

pub(crate) fn evaluate_downstream_awaits_upstream(
    facts: DownstreamAwaitsUpstreamFacts,
) -> Result<bool, String> {
    let row = appsdk_table_engine::find_rule(DOWNSTREAM_AWAITS_UPSTREAM_TABLE, |r| {
        opt_eq(r.archived, facts.archived)
            && opt_eq(r.is_closed, facts.is_closed)
            && opt_eq(r.is_terminal, facts.is_terminal)
            && opt_eq(r.is_upstream_dep_failure, facts.is_upstream_dep_failure)
            && opt_eq(
                r.ancestor_closed_or_terminal,
                facts.ancestor_closed_or_terminal,
            )
    })
    .map_err(|code| format!("DOWNSTREAM_AWAITS_UPSTREAM_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("DOWNSTREAM_AWAITS_UPSTREAM_TABLE missing rule for {:?}", facts))?;
    Ok(row.awaits)
}

/// Returns `true` when any ancestor along `parent_task_id` is formally closed,
/// archived, or in a non-resumable failure/stopped state. Explicitly excludes
/// `IdleYielded` (`status == Succeeded && stage != Closed`) so yielded Implicit
/// Leaders continue to surface live `dead_producer` alerts while coordinating.
pub fn has_terminated_ancestor(
    s: &ha_types::TaskSnapshot,
    snaps_by_id: &HashMap<String, ha_types::TaskSnapshot>,
) -> bool {
    let mut visited = HashSet::new();
    let mut cur_parent = s.parent_task_id.as_deref();
    while let Some(pid) = cur_parent.map(str::trim).filter(|id| !id.is_empty()) {
        if !visited.insert(pid.to_string()) {
            break;
        }
        let Some(parent) = snaps_by_id.get(pid) else {
            break;
        };
        if parent.archived
            || parent.stage == Some(TaskStage::Closed)
            || crate::shared_chips::shared_task_lifecycle_flags(parent.status).is_failed_or_cancelled
        {
            return true;
        }
        cur_parent = parent.parent_task_id.as_deref();
    }
    false
}

/// Single-owner classifier for task failure error codes caused by an unrecoverable or failed
/// upstream dependency producer.
pub fn is_upstream_dependency_failure_error_code(code: &str) -> bool {
    matches!(
        code,
        "upstream_dependency_unrecoverable_no_producer" | "upstream_dependency_failed"
    )
}

fn build_downstream_awaits_facts(
    s: &ha_types::TaskSnapshot,
    ancestor_closed_or_terminal: bool,
) -> DownstreamAwaitsUpstreamFacts {
    let is_upstream_dep_failure = s.status == TaskStatus::Failed
        && s.error
            .as_ref()
            .is_some_and(|e| is_upstream_dependency_failure_error_code(&e.code));
    DownstreamAwaitsUpstreamFacts {
        archived: s.archived,
        is_closed: s.stage == Some(TaskStage::Closed),
        is_terminal: s.status.is_terminal(),
        is_upstream_dep_failure,
        ancestor_closed_or_terminal,
    }
}

/// Scope-aware single-source evaluator: already-failed children under a closed, archived,
/// failed, or stopped ancestor tree no longer surface as live dead-producer bottlenecks.
pub fn downstream_awaits_upstream_in_scope(
    s: &ha_types::TaskSnapshot,
    snaps_by_id: &HashMap<String, ha_types::TaskSnapshot>,
) -> bool {
    let anc_done = has_terminated_ancestor(s, snaps_by_id);
    evaluate_downstream_awaits_upstream(build_downstream_awaits_facts(s, anc_done)).unwrap_or(false)
}
