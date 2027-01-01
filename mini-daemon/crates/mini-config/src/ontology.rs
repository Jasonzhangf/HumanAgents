//! Single-source Ontology (`@table:objects` and `@table:relations`) for `mini-daemon`.
//!
//! Uses `pipeline_runtime::ontology::{ObjectRule, RelationRule, Ontology}` directly
//! with zero custom wrapper structs (Table Taxonomy v1 compliant).

use pipeline_runtime::ontology::{ObjectRule, Ontology, RelationRule};
use std::sync::OnceLock;

// @table:objects id=mini_config.objects
pub const MINI_OBJECTS: &[ObjectRule] = &[
    ObjectRule::new(
        "Workspace",
        "projectId",
        "~/.humanagent/workspaces.json",
        "GET /api/workspaces",
        "crates/mini-store/src/lib.rs",
        false,
    ),
    ObjectRule::new(
        "Task",
        "taskId",
        "~/.humanagent/tasks/<id>/journal.jsonl",
        "Arc<TaskSnapshot>, GET /api/tasks",
        "crates/mini-store/src/lib.rs",
        true,
    ),
    ObjectRule::new(
        "Session",
        "sessionId",
        "~/.humanagent/sessions/<id>/session.json",
        "GET /api/query/session/list",
        "crates/mini-store/src/lib.rs",
        true,
    ),
    ObjectRule::new(
        "Turn",
        "turnId",
        "~/.humanagent/tasks/<id>/trace.jsonl",
        "SSE reasoning.turn, LiveTurnContext",
        "crates/mini-skeleton/src/lib.rs",
        true,
    ),
    ObjectRule::new(
        "Checkpoint",
        "checkpointId",
        "~/.humanagent/tasks/<id>/checkpoints.jsonl",
        "TaskSnapshot.checkpoints",
        "crates/mini-store/src/lib.rs",
        false,
    ),
    ObjectRule::new(
        "Bug",
        "bugId",
        "~/.humanagent/bugs.jsonl",
        "GET /api/bugs, Board",
        "crates/mini-store/src/lib.rs",
        true,
    ),
    ObjectRule::new(
        "Ticket",
        "ticketId",
        "~/.humanagent/tickets.jsonl",
        "GET /api/query/ticket/list, Board",
        "crates/mini-store/src/lib.rs",
        true,
    ),
    ObjectRule::new(
        "Board",
        "boardId",
        "~/.humanagent/swarm-boards/<root_task_id>.jsonl",
        "GET /api/projects/{project_id}/swarm-board",
        "crates/mini-store/src/lib.rs",
        false,
    ),
    ObjectRule::new(
        "DesignSession",
        "designId",
        "~/.humanagent/designs/<id>.json",
        "GET /api/designs/{design_id}/document",
        "crates/mini-store/src/lib.rs",
        true,
    ),
    ObjectRule::new(
        "MemoryEntry",
        "id",
        "~/.humanagent/memory/pending.jsonl",
        "GET /api/memory/pending",
        "crates/mini-store/src/lib.rs",
        true,
    ),
    ObjectRule::new(
        "Approval",
        "approvalId",
        "~/.humanagent/tasks/<id>/journal.jsonl",
        "GET /api/approvals/inbox",
        "crates/mini-store/src/lib.rs",
        true,
    ),
    ObjectRule::new(
        "DynamicPlugin",
        "pluginId",
        "~/.humanagent/plugins/state.json",
        "GET /api/query/plugin/list",
        "crates/mini-rollback/src/lib.rs",
        true,
    ),
    ObjectRule::new(
        "UpgradeInbox",
        "requestId",
        "~/.humanagent/upgrade_inbox.json",
        "GET /api/query/upgrade/inbox",
        "crates/mini-rollback/src/lib.rs",
        true,
    ),
    ObjectRule::new(
        "DeclarativeBundle",
        "bundleId",
        "~/.humanagent/declarative/bundle.json",
        "ArcSwap<DeclarativeBundle>",
        "crates/mini-skeleton/src/lib.rs",
        false,
    ),
];

// @table:relations id=mini_config.relations
pub const MINI_RELATIONS: &[RelationRule] = &[
    RelationRule { from: "Workspace", relation: "owns", to: "Task", cardinality: "0..*", direction: "downward" },
    RelationRule { from: "Workspace", relation: "owns", to: "Session", cardinality: "0..*", direction: "downward" },
    RelationRule { from: "Workspace", relation: "owns", to: "Bug", cardinality: "0..*", direction: "downward" },
    RelationRule { from: "Workspace", relation: "owns", to: "Ticket", cardinality: "0..*", direction: "downward" },
    RelationRule { from: "Workspace", relation: "owns", to: "DesignSession", cardinality: "0..*", direction: "downward" },
    RelationRule { from: "Workspace", relation: "owns", to: "MemoryEntry", cardinality: "0..*", direction: "downward" },
    RelationRule { from: "Task", relation: "owns", to: "Turn", cardinality: "0..*", direction: "downward" },
    RelationRule { from: "Task", relation: "owns", to: "Checkpoint", cardinality: "0..*", direction: "downward" },
    RelationRule { from: "Task", relation: "owns", to: "Approval", cardinality: "0..1", direction: "downward" },
    RelationRule { from: "Task", relation: "owns", to: "Board", cardinality: "0..1", direction: "downward" },
    RelationRule { from: "Task", relation: "spawns", to: "Task", cardinality: "0..*", direction: "downward" },
    RelationRule { from: "Bug", relation: "owns", to: "Ticket", cardinality: "0..*", direction: "downward" },
    RelationRule { from: "Ticket", relation: "owns", to: "Task", cardinality: "0..*", direction: "downward" },
    RelationRule { from: "DesignSession", relation: "produces", to: "Bug", cardinality: "0..*", direction: "downward" },
    RelationRule { from: "DynamicPlugin", relation: "governs", to: "UpgradeInbox", cardinality: "0..*", direction: "downward" },
    RelationRule { from: "DeclarativeBundle", relation: "configures", to: "Turn", cardinality: "0..*", direction: "downward" },
];

/// Returns the single compiled `pipeline_runtime::ontology::Ontology` catalog for `mini-daemon`.
pub fn mini_ontology() -> Result<&'static Ontology<'static>, &'static str> {
    static ONTOLOGY: OnceLock<Result<Ontology<'static>, &'static str>> = OnceLock::new();
    match ONTOLOGY.get_or_init(|| Ontology::load(MINI_OBJECTS, MINI_RELATIONS)) {
        Ok(ont) => Ok(ont),
        Err(err) => Err(*err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mini_ontology_loads_cleanly() {
        let ont = mini_ontology().expect("valid mini ontology");
        assert!(ont.object("Task").is_ok());
        assert!(ont.object("DynamicPlugin").is_ok());
    }
}
