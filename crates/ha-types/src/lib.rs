//! Owns shared domain types, identities, lifecycle states, and error contracts.
//! Re-exports cluster, identity, provider, task, and ticket/bug types at the crate root.
//! This foundation depends on serialization and error support, not runtime or I/O layers.
pub mod atomic_fs;
pub mod bedrock_tunables;
pub mod chip_chain;
pub mod circuit_ops;
mod cluster;
pub mod codec;
mod design;
mod delivery_path;
mod identity;
pub mod mcp;
pub mod ontology;
pub mod op_args;
pub mod plugin;
pub mod sse_frame;
pub mod table_match;
pub mod text_match;
pub mod table_rule;
pub mod task_projection_core;
mod provider;
mod task;
mod task_journal_status;
mod ticket_bug;

pub use atomic_fs::*;
pub use bedrock_tunables::*;
pub use cluster::*;
pub use codec::*;
pub use design::*;
pub use delivery_path::*;
pub use identity::*;
pub use mcp::*;
pub use ontology::*;
pub use op_args::*;
pub use plugin::*;
pub use sse_frame::*;
pub use provider::*;
pub use task::*;
pub use task_journal_status::*;
pub use ticket_bug::*;


pub use task_projection_core::{
    actor_project_attribution, eval_task_lifecycle_table, evaluate_task_project_scope,
    lookup_task_lifecycle_flags, shared_task_in_project_scope,
    task_ancestry_all_closed_with_depth, task_ancestry_root, task_ancestry_root_ref,
    task_has_ancestor, SharedProjectScopeOutcome, SharedTaskLifecycleFlags,
    TaskLifecyclePredicateRow, TASK_LIFECYCLE_PREDICATE_TABLE,
};


/// Portable temp root for tests: prefers the repository temp volume on developer
/// machines and falls back to the OS temp directory on CI runners.
pub fn test_tmp_root() -> &'static str {
    static ROOT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        let preferred = "/Volumes/extension/tmp/humanagent";
        if std::path::Path::new(preferred).is_dir() {
            return preferred.to_string();
        }
        let fallback = std::env::temp_dir().join("humanagent-test");
        if let Err(err) = std::fs::create_dir_all(&fallback) {
            eprintln!("test_tmp_root: failed to create {}: {err}", fallback.display());
        }
        fallback.to_string_lossy().into_owned()
    })
}

/// Durable timer occurrence disposition; enqueue is deliberately not acceptance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerWakeAction { Cancel, Accepted, Exhausted, Retry, Wait }
