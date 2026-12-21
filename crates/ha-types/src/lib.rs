//! Owns shared domain types, identities, lifecycle states, and error contracts.
//! Re-exports cluster, identity, provider, task, and ticket/bug types at the crate root.
//! This foundation depends on serialization and error support, not runtime or I/O layers.
pub mod atomic_fs;
mod cluster;
pub mod codec;
mod design;
mod delivery_path;
mod identity;
pub mod mcp;
pub mod ontology;
pub mod op_args;
pub mod task_projection_core;
mod provider;
mod task;
mod task_journal_status;
mod ticket_bug;

pub use atomic_fs::*;
pub use cluster::*;
pub use codec::*;
pub use design::*;
pub use delivery_path::*;
pub use identity::*;
pub use mcp::*;
pub use ontology::*;
pub use op_args::*;
pub use provider::*;
pub use task::*;
pub use task_journal_status::*;
pub use ticket_bug::*;


pub use task_projection_core::{
    actor_project_attribution, actor_role_code, actor_role_code_for_agent,
    clip_chars_with_suffix, eval_task_lifecycle_table, evaluate_task_project_scope,
    format_compact_metric_u64, lookup_task_lifecycle_flags, shared_task_in_project_scope,
    task_ancestry_all_closed_with_depth, task_ancestry_root, task_ancestry_root_ref,
    task_has_ancestor, truncate_utf8_lossy_tail, SharedProjectScopeOutcome,
    SharedTaskLifecycleFlags, TaskLifecyclePredicateRow, TASK_LIFECYCLE_PREDICATE_TABLE,
};
