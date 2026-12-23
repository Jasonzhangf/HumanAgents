// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::cmp;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GraphSemanticRoleKind {
    Explicit,
    Ceo,
    Implicit,
    Worker,
    Reviewer,
    Auditor,
    Patrol,
    Memory,
    Task,
}

impl GraphSemanticRoleKind {
    pub fn from_role_str(raw: &str) -> Self {
        let normalized = raw.trim().to_ascii_lowercase();
        let role = normalized.as_str();
        cmp::eq(role, "explicit")
            .then_some(Self::Explicit)
            .or_else(|| cmp::eq(role, "ceo").then_some(Self::Ceo))
            .or_else(|| cmp::eq(role, "implicit").then_some(Self::Implicit))
            .or_else(|| cmp::eq(role, "worker").then_some(Self::Worker))
            .or_else(|| cmp::eq(role, "reviewer").then_some(Self::Reviewer))
            .or_else(|| cmp::eq(role, "auditor").then_some(Self::Auditor))
            .or_else(|| cmp::eq(role, "patrol").then_some(Self::Patrol))
            .or_else(|| cmp::eq(role, "memory").then_some(Self::Memory))
            .unwrap_or(Self::Task)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphSemanticRoleRule {
    pub role: GraphSemanticRoleKind,
    pub label: &'static str,
}

// @table:decisions object=GraphSemanticRole module=project_center_op
pub const GRAPH_NODE_SEMANTIC_ROLE_TABLE: &[GraphSemanticRoleRule] = &[
    GraphSemanticRoleRule {
        role: GraphSemanticRoleKind::Explicit,
        label: "目标负责",
    },
    GraphSemanticRoleRule {
        role: GraphSemanticRoleKind::Ceo,
        label: "全局总控",
    },
    GraphSemanticRoleRule {
        role: GraphSemanticRoleKind::Implicit,
        label: "拆解编排",
    },
    GraphSemanticRoleRule {
        role: GraphSemanticRoleKind::Worker,
        label: "工程实施",
    },
    GraphSemanticRoleRule {
        role: GraphSemanticRoleKind::Reviewer,
        label: "独立审查",
    },
    GraphSemanticRoleRule {
        role: GraphSemanticRoleKind::Auditor,
        label: "深度审计",
    },
    GraphSemanticRoleRule {
        role: GraphSemanticRoleKind::Patrol,
        label: "定时巡检",
    },
    GraphSemanticRoleRule {
        role: GraphSemanticRoleKind::Memory,
        label: "记忆整理",
    },
    GraphSemanticRoleRule {
        role: GraphSemanticRoleKind::Task,
        label: "任务执行",
    },
];

pub fn resolve_graph_semantic_role(raw_role: &str) -> Result<&'static str, String> {
    let kind = GraphSemanticRoleKind::from_role_str(raw_role);
    let row = appsdk_table_engine::find_rule(GRAPH_NODE_SEMANTIC_ROLE_TABLE, |r| r.role == kind)
        .map_err(|code| format!("GRAPH_NODE_SEMANTIC_ROLE_TABLE conflict: {code}"))?
        .ok_or_else(|| format!("GRAPH_NODE_SEMANTIC_ROLE_TABLE missing rule for {:?}", kind))?;
    Ok(row.label)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphCriticalWeightRule {
    pub dead_producer: bool,
    pub business_status: Option<MemberBusinessStatus>,
    pub weight: u32,
}

// @table:decisions object=GraphCriticalWeight module=project_center_op
pub const GRAPH_CRITICAL_NODE_WEIGHT_TABLE: &[GraphCriticalWeightRule] = &[
    GraphCriticalWeightRule {
        dead_producer: true,
        business_status: None,
        weight: 100,
    },
    GraphCriticalWeightRule {
        dead_producer: false,
        business_status: Some(MemberBusinessStatus::Failed),
        weight: 60,
    },
    GraphCriticalWeightRule {
        dead_producer: false,
        business_status: Some(MemberBusinessStatus::WaitingDependency),
        weight: 40,
    },
    GraphCriticalWeightRule {
        dead_producer: false,
        business_status: Some(MemberBusinessStatus::Executing),
        weight: 25,
    },
    GraphCriticalWeightRule {
        dead_producer: false,
        business_status: Some(MemberBusinessStatus::PendingReview),
        weight: 25,
    },
    GraphCriticalWeightRule {
        dead_producer: false,
        business_status: Some(MemberBusinessStatus::Submitted),
        weight: 20,
    },
    GraphCriticalWeightRule {
        dead_producer: false,
        business_status: Some(MemberBusinessStatus::Idle),
        weight: 10,
    },
    GraphCriticalWeightRule {
        dead_producer: false,
        business_status: Some(MemberBusinessStatus::Completed),
        weight: 1,
    },
];

pub fn evaluate_graph_critical_node_weight(
    dead_producer: bool,
    business_status: MemberBusinessStatus,
) -> Result<u32, String> {
    let row = appsdk_table_engine::find_rule(GRAPH_CRITICAL_NODE_WEIGHT_TABLE, |r| {
        r.dead_producer == dead_producer && opt_eq(r.business_status, business_status)
    })
    .map_err(|code| format!("GRAPH_CRITICAL_NODE_WEIGHT_TABLE conflict: {code}"))?
    .ok_or_else(|| {
        format!(
            "GRAPH_CRITICAL_NODE_WEIGHT_TABLE missing rule for dead={dead_producer}, status={business_status:?}"
        )
    })?;
    Ok(row.weight)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphEdgeVisualFacts {
    pub is_dependency: bool,
    pub on_critical_path: bool,
    pub dead_producer: bool,
    pub satisfied: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphEdgeVisualRule {
    pub is_dependency: bool,
    pub on_critical_path: Option<bool>,
    pub dead_producer: Option<bool>,
    pub satisfied: Option<bool>,
    pub visual_kind: &'static str,
}

// @table:decisions object=GraphEdgeVisualKind module=project_center_op
pub const GRAPH_EDGE_VISUAL_KIND_TABLE: &[GraphEdgeVisualRule] = &[
    GraphEdgeVisualRule {
        is_dependency: false,
        on_critical_path: Some(true),
        dead_producer: None,
        satisfied: None,
        visual_kind: "decomposition_critical",
    },
    GraphEdgeVisualRule {
        is_dependency: false,
        on_critical_path: Some(false),
        dead_producer: None,
        satisfied: None,
        visual_kind: "decomposition",
    },
    GraphEdgeVisualRule {
        is_dependency: true,
        on_critical_path: Some(true),
        dead_producer: Some(true),
        satisfied: None,
        visual_kind: "critical_dead",
    },
    GraphEdgeVisualRule {
        is_dependency: true,
        on_critical_path: Some(true),
        dead_producer: Some(false),
        satisfied: Some(false),
        visual_kind: "critical_waiting",
    },
    GraphEdgeVisualRule {
        is_dependency: true,
        on_critical_path: Some(true),
        dead_producer: Some(false),
        satisfied: Some(true),
        visual_kind: "critical_active",
    },
    GraphEdgeVisualRule {
        is_dependency: true,
        on_critical_path: Some(false),
        dead_producer: Some(true),
        satisfied: None,
        visual_kind: "dependency_dead",
    },
    GraphEdgeVisualRule {
        is_dependency: true,
        on_critical_path: Some(false),
        dead_producer: Some(false),
        satisfied: Some(false),
        visual_kind: "dependency_waiting",
    },
    GraphEdgeVisualRule {
        is_dependency: true,
        on_critical_path: Some(false),
        dead_producer: Some(false),
        satisfied: Some(true),
        visual_kind: "dependency_satisfied",
    },
];

pub fn evaluate_graph_edge_visual_kind(
    facts: GraphEdgeVisualFacts,
) -> Result<&'static str, String> {
    let row = appsdk_table_engine::find_rule(GRAPH_EDGE_VISUAL_KIND_TABLE, |r| {
        r.is_dependency == facts.is_dependency
            && opt_eq(r.on_critical_path, facts.on_critical_path)
            && opt_eq(r.dead_producer, facts.dead_producer)
            && opt_eq(r.satisfied, facts.satisfied)
    })
    .map_err(|code| format!("GRAPH_EDGE_VISUAL_KIND_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("GRAPH_EDGE_VISUAL_KIND_TABLE missing rule for {:?}", facts))?;
    Ok(row.visual_kind)
}

/// Pure cycle-safe DAG longest-weighted-path operator delegated to `S11GraphCriticalPathPlan`.
pub fn compute_graph_critical_path(
    nodes: &[GraphCriticalNodeInput],
    edges: &[GraphCriticalEdgeInput],
) -> GraphCriticalPathResult {
    use crate::subjects::s11_graph_semantic_plan::{
        s11_graph_critical_path_plan, GraphCriticalPathContext, GraphCriticalPathRequest,
    };
    use pipeline_runtime::ontology::CompositeChip;
    let ctx = GraphCriticalPathContext { nodes, edges };
    s11_graph_critical_path_plan()
        .run(
            &ctx,
            GraphCriticalPathRequest {
                include_bottleneck: true,
            },
        )
        .expect("S11GraphCriticalPathPlan is infallible")
}
