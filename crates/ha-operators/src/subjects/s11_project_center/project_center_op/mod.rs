//! Pure table-driven Project Center projection & Hybrid Swarm Board peer handoff operators.
//!
//! Every discrete classification and peer-handoff decision in this module is declared as a
//! mutually-exclusive static table evaluated strictly through `appsdk_table_engine::find_rule`.
//! Zero filesystem or network IO; zero local fallback matchers.

use ha_types::{
    DeadUpstreamAuditProjection, DeliveryOutcome, SubagentRole, TaskSnapshot, TaskStage,
    TaskStatus,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

fn opt_eq<T: Copy + Eq>(rule: Option<T>, actual: T) -> bool {
    rule.is_none_or(|expected| expected == actual)
}

pub use crate::subjects::s11_graph_semantic_plan::{
    find_cleanup_task_for_dead_audit, format_dead_upstream_cleanup_event_id,
    summarize_dead_upstream_task_text, EvaluatedTaskUpstreamDeps, GraphCriticalEdgeInput,
    GraphCriticalNodeInput, GraphCriticalPathResult,
};

pub mod ui_schema;
pub mod board_column;
pub mod member_status;
pub mod goal_attention;
pub mod overview_priority;
pub mod urgent_guidance;
pub mod swarm_handoff;
pub mod swarm_wake;
pub mod graph_status;
pub mod dead_upstream;
pub mod graph_visual;
pub mod requirements_goal;
pub mod project_scope;
pub mod failed_task_visibility;

pub use ui_schema::*;
pub use board_column::*;
pub use member_status::*;
pub use goal_attention::*;
pub use overview_priority::*;
pub use urgent_guidance::*;
pub use swarm_handoff::*;
pub use swarm_wake::*;
pub use graph_status::*;
pub use dead_upstream::*;
pub use graph_visual::*;
pub use requirements_goal::*;
pub use project_scope::*;
pub use failed_task_visibility::*;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod failed_task_visibility_tests;
#[cfg(test)]
mod wave3_tests;